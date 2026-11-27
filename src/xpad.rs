//! Tastaturen mit Entprellung, Rust-Pendant zu `xpad.h` / `xpad.c`.
//!
//! * [`XScan`]: Matrix mit `S` Spalten (Ausgänge) und `Z` Zeilen (Eingänge
//!   mit Pull-up), z.B. das 4×4-Tastenfeld (`xscan_dev`).
//! * [`EightKey`]: `N` direkt angeschlossene Tasten (`eight_dev`).
//!
//! Jede Taste wird mit [`Key`] entprellt. Wird ein Tastendruck stabil
//! erkannt, wird die zugehörige Taste im internen [`State`] mit
//! [`State::propagate`] weitergeschaltet (`Off → Blinking → On → Off`).
//! Beide Typen implementieren das Trait [`Keyboard`] (`kybd_t`).
//!
//! ## Unterschiede zu emLibC
//!
//! * Pins kommen als `embedded-hal`-Pins vom Anwender, kein globales Array.
//! * Der State wird beim *Drücken* weitergeschaltet. In C wurde mit nicht
//!   invertierten Pull-up-Eingängen faktisch beim Loslassen geschaltet.
//! * `scan` liefert das Label der neu gedrückten Taste
//!   (C: teils Bitmaske, teils Index).

use embedded_hal::delay::DelayNs;
use embedded_hal::digital::{InputPin, OutputPin};

use crate::common::{EmError, EmResult, MAX_BUTTON_CNT};
use crate::state::{MAX_STATE_CNT, State};

/// Anzahl gleicher Abtastungen (+1), bis eine Taste als stabil gilt (`STABLE_CNT`).
pub const STABLE_CNT: u8 = 5;
/// Anzahl Tasten des 8-Tasten-Pads (`EIGHT_BUTTON_CNT`).
pub const EIGHT_BUTTON_CNT: usize = 8;
/// Einschwingzeit nach dem Umschalten einer Spalte (`SETTLE_TIME_MS`).
pub const SETTLE_TIME_US: u32 = 1000;
/// Labels des 4×4-Tastenfelds, Index = `spalte + zeile * 4`.
pub const XSCAN_LABELS: [u8; MAX_STATE_CNT] = *b"123A456B789C0FED";
/// Labels des 8-Tasten-Pads.
pub const EIGHT_LABELS: [u8; MAX_STATE_CNT] = *b"12345678\0\0\0\0\0\0\0\0";

// ---------------------------------------------------------------------------
// Entprellung
// ---------------------------------------------------------------------------

/// Entprellzustand einer Taste (`mkey_t`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Key {
    last: bool,
    current: bool,
    unstable: bool,
    cnt: u8,
    stable: bool,
}

impl Key {
    /// Nicht gedrückte, stabile Taste.
    pub const fn new() -> Self {
        Self {
            last: false,
            current: false,
            unstable: false,
            cnt: 0,
            stable: false,
        }
    }

    /// Verarbeitet eine Abtastung (`xpad_update_key`).
    ///
    /// Liefert `Some(pressed)`, sobald nach einer Änderung mehr als
    /// [`STABLE_CNT`] gleiche Abtastungen gefolgt sind, sonst `None`.
    pub fn update(&mut self, pressed: bool) -> Option<bool> {
        self.current = pressed;
        self.unstable |= self.current != self.last;
        if self.unstable {
            if self.current == self.last {
                self.cnt = self.cnt.saturating_add(1);
            } else {
                self.cnt = 0;
            }
        }
        let mut event = None;
        if self.cnt > STABLE_CNT {
            self.unstable = false;
            self.stable = pressed;
            self.cnt = 0;
            event = Some(pressed);
        }
        self.last = self.current;
        event
    }

    /// Entprellter Zustand.
    pub const fn is_pressed(&self) -> bool {
        self.stable
    }
}

// ---------------------------------------------------------------------------
// Keyboard-Trait (kybd_t)
// ---------------------------------------------------------------------------

/// Art der Tastatur (`dev_type_e`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyboardType {
    /// Tastenmatrix.
    XScan,
    /// Direkt angeschlossene Tasten.
    EightKey,
    /// Eingabe über das serielle Terminal (`serial::SerialCore`).
    Terminal,
}

/// Gemeinsame Schnittstelle aller Tastaturen (`kybd_t`).
pub trait Keyboard {
    /// Art der Tastatur.
    fn kind(&self) -> KeyboardType;

    /// Tastatur einmal abtasten. Liefert das Label einer neu gedrückten Taste.
    fn scan<D: DelayNs>(&mut self, delay: &mut D) -> EmResult<Option<u8>>;

    /// Interner State.
    fn state(&self) -> &State;

    /// Interner State (veränderbar).
    fn state_mut(&mut self) -> &mut State;

    /// Alle Tasten auf `Off` (`reset`).
    fn reset(&mut self) {
        self.state_mut().reset();
    }

    /// Kopiert Tasten und Labels in `out`; `out` wird dirty, wenn sich eine
    /// Taste ändert (`state`).
    fn state_into(&self, out: &mut State) -> EmResult {
        let me = self.state();
        for (o, i) in out.range().zip(me.range()) {
            out.set_key(o, me.key(i)?)?;
            out.set_label(o, me.label(i).unwrap_or(b' '))?;
        }
        Ok(())
    }

    /// Übernimmt Bereich und Tasten von `from` (`set_state`).
    fn set_state(&mut self, from: &State) {
        self.state_mut().set_state(from);
    }

    /// Differenz `reference → intern` nach `diff` (`diff`).
    fn diff(&self, reference: &State, diff: &mut State) -> EmResult<bool> {
        reference.diff(self.state(), diff)
    }

    /// Addiert `add` zum internen State (`add`).
    fn add(&mut self, add: &State) -> EmResult<bool> {
        self.state_mut().add(add)
    }

    /// Dirty-Flag des internen States (`isdirty`).
    fn is_dirty(&self) -> bool {
        self.state().is_dirty()
    }

    /// Löscht das Dirty-Flag (`undirty`).
    fn undirty(&mut self) {
        self.state_mut().set_undirty();
    }
}

/// Tasten und State, gemeinsam für beide Tastaturtypen.
#[derive(Debug, Clone)]
struct Keys {
    keys: [Key; MAX_BUTTON_CNT],
    state: State,
    active_low: bool,
}

impl Keys {
    fn new(labels: &[u8; MAX_STATE_CNT], cnt: usize) -> EmResult<Self> {
        let mut state = State::new();
        state.set_labels(labels);
        state.set_range(0, cnt as u8)?;
        Ok(Self {
            keys: [Key::new(); MAX_BUTTON_CNT],
            state,
            active_low: true,
        })
    }

    /// Verarbeitet den Pegel der Taste `idx` und liefert bei einem neuen
    /// Tastendruck deren Label.
    fn sample(&mut self, idx: usize, level_high: bool) -> Option<u8> {
        let pressed = level_high != self.active_low;
        if self.keys.get_mut(idx)?.update(pressed) == Some(true) {
            self.state.propagate(idx).ok()?;
            return self.state.label(idx);
        }
        None
    }
}

// ---------------------------------------------------------------------------
// XScan: Tastenmatrix
// ---------------------------------------------------------------------------

/// Tastenmatrix mit `S` Spalten-Ausgängen und `Z` Zeilen-Eingängen.
///
/// Zum Abtasten wird jeweils eine Spalte auf low gezogen; eine gedrückte
/// Taste zieht dann ihre Zeile (mit Pull-up) ebenfalls auf low. Der Index
/// einer Taste ist `spalte + zeile * S`.
pub struct XScan<O, I, const S: usize, const Z: usize> {
    spalten: [O; S],
    zeilen: [I; Z],
    keys: Keys,
    settle_us: u32,
}

impl<O: OutputPin, I: InputPin, const S: usize, const Z: usize> XScan<O, I, S, Z> {
    /// Neue Matrix mit den Labels [`XSCAN_LABELS`] (`xpad_init(XSCAN)`).
    /// Alle Spalten werden auf high gesetzt.
    pub fn new(spalten: [O; S], zeilen: [I; Z]) -> EmResult<Self> {
        Self::with_labels(spalten, zeilen, &XSCAN_LABELS)
    }

    /// Wie [`new`](Self::new), aber mit eigenen Labels.
    pub fn with_labels(
        mut spalten: [O; S],
        zeilen: [I; Z],
        labels: &[u8; MAX_STATE_CNT],
    ) -> EmResult<Self> {
        if S * Z > MAX_STATE_CNT {
            return Err(EmError::OutOfRange);
        }
        for s in spalten.iter_mut() {
            s.set_high().map_err(|_| EmError::Io)?;
        }
        Ok(Self {
            spalten,
            zeilen,
            keys: Keys::new(labels, S * Z)?,
            settle_us: SETTLE_TIME_US,
        })
    }

    /// Setzt die Einschwingzeit pro Spalte.
    pub fn set_settle_time_us(&mut self, us: u32) {
        self.settle_us = us;
    }

    /// Entprellter Zustand der Taste in `zeile`/`spalte`.
    pub fn is_pressed(&self, zeile: usize, spalte: usize) -> bool {
        self.keys
            .keys
            .get(spalte + zeile * S)
            .is_some_and(Key::is_pressed)
    }

    /// Gibt die Pins zurück.
    pub fn release(self) -> ([O; S], [I; Z]) {
        (self.spalten, self.zeilen)
    }
}

impl<O: OutputPin, I: InputPin, const S: usize, const Z: usize> Keyboard for XScan<O, I, S, Z> {
    fn kind(&self) -> KeyboardType {
        KeyboardType::XScan
    }

    /// Tastet alle Spalten ab (`xpad_spalten_scan`).
    fn scan<D: DelayNs>(&mut self, delay: &mut D) -> EmResult<Option<u8>> {
        let mut result = None;
        for s in 0..S {
            self.spalten[s].set_low().map_err(|_| EmError::Io)?;
            delay.delay_us(self.settle_us);
            for z in 0..Z {
                let high = self.zeilen[z].is_high().map_err(|_| EmError::Io)?;
                if let Some(lbl) = self.keys.sample(s + z * S, high) {
                    result.get_or_insert(lbl);
                }
            }
            self.spalten[s].set_high().map_err(|_| EmError::Io)?;
        }
        Ok(result)
    }

    fn state(&self) -> &State {
        &self.keys.state
    }

    fn state_mut(&mut self) -> &mut State {
        &mut self.keys.state
    }
}

// ---------------------------------------------------------------------------
// EightKey: direkt angeschlossene Tasten
// ---------------------------------------------------------------------------

/// `N` direkt angeschlossene Tasten gegen GND (Eingänge mit Pull-up).
pub struct EightKey<I, const N: usize = EIGHT_BUTTON_CNT> {
    pins: [I; N],
    keys: Keys,
}

impl<I: InputPin, const N: usize> EightKey<I, N> {
    /// Neues Tastenpad mit den Labels [`EIGHT_LABELS`] (`xpad_init(EIGHTKEY)`).
    pub fn new(pins: [I; N]) -> EmResult<Self> {
        Self::with_labels(pins, &EIGHT_LABELS)
    }

    /// Wie [`new`](Self::new), aber mit eigenen Labels.
    pub fn with_labels(pins: [I; N], labels: &[u8; MAX_STATE_CNT]) -> EmResult<Self> {
        if N > MAX_STATE_CNT {
            return Err(EmError::OutOfRange);
        }
        Ok(Self {
            pins,
            keys: Keys::new(labels, N)?,
        })
    }

    /// Legt fest, ob eine gedrückte Taste low (Standard) oder high liefert.
    pub fn set_active_low(&mut self, active_low: bool) {
        self.keys.active_low = active_low;
    }

    /// Entprellter Zustand der Taste `idx`.
    pub fn is_pressed(&self, idx: usize) -> bool {
        self.keys.keys.get(idx).is_some_and(Key::is_pressed)
    }

    /// Gibt die Pins zurück.
    pub fn release(self) -> [I; N] {
        self.pins
    }
}

impl<I: InputPin, const N: usize> Keyboard for EightKey<I, N> {
    fn kind(&self) -> KeyboardType {
        KeyboardType::EightKey
    }

    /// Tastet alle Tasten ab (`xpad_eight_scan`). `delay` wird nicht benutzt.
    fn scan<D: DelayNs>(&mut self, _delay: &mut D) -> EmResult<Option<u8>> {
        let mut result = None;
        for (i, pin) in self.pins.iter_mut().enumerate() {
            let high = pin.is_high().map_err(|_| EmError::Io)?;
            if let Some(lbl) = self.keys.sample(i, high) {
                result.get_or_insert(lbl);
            }
        }
        Ok(result)
    }

    fn state(&self) -> &State {
        &self.keys.state
    }

    fn state_mut(&mut self) -> &mut State {
        &mut self.keys.state
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use core::convert::Infallible;
    use std::cell::Cell;
    use std::rc::Rc;

    use embedded_hal::digital::ErrorType;

    use super::*;
    use crate::gpio::mock::*;
    use crate::state::KeyState;

    #[test]
    fn key_debounce() {
        let mut k = Key::new();
        // Prellen: kein Ereignis
        for lvl in [true, false, true, false] {
            assert_eq!(k.update(lvl), None);
        }
        // 1 Wechsel + STABLE_CNT + 1 gleiche Abtastungen
        assert_eq!(k.update(true), None);
        for _ in 0..STABLE_CNT {
            assert_eq!(k.update(true), None);
        }
        assert_eq!(k.update(true), Some(true));
        assert!(k.is_pressed());
        assert_eq!(k.update(true), None); // kein weiteres Ereignis
        for _ in 0..=STABLE_CNT {
            assert_eq!(k.update(false), None);
        }
        assert_eq!(k.update(false), Some(false));
        assert!(!k.is_pressed());
    }

    #[test]
    fn eight_key_press_propagates() {
        let m = pins::<8>();
        m.iter().for_each(|p| p.set(true)); // Pull-up: nicht gedrückt
        let mut kb = EightKey::new(m.clone()).unwrap();
        assert_eq!(kb.state().cnt(), 8);
        m[2].set(false); // Taste '3' drücken
        let mut got = None;
        for _ in 0..10 {
            if let Some(l) = kb.scan(&mut NoDelay).unwrap() {
                got = Some(l);
            }
        }
        assert_eq!(got, Some(b'3'));
        assert!(kb.is_pressed(2));
        assert_eq!(kb.state().key(2), Ok(KeyState::Blinking));
        assert!(kb.is_dirty());
        // Loslassen schaltet nicht weiter
        m[2].set(true);
        for _ in 0..10 {
            assert_eq!(kb.scan(&mut NoDelay).unwrap(), None);
        }
        assert_eq!(kb.state().key(2), Ok(KeyState::Blinking));
    }

    /// Zeilen-Eingang einer simulierten 4×4-Matrix: low, wenn in einer auf
    /// low gezogenen Spalte eine Taste dieser Zeile gedrückt ist.
    struct RowPin {
        z: usize,
        cols: [MockPin; 4],
        pressed: Rc<Cell<u16>>,
    }
    impl ErrorType for RowPin {
        type Error = Infallible;
    }
    impl InputPin for RowPin {
        fn is_high(&mut self) -> Result<bool, Infallible> {
            let low = (0..4)
                .any(|s| !self.cols[s].high() && self.pressed.get() & (1 << (s + 4 * self.z)) != 0);
            Ok(!low)
        }
        fn is_low(&mut self) -> Result<bool, Infallible> {
            self.is_high().map(|h| !h)
        }
    }

    #[test]
    fn xscan_matrix() {
        let cols = pins::<4>();
        let pressed = Rc::new(Cell::new(0u16));
        let rows: [RowPin; 4] = core::array::from_fn(|z| RowPin {
            z,
            cols: cols.clone(),
            pressed: pressed.clone(),
        });
        let mut kb = XScan::new(cols.clone(), rows).unwrap();
        assert!(cols.iter().all(MockPin::high));

        // Zeile 2, Spalte 1 → Index 9 → Label '8'
        pressed.set(1 << 9);
        let mut got = None;
        for _ in 0..10 {
            if let Some(l) = kb.scan(&mut NoDelay).unwrap() {
                got = Some(l);
            }
        }
        assert_eq!(got, Some(b'8'));
        assert!(kb.is_pressed(2, 1));
        assert!(!kb.is_pressed(1, 2));
        assert_eq!(kb.state().key(9), Ok(KeyState::Blinking));
        assert_eq!(kb.state().get_u32(), 1 << 18);

        // State nach aussen kopieren
        let mut out = State::new();
        out.set_labels(&[b'?'; MAX_STATE_CNT]);
        kb.state_into(&mut out).unwrap();
        assert!(out.is_same(kb.state()));
        assert_eq!(out.labels(), &XSCAN_LABELS);
        assert!(out.is_dirty());
        kb.reset();
        assert_eq!(kb.state().get_u32(), 0);
    }
}
