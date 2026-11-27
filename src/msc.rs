//! USB Mass Storage (MSC): Blockgerät, SCSI und Bulk-Only Transport,
//! Rust-Pendant zu `msc_disc.c` + MSC-Teil von tinyUSB.
//!
//! Dieses Modul ist HAL- und USB-Stack-unabhängig und auf dem Host testbar:
//!
//! * [`BlockDevice`]: Datenträger mit Blöcken zu [`BLOCK_SIZE`] Bytes
//!   (in C: M95P16-Flash über QSPI, `MSC_BLOCK_SIZE`).
//! * [`RamDisk`]: Blockgerät im RAM, mit [`format_fat12`](RamDisk::format_fat12)
//!   als FAT12-Laufwerk mit Dateien formatierbar (in C: `msc_disk_init` mit FatFs).
//! * [`Scsi`]: wertet SCSI-Kommandos aus (`tud_msc_*_cb`): INQUIRY,
//!   TEST UNIT READY, READ CAPACITY, READ(10), WRITE(10), MODE SENSE, …
//! * [`Cbw`] / [`csw`]: Command Block Wrapper und Command Status Wrapper des
//!   Bulk-Only Transports.
//!
//! Die USB-Klasse für embassy-usb liegt im Modul `usb` (Feature `usb`).
//!
//! ## Unterschiede zu emLibC
//!
//! * In C erledigt tinyUSB SCSI und BOT; hier sind beide Teil von emlibr.
//! * Der Datenträger ist ein Trait statt fest das M95P16-Flash; die Demo
//!   verwendet eine [`RamDisk`].
//! * Lese- und Schreibzugriffe sind synchron (C: asynchron über QSPI-DMA).

use crate::common::{EmError, EmResult};

/// Blockgrösse in Bytes (`MSC_BLOCK_SIZE`).
pub const BLOCK_SIZE: usize = 512;

/// Ein Block.
pub type Block = [u8; BLOCK_SIZE];

/// Datenträger mit Blöcken zu [`BLOCK_SIZE`] Bytes.
pub trait BlockDevice {
    /// Anzahl Blöcke (`tud_msc_capacity_cb`).
    fn block_count(&self) -> u32;
    /// Liest Block `lba` (`tud_msc_read10_cb`).
    fn read_block(&mut self, lba: u32, buf: &mut Block) -> EmResult;
    /// Schreibt Block `lba` (`tud_msc_write10_cb`).
    fn write_block(&mut self, lba: u32, buf: &Block) -> EmResult;
    /// `false` für schreibgeschützte Datenträger (`tud_msc_is_writable_cb`).
    fn is_writable(&self) -> bool {
        true
    }
    /// `false`, wenn kein Medium bereit ist (`tud_msc_test_unit_ready_cb`).
    fn is_ready(&self) -> bool {
        true
    }
}

impl<T: BlockDevice + ?Sized> BlockDevice for &mut T {
    fn block_count(&self) -> u32 {
        (**self).block_count()
    }
    fn read_block(&mut self, lba: u32, buf: &mut Block) -> EmResult {
        (**self).read_block(lba, buf)
    }
    fn write_block(&mut self, lba: u32, buf: &Block) -> EmResult {
        (**self).write_block(lba, buf)
    }
    fn is_writable(&self) -> bool {
        (**self).is_writable()
    }
    fn is_ready(&self) -> bool {
        (**self).is_ready()
    }
}

// ---------------------------------------------------------------------------
// RamDisk mit FAT12-Formatierung
// ---------------------------------------------------------------------------

/// Blockgerät mit `B` Blöcken im RAM.
pub struct RamDisk<const B: usize> {
    blocks: [Block; B],
}

impl<const B: usize> Default for RamDisk<B> {
    fn default() -> Self {
        Self::new()
    }
}

/// FAT-Datum 2026-01-01.
const FAT_DATE: u16 = ((2026 - 1980) << 9) | (1 << 5) | 1;
/// Einträge im Wurzelverzeichnis (ein Block).
const ROOT_ENTRIES: usize = BLOCK_SIZE / 32;

/// Name im 8.3-Format, gross geschrieben und mit Leerzeichen aufgefüllt.
fn name83(name: &str) -> EmResult<[u8; 11]> {
    let mut out = [b' '; 11];
    let (base, ext) = name.split_once('.').unwrap_or((name, ""));
    if base.is_empty() || base.len() > 8 || ext.len() > 3 {
        return Err(EmError::OutOfRange);
    }
    for (i, c) in base.bytes().enumerate() {
        out[i] = c.to_ascii_uppercase();
    }
    for (i, c) in ext.bytes().enumerate() {
        out[8 + i] = c.to_ascii_uppercase();
    }
    Ok(out)
}

impl<const B: usize> RamDisk<B> {
    /// Leerer (genullter) Datenträger.
    pub const fn new() -> Self {
        Self {
            blocks: [[0; BLOCK_SIZE]; B],
        }
    }

    /// Setzt FAT12-Eintrag `c` auf `v` in allen `fats` FATs (zwei Einträge
    /// teilen sich drei Bytes).
    fn set_fat12(&mut self, fat_sectors: usize, fats: usize, c: usize, v: u16) {
        let off = c * 3 / 2;
        for f in 0..fats {
            let base = 1 + f * fat_sectors;
            let (lba, i) = (base + off / BLOCK_SIZE, off % BLOCK_SIZE);
            let (lba2, i2) = (base + (off + 1) / BLOCK_SIZE, (off + 1) % BLOCK_SIZE);
            if c.is_multiple_of(2) {
                self.blocks[lba][i] = v as u8;
                self.blocks[lba2][i2] = (self.blocks[lba2][i2] & 0xF0) | ((v >> 8) as u8 & 0x0F);
            } else {
                self.blocks[lba][i] = (self.blocks[lba][i] & 0x0F) | ((v << 4) as u8);
                self.blocks[lba2][i2] = (v >> 4) as u8;
            }
        }
    }

    /// Zugriff auf Block `lba`.
    pub fn block(&self, lba: usize) -> Option<&Block> {
        self.blocks.get(lba)
    }

    /// Formatiert den Datenträger als FAT12 (ein Sektor pro Cluster, zwei
    /// FATs, 16 Einträge im Wurzelverzeichnis) mit Volume-Label `label` und
    /// legt `files` (Name im 8.3-Format, Inhalt) im Wurzelverzeichnis an
    /// (`msc_disk_init` → `f_mkfs`).
    pub fn format_fat12(&mut self, label: &str, files: &[(&str, &[u8])]) -> EmResult {
        const FATS: usize = 2;
        if !(16..=4000).contains(&B) || files.len() + 1 > ROOT_ENTRIES || label.len() > 11 {
            return Err(EmError::OutOfRange);
        }
        // Grösse einer FAT so wählen, dass sie alle Cluster abdeckt.
        let mut fat_sectors = 1;
        let clusters = loop {
            let clusters = B - 1 - FATS * fat_sectors - 1;
            let need = ((clusters + 2) * 3).div_ceil(2).div_ceil(BLOCK_SIZE);
            if need <= fat_sectors {
                break clusters;
            }
            fat_sectors = need;
        };
        let root_start = 1 + FATS * fat_sectors;
        let data_start = root_start + 1;
        let needed: usize = files
            .iter()
            .map(|(_, d)| d.len().div_ceil(BLOCK_SIZE).max(1))
            .sum();
        if needed > clusters {
            return Err(EmError::OutOfRange);
        }

        for b in self.blocks.iter_mut() {
            b.fill(0);
        }
        let mut lbl = [b' '; 11];
        for (i, c) in label.bytes().enumerate() {
            lbl[i] = c.to_ascii_uppercase();
        }

        // Bootsektor
        let bs = &mut self.blocks[0];
        bs[..3].copy_from_slice(&[0xEB, 0x3C, 0x90]);
        bs[3..11].copy_from_slice(b"EMLIBR  ");
        bs[11..13].copy_from_slice(&(BLOCK_SIZE as u16).to_le_bytes());
        bs[13] = 1; // Sektoren pro Cluster
        bs[14..16].copy_from_slice(&1u16.to_le_bytes()); // reservierte Sektoren
        bs[16] = FATS as u8;
        bs[17..19].copy_from_slice(&(ROOT_ENTRIES as u16).to_le_bytes());
        bs[19..21].copy_from_slice(&(B as u16).to_le_bytes());
        bs[21] = 0xF8; // Festplatte
        bs[22..24].copy_from_slice(&(fat_sectors as u16).to_le_bytes());
        bs[24..26].copy_from_slice(&32u16.to_le_bytes()); // Sektoren pro Spur
        bs[26..28].copy_from_slice(&1u16.to_le_bytes()); // Köpfe
        bs[36] = 0x80; // Laufwerksnummer
        bs[38] = 0x29; // erweiterte Bootsignatur
        bs[39..43].copy_from_slice(&0x454D_4C42u32.to_le_bytes()); // Seriennummer
        bs[43..54].copy_from_slice(&lbl);
        bs[54..62].copy_from_slice(b"FAT12   ");
        bs[510] = 0x55;
        bs[511] = 0xAA;

        // FAT-Einträge und Dateien
        self.set_fat12(fat_sectors, FATS, 0, 0xFF8);
        self.set_fat12(fat_sectors, FATS, 1, 0xFFF);
        let mut root = [0u8; BLOCK_SIZE];
        root[..11].copy_from_slice(&lbl);
        root[11] = 0x08; // Volume-Label
        let mut cluster = 2usize;
        for (i, (name, data)) in files.iter().enumerate() {
            let n = data.len().div_ceil(BLOCK_SIZE).max(1);
            let e = &mut root[32 * (i + 1)..32 * (i + 2)];
            e[..11].copy_from_slice(&name83(name)?);
            e[11] = 0x20; // Archiv
            e[24..26].copy_from_slice(&FAT_DATE.to_le_bytes()); // Änderungsdatum
            e[16..18].copy_from_slice(&FAT_DATE.to_le_bytes()); // Erstelldatum
            e[18..20].copy_from_slice(&FAT_DATE.to_le_bytes()); // Zugriffsdatum
            e[26..28].copy_from_slice(&(cluster as u16).to_le_bytes());
            e[28..32].copy_from_slice(&(data.len() as u32).to_le_bytes());
            for k in 0..n {
                let c = cluster + k;
                self.set_fat12(
                    fat_sectors,
                    FATS,
                    c,
                    if k + 1 == n { 0xFFF } else { (c + 1) as u16 },
                );
                let chunk =
                    &data[(k * BLOCK_SIZE).min(data.len())..((k + 1) * BLOCK_SIZE).min(data.len())];
                self.blocks[data_start + c - 2][..chunk.len()].copy_from_slice(chunk);
            }
            cluster += n;
        }
        self.blocks[root_start] = root;

        Ok(())
    }
}

impl<const B: usize> BlockDevice for RamDisk<B> {
    fn block_count(&self) -> u32 {
        B as u32
    }

    fn read_block(&mut self, lba: u32, buf: &mut Block) -> EmResult {
        *buf = *self.blocks.get(lba as usize).ok_or(EmError::OutOfRange)?;
        Ok(())
    }

    fn write_block(&mut self, lba: u32, buf: &Block) -> EmResult {
        *self
            .blocks
            .get_mut(lba as usize)
            .ok_or(EmError::OutOfRange)? = *buf;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// SCSI
// ---------------------------------------------------------------------------

/// Sense-Daten des letzten fehlgeschlagenen Kommandos (`tud_msc_set_sense`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Sense {
    /// Sense Key.
    pub key: u8,
    /// Additional Sense Code.
    pub asc: u8,
    /// Additional Sense Code Qualifier.
    pub ascq: u8,
}

/// Sense Key NOT READY (`SCSI_SENSE_NOT_READY`).
pub const SENSE_NOT_READY: u8 = 0x02;
/// Sense Key MEDIUM ERROR.
pub const SENSE_MEDIUM_ERROR: u8 = 0x03;
/// Sense Key ILLEGAL REQUEST (`SCSI_SENSE_ILLEGAL_REQUEST`).
pub const SENSE_ILLEGAL_REQUEST: u8 = 0x05;
/// Sense Key DATA PROTECT.
pub const SENSE_DATA_PROTECT: u8 = 0x07;

/// Datenphase eines SCSI-Kommandos.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataPhase {
    /// Keine Daten.
    None,
    /// Die ersten `n` Bytes des Antwortpuffers zum Host senden.
    In(usize),
    /// `blocks` Blöcke ab `lba` lesen und zum Host senden.
    Read {
        /// Erster Block.
        lba: u32,
        /// Anzahl Blöcke.
        blocks: u32,
    },
    /// `blocks` Blöcke vom Host empfangen und ab `lba` schreiben.
    Write {
        /// Erster Block.
        lba: u32,
        /// Anzahl Blöcke.
        blocks: u32,
    },
}

/// SCSI-Ziel (eine LUN) auf einem [`BlockDevice`].
pub struct Scsi<D> {
    dev: D,
    sense: Sense,
    vendor: [u8; 8],
    product: [u8; 16],
    ejected: bool,
}

fn padded<const N: usize>(s: &str) -> [u8; N] {
    let mut out = [b' '; N];
    for (o, c) in out.iter_mut().zip(s.bytes()) {
        *o = c;
    }
    out
}

impl<D: BlockDevice> Scsi<D> {
    /// SCSI-Ziel mit Hersteller (max. 8 Zeichen) und Produkt (max. 16
    /// Zeichen) für INQUIRY (`tud_msc_inquiry2_cb`).
    pub fn new(dev: D, vendor: &str, product: &str) -> Self {
        Self {
            dev,
            sense: Sense::default(),
            vendor: padded(vendor),
            product: padded(product),
            ejected: false,
        }
    }

    /// Der Datenträger.
    pub fn device(&mut self) -> &mut D {
        &mut self.dev
    }

    /// Sense-Daten des letzten Fehlers.
    pub const fn sense(&self) -> Sense {
        self.sense
    }

    /// `true`, nachdem der Host das Medium ausgeworfen hat (START STOP UNIT).
    pub const fn ejected(&self) -> bool {
        self.ejected
    }

    fn fail(&mut self, key: u8, asc: u8, ascq: u8) -> Result<DataPhase, Sense> {
        self.sense = Sense { key, asc, ascq };
        Err(self.sense)
    }

    fn range(&mut self, cb: &[u8]) -> Result<(u32, u32), Sense> {
        let lba = u32::from_be_bytes([cb[2], cb[3], cb[4], cb[5]]);
        let blocks = u16::from_be_bytes([cb[7], cb[8]]) as u32;
        if lba as u64 + blocks as u64 > self.dev.block_count() as u64 {
            self.sense = Sense {
                key: SENSE_ILLEGAL_REQUEST,
                asc: 0x21,
                ascq: 0,
            };
            return Err(self.sense);
        }
        Ok((lba, blocks))
    }

    /// Wertet einen Command Block aus. Kurze Antworten werden in `resp`
    /// geschrieben ([`DataPhase::In`]); Lesen/Schreiben von Blöcken erledigt
    /// der Transport mit [`read`](Self::read)/[`write`](Self::write).
    /// Bei `Err` sind die Sense-Daten gesetzt (`tud_msc_scsi_cb`).
    pub fn command(&mut self, cb: &[u8], resp: &mut [u8; 64]) -> Result<DataPhase, Sense> {
        let Some(&op) = cb.first() else {
            return self.fail(SENSE_ILLEGAL_REQUEST, 0x20, 0);
        };
        let ready = self.dev.is_ready() && !self.ejected;
        let needs_medium = matches!(op, 0x25 | 0x28 | 0x2A | 0x2F | 0x23);
        if needs_medium && !ready {
            return self.fail(SENSE_NOT_READY, 0x3A, 0); // MEDIUM NOT PRESENT
        }
        resp.fill(0);
        match op {
            0x00 => {
                // TEST UNIT READY
                if ready {
                    Ok(DataPhase::None)
                } else {
                    self.fail(SENSE_NOT_READY, 0x3A, 0)
                }
            }
            0x03 => {
                // REQUEST SENSE
                resp[0] = 0x70;
                resp[2] = self.sense.key;
                resp[7] = 10;
                resp[12] = self.sense.asc;
                resp[13] = self.sense.ascq;
                self.sense = Sense::default();
                let n = cb.get(4).map_or(18, |&l| (l as usize).min(18));
                Ok(DataPhase::In(n))
            }
            0x12 => {
                // INQUIRY
                resp[0] = 0x00; // Direct access block device
                resp[1] = 0x80; // wechselbar
                resp[2] = 0x04; // SPC-2
                resp[3] = 0x02;
                resp[4] = 31;
                resp[8..16].copy_from_slice(&self.vendor);
                resp[16..32].copy_from_slice(&self.product);
                resp[32..36].copy_from_slice(b"1.0 ");
                let n = cb.get(4).map_or(36, |&l| (l as usize).min(36));
                Ok(DataPhase::In(n))
            }
            0x1A => {
                // MODE SENSE(6)
                resp[0] = 3;
                resp[2] = if self.dev.is_writable() { 0 } else { 0x80 };
                Ok(DataPhase::In(4))
            }
            0x5A => {
                // MODE SENSE(10)
                resp[1] = 6;
                resp[3] = if self.dev.is_writable() { 0 } else { 0x80 };
                Ok(DataPhase::In(8))
            }
            0x1E | 0x2F | 0x35 => Ok(DataPhase::None), // PREVENT ALLOW, VERIFY, SYNC CACHE
            0x1B => {
                // START STOP UNIT (`tud_msc_start_stop_cb`)
                let (start, loej) = cb
                    .get(4)
                    .map_or((true, false), |&b| (b & 1 != 0, b & 2 != 0));
                if loej {
                    self.ejected = !start;
                }
                Ok(DataPhase::None)
            }
            0x23 => {
                // READ FORMAT CAPACITIES
                resp[3] = 8;
                resp[4..8].copy_from_slice(&self.dev.block_count().to_be_bytes());
                resp[8] = 0x02; // formatiert
                resp[9..12].copy_from_slice(&(BLOCK_SIZE as u32).to_be_bytes()[1..]);
                Ok(DataPhase::In(12))
            }
            0x25 => {
                // READ CAPACITY(10)
                resp[..4].copy_from_slice(&self.dev.block_count().saturating_sub(1).to_be_bytes());
                resp[4..8].copy_from_slice(&(BLOCK_SIZE as u32).to_be_bytes());
                Ok(DataPhase::In(8))
            }
            0x28 if cb.len() >= 10 => {
                let (lba, blocks) = self.range(cb)?;
                Ok(DataPhase::Read { lba, blocks })
            }
            0x2A if cb.len() >= 10 => {
                if !self.dev.is_writable() {
                    return self.fail(SENSE_DATA_PROTECT, 0x27, 0);
                }
                let (lba, blocks) = self.range(cb)?;
                Ok(DataPhase::Write { lba, blocks })
            }
            _ => self.fail(SENSE_ILLEGAL_REQUEST, 0x20, 0), // INVALID COMMAND
        }
    }

    /// Liest Block `lba` für [`DataPhase::Read`].
    pub fn read(&mut self, lba: u32, buf: &mut Block) -> Result<(), Sense> {
        self.dev.read_block(lba, buf).map_err(|_| {
            self.sense = Sense {
                key: SENSE_MEDIUM_ERROR,
                asc: 0x11,
                ascq: 0,
            };
            self.sense
        })
    }

    /// Schreibt Block `lba` für [`DataPhase::Write`].
    pub fn write(&mut self, lba: u32, buf: &Block) -> Result<(), Sense> {
        self.dev.write_block(lba, buf).map_err(|_| {
            self.sense = Sense {
                key: SENSE_MEDIUM_ERROR,
                asc: 0x0C,
                ascq: 0,
            };
            self.sense
        })
    }
}

// ---------------------------------------------------------------------------
// Bulk-Only Transport
// ---------------------------------------------------------------------------

/// Länge eines Command Block Wrappers.
pub const CBW_LEN: usize = 31;
/// Länge eines Command Status Wrappers.
pub const CSW_LEN: usize = 13;
const CBW_SIGNATURE: u32 = 0x4342_5355; // "USBC"
const CSW_SIGNATURE: u32 = 0x5342_5355; // "USBS"

/// Command Block Wrapper.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cbw {
    /// Tag, wird im CSW zurückgegeben.
    pub tag: u32,
    /// Erwartete Datenlänge.
    pub data_len: u32,
    /// `true`: Daten zum Host.
    pub dir_in: bool,
    /// Logical Unit.
    pub lun: u8,
    /// Command Block.
    pub cb: [u8; 16],
    /// Gültige Länge von `cb`.
    pub cb_len: u8,
}

impl Cbw {
    /// Prüft und zerlegt einen CBW; `None` bei falscher Länge oder Signatur.
    pub fn parse(b: &[u8]) -> Option<Self> {
        if b.len() != CBW_LEN || u32::from_le_bytes([b[0], b[1], b[2], b[3]]) != CBW_SIGNATURE {
            return None;
        }
        let cb_len = b[14] & 0x1F;
        if cb_len == 0 || cb_len > 16 {
            return None;
        }
        let mut cb = [0u8; 16];
        cb.copy_from_slice(&b[15..31]);
        Some(Self {
            tag: u32::from_le_bytes([b[4], b[5], b[6], b[7]]),
            data_len: u32::from_le_bytes([b[8], b[9], b[10], b[11]]),
            dir_in: b[12] & 0x80 != 0,
            lun: b[13] & 0x0F,
            cb,
            cb_len,
        })
    }

    /// Gültiger Teil des Command Blocks.
    pub fn command(&self) -> &[u8] {
        &self.cb[..self.cb_len as usize]
    }
}

/// Status im Command Status Wrapper.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum CswStatus {
    /// Kommando erfolgreich.
    Passed = 0,
    /// Kommando fehlgeschlagen, Details per REQUEST SENSE.
    Failed = 1,
    /// Phasenfehler, der Host setzt das Gerät zurück.
    PhaseError = 2,
}

/// Baut einen Command Status Wrapper.
pub fn csw(tag: u32, residue: u32, status: CswStatus) -> [u8; CSW_LEN] {
    let mut b = [0u8; CSW_LEN];
    b[..4].copy_from_slice(&CSW_SIGNATURE.to_le_bytes());
    b[4..8].copy_from_slice(&tag.to_le_bytes());
    b[8..12].copy_from_slice(&residue.to_le_bytes());
    b[12] = status as u8;
    b
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    const README: &[u8] = b"Hallo von emlibr!\r\n";

    fn disk() -> RamDisk<64> {
        let mut d = RamDisk::<64>::new();
        let big = [b'x'; 700];
        d.format_fat12("EMLIBR", &[("README.TXT", README), ("big.bin", &big)])
            .unwrap();
        d
    }

    fn fat12(d: &RamDisk<64>, c: usize) -> u16 {
        let fat = d.block(1).unwrap();
        let off = c * 3 / 2;
        let v = u16::from_le_bytes([fat[off], fat[off + 1]]);
        if c.is_multiple_of(2) {
            v & 0xFFF
        } else {
            v >> 4
        }
    }

    #[test]
    fn fat12_layout() {
        let d = disk();
        let bs = d.block(0).unwrap();
        assert_eq!(&bs[510..], &[0x55, 0xAA]);
        assert_eq!(u16::from_le_bytes([bs[11], bs[12]]), 512);
        assert_eq!(u16::from_le_bytes([bs[19], bs[20]]), 64);
        assert_eq!(&bs[54..62], b"FAT12   ");
        assert_eq!(&bs[43..54], b"EMLIBR     ");
        // FAT: Media, Ende, README (Cluster 2), big.bin (3 -> 4)
        assert_eq!((fat12(&d, 0), fat12(&d, 1)), (0xFF8, 0xFFF));
        assert_eq!(
            (fat12(&d, 2), fat12(&d, 3), fat12(&d, 4), fat12(&d, 5)),
            (0xFFF, 4, 0xFFF, 0)
        );
        assert_eq!(d.block(1), d.block(2)); // zweite FAT gleich
        // Wurzelverzeichnis in Block 3, Daten ab Block 4
        let root = d.block(3).unwrap();
        assert_eq!(&root[..11], b"EMLIBR     ");
        assert_eq!(root[11], 0x08);
        assert_eq!(&root[32..43], b"README  TXT");
        assert_eq!(u16::from_le_bytes([root[58], root[59]]), 2);
        assert_eq!(
            u32::from_le_bytes([root[60], root[61], root[62], root[63]]),
            README.len() as u32
        );
        assert_eq!(&root[64..75], b"BIG     BIN");
        assert_eq!(&d.block(4).unwrap()[..README.len()], README);
        assert_eq!(d.block(6).unwrap()[187], b'x');
        assert_eq!(d.block(6).unwrap()[188], 0);
    }

    #[test]
    fn format_rejects_bad_input() {
        let mut d = RamDisk::<64>::new();
        assert!(
            d.format_fat12("EMLIBR", &[("ZULANGERNAME.TXT", b"")])
                .is_err()
        );
        assert!(
            d.format_fat12("EMLIBR", &[("A.TXT", &[0u8; 61 * 512])])
                .is_err()
        );
        assert!(RamDisk::<8>::new().format_fat12("X", &[]).is_err());
    }

    #[test]
    fn scsi_inquiry_capacity_sense() {
        let mut s = Scsi::new(disk(), "emlibr", "RAM Disk");
        let mut r = [0u8; 64];
        assert_eq!(
            s.command(&[0x12, 0, 0, 0, 36, 0], &mut r),
            Ok(DataPhase::In(36))
        );
        assert_eq!(&r[8..16], b"emlibr  ");
        assert_eq!(&r[16..32], b"RAM Disk        ");
        assert_eq!(
            s.command(&[0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0], &mut r),
            Ok(DataPhase::In(8))
        );
        assert_eq!(&r[..8], &[0, 0, 0, 63, 0, 0, 2, 0]);
        assert_eq!(
            s.command(&[0x00, 0, 0, 0, 0, 0], &mut r),
            Ok(DataPhase::None)
        );
        // unbekanntes Kommando -> ILLEGAL REQUEST, per REQUEST SENSE abholbar
        assert!(s.command(&[0xEE], &mut r).is_err());
        assert_eq!(
            s.command(&[0x03, 0, 0, 0, 18, 0], &mut r),
            Ok(DataPhase::In(18))
        );
        assert_eq!((r[0], r[2], r[12]), (0x70, SENSE_ILLEGAL_REQUEST, 0x20));
        assert_eq!(s.sense(), Sense::default());
    }

    #[test]
    fn scsi_read_write_range_and_eject() {
        let mut s = Scsi::new(disk(), "emlibr", "RAM Disk");
        let mut r = [0u8; 64];
        let read10 = |lba: u32, n: u16| {
            let l = lba.to_be_bytes();
            let c = n.to_be_bytes();
            [0x28, 0, l[0], l[1], l[2], l[3], 0, c[0], c[1], 0]
        };
        assert_eq!(
            s.command(&read10(4, 2), &mut r),
            Ok(DataPhase::Read { lba: 4, blocks: 2 })
        );
        let mut blk = [0u8; BLOCK_SIZE];
        s.read(4, &mut blk).unwrap();
        assert_eq!(&blk[..README.len()], README);
        assert!(s.command(&read10(63, 2), &mut r).is_err()); // ausserhalb
        assert_eq!(s.sense().asc, 0x21);
        let mut w = read10(10, 1);
        w[0] = 0x2A;
        assert_eq!(
            s.command(&w, &mut r),
            Ok(DataPhase::Write { lba: 10, blocks: 1 })
        );
        s.write(10, &[7; BLOCK_SIZE]).unwrap();
        s.read(10, &mut blk).unwrap();
        assert_eq!(blk[0], 7);
        // Auswerfen -> Medium nicht mehr bereit
        assert_eq!(
            s.command(&[0x1B, 0, 0, 0, 0x02, 0], &mut r),
            Ok(DataPhase::None)
        );
        assert!(s.ejected());
        assert!(s.command(&[0x00, 0, 0, 0, 0, 0], &mut r).is_err());
        assert_eq!(s.sense().key, SENSE_NOT_READY);
    }

    #[test]
    fn cbw_and_csw() {
        let mut b = [0u8; CBW_LEN];
        b[..4].copy_from_slice(b"USBC");
        b[4..8].copy_from_slice(&0x1234_5678u32.to_le_bytes());
        b[8..12].copy_from_slice(&512u32.to_le_bytes());
        b[12] = 0x80;
        b[14] = 10;
        b[15] = 0x28;
        let c = Cbw::parse(&b).unwrap();
        assert_eq!(
            (c.tag, c.data_len, c.dir_in, c.lun),
            (0x1234_5678, 512, true, 0)
        );
        assert_eq!(c.command().len(), 10);
        assert_eq!(c.command()[0], 0x28);
        assert!(Cbw::parse(&b[..30]).is_none());
        b[0] = b'X';
        assert!(Cbw::parse(&b).is_none());
        let s = csw(0x1234_5678, 12, CswStatus::Failed);
        assert_eq!(&s[..4], b"USBS");
        assert_eq!(&s[4..8], &0x1234_5678u32.to_le_bytes());
        assert_eq!(&s[8..12], &12u32.to_le_bytes());
        assert_eq!(s[12], 1);
    }
}

#[cfg(test)]
mod image_dump {
    /// Schreibt ein Image nach `$EMLIBR_FAT_IMAGE` (nur manuell, zur Prüfung mit fsck.fat).
    #[test]
    #[ignore]
    fn dump_fat12_image() {
        let path = std::env::var("EMLIBR_FAT_IMAGE").unwrap();
        let mut d = super::RamDisk::<64>::new();
        d.format_fat12(
            "EMLIBR",
            &[
                ("README.TXT", b"Hallo von emlibr!\r\n"),
                ("BIG.BIN", &[b'x'; 700]),
            ],
        )
        .unwrap();
        let img: std::vec::Vec<u8> = (0..64).flat_map(|i| *d.block(i).unwrap()).collect();
        std::fs::write(path, img).unwrap();
    }
}
