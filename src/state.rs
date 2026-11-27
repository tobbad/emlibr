//! Tastenzustände, Rust-Pendant zu `state.h` / `state.c`.
//!
//! Ein [`State`] hält für bis zu [`MAX_STATE_CNT`] Tasten je einen
//! [`KeyState`] (`Off` → `Blinking` → `On` → `Off` …), ein Label pro Taste
//! sowie einen gültigen Bereich `first .. first + cnt`.
//!
//! Das Binärformat ([`State::to_bytes`], 36 Bytes) und damit auch die CRC
//! ([`State::crc`]) sind identisch mit `state_t` aus emLibC
//! (`REDUCED_PAYLOAD == 0`), sodass Zustände zwischen C- und Rust-Firmware
//! ausgetauscht werden können.
//!
//! ## Unterschiede zu emLibC
//!
//! * Alle Zugriffe per Index prüfen den Bereich `first .. first + cnt`
//!   (C: teils nur `< cnt`, teils `<= first + cnt`).
//! * [`State::set_u32`] initialisiert den State nicht neu, sondern setzt nur
//!   die Tasten (Bereich, Labels und `id` bleiben erhalten).
//! * Die History der registrierten States ist keine globale Variable, sondern
//!   eine [`CrcHistory`], die an [`State::register`] übergeben wird.

use core::fmt;

use crate::common::{CrcHistory, EmError, EmResult, MAX_BUTTON_CNT, NL, crc16};

/// Maximale Anzahl Tasten in einem [`State`].
pub const MAX_STATE_CNT: usize = MAX_BUTTON_CNT;
/// Maske für die Bits eines [`KeyState`].
pub const STATE_MASK: u8 = 0x03;
/// CRC-Wert für einen ungültigen State (`STATE_CRC_INVALID`).
pub const STATE_CRC_INVALID: u16 = 0xFFFF;
/// Grösse des Binärformats in Bytes (`sizeof(state_t)`).
pub const STATE_SIZE: usize = 4 + 2 * MAX_STATE_CNT;
/// Standard-Labels nach [`State::new`].
pub const DEFAULT_LABELS: [u8; MAX_STATE_CNT] = *b"0123456789ABCDEF";

// ---------------------------------------------------------------------------
// KeyState
// ---------------------------------------------------------------------------

/// Zustand einer Taste (`key_state_e`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[repr(u8)]
pub enum KeyState {
    /// Aus.
    #[default]
    Off = 0,
    /// Blinkend.
    Blinking = 1,
    /// Ein.
    On = 2,
}

impl KeyState {
    /// Anzahl Zustände (`KEY_STATE_CNT`).
    pub const COUNT: u8 = 3;

    /// Nächster Zustand im Zyklus `Off → Blinking → On → Off`.
    pub const fn next(self) -> Self {
        match self {
            KeyState::Off => KeyState::Blinking,
            KeyState::Blinking => KeyState::On,
            KeyState::On => KeyState::Off,
        }
    }

    /// Anzahl Schritte von `from` nach `to` als `KeyState` (`state_key_diff`).
    ///
    /// Es gilt: `from` `count` mal mit [`next`](Self::next) weitergeschaltet,
    /// ergibt `to`, wobei `count = diff(from, to) as u8`.
    pub const fn diff(from: Self, to: Self) -> Self {
        match (to as u8 + Self::COUNT - from as u8) % Self::COUNT {
            0 => KeyState::Off,
            1 => KeyState::Blinking,
            _ => KeyState::On,
        }
    }

    /// Text mit drei Zeichen: `"OFF"`, `"BL "`, `"ON "` (`state_key_string`).
    pub const fn as_str(self) -> &'static str {
        match self {
            KeyState::Off => "OFF",
            KeyState::Blinking => "BL ",
            KeyState::On => "ON ",
        }
    }

    /// Text mit zwei Zeichen: `"OF"`, `"BL"`, `"ON"` (`state_keys_string`).
    pub const fn as_short_str(self) -> &'static str {
        match self {
            KeyState::Off => "OF",
            KeyState::Blinking => "BL",
            KeyState::On => "ON",
        }
    }
}

impl TryFrom<u8> for KeyState {
    type Error = EmError;
    fn try_from(v: u8) -> EmResult<Self> {
        match v {
            0 => Ok(KeyState::Off),
            1 => Ok(KeyState::Blinking),
            2 => Ok(KeyState::On),
            _ => Err(EmError::OutOfRange),
        }
    }
}

impl fmt::Display for KeyState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

/// Zustand aller Tasten (`state_t`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct State {
    first: u8,
    cnt: u8,
    dirty: bool,
    id: u8,
    keys: [KeyState; MAX_STATE_CNT],
    label: [u8; MAX_STATE_CNT],
}

impl Default for State {
    fn default() -> Self {
        Self::new()
    }
}

/// Prüft einen Bereich nach denselben Regeln wie `state_check`.
const fn range_valid(first: u8, cnt: u8) -> bool {
    let (f, c) = (first as usize, cnt as usize);
    f <= MAX_STATE_CNT && c <= MAX_STATE_CNT && f <= c && f + c <= MAX_STATE_CNT
}

impl State {
    /// Initialisierter State (`state_init`): Bereich `0..16`, alle Tasten
    /// `Off`, Labels `"0123456789ABCDEF"`, `id = 0xFF`, nicht dirty.
    pub const fn new() -> Self {
        Self {
            first: 0,
            cnt: MAX_STATE_CNT as u8,
            dirty: false,
            id: 0xFF,
            keys: [KeyState::Off; MAX_STATE_CNT],
            label: DEFAULT_LABELS,
        }
    }

    /// Setzt alle Tasten auf `Off` und löscht das Dirty-Flag (`state_reset`).
    pub fn reset(&mut self) {
        self.keys = [KeyState::Off; MAX_STATE_CNT];
        self.dirty = false;
    }

    /// Prüft den Bereich `first`/`cnt` (`state_check`).
    ///
    /// Da alle Setter prüfen, schlägt das nur für States fehl, die nicht über
    /// diese API entstanden sind.
    pub fn check(&self) -> EmResult {
        if range_valid(self.first, self.cnt) {
            Ok(())
        } else {
            Err(EmError::InvalidState)
        }
    }

    // --- Bereich, Flags, Labels ------------------------------------------

    /// Erster gültiger Index (`state_get_first`).
    pub const fn first(&self) -> u8 {
        self.first
    }

    /// Anzahl gültiger Tasten (`state_get_cnt`).
    pub const fn cnt(&self) -> u8 {
        self.cnt
    }

    /// Gültige Indizes `first .. first + cnt`.
    pub fn range(&self) -> core::ops::Range<usize> {
        self.first as usize..(self.first + self.cnt) as usize
    }

    /// Setzt den gültigen Bereich. Liefert einen Fehler, wenn der Bereich
    /// nach den Regeln von [`check`](Self::check) ungültig ist.
    pub fn set_range(&mut self, first: u8, cnt: u8) -> EmResult {
        if !range_valid(first, cnt) {
            return Err(EmError::OutOfRange);
        }
        self.first = first;
        self.cnt = cnt;
        Ok(())
    }

    /// Setzt `first` (`state_set_first`).
    pub fn set_first(&mut self, first: u8) -> EmResult {
        self.set_range(first, self.cnt)
    }

    /// Setzt `cnt` (`state_set_cnt`).
    pub fn set_cnt(&mut self, cnt: u8) -> EmResult {
        self.set_range(self.first, cnt)
    }

    /// Dirty-Flag (`state_get_dirty`).
    pub const fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Setzt das Dirty-Flag (`state_set_dirty`).
    pub fn set_dirty(&mut self) {
        self.dirty = true;
    }

    /// Löscht das Dirty-Flag (`state_set_undirty` / `state_undirty`).
    pub fn set_undirty(&mut self) {
        self.dirty = false;
    }

    /// Sendezähler.
    pub const fn id(&self) -> u8 {
        self.id
    }

    /// Setzt den Sendezähler.
    pub fn set_id(&mut self, id: u8) {
        self.id = id;
    }

    /// Alle Labels.
    pub const fn labels(&self) -> &[u8; MAX_STATE_CNT] {
        &self.label
    }

    /// Label der Taste `idx`.
    pub fn label(&self, idx: usize) -> Option<u8> {
        self.label.get(idx).copied()
    }

    /// Setzt alle Labels.
    pub fn set_labels(&mut self, labels: &[u8; MAX_STATE_CNT]) {
        self.label = *labels;
    }

    /// Setzt das Label der Taste `idx`.
    pub fn set_label(&mut self, idx: usize, ch: u8) -> EmResult {
        *self.label.get_mut(idx).ok_or(EmError::OutOfRange)? = ch;
        Ok(())
    }

    /// Index des Labels `ch` innerhalb des gültigen Bereichs (`state_ch2idx`).
    pub fn ch2idx(&self, ch: u8) -> Option<usize> {
        self.range().find(|&i| self.label[i] == ch)
    }

    // --- Tasten -----------------------------------------------------------

    fn check_idx(&self, idx: usize) -> EmResult {
        if self.range().contains(&idx) {
            Ok(())
        } else {
            Err(EmError::OutOfRange)
        }
    }

    /// Zustand der Taste `idx` (`state_get` / `state_get_key_by_idx`).
    ///
    /// Wie in emLibC ist jeder Index `< MAX_STATE_CNT` lesbar, auch
    /// ausserhalb des gültigen Bereichs.
    pub fn key(&self, idx: usize) -> EmResult<KeyState> {
        self.keys.get(idx).copied().ok_or(EmError::OutOfRange)
    }

    /// Alle Tastenzustände.
    pub const fn keys(&self) -> &[KeyState; MAX_STATE_CNT] {
        &self.keys
    }

    /// Setzt die Taste `idx` und markiert den State als dirty, falls sich
    /// etwas ändert (`state_set_key` / `state_set_key_by_idx`).
    pub fn set_key(&mut self, idx: usize, ks: KeyState) -> EmResult {
        self.check_idx(idx)?;
        if self.keys[idx] != ks {
            self.keys[idx] = ks;
            self.dirty = true;
        }
        Ok(())
    }

    /// Zustand der Taste mit Label `ch` (`state_get_key_by_lbl`).
    pub fn key_by_label(&self, ch: u8) -> EmResult<KeyState> {
        let idx = self.ch2idx(ch).ok_or(EmError::NotFound)?;
        self.key(idx)
    }

    /// Setzt die Taste mit Label `ch` (`state_set_key_by_lbl`).
    pub fn set_key_by_label(&mut self, ch: u8, ks: KeyState) -> EmResult {
        let idx = self.ch2idx(ch).ok_or(EmError::NotFound)?;
        self.set_key(idx, ks)
    }

    /// Schaltet die Taste `idx` einen Zustand weiter und markiert den State
    /// als dirty (`state_propagate` / `state_propagate_by_idx`).
    pub fn propagate(&mut self, idx: usize) -> EmResult {
        self.check_idx(idx)?;
        self.keys[idx] = self.keys[idx].next();
        self.dirty = true;
        Ok(())
    }

    /// Schaltet die Taste mit Label `ch` weiter (`state_propagate_by_lbl`).
    pub fn propagate_by_label(&mut self, ch: u8) -> EmResult {
        let idx = self.ch2idx(ch).ok_or(EmError::NotFound)?;
        self.propagate(idx)
    }

    // --- Kompakte Darstellung als u32 -------------------------------------

    /// Tasten im gültigen Bereich als `u32`, 2 Bit pro Taste (`state_get_u32`).
    pub fn get_u32(&self) -> u32 {
        self.range()
            .fold(0, |acc, i| acc | ((self.keys[i] as u32) << (2 * i)))
    }

    /// Setzt die Tasten aus einem `u32`, 2 Bit pro Taste (`state_set_u32`).
    ///
    /// Tasten ausserhalb des gültigen Bereichs werden `Off`. Enthält `u32`
    /// den ungültigen Wert `0b11`, wird nichts verändert.
    pub fn set_u32(&mut self, u32: u32) -> EmResult {
        let mut keys = [KeyState::Off; MAX_STATE_CNT];
        for i in self.range() {
            keys[i] = KeyState::try_from(((u32 >> (2 * i)) as u8) & STATE_MASK)?;
        }
        if keys != self.keys {
            self.keys = keys;
            self.dirty = true;
        }
        Ok(())
    }

    // --- Operationen auf zwei States --------------------------------------

    fn check_same_cnt(&self, other: &State) -> EmResult {
        if self.cnt == other.cnt {
            Ok(())
        } else {
            Err(EmError::Mismatch)
        }
    }

    /// Paare (eigener Index, Index in `other`) über die gültigen Bereiche.
    fn pairs(&self, other: &State) -> impl Iterator<Item = (usize, usize)> + use<> {
        self.range().zip(other.range())
    }

    /// Übernimmt Bereich und Tasten von `from` und löscht das Dirty-Flag
    /// (`state_set_state(from, self)`).
    pub fn set_state(&mut self, from: &State) {
        self.first = from.first;
        self.cnt = from.cnt;
        for i in from.range() {
            self.keys[i] = from.keys[i];
        }
        self.dirty = false;
    }

    /// Kopiert die Tasten von `from` in den eigenen Bereich
    /// (`state_copy(from, self)`). Beide müssen dasselbe `cnt` haben.
    pub fn copy_from(&mut self, from: &State) -> EmResult {
        self.check_same_cnt(from)?;
        for (t, f) in self.pairs(from) {
            self.set_key(t, from.keys[f])?;
        }
        Ok(())
    }

    /// `true`, wenn die Tasten in beiden Bereichen gleich sind
    /// (`state_is_same`). Unterschiedliche `cnt` ergeben `false`.
    pub fn is_same(&self, other: &State) -> bool {
        self.cnt == other.cnt
            && self
                .pairs(other)
                .all(|(a, b)| self.keys[a] == other.keys[b])
    }

    /// Schaltet jede Taste um den Wert der entsprechenden Taste in `add`
    /// weiter (`state_add(self, add)`): `Blinking` = 1 Schritt, `On` = 2.
    ///
    /// Erhöht `id` und liefert das neue Dirty-Flag.
    pub fn add(&mut self, add: &State) -> EmResult<bool> {
        self.check_same_cnt(add)?;
        self.dirty = false;
        self.id = self.id.wrapping_add(1);
        for (r, a) in self.pairs(add) {
            for _ in 0..add.keys[a] as u8 {
                self.propagate(r)?;
            }
        }
        Ok(self.dirty)
    }

    /// Berechnet in `diff` die Schritte von `self` nach `state`
    /// (`state_diff(self, state, diff)`), sodass
    /// `self.add(diff)` wieder `state` ergibt.
    ///
    /// Liefert `true`, wenn sich mindestens eine Taste unterscheidet.
    pub fn diff(&self, state: &State, diff: &mut State) -> EmResult<bool> {
        self.check_same_cnt(state)?;
        self.check_same_cnt(diff)?;
        diff.dirty = false;
        diff.id = state.id;
        for (r, s) in self.pairs(state) {
            if self.keys[r] != state.keys[s] {
                diff.dirty = true;
                diff.keys[r] = KeyState::diff(self.keys[r], state.keys[s]);
            }
        }
        Ok(diff.dirty)
    }

    /// Übernimmt `id` und alle abweichenden Tasten von `input`
    /// (`state_merge(input, self)`).
    ///
    /// Liefert `true` (und setzt dirty), wenn sich etwas geändert hat.
    pub fn merge(&mut self, input: &State) -> EmResult<bool> {
        self.check_same_cnt(input)?;
        self.id = input.id;
        self.dirty = false;
        for (o, i) in self.pairs(input) {
            if self.keys[o] != input.keys[i] {
                self.dirty = true;
                self.keys[o] = input.keys[i];
            }
        }
        Ok(self.dirty)
    }

    // --- Binärformat, CRC, History ----------------------------------------

    /// Binärformat identisch zu `state_t` in emLibC:
    /// `first, cnt, dirty, id, state[16], label[16]`.
    pub fn to_bytes(&self) -> [u8; STATE_SIZE] {
        let mut b = [0u8; STATE_SIZE];
        b[0] = self.first;
        b[1] = self.cnt;
        b[2] = self.dirty as u8;
        b[3] = self.id;
        for (dst, k) in b[4..4 + MAX_STATE_CNT].iter_mut().zip(self.keys) {
            *dst = k as u8;
        }
        b[4 + MAX_STATE_CNT..].copy_from_slice(&self.label);
        b
    }

    /// Liest das Binärformat von [`to_bytes`](Self::to_bytes).
    ///
    /// Liefert einen Fehler, wenn der Bereich ungültig ist oder eine Taste
    /// keinen gültigen [`KeyState`] hat.
    pub fn from_bytes(b: &[u8; STATE_SIZE]) -> EmResult<Self> {
        if !range_valid(b[0], b[1]) {
            return Err(EmError::InvalidState);
        }
        let mut keys = [KeyState::Off; MAX_STATE_CNT];
        for (k, &v) in keys.iter_mut().zip(&b[4..4 + MAX_STATE_CNT]) {
            *k = KeyState::try_from(v)?;
        }
        let mut label = [0u8; MAX_STATE_CNT];
        label.copy_from_slice(&b[4 + MAX_STATE_CNT..]);
        Ok(Self {
            first: b[0],
            cnt: b[1],
            dirty: b[2] != 0,
            id: b[3],
            keys,
            label,
        })
    }

    /// CRC16 über das Binärformat inkl. `dirty` und `id` (`state_crc`).
    ///
    /// Liefert [`STATE_CRC_INVALID`] für einen ungültigen State.
    pub fn crc(&self) -> u16 {
        if self.check().is_err() {
            return STATE_CRC_INVALID;
        }
        crc16(&self.to_bytes())
    }

    /// Registriert den State in `history` (`state_register`).
    ///
    /// Liefert `Ok(true)`, wenn derselbe Inhalt schon registriert war
    /// (C: `EM_OK`), `Ok(false)` wenn er neu ist (C: `EM_ERR`).
    pub fn register(&self, history: &mut CrcHistory) -> EmResult<bool> {
        self.check()?;
        Ok(history.register(self.crc()))
    }

    // --- Ausgabe ----------------------------------------------------------

    /// Ausgabe nach `w` (`state_print`). Mit `long` werden zusätzlich Titel,
    /// Bereich, Labels und das Dirty-Flag ausgegeben.
    pub fn write_to<W: fmt::Write>(
        &self,
        w: &mut W,
        title: Option<&str>,
        long: bool,
    ) -> fmt::Result {
        if long {
            if let Some(t) = title {
                write!(w, "{}{}", t, NL)?;
            }
            write!(w, "first={}, cnt={}, {}", self.first, self.cnt, NL)?;
            w.write_str("label      = ")?;
            for &c in &self.label {
                if c.is_ascii_graphic() || c == b' ' {
                    write!(w, " {}  ", c as char)?;
                } else {
                    w.write_str("....")?;
                }
            }
            w.write_str(NL)?;
        }
        write!(w, "{}{}", self, NL)?;
        if long {
            let d = if self.dirty { "Dirty" } else { "Not dirty" };
            write!(w, "{} (id=0x{:2x}){}", d, self.id, NL)?;
        }
        Ok(())
    }
}

/// Kurzform: `State = OFF BL  ON  …` (ohne Zeilenende).
impl fmt::Display for State {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("State = ")?;
        for k in &self.keys {
            write!(f, "{} ", k)?;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Tests (Portierung von state_test.cpp)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::KeyState::*;
    use super::*;
    use crate::common::{HISTORY_SIZE, int2hchar};
    use std::string::String;

    // --- init / reset ---
    #[test]
    fn default_fields_after_init() {
        let s = State::new();
        assert_eq!(s.first(), 0);
        assert_eq!(s.cnt() as usize, MAX_STATE_CNT);
        assert!(!s.is_dirty());
        assert_eq!(s.check(), Ok(()));
        for i in 0..MAX_STATE_CNT {
            assert_eq!(s.key(i), Ok(Off), "index {i}");
        }
    }

    #[test]
    fn labels_are_hex_digits() {
        let s = State::new();
        for i in 0..MAX_STATE_CNT {
            assert_eq!(s.label(i), Some(int2hchar(i as u8) as u8));
        }
    }

    #[test]
    fn get_u32_is_zero_after_init() {
        assert_eq!(State::new().get_u32(), 0);
    }

    #[test]
    fn reset_clears_all_keys() {
        let mut s = State::new();
        s.propagate(0).unwrap();
        s.propagate(1).unwrap();
        s.reset();
        assert!(s.keys().iter().all(|&k| k == Off));
        assert!(!s.is_dirty());
    }

    // --- ch2idx ---
    #[test]
    fn ch2idx_finds_all_labels() {
        let s = State::new();
        for i in 0..MAX_STATE_CNT {
            assert_eq!(s.ch2idx(s.label(i).unwrap()), Some(i));
        }
        assert_eq!(s.ch2idx(b'!'), None);
    }

    // --- set / get ---
    #[test]
    fn set_and_get() {
        let mut s = State::new();
        for ks in [Off, Blinking, On] {
            assert_eq!(s.set_key(0, ks), Ok(()));
            assert_eq!(s.key(0), Ok(ks));
        }
    }

    #[test]
    fn set_out_of_range_is_error() {
        let mut s = State::new();
        assert_eq!(s.set_key(MAX_STATE_CNT - 1, On), Ok(()));
        assert_eq!(s.set_key(MAX_STATE_CNT, On), Err(EmError::OutOfRange));
        assert_eq!(s.set_key(MAX_STATE_CNT + 1, On), Err(EmError::OutOfRange));
    }

    // --- propagate ---
    #[test]
    fn propagate_by_idx_cycles() {
        let mut s = State::new();
        for i in 0..MAX_STATE_CNT {
            assert_eq!(s.key(i), Ok(Off));
            s.propagate(i).unwrap();
            assert_eq!(s.key(i), Ok(Blinking));
            s.propagate(i).unwrap();
            assert_eq!(s.key(i), Ok(On));
        }
        assert_eq!(s.get_u32(), 0xAAAA_AAAA);
        s.propagate(0).unwrap();
        assert_eq!(s.key(0), Ok(Off));
    }

    #[test]
    fn propagate_by_label_cycles() {
        let mut s = State::new();
        for i in 0..MAX_STATE_CNT {
            let lbl = s.label(i).unwrap();
            assert_eq!(s.key_by_label(lbl), Ok(Off));
            s.propagate_by_label(lbl).unwrap();
            assert_eq!(s.key(i), Ok(Blinking));
            s.propagate(i).unwrap();
            assert_eq!(s.key_by_label(lbl), Ok(On));
        }
        assert_eq!(s.get_u32(), 0xAAAA_AAAA);
    }

    #[test]
    fn propagate_sets_dirty() {
        let mut s = State::new();
        assert!(!s.is_dirty());
        s.propagate(0).unwrap();
        assert!(s.is_dirty());
    }

    #[test]
    fn set_dirty_and_undirty() {
        let mut s = State::new();
        s.set_dirty();
        assert!(s.is_dirty());
        s.set_undirty();
        assert!(!s.is_dirty());
    }

    // --- eingeschränkter Bereich ---
    #[test]
    fn limited_range_propagate() {
        let mut s = State::new();
        s.set_range(2, 6).unwrap();
        assert_eq!((s.first(), s.cnt()), (2, 6));
        for i in 0..MAX_STATE_CNT {
            let lbl = s.label(i).unwrap();
            let inside = (2..8).contains(&i);
            assert_eq!(s.propagate_by_label(lbl).is_ok(), inside, "index {i}");
            assert_eq!(s.propagate(i).is_ok(), inside, "index {i}");
        }
        assert_eq!(s.get_u32(), 0x0000_AAA0);
    }

    #[test]
    fn invalid_range_is_rejected() {
        let mut s = State::new();
        assert_eq!(s.set_cnt(MAX_STATE_CNT as u8 + 1), Err(EmError::OutOfRange));
        assert_eq!(s.set_range(4, 2), Err(EmError::OutOfRange)); // first > cnt
        assert_eq!(s.set_range(8, 9), Err(EmError::OutOfRange)); // > MAX
        assert_eq!((s.first(), s.cnt() as usize), (0, MAX_STATE_CNT));
    }

    // --- set_u32 / get_u32 ---
    #[test]
    fn u32_roundtrip() {
        let mut s = State::new();
        s.set_u32(0x2148_1A09).unwrap(); // nur 2-Bit-Werte 0..=2
        let v = s.get_u32();
        let mut t = State::new();
        t.set_u32(v).unwrap();
        assert!(s.is_same(&t));
        assert_eq!(t.set_u32(0b11), Err(EmError::OutOfRange));
        assert_eq!(t.get_u32(), v); // unverändert
    }

    // --- KeyState::diff ---
    #[test]
    fn key_diff() {
        assert_eq!(KeyState::diff(Off, Off), Off);
        assert_eq!(KeyState::diff(Blinking, Blinking), Off);
        assert_eq!(KeyState::diff(On, On), Off);
        assert_eq!(KeyState::diff(Off, Blinking), Blinking);
        assert_eq!(KeyState::diff(Off, On), On);
        assert_eq!(KeyState::diff(Blinking, On), Blinking);
        assert_eq!(KeyState::diff(Blinking, Off), On);
        assert_eq!(KeyState::diff(On, Off), Blinking);
        assert_eq!(KeyState::diff(On, Blinking), On);
    }

    // --- copy / merge / is_same / diff / add / set_state ---
    /// s1[i] = i/3, s2[i] = i%3 für i < 9.
    fn s1_s2() -> (State, State) {
        let mut s1 = State::new();
        let mut s2 = State::new();
        for i in 0..9 {
            s1.set_key(i, KeyState::try_from((i / 3) as u8).unwrap())
                .unwrap();
            s2.set_key(i, KeyState::try_from((i % 3) as u8).unwrap())
                .unwrap();
        }
        (s1, s2)
    }

    fn from_keys(keys: &[KeyState]) -> State {
        let mut s = State::new();
        for (i, &k) in keys.iter().enumerate() {
            s.set_key(i, k).unwrap();
        }
        s
    }

    #[test]
    fn merge_result() {
        for nr in 0..MAX_STATE_CNT {
            for ks in [Blinking, On] {
                let mut check = State::new();
                check.set_key(nr, ks).unwrap();
                let mut reference = State::new();
                assert_eq!(reference.merge(&check), Ok(true));
                assert!(check.is_same(&reference));
                assert_eq!(reference.merge(&check), Ok(false));
            }
        }
    }

    #[test]
    fn add_result() {
        let (s1, s2) = s1_s2();
        let mut prop = State::new();
        prop.copy_from(&s2).unwrap();
        assert_eq!(prop.add(&s1), Ok(true));
        let expected = from_keys(&[Off, Blinking, On, Blinking, On, Off, On, Off, Blinking]);
        assert!(prop.is_same(&expected));
    }

    #[test]
    fn diff_vec() {
        let (s1, s2) = s1_s2();
        let mut diff = State::new();
        assert_eq!(s1.diff(&s2, &mut diff), Ok(true));
        let expected = from_keys(&[Off, Blinking, On, On, Off, Blinking, Blinking, On, Off]);
        assert!(expected.is_same(&diff));
    }

    #[test]
    fn add_diff_converges() {
        let (mut s1, s2) = s1_s2();
        let mut diff = State::new();
        s1.diff(&s2, &mut diff).unwrap();
        s1.add(&diff).unwrap();
        assert!(s1.is_same(&s2));
    }

    #[test]
    fn is_same_detects_one_difference() {
        let (s1, _) = s1_s2();
        let mut copy = State::new();
        copy.copy_from(&s1).unwrap();
        assert!(copy.is_same(&s1));
        copy.set_key(0, On).unwrap();
        assert!(!s1.is_same(&copy));
    }

    #[test]
    fn mismatching_cnt_is_error() {
        let (mut s1, s2) = s1_s2();
        s1.set_cnt(8).unwrap();
        assert_eq!(s1.add(&s2), Err(EmError::Mismatch));
        assert!(!s1.is_same(&s2));
    }

    #[test]
    fn set_state_copies_and_undirties() {
        let (s1, _) = s1_s2();
        let mut copy = State::new();
        copy.set_key(0, On).unwrap();
        copy.set_state(&s1);
        assert!(copy.is_same(&s1));
        assert!(!copy.is_dirty());
    }

    // --- Binärformat / CRC / History ---
    #[test]
    fn bytes_roundtrip_and_c_layout() {
        let (s1, _) = s1_s2();
        let b = s1.to_bytes();
        assert_eq!(b.len(), 36);
        assert_eq!(&b[..4], &[0, 16, 1, 0xFF]);
        assert_eq!(&b[4..13], &[0, 0, 0, 1, 1, 1, 2, 2, 2]);
        assert_eq!(&b[20..], b"0123456789ABCDEF");
        assert_eq!(State::from_bytes(&b), Ok(s1));
        let mut bad = b;
        bad[4] = 3;
        assert_eq!(State::from_bytes(&bad), Err(EmError::OutOfRange));
        let mut bad = b;
        bad[1] = 17;
        assert_eq!(State::from_bytes(&bad), Err(EmError::InvalidState));
    }

    #[test]
    fn register_new_then_seen() {
        let mut h = CrcHistory::new();
        let mut s = State::new();
        assert_eq!(s.register(&mut h), Ok(false));
        assert_eq!(s.register(&mut h), Ok(true));
        s.set_key(3, On).unwrap();
        assert_eq!(s.register(&mut h), Ok(false));
        assert_eq!(s.register(&mut h), Ok(true));
    }

    #[test]
    fn id_and_dirty_change_crc() {
        let mut h = CrcHistory::new();
        let mut s = State::new();
        let crc = s.crc();
        s.register(&mut h).unwrap();
        s.set_id(42);
        assert_ne!(s.crc(), crc);
        assert_eq!(s.register(&mut h), Ok(false));
        s.set_dirty();
        assert_eq!(s.register(&mut h), Ok(false));
        assert_eq!(s.register(&mut h), Ok(true));
    }

    #[test]
    fn oldest_entry_is_overwritten() {
        let mut h = CrcHistory::new();
        let first = State::new();
        assert_eq!(first.register(&mut h), Ok(false));
        for i in 0..HISTORY_SIZE {
            let mut t = State::new();
            t.set_key(i, On).unwrap();
            assert_eq!(t.register(&mut h), Ok(false), "i={i}");
        }
        assert_eq!(first.register(&mut h), Ok(false));
        h.reset();
        assert_eq!(first.register(&mut h), Ok(false));
    }

    // --- Ausgabe ---
    #[test]
    fn print_long() {
        let mut s = State::new();
        s.set_key(1, Blinking).unwrap();
        s.set_key(2, On).unwrap();
        let mut out = String::new();
        s.write_to(&mut out, Some("Titel"), true).unwrap();
        let lines: std::vec::Vec<&str> = out.split("\r\n").collect();
        assert_eq!(lines[0], "Titel");
        assert_eq!(lines[1], "first=0, cnt=16, ");
        assert!(lines[2].starts_with("label      =  0   1   2 "));
        assert!(lines[3].starts_with("State = OFF BL  ON  OFF "));
        assert_eq!(lines[4], "Dirty (id=0xff)");
    }
}
