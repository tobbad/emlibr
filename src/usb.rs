//! USB-Geräteklassen für embassy-usb (Feature `usb`), Ersatz für tinyUSB.
//!
//! [embassy-usb](https://docs.rs/embassy-usb) übernimmt in Rust die Rolle von
//! tinyUSB: Enumeration, Deskriptoren, Composite-Geräte und die CDC-ACM-Klasse
//! (`embassy_usb::class::cdc_acm`, entspricht `CFG_TUD_CDC`). Eine
//! Mass-Storage-Klasse (`CFG_TUD_MSC`) fehlt dort; [`MscClass`] ergänzt sie
//! mit dem Bulk-Only Transport und dem SCSI-Teil aus [`msc`](crate::msc).
//!
//! Zusammen mit [`serial`](crate::serial) ergibt das dieselbe Kombination wie
//! im C-Projekt: Konsole über USB-CDC (`USE_USB`) und ein Laufwerk über MSC.
//!
//! ```ignore
//! let mut builder = Builder::new(driver, config, cfg_desc, bos_desc, msos_desc, ctrl_buf);
//! let cdc = CdcAcmClass::new(&mut builder, cdc_state, 64);   // Konsole
//! let mut msc = MscClass::new(&mut builder, msc_state, 64);  // Laufwerk
//! let mut usb = builder.build();
//! // Tasks: usb.run(), CDC <-> serial::usb_take/rx_event, msc.run(&mut scsi)
//! ```

use embassy_usb::Builder;
use embassy_usb::control::{InResponse, OutResponse, Recipient, Request, RequestType};
use embassy_usb::driver::{Driver, Endpoint, EndpointError, EndpointIn, EndpointOut};
use embassy_usb::types::InterfaceNumber;

use crate::msc::{AsyncBlockDevice, BLOCK_SIZE, Block, Cbw, CswStatus, DataPhase, Scsi, csw};

/// Interface-Klasse Mass Storage.
pub const USB_CLASS_MSC: u8 = 0x08;
/// Unterklasse SCSI transparent command set.
pub const MSC_SUBCLASS_SCSI: u8 = 0x06;
/// Protokoll Bulk-Only Transport.
pub const MSC_PROTOCOL_BOT: u8 = 0x50;
const REQ_GET_MAX_LUN: u8 = 0xFE;
const REQ_BOT_RESET: u8 = 0xFF;

/// Control-Requests der MSC-Klasse (Get Max LUN, Bulk-Only Reset).
struct Control {
    iface: InterfaceNumber,
}

impl embassy_usb::Handler for Control {
    fn control_out(&mut self, req: Request, _data: &[u8]) -> Option<OutResponse> {
        if req.request_type != RequestType::Class
            || req.recipient != Recipient::Interface
            || req.index != u8::from(self.iface) as u16
        {
            return None;
        }
        match req.request {
            REQ_BOT_RESET => Some(OutResponse::Accepted),
            _ => Some(OutResponse::Rejected),
        }
    }

    fn control_in<'a>(&'a mut self, req: Request, buf: &'a mut [u8]) -> Option<InResponse<'a>> {
        if req.request_type != RequestType::Class
            || req.recipient != Recipient::Interface
            || req.index != u8::from(self.iface) as u16
        {
            return None;
        }
        match req.request {
            REQ_GET_MAX_LUN if !buf.is_empty() => {
                buf[0] = 0; // eine LUN
                Some(InResponse::Accepted(&buf[..1]))
            }
            _ => Some(InResponse::Rejected),
        }
    }
}

/// Speicher für den Control-Handler einer [`MscClass`]; muss so lange leben
/// wie das USB-Gerät (z.B. in einer `StaticCell`).
pub struct MscState {
    control: Control,
}

impl Default for MscState {
    fn default() -> Self {
        Self::new()
    }
}

impl MscState {
    /// Neuer Zustand.
    pub const fn new() -> Self {
        Self {
            control: Control {
                iface: InterfaceNumber(0),
            },
        }
    }
}

/// USB Mass Storage, Bulk-Only Transport (`CFG_TUD_MSC`).
pub struct MscClass<'d, D: Driver<'d>> {
    ep_in: D::EndpointIn,
    ep_out: D::EndpointOut,
    packet: usize,
}

impl<'d, D: Driver<'d>> MscClass<'d, D> {
    /// Fügt dem Gerät eine MSC-Funktion mit zwei Bulk-Endpoints hinzu
    /// (`max_packet_size` 64 bei Full Speed).
    pub fn new(
        builder: &mut Builder<'d, D>,
        state: &'d mut MscState,
        max_packet_size: u16,
    ) -> Self {
        let mut func = builder.function(USB_CLASS_MSC, MSC_SUBCLASS_SCSI, MSC_PROTOCOL_BOT);
        let mut iface = func.interface();
        let num = iface.interface_number();
        let mut alt = iface.alt_setting(USB_CLASS_MSC, MSC_SUBCLASS_SCSI, MSC_PROTOCOL_BOT, None);
        let ep_out = alt.endpoint_bulk_out(None, max_packet_size);
        let ep_in = alt.endpoint_bulk_in(None, max_packet_size);
        drop(func);
        state.control.iface = num;
        builder.handler(&mut state.control);
        Self {
            ep_in,
            ep_out,
            packet: max_packet_size as usize,
        }
    }

    async fn write_all(&mut self, data: &[u8]) -> Result<(), EndpointError> {
        for chunk in data.chunks(self.packet) {
            self.ep_in.write(chunk).await?;
        }
        Ok(())
    }

    async fn read_block(&mut self, blk: &mut Block) -> Result<(), EndpointError> {
        let mut pos = 0;
        while pos < BLOCK_SIZE {
            let end = (pos + self.packet).min(BLOCK_SIZE);
            pos += self.ep_out.read(&mut blk[pos..end]).await?;
        }
        Ok(())
    }

    /// Bearbeitet ein Kommando: CBW → Datenphase → CSW.
    async fn transaction<B: AsyncBlockDevice>(
        &mut self,
        scsi: &mut Scsi<B>,
    ) -> Result<(), EndpointError> {
        let mut raw = [0u8; 64];
        let n = self.ep_out.read(&mut raw).await?;
        let Some(cbw) = Cbw::parse(&raw[..n]) else {
            return Ok(()); // ungültiger CBW: ignorieren, der Host setzt zurück
        };
        let expected = cbw.data_len as usize;
        let mut resp = [0u8; 64];
        let mut blk = [0u8; BLOCK_SIZE];
        let mut done = 0usize;
        let mut status = CswStatus::Passed;
        match scsi.command(cbw.command(), &mut resp) {
            Ok(DataPhase::None) => {}
            Ok(DataPhase::In(len)) => {
                let len = len.min(expected);
                self.write_all(&resp[..len]).await?;
                if len < expected && len % self.packet == 0 {
                    self.ep_in.write(&[]).await?; // kurzes Ende signalisieren
                }
                done = len;
            }
            Ok(DataPhase::Read { lba, blocks }) => {
                for i in 0..blocks {
                    if done + BLOCK_SIZE > expected {
                        status = CswStatus::PhaseError;
                        break;
                    }
                    if scsi.read(lba + i, &mut blk).await.is_err() {
                        blk.fill(0);
                        status = CswStatus::Failed;
                    }
                    self.write_all(&blk).await?;
                    done += BLOCK_SIZE;
                }
            }
            Ok(DataPhase::Write { lba, blocks }) => {
                for i in 0..blocks {
                    if done + BLOCK_SIZE > expected {
                        status = CswStatus::PhaseError;
                        break;
                    }
                    self.read_block(&mut blk).await?;
                    if scsi.write(lba + i, &blk).await.is_err() {
                        status = CswStatus::Failed;
                    }
                    done += BLOCK_SIZE;
                }
            }
            Err(_) => {
                status = CswStatus::Failed;
                if expected > 0 {
                    if cbw.dir_in {
                        self.ep_in.write(&[]).await?;
                    } else {
                        // erwartete Daten abnehmen und verwerfen
                        while done < expected {
                            let n = self.ep_out.read(&mut raw).await?;
                            if n == 0 {
                                break;
                            }
                            done += n;
                        }
                        done = 0;
                    }
                }
            }
        }
        let residue = expected.saturating_sub(done) as u32;
        self.ep_in.write(&csw(cbw.tag, residue, status)).await
    }

    /// Bedient das Laufwerk, solange das Gerät läuft (`tud_task` für MSC).
    pub async fn run<B: AsyncBlockDevice>(&mut self, scsi: &mut Scsi<B>) -> ! {
        loop {
            self.ep_out.wait_enabled().await;
            while self.transaction(scsi).await.is_ok() {}
        }
    }
}
