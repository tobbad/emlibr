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

/// Datenträger mit Blöcken zu [`BLOCK_SIZE`] Bytes und asynchronem Zugriff,
/// z.B. ein Flash über QSPI mit DMA (`tud_msc_read10_cb` mit
/// `TUD_MSC_RET_ASYNC`). Jedes [`BlockDevice`] ist automatisch auch ein
/// `AsyncBlockDevice`.
#[allow(async_fn_in_trait)] // nur für Single-Thread-Executor gedacht
pub trait AsyncBlockDevice {
    /// Anzahl Blöcke.
    fn block_count(&self) -> u32;
    /// Liest Block `lba`.
    async fn read_block(&mut self, lba: u32, buf: &mut Block) -> EmResult;
    /// Schreibt Block `lba`.
    async fn write_block(&mut self, lba: u32, buf: &Block) -> EmResult;
    /// `false` für schreibgeschützte Datenträger.
    fn is_writable(&self) -> bool {
        true
    }
    /// `false`, wenn kein Medium bereit ist.
    fn is_ready(&self) -> bool {
        true
    }
}

impl<T: BlockDevice> AsyncBlockDevice for T {
    fn block_count(&self) -> u32 {
        BlockDevice::block_count(self)
    }
    async fn read_block(&mut self, lba: u32, buf: &mut Block) -> EmResult {
        BlockDevice::read_block(self, lba, buf)
    }
    async fn write_block(&mut self, lba: u32, buf: &Block) -> EmResult {
        BlockDevice::write_block(self, lba, buf)
    }
    fn is_writable(&self) -> bool {
        BlockDevice::is_writable(self)
    }
    fn is_ready(&self) -> bool {
        BlockDevice::is_ready(self)
    }
}

// ---------------------------------------------------------------------------
// FAT12
// ---------------------------------------------------------------------------

/// FAT-Datum 2026-01-01.
const FAT_DATE: u16 = ((2026 - 1980) << 9) | (1 << 5) | 1;
/// Einträge im Wurzelverzeichnis (ein Block, wie `n_root = 16` in C).
const ROOT_ENTRIES: usize = BLOCK_SIZE / 32;
/// Höchste Clusterzahl von FAT12.
const FAT12_MAX_CLUSTERS: usize = 4084;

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

/// `true`, wenn `block0` ein gültiger FAT-Bootsektor mit 512-Byte-Sektoren
/// ist (`f_mount` liefert `FR_OK` statt `FR_NO_FILESYSTEM`).
pub fn is_formatted(block0: &Block) -> bool {
    block0[510] == 0x55
        && block0[511] == 0xAA
        && u16::from_le_bytes([block0[11], block0[12]]) as usize == BLOCK_SIZE
        && block0[13] != 0
        && block0[16] != 0
        && &block0[54..57] == b"FAT"
}

/// Beschreibung eines FAT12-Dateisystems ohne Partitionstabelle (wie
/// `f_mkfs` mit `FM_FAT | FM_SFD`), das Block für Block erzeugt wird. So
/// lässt sich auch ein grosser Datenträger (z.B. 2 MB Flash) ohne Abbild im
/// RAM formatieren: Nur die Blöcke aus [`blocks`](Self::blocks) müssen
/// geschrieben werden, der freie Datenbereich bleibt unberührt.
pub struct Fat12<'a> {
    total: usize,
    spc: usize,
    fats: usize,
    fat_sectors: usize,
    clusters: usize,
    label: [u8; 11],
    files: &'a [(&'a str, &'a [u8])],
}

impl<'a> Fat12<'a> {
    /// Layout für `total` Blöcke mit `sectors_per_cluster` (1, 2, 4, …, 128)
    /// und `fats` FATs (1 oder 2), Volume-Label `label` und `files`
    /// (Name im 8.3-Format, Inhalt) im Wurzelverzeichnis.
    pub fn new(
        total: u32,
        sectors_per_cluster: u8,
        fats: u8,
        label: &str,
        files: &'a [(&'a str, &'a [u8])],
    ) -> EmResult<Self> {
        let (total, spc, nfats) = (total as usize, sectors_per_cluster as usize, fats as usize);
        if total < 16
            || total > u16::MAX as usize
            || !spc.is_power_of_two()
            || spc > 128
            || !(1..=2).contains(&nfats)
            || label.len() > 11
            || files.len() + 1 > ROOT_ENTRIES
        {
            return Err(EmError::OutOfRange);
        }
        // Grösse einer FAT so wählen, dass sie alle Cluster abdeckt.
        let mut fat_sectors = 1;
        let clusters = loop {
            let clusters = (total - 1 - nfats * fat_sectors - 1) / spc;
            let need = ((clusters + 2) * 3).div_ceil(2).div_ceil(BLOCK_SIZE);
            if need <= fat_sectors {
                break clusters;
            }
            fat_sectors = need;
        };
        if clusters > FAT12_MAX_CLUSTERS {
            return Err(EmError::OutOfRange);
        }
        let mut lbl = [b' '; 11];
        for (i, c) in label.bytes().enumerate() {
            lbl[i] = c.to_ascii_uppercase();
        }
        let fs = Self {
            total,
            spc,
            fats: nfats,
            fat_sectors,
            clusters,
            label: lbl,
            files,
        };
        let needed: usize = files.iter().map(|(_, d)| fs.clusters_of(d.len())).sum();
        for (name, _) in files {
            name83(name)?;
        }
        if needed > clusters {
            return Err(EmError::OutOfRange);
        }
        Ok(fs)
    }

    fn clusters_of(&self, len: usize) -> usize {
        len.div_ceil(BLOCK_SIZE * self.spc)
    }

    /// Anzahl Datencluster.
    pub const fn clusters(&self) -> usize {
        self.clusters
    }

    /// Erster Block des Wurzelverzeichnisses.
    pub const fn root_start(&self) -> usize {
        1 + self.fats * self.fat_sectors
    }

    /// Erster Block des Datenbereichs (Cluster 2).
    pub const fn data_start(&self) -> usize {
        self.root_start() + 1
    }

    /// Erster Cluster von Datei `i` (0 bei leeren Dateien).
    fn first_cluster(&self, i: usize) -> usize {
        if self.files[i].1.is_empty() {
            return 0;
        }
        2 + self.files[..i]
            .iter()
            .map(|(_, d)| self.clusters_of(d.len()))
            .sum::<usize>()
    }

    /// Wert von FAT-Eintrag `c`.
    fn entry(&self, c: usize) -> u16 {
        match c {
            0 => 0xFF8, // Media 0xF8
            1 => 0xFFF,
            _ => {
                for i in 0..self.files.len() {
                    let first = self.first_cluster(i);
                    let n = self.clusters_of(self.files[i].1.len());
                    if first != 0 && (first..first + n).contains(&c) {
                        return if c + 1 == first + n {
                            0xFFF
                        } else {
                            (c + 1) as u16
                        };
                    }
                }
                0
            }
        }
    }

    /// Blöcke, die geschrieben werden müssen: Bootsektor, FATs,
    /// Wurzelverzeichnis und die Daten der Dateien.
    pub fn blocks(&self) -> impl Iterator<Item = u32> + '_ {
        let meta = 0..self.data_start() as u32;
        let data = (0..self.files.len()).flat_map(move |i| {
            let first = self.first_cluster(i);
            let n = self.files[i].1.len().div_ceil(BLOCK_SIZE);
            let start = self.data_start() + first.saturating_sub(2) * self.spc;
            (start..start + n).map(|b| b as u32)
        });
        meta.chain(data)
    }

    /// Inhalt von Block `lba`.
    pub fn fill(&self, lba: u32, buf: &mut Block) {
        let lba = lba as usize;
        buf.fill(0);
        let root = self.root_start();
        if lba == 0 {
            self.boot_sector(buf);
        } else if lba < root {
            // FAT12: zwei Einträge in drei Bytes, alle FATs gleich
            let base = ((lba - 1) % self.fat_sectors) * BLOCK_SIZE;
            for (k, b) in buf.iter_mut().enumerate() {
                let o = base + k;
                let (e0, e1) = (self.entry(o / 3 * 2), self.entry(o / 3 * 2 + 1));
                *b = match o % 3 {
                    0 => e0 as u8,
                    1 => ((e0 >> 8) as u8 & 0x0F) | ((e1 as u8 & 0x0F) << 4),
                    _ => (e1 >> 4) as u8,
                };
            }
        } else if lba == root {
            buf[..11].copy_from_slice(&self.label);
            buf[11] = 0x08; // Volume-Label
            for (i, (name, data)) in self.files.iter().enumerate() {
                let e = &mut buf[32 * (i + 1)..32 * (i + 2)];
                e[..11].copy_from_slice(&name83(name).unwrap_or([b'_'; 11]));
                e[11] = 0x20; // Archiv
                e[16..18].copy_from_slice(&FAT_DATE.to_le_bytes()); // Erstelldatum
                e[18..20].copy_from_slice(&FAT_DATE.to_le_bytes()); // Zugriffsdatum
                e[24..26].copy_from_slice(&FAT_DATE.to_le_bytes()); // Änderungsdatum
                e[26..28].copy_from_slice(&(self.first_cluster(i) as u16).to_le_bytes());
                e[28..32].copy_from_slice(&(data.len() as u32).to_le_bytes());
            }
        } else {
            for (i, (_, data)) in self.files.iter().enumerate() {
                let first = self.first_cluster(i);
                if first == 0 {
                    continue;
                }
                let start = self.data_start() + (first - 2) * self.spc;
                if lba >= start && (lba - start) * BLOCK_SIZE < data.len() {
                    let off = (lba - start) * BLOCK_SIZE;
                    let chunk = &data[off..(off + BLOCK_SIZE).min(data.len())];
                    buf[..chunk.len()].copy_from_slice(chunk);
                }
            }
        }
    }

    fn boot_sector(&self, bs: &mut Block) {
        bs[..3].copy_from_slice(&[0xEB, 0x3C, 0x90]);
        bs[3..11].copy_from_slice(b"EMLIBR  ");
        bs[11..13].copy_from_slice(&(BLOCK_SIZE as u16).to_le_bytes());
        bs[13] = self.spc as u8;
        bs[14..16].copy_from_slice(&1u16.to_le_bytes()); // reservierte Sektoren
        bs[16] = self.fats as u8;
        bs[17..19].copy_from_slice(&(ROOT_ENTRIES as u16).to_le_bytes());
        bs[19..21].copy_from_slice(&(self.total as u16).to_le_bytes());
        bs[21] = 0xF8; // Festplatte
        bs[22..24].copy_from_slice(&(self.fat_sectors as u16).to_le_bytes());
        bs[24..26].copy_from_slice(&32u16.to_le_bytes()); // Sektoren pro Spur
        bs[26..28].copy_from_slice(&1u16.to_le_bytes()); // Köpfe
        bs[36] = 0x80; // Laufwerksnummer
        bs[38] = 0x29; // erweiterte Bootsignatur
        bs[39..43].copy_from_slice(&0x454D_4C42u32.to_le_bytes()); // Seriennummer
        bs[43..54].copy_from_slice(&self.label);
        bs[54..62].copy_from_slice(b"FAT12   ");
        bs[510] = 0x55;
        bs[511] = 0xAA;
    }

    /// Schreibt das Dateisystem auf `dev` (`f_mkfs` + Dateien anlegen).
    pub async fn write_to<D: AsyncBlockDevice>(&self, dev: &mut D) -> EmResult {
        if dev.block_count() as usize != self.total {
            return Err(EmError::OutOfRange);
        }
        let mut buf = [0u8; BLOCK_SIZE];
        for lba in self.blocks() {
            self.fill(lba, &mut buf);
            dev.write_block(lba, &buf).await?;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// RamDisk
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

impl<const B: usize> RamDisk<B> {
    /// Leerer (genullter) Datenträger.
    pub const fn new() -> Self {
        Self {
            blocks: [[0; BLOCK_SIZE]; B],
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
        let fs = Fat12::new(B as u32, 1, 2, label, files)?;
        for (lba, b) in self.blocks.iter_mut().enumerate() {
            fs.fill(lba as u32, b);
        }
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

impl<D: AsyncBlockDevice> Scsi<D> {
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
    pub async fn read(&mut self, lba: u32, buf: &mut Block) -> Result<(), Sense> {
        self.dev.read_block(lba, buf).await.map_err(|_| {
            self.sense = Sense {
                key: SENSE_MEDIUM_ERROR,
                asc: 0x11,
                ascq: 0,
            };
            self.sense
        })
    }

    /// Schreibt Block `lba` für [`DataPhase::Write`].
    pub async fn write(&mut self, lba: u32, buf: &Block) -> Result<(), Sense> {
        self.dev.write_block(lba, buf).await.map_err(|_| {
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

    /// Führt ein Future ohne Executor aus (alle Futures hier sind sofort fertig).
    fn block_on<F: core::future::Future>(f: F) -> F::Output {
        let mut f = core::pin::pin!(f);
        let mut cx = core::task::Context::from_waker(core::task::Waker::noop());
        loop {
            if let core::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) {
                return v;
            }
        }
    }

    /// Flash-Geometrie wie im C-Projekt: 2 MB − 4 KB, 4-KB-Cluster, eine FAT.
    #[test]
    fn fat12_flash_geometry() {
        let readme = [b'r'; 1000];
        let files: [(&str, &[u8]); 1] = [("README.TXT", &readme)];
        let fs = Fat12::new(4088, 8, 1, "RADIOBELL", &files).unwrap();
        assert_eq!(fs.clusters(), 510);
        assert_eq!((fs.root_start(), fs.data_start()), (3, 4));
        // Boot, 2 FAT-Sektoren, Wurzel, 2 Datenblöcke
        assert_eq!(
            fs.blocks().collect::<std::vec::Vec<_>>(),
            [0, 1, 2, 3, 4, 5]
        );
        let mut b = [0u8; BLOCK_SIZE];
        fs.fill(0, &mut b);
        assert!(is_formatted(&b));
        assert_eq!((b[13], b[16]), (8, 1));
        fs.fill(1, &mut b);
        assert_eq!(&b[..6], &[0xF8, 0xFF, 0xFF, 0xFF, 0x0F, 0x00]); // Cluster 2 = Ende
        fs.fill(5, &mut b);
        assert_eq!((b[487], b[488]), (b'r', 0));
        assert!(!is_formatted(&[0xFF; BLOCK_SIZE]));
        assert!(Fat12::new(40000, 1, 1, "X", &[]).is_err()); // zu viele Cluster
    }

    #[test]
    fn fat12_writes_only_needed_blocks() {
        let mut d = RamDisk::<64>::new();
        let files: [(&str, &[u8]); 1] = [("A.TXT", b"abc")];
        let fs = Fat12::new(64, 1, 2, "T", &files).unwrap();
        BlockDevice::write_block(&mut d, 30, &[9; BLOCK_SIZE]).unwrap();
        block_on(fs.write_to(&mut d)).unwrap();
        assert!(is_formatted(d.block(0).unwrap()));
        assert_eq!(d.block(30).unwrap()[0], 9); // freier Bereich unberührt
        assert_eq!(&d.block(fs.data_start()).unwrap()[..3], b"abc");
    }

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
        block_on(s.read(4, &mut blk)).unwrap();
        assert_eq!(&blk[..README.len()], README);
        assert!(s.command(&read10(63, 2), &mut r).is_err()); // ausserhalb
        assert_eq!(s.sense().asc, 0x21);
        let mut w = read10(10, 1);
        w[0] = 0x2A;
        assert_eq!(
            s.command(&w, &mut r),
            Ok(DataPhase::Write { lba: 10, blocks: 1 })
        );
        block_on(s.write(10, &[7; BLOCK_SIZE])).unwrap();
        block_on(s.read(10, &mut blk)).unwrap();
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
    use super::*;

    /// Schreibt Images nach `$EMLIBR_FAT_IMAGE` (RAM-Disk) und
    /// `$EMLIBR_FAT_IMAGE.flash` (Flash-Geometrie), nur manuell zur Prüfung
    /// mit fsck.fat.
    #[test]
    #[ignore]
    fn dump_fat12_image() {
        let path = std::env::var("EMLIBR_FAT_IMAGE").unwrap();
        let mut d = RamDisk::<64>::new();
        d.format_fat12(
            "EMLIBR",
            &[
                ("README.TXT", b"Hallo von emlibr!\r\n"),
                ("BIG.BIN", &[b'x'; 700]),
            ],
        )
        .unwrap();
        let img: std::vec::Vec<u8> = (0..64).flat_map(|i| *d.block(i).unwrap()).collect();
        std::fs::write(&path, img).unwrap();
        let big = [b'y'; 9000];
        let files: [(&str, &[u8]); 2] = [("README.TXT", b"RadioBell\r\n"), ("BIG.BIN", &big)];
        let fs = Fat12::new(4088, 8, 1, "RADIOBELL", &files).unwrap();
        let mut img = std::vec![0xFFu8; 4088 * BLOCK_SIZE]; // gelöschtes Flash
        let mut b = [0u8; BLOCK_SIZE];
        for lba in fs.blocks() {
            fs.fill(lba, &mut b);
            img[lba as usize * BLOCK_SIZE..][..BLOCK_SIZE].copy_from_slice(&b);
        }
        std::fs::write(path + ".flash", img).unwrap();
    }
}
