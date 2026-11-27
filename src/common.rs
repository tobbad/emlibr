//! Allgemeine Hilfsfunktionen, Rust-Pendant zu `common.h` / `common.c`.

use core::fmt;

// ---------------------------------------------------------------------------
// Konstanten
// ---------------------------------------------------------------------------

/// Zeilenende für Terminal-Ausgaben.
pub const NEWLINE: &str = "\r\n";
/// Kurzform von [`NEWLINE`].
pub const NL: &str = NEWLINE;
/// Maximale Anzahl Tasten.
pub const MAX_BUTTON_CNT: usize = 16;
/// Position im `SM_State_t` (siehe app_x-cube).
pub const CYCLE_POSITION: u8 = 22;
/// Anzahl Einträge in einer [`CrcHistory`].
pub const HISTORY_SIZE: usize = 8;
/// Länge der 96-Bit Unique-Device-ID in Bytes.
pub const UNIQ_ID_LEN: usize = 12;
/// Länge der Unique-ID als Hex-String (ohne Nullterminierung).
pub const UNIQ_ID_STR_LEN: usize = 2 * UNIQ_ID_LEN;
/// Standardgrösse des Sendepuffers.
pub const TX_BUFFER_SIZE: usize = 96;
/// Standardgrösse des Empfangspuffers.
pub const RX_BUFFER_SIZE: usize = 20;
/// Länge eines Kommandos.
pub const CMD_LEN: usize = 4;
/// Anzahl Devices.
pub const DEV_CNT: usize = 1;

// ---------------------------------------------------------------------------
// Fehlertyp (ersetzt em_msg)
// ---------------------------------------------------------------------------

/// Fehlertyp der Bibliothek. Ersetzt `EM_ERR` aus emLibC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmError {
    /// Ein Objekt ist in einem ungültigen Zustand (z.B. `State::check` fehlgeschlagen).
    InvalidState,
    /// Ein Index oder Wert liegt ausserhalb des gültigen Bereichs.
    OutOfRange,
    /// Zwei Objekte passen nicht zusammen (z.B. unterschiedliche `cnt`).
    Mismatch,
    /// Ein gesuchtes Element wurde nicht gefunden.
    NotFound,
    /// Fehler beim Zugriff auf die Hardware (z.B. GPIO).
    Io,
}

impl fmt::Display for EmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            EmError::InvalidState => "invalid state",
            EmError::OutOfRange => "out of range",
            EmError::Mismatch => "mismatch",
            EmError::NotFound => "not found",
            EmError::Io => "io error",
        };
        f.write_str(s)
    }
}

/// Ergebnis-Typ der Bibliothek (`Ok` entspricht `EM_OK`).
pub type EmResult<T = ()> = Result<T, EmError>;

// ---------------------------------------------------------------------------
// Synchronisationszustand
// ---------------------------------------------------------------------------

/// Zustand der Synchronisation, entspricht `system_state_e`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
#[repr(u8)]
pub enum SystemState {
    /// Nicht verfügbar.
    #[default]
    SyncNa = 0,
    /// Reset.
    SyncReset = 1,
    /// Synchronisation gestartet.
    Synchronize = 2,
    /// Teilweise synchronisiert.
    SynchronizeReady = 3,
    /// Synchronisationsfehler.
    SynchronizeError = 4,
    /// Device als Master oder Slave beansprucht.
    SynchronizeLocked = 5,
}

impl SystemState {
    /// Anzahl Zustände (`SYNC_CNT`).
    pub const COUNT: usize = 6;

    /// Text mit fester Breite, wie `synca2str` in emLibC.
    pub const fn as_str(self) -> &'static str {
        match self {
            SystemState::SyncNa => "SYNC_NA      ",
            SystemState::SyncReset => "SYNC_RESET   ",
            SystemState::Synchronize => "SYNCHRONIZE  ",
            SystemState::SynchronizeReady => "SYNC_READY   ",
            SystemState::SynchronizeError => "SYNC_ERROR   ",
            SystemState::SynchronizeLocked => "SYNC_LOCKED  ",
        }
    }
}

impl TryFrom<u8> for SystemState {
    type Error = EmError;
    fn try_from(v: u8) -> EmResult<Self> {
        Ok(match v {
            0 => SystemState::SyncNa,
            1 => SystemState::SyncReset,
            2 => SystemState::Synchronize,
            3 => SystemState::SynchronizeReady,
            4 => SystemState::SynchronizeError,
            5 => SystemState::SynchronizeLocked,
            _ => return Err(EmError::OutOfRange),
        })
    }
}

impl fmt::Display for SystemState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

// ---------------------------------------------------------------------------
// Index -> String Tabellen (idx2str_t / idxa2str_t)
// ---------------------------------------------------------------------------

/// Eintrag einer Index-zu-Text-Tabelle (`idx2str_t`).
#[derive(Debug, Clone, Copy)]
pub struct IdxStr<'a> {
    /// Index.
    pub idx: u8,
    /// Zugehöriger Text.
    pub s: &'a str,
}

/// Text, der bei unbekanntem Index geliefert wird.
pub const IDX_NA: &str = "NA ";

/// Sucht `idx` in `map` und liefert den Text oder [`IDX_NA`].
pub fn idx2str<'a>(map: &[IdxStr<'a>], idx: u8) -> &'a str {
    map.iter().find(|e| e.idx == idx).map_or(IDX_NA, |e| e.s)
}

// ---------------------------------------------------------------------------
// CRC-History (crc_history_t)
// ---------------------------------------------------------------------------

/// Ringpuffer der zuletzt gesehenen CRCs (`crc_history_t`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrcHistory {
    crc: [u16; HISTORY_SIZE],
    used: u8,
    idx: u8,
}

impl Default for CrcHistory {
    fn default() -> Self {
        Self::new()
    }
}

impl CrcHistory {
    /// Leere History (`const`, damit sie auch in einer `static` liegen kann).
    pub const fn new() -> Self {
        Self {
            crc: [0; HISTORY_SIZE],
            used: 0,
            idx: 0,
        }
    }

    /// Leert die History (`common_reset_crc_history`).
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// Anzahl gültiger Einträge.
    pub fn len(&self) -> usize {
        self.used as usize
    }

    /// `true`, wenn noch kein Eintrag vorhanden ist.
    pub fn is_empty(&self) -> bool {
        self.used == 0
    }

    /// `true`, wenn `crc` in der History ist (`common_crc_registered`).
    pub fn contains(&self, crc: u16) -> bool {
        self.crc[..self.used as usize].contains(&crc)
    }

    /// Registriert `crc` (`common_crc_register`).
    ///
    /// Liefert `true`, wenn `crc` schon bekannt war (C: `EM_OK`). Sonst wird
    /// der älteste Eintrag überschrieben und `false` geliefert (C: `EM_ERR`).
    pub fn register(&mut self, crc: u16) -> bool {
        if self.contains(crc) {
            return true;
        }
        self.crc[self.idx as usize] = crc;
        self.idx = ((self.idx as usize + 1) % HISTORY_SIZE) as u8;
        if (self.used as usize) < HISTORY_SIZE {
            self.used += 1;
        }
        false
    }
}

// ---------------------------------------------------------------------------
// CRC16
// ---------------------------------------------------------------------------

/// CRC-16/X-25 (Polynom 0x1021 reflektiert, Init 0xFFFF, XOR-out 0xFFFF)
/// mit vertauschten Bytes im Ergebnis, kompatibel zu `common_crc16`.
///
/// Prüfwert für `b"123456789"`: `0x6E90` (Standard-X-25 wäre `0x906E`).
pub fn crc16(data: &[u8]) -> u16 {
    const CRC_POLY: u16 = 0x8408;
    let mut crc: u16 = 0xFFFF;
    if data.is_empty() {
        return !crc;
    }
    for &byte in data {
        let mut d = byte;
        for _ in 0..8 {
            if (crc ^ d as u16) & 0x0001 != 0 {
                crc = (crc >> 1) ^ CRC_POLY;
            } else {
                crc >>= 1;
            }
            d >>= 1;
        }
    }
    (!crc).swap_bytes()
}

// ---------------------------------------------------------------------------
// Diverse kleine Helfer
// ---------------------------------------------------------------------------

/// Packt Zyklus, Slot und Subslot in ein `u32` (`csss2uint32`).
///
/// Bits 0..15: `cycle`, 16..23: `slot`, 24..31: `sub_slot`.
pub const fn csss2u32(cycle: u32, slot: u8, sub_slot: u8) -> u32 {
    (cycle & 0xFFFF) | ((slot as u32) << 16) | ((sub_slot as u32) << 24)
}

/// Zahl 0..=15 als Hex-Zeichen (`'0'..'9'`, `'A'..'F'`), sonst `' '` (`int2hchar`).
pub const fn int2hchar(nr: u8) -> char {
    match nr {
        0..=9 => (b'0' + nr) as char,
        10..=15 => (b'A' + nr - 10) as char,
        _ => ' ',
    }
}

/// Hex-Zeichen als Zahl (`hchar2int`).
///
/// Im Gegensatz zu emLibC werden Gross- und Kleinbuchstaben akzeptiert.
pub const fn hchar2int(ch: u8) -> Option<u8> {
    match ch {
        b'0'..=b'9' => Some(ch - b'0'),
        b'a'..=b'f' => Some(ch - b'a' + 10),
        b'A'..=b'F' => Some(ch - b'A' + 10),
        _ => None,
    }
}

/// Dezimalstring als `i8` (`str2int8` / `cuint82int`).
///
/// Führende/abschliessende Leerzeichen werden ignoriert. Liefert `None`,
/// wenn der Text keine gültige Zahl ist oder nicht in `i8` passt.
pub fn str2int8(s: &str) -> Option<i8> {
    s.trim().parse().ok()
}

/// Wie [`str2int8`], aber für Bytes (`cuint82int`); nur Ziffern erlaubt.
pub fn cuint82int(mem: &[u8]) -> Option<i8> {
    if mem.is_empty() || !mem.iter().all(u8::is_ascii_digit) {
        return None;
    }
    core::str::from_utf8(mem).ok().and_then(str2int8)
}

/// `base` hoch `exp`, `None` bei Überlauf (`uint_pow`).
pub const fn uint_pow(base: u32, exp: u32) -> Option<u32> {
    base.checked_pow(exp)
}

/// Zirkulärer Abstand von `slot` nach `o_slot` modulo `modulo` (`modulo_sub`).
///
/// Liefert 0 für `modulo == 0`. Im Gegensatz zu emLibC ist das Ergebnis auch
/// für `slot > o_slot` korrekt (`modulo_sub(5, 3, 10) == 8`).
pub const fn modulo_sub(slot: i8, o_slot: i8, modulo: u8) -> u8 {
    if modulo == 0 {
        return 0;
    }
    (o_slot as i16 - slot as i16).rem_euclid(modulo as i16) as u8
}

/// Vertauscht die Bytereihenfolge eines Speicherworts (`swap`).
///
/// Interpretiert die native Bytefolge von `val` als Big-Endian. Auf
/// Little-Endian-Systemen (Cortex-M) entspricht das `val.swap_bytes()`.
pub const fn swap(val: u32) -> u32 {
    u32::from_be_bytes(val.to_ne_bytes())
}

/// Anzahl gesetzter Bits (`int8bit_cnt`).
pub const fn int8bit_cnt(val: i8) -> u8 {
    (val as u8).count_ones() as u8
}

/// Datentyp eines Textes (`type_e`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ValueType {
    /// Nur Kleinbuchstaben-Hex-Ziffern (`0-9a-f`).
    HexNum = 0x10,
    /// Nur ASCII-Zeichen.
    Ascii = 0x20,
    /// Ziffern und Punkt.
    Float = 0x40,
    /// Enthält Nicht-ASCII-Zeichen.
    NonAscii = 0x80,
}

/// Bestimmt den Datentyp eines Textes (`uin82type`).
pub fn classify(s: &[u8]) -> ValueType {
    if s.iter().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')) {
        ValueType::HexNum
    } else if s.is_ascii() {
        ValueType::Ascii
    } else if s.iter().all(|c| c.is_ascii_digit() || *c == b'.') {
        // Wie in emLibC: praktisch unerreichbar, da Ziffern und '.' ASCII sind.
        ValueType::Float
    } else {
        ValueType::NonAscii
    }
}

// ---------------------------------------------------------------------------
// Formatierte Ausgabe
// ---------------------------------------------------------------------------

/// [`fmt::Write`]-Implementierung auf einen festen Byte-Puffer.
///
/// Was nicht mehr Platz hat, wird abgeschnitten (wie `snprintf`); der
/// Schreibvorgang liefert dann [`fmt::Error`].
pub struct SliceWriter<'a> {
    buf: &'a mut [u8],
    pos: usize,
}

impl<'a> SliceWriter<'a> {
    /// Neuer Writer auf `buf`.
    pub fn new(buf: &'a mut [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    /// Anzahl geschriebener Bytes.
    pub fn len(&self) -> usize {
        self.pos
    }

    /// `true`, wenn noch nichts geschrieben wurde.
    pub fn is_empty(&self) -> bool {
        self.pos == 0
    }

    /// Geschriebene Bytes.
    pub fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.pos]
    }

    /// Geschriebener Text. Wurde mitten in einem UTF-8-Zeichen abgeschnitten,
    /// wird nur der gültige Anfang geliefert.
    pub fn as_str(&self) -> &str {
        let bytes = self.as_bytes();
        match core::str::from_utf8(bytes) {
            Ok(s) => s,
            // SAFETY: `valid_up_to` markiert das Ende des gültigen UTF-8-Präfixes.
            Err(e) => unsafe { core::str::from_utf8_unchecked(&bytes[..e.valid_up_to()]) },
        }
    }
}

impl fmt::Write for SliceWriter<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let free = self.buf.len() - self.pos;
        let n = s.len().min(free);
        self.buf[self.pos..self.pos + n].copy_from_slice(&s.as_bytes()[..n]);
        self.pos += n;
        if n < s.len() { Err(fmt::Error) } else { Ok(()) }
    }
}

fn printable(b: u8) -> char {
    if b.is_ascii_graphic() || b == b' ' {
        b as char
    } else {
        '.'
    }
}

/// Hexdump von `buffer` nach `w`, Format von `to_hex`:
///
/// ```text
/// 0xXXXX xx xx xx xx xx xx xx xx   xx xx xx xx xx xx xx xx   aaaaaaaaaaaaaaaa
/// ```
///
/// `XXXX` ist die Adresse relativ zum Pufferanfang, `a` das druckbare
/// ASCII-Zeichen oder `.` (nur wenn `write_ascii`).
pub fn write_hex<W: fmt::Write>(w: &mut W, buffer: &[u8], write_ascii: bool) -> fmt::Result {
    const ROW: usize = 16;
    for (row, chunk) in buffer.chunks(ROW).enumerate() {
        write!(w, "0x{:04X} ", row * ROW)?;
        for i in 0..ROW {
            match chunk.get(i) {
                Some(b) => write!(w, "{:02X} ", b)?,
                None => w.write_str("   ")?,
            }
            if i % 8 == 7 {
                w.write_str("  ")?;
            }
        }
        if write_ascii {
            for i in 0..ROW {
                w.write_char(chunk.get(i).map_or(' ', |&b| printable(b)))?;
            }
        }
        w.write_char('\n')?;
    }
    Ok(())
}

/// Hexdump in einen festen Puffer (`to_hex`). Liefert die Anzahl
/// geschriebener Bytes; bei zu kleinem Puffer wird abgeschnitten.
pub fn to_hex(out: &mut [u8], buffer: &[u8], write_ascii: bool) -> usize {
    let mut w = SliceWriter::new(out);
    let _ = write_hex(&mut w, buffer, write_ascii);
    w.len()
}

/// Gibt `buffer` in Zeilen zu 8 Bytes nach `w` aus (`print_buffer`).
pub fn print_buffer<W: fmt::Write>(w: &mut W, buffer: &[u8], header: Option<&str>) -> fmt::Result {
    const ROW: usize = 8;
    match header {
        Some(h) => write!(w, "{} size = {}", h, buffer.len())?,
        None => write!(w, "Print buffer of size {}", buffer.len())?,
    }
    let rows = buffer.len().div_ceil(ROW).max(1);
    for row in 0..rows {
        write!(w, "{}0x{:04X}: ", NL, row * ROW)?;
        let chunk = buffer.get(row * ROW..).unwrap_or(&[]);
        for i in 0..ROW {
            match chunk.get(i) {
                Some(b) => write!(w, "{:02X} ", b)?,
                None => w.write_str("   ")?,
            }
        }
        w.write_char(' ')?;
        for i in 0..ROW {
            w.write_char(chunk.get(i).map_or(' ', |&b| printable(b)))?;
        }
    }
    w.write_str(NL)
}

// ---------------------------------------------------------------------------
// Unique-ID
// ---------------------------------------------------------------------------

/// Unique-ID als 24 Hex-Zeichen (`uniq_idstr`).
///
/// Wie in emLibC wird die ID als drei Little-Endian-`u32`-Worte gelesen und
/// jedes Wort mit 8 Grossbuchstaben-Hexziffern ausgegeben.
pub fn uniq_idstr(uid: &[u8; UNIQ_ID_LEN]) -> [u8; UNIQ_ID_STR_LEN] {
    let mut out = [0u8; UNIQ_ID_STR_LEN];
    let (words, _) = uid.as_chunks::<4>();
    let (dsts, _) = out.as_chunks_mut::<8>();
    for (word, dst) in words.iter().zip(dsts) {
        let val = u32::from_le_bytes(*word);
        for (i, d) in dst.iter_mut().enumerate() {
            let nibble = (val >> (28 - 4 * i)) & 0xF;
            *d = int2hchar(nibble as u8) as u8;
        }
    }
    out
}

/// Liest die 96-Bit Unique-Device-ID des STM32L4 (RM0351, Kap. 49.1).
#[cfg(feature = "stm32l4")]
pub fn board_get_unique_id() -> [u8; UNIQ_ID_LEN] {
    const UID_BASE: usize = 0x1FFF_7590;
    let mut id = [0u8; UNIQ_ID_LEN];
    for (i, b) in id.iter_mut().enumerate() {
        // SAFETY: UID_BASE..UID_BASE+12 ist auf allen STM32L4 ein lesbarer,
        // fest programmierter Systemspeicherbereich.
        *b = unsafe { core::ptr::read_volatile((UID_BASE + i) as *const u8) };
    }
    id
}

/// `true`, wenn der Code in einem Exception-/Interrupt-Handler läuft (`in_interrupt`).
#[cfg(feature = "cortex-m")]
pub fn in_interrupt() -> bool {
    use cortex_m::peripheral::scb::VectActive;
    cortex_m::peripheral::SCB::vect_active() != VectActive::ThreadMode
}

// ---------------------------------------------------------------------------
// Tests (Portierung von common_test.cpp)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::string::String;

    // --- crc16 ---
    #[test]
    fn crc16_empty_is_zero() {
        assert_eq!(crc16(&[]), 0x0000);
    }
    #[test]
    fn crc16_single_ff() {
        assert_eq!(crc16(&[0xFF]), 0x00FF);
    }
    #[test]
    fn crc16_single_zero_differs_from_empty() {
        assert_ne!(crc16(&[0x00]), 0x0000);
    }
    #[test]
    fn crc16_known_vector() {
        assert_eq!(crc16(b"123456789"), 0x6E90);
    }
    #[test]
    fn crc16_input_and_length_sensitive() {
        assert_ne!(crc16(&[0x00]), crc16(&[0x01]));
        assert_ne!(crc16(&[0x00]), crc16(&[0x00, 0x00]));
    }

    // --- int2hchar / hchar2int ---
    #[test]
    fn int2hchar_valid_and_invalid() {
        for (i, c) in "0123456789ABCDEF".chars().enumerate() {
            assert_eq!(int2hchar(i as u8), c);
            assert_eq!(hchar2int(c as u8), Some(i as u8));
        }
        assert_eq!(int2hchar(16), ' ');
        assert_eq!(int2hchar(255), ' ');
        assert_eq!(hchar2int(b'g'), None);
    }

    // --- str2int8 / cuint82int ---
    #[test]
    fn str2int8_values() {
        assert_eq!(str2int8("0"), Some(0));
        assert_eq!(str2int8("42"), Some(42));
        assert_eq!(str2int8("127"), Some(127));
        assert_eq!(str2int8("-5"), Some(-5));
        assert_eq!(str2int8("128"), None);
        assert_eq!(str2int8("x"), None);
    }
    #[test]
    fn cuint82int_values() {
        assert_eq!(cuint82int(b"43"), Some(43));
        assert_eq!(cuint82int(b"a3"), None);
        assert_eq!(cuint82int(b""), None);
    }

    // --- to_hex ---
    const LINE_NO_ASCII: usize = 60;
    const LINE_WITH_ASCII: usize = 76;

    #[test]
    fn to_hex_empty() {
        let mut out = [0u8; 512];
        assert_eq!(to_hex(&mut out, &[], false), 0);
    }
    #[test]
    fn to_hex_line_lengths() {
        let mut out = [0u8; 512];
        assert_eq!(to_hex(&mut out, &[0x41], false), LINE_NO_ASCII);
        assert_eq!(to_hex(&mut out, &[0x41], true), LINE_WITH_ASCII);
        assert_eq!(to_hex(&mut out, &[0u8; 32], false), 2 * LINE_NO_ASCII);
    }
    #[test]
    fn to_hex_content() {
        let mut s = String::new();
        write_hex(&mut s, &[b'A', 0x01, 0xAB], true).unwrap();
        assert!(s.starts_with("0x0000 41 01 AB "));
        let ascii = &s[s.len() - 17..s.len() - 1];
        assert!(ascii.starts_with("A."));
    }
    #[test]
    fn to_hex_exact_row_structure() {
        let buf: [u8; 16] = core::array::from_fn(|i| i as u8);
        let mut out = [0u8; 512];
        let n = to_hex(&mut out, &buf, false);
        let s = core::str::from_utf8(&out[..n]).unwrap();
        assert_eq!(&s[0..7], "0x0000 ");
        assert_eq!(&s[7..10], "00 ");
        assert_eq!(&s[28..31], "07 ");
        assert_eq!(&s[31..33], "  ");
        assert_eq!(&s[33..36], "08 ");
        assert_eq!(&s[54..57], "0F ");
        assert_eq!(&s[57..59], "  ");
        assert_eq!(&s[59..60], "\n");
    }
    #[test]
    fn to_hex_truncates() {
        let mut out = [0u8; 10];
        assert_eq!(to_hex(&mut out, &[0u8; 32], true), 10);
    }

    // --- print_buffer ---
    #[test]
    fn print_buffer_format() {
        let mut s = String::new();
        print_buffer(&mut s, b"Hello\x01", Some("Buf")).unwrap();
        assert_eq!(
            s,
            "Buf size = 6\r\n0x0000: 48 65 6C 6C 6F 01        Hello.  \r\n"
        );
    }

    // --- modulo_sub ---
    #[test]
    fn modulo_sub_values() {
        assert_eq!(modulo_sub(3, 3, 10), 0);
        assert_eq!(modulo_sub(2, 5, 10), 3);
        assert_eq!(modulo_sub(0, 7, 8), 7);
        assert_eq!(modulo_sub(5, 3, 10), 8);
        assert_eq!(modulo_sub(5, 3, 0), 0);
    }

    // --- idx2str ---
    #[test]
    fn idx2str_lookup() {
        let map = [
            IdxStr { idx: 0, s: "zero" },
            IdxStr { idx: 1, s: "one" },
            IdxStr { idx: 2, s: "two" },
        ];
        assert_eq!(idx2str(&map, 0), "zero");
        assert_eq!(idx2str(&map, 2), "two");
        assert_eq!(idx2str(&map, 5), IDX_NA);
        assert_eq!(idx2str(&[], 0), IDX_NA);
    }

    // --- CrcHistory ---
    #[test]
    fn crc_history_register() {
        let mut h = CrcHistory::new();
        assert!(!h.register(1));
        assert!(h.register(1));
        for i in 2..(2 + HISTORY_SIZE as u16) {
            assert!(!h.register(i));
        }
        assert_eq!(h.len(), HISTORY_SIZE);
        assert!(!h.contains(1)); // ältester Eintrag verdrängt
        h.reset();
        assert!(h.is_empty());
    }

    // --- Diverses ---
    #[test]
    fn misc_helpers() {
        assert_eq!(csss2u32(0x1_2345, 0xAB, 0xCD), 0xCDAB_2345);
        assert_eq!(int8bit_cnt(0b0101_0101), 4);
        assert_eq!(int8bit_cnt(-1), 8);
        assert_eq!(uint_pow(10, 2), Some(100));
        assert_eq!(uint_pow(2, 32), None);
        assert_eq!(classify(b"1a2f"), ValueType::HexNum);
        assert_eq!(classify(b"Hallo"), ValueType::Ascii);
        assert_eq!(classify("ä".as_bytes()), ValueType::NonAscii);
        assert_eq!(SystemState::try_from(3), Ok(SystemState::SynchronizeReady));
        assert_eq!(SystemState::SynchronizeLocked.as_str(), "SYNC_LOCKED  ");
    }
    #[cfg(target_endian = "little")]
    #[test]
    fn swap_le() {
        assert_eq!(swap(0x1122_3344), 0x4433_2211);
    }
    #[test]
    fn uniq_idstr_format() {
        let uid = [0x78, 0x56, 0x34, 0x12, 0, 0, 0, 0, 0xFF, 0, 0, 0];
        assert_eq!(&uniq_idstr(&uid), b"1234567800000000000000FF");
    }
}
