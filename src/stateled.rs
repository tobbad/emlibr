//! LED-Zeile zur Anzeige eines [`State`], Rust-Pendant zu `stateled.h` / `stateled.c`.
//!
//! Eine [`StateLed`] besitzt einen [`LedPort`] mit `N` LEDs. Pro Aufruf von
//! [`show`](StateLed::show) bzw. [`update`](StateLed::update) läuft ein
//! interner Zähler modulo `cycle_size` weiter; daraus werden Blinken und
//! Lauflicht abgeleitet. Die Funktionen werden also typischerweise
//! periodisch (z.B. aus einem Timer oder der Hauptschleife) aufgerufen.
//!
//! ## Unterschiede zu emLibC
//!
//! * Statt eines globalen Singletons mit Handle (`dev_handle_t`) ist jede
//!   `StateLed` ein eigenes Objekt; die Pin-Belegung kommt vom Anwender.
//! * Der anzuzeigende `State` wird bei jedem [`show`](StateLed::show)
//!   übergeben statt als Zeiger gespeichert. Ändert er sich, wird er sofort
//!   angezeigt (C: erst beim nächsten Aufruf).
//! * [`update`](StateLed::update) liefert `true`, nachdem das Lauflicht
//!   `bli_cnt` Runden über alle LEDs gelaufen ist. In C wurde der Zähler bei
//!   jedem Aufruf zurückgesetzt, und der Fehlerzweig war unerreichbar.

use embedded_hal::delay::DelayNs;
use embedded_hal::digital::OutputPin;

use crate::common::{EmResult, SystemState};
use crate::gpio::LedPort;
use crate::state::{KeyState, MAX_STATE_CNT, State};

/// Dauer pro LED beim Lauflicht in [`StateLed::walking`] (`INIT_LED_TIME`).
pub const INIT_LED_TIME_MS: u32 = 100;

/// Bedeutung der LEDs im Normalbetrieb (`stateled_e`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum StateLedPin {
    /// Daten 0.
    Led0 = 0,
    /// Daten 1.
    Led1,
    /// Daten 2.
    Led2,
    /// Daten 3.
    Led3,
    /// Slot-Toggle.
    Led4,
    /// Cycle-Toggle.
    Led5,
    /// 1 bei aktivem TX.
    Led6,
    /// 1 bei aktivem RX.
    Led7,
    /// Fehler.
    Fehler,
    /// Normal.
    Normal,
}

/// Bedeutung der LEDs im Debug-Betrieb (`dstateled_e`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum DebugLedPin {
    /// Daten 0.
    Data0 = 0,
    /// Daten 1.
    Data1,
    /// Daten 2.
    Data2,
    /// Daten 3.
    Data3,
    /// Subslot-Toggle.
    SubSlotToggle,
    /// Slot-Toggle.
    SlotToggle,
    /// Cycle-Toggle.
    CycleToggle,
    /// 1 bei aktivem TX.
    TxToggle,
    /// 1 bei aktivem RX.
    RxToggle,
    /// 0→1→0 bei Cycle-Update.
    CycleUpd,
}

impl From<StateLedPin> for usize {
    fn from(p: StateLedPin) -> usize {
        p as usize
    }
}

impl From<DebugLedPin> for usize {
    fn from(p: DebugLedPin) -> usize {
        p as usize
    }
}

/// LED-Zeile, die einen [`State`] anzeigt (`led_line_t`).
#[derive(Debug)]
pub struct StateLed<P, const N: usize> {
    port: LedPort<P, N>,
    lstate: State,
    cycle_size: u16,
    cnt: u16,
    walk_cnt: u16,
    walk_target: u16,
    iter_idx: usize,
}

impl<P: OutputPin, const N: usize> StateLed<P, N> {
    /// Neue LED-Zeile (`stateled_init`, ohne das Lauflicht).
    ///
    /// * `cycle_size`: Anzahl Aufrufe pro Blink-/Lauflicht-Schritt (min. 1).
    /// * `bli_cnt`: Anzahl Lauflicht-Runden bis [`update`](Self::update)
    ///   `true` liefert.
    pub fn new(port: LedPort<P, N>, cycle_size: u16, bli_cnt: u8) -> Self {
        Self {
            port,
            lstate: State::new(),
            cycle_size: cycle_size.max(1),
            cnt: 0,
            walk_cnt: 0,
            walk_target: (bli_cnt as u16 * N as u16).max(1),
            iter_idx: 0,
        }
    }

    /// Zugriff auf den Port.
    pub fn port(&mut self) -> &mut LedPort<P, N> {
        &mut self.port
    }

    /// Zuletzt angezeigter State.
    pub fn shown_state(&self) -> &State {
        &self.lstate
    }

    /// Gibt den Port zurück (`stateled_deinit`).
    pub fn release(self) -> LedPort<P, N> {
        self.port
    }

    /// Schaltet jede LED nacheinander für [`INIT_LED_TIME_MS`] ein (`stateled_walking`).
    pub fn walking<D: DelayNs>(&mut self, delay: &mut D) -> EmResult {
        for i in 0..N {
            self.on(i)?;
            delay.delay_ms(INIT_LED_TIME_MS);
            self.off(i)?;
        }
        Ok(())
    }

    /// Invertiert die Polarität aller LEDs (`stateled_toggle_polarity`).
    pub fn toggle_polarity(&mut self) -> EmResult {
        self.port.toggle_polarity()
    }

    /// Setzt die Maske für [`set`](Self::set) (`stateled_set_mask`).
    pub fn set_mask(&mut self, mask: u16) -> EmResult {
        self.port.set_mask(mask)
    }

    /// Gibt `val` auf die LEDs in der Maske aus (`stateled_set`).
    pub fn set(&mut self, val: u16) -> EmResult {
        self.port.set(val)
    }

    /// Schaltet alle LEDs um (`stateled_toggle_port`).
    pub fn toggle_port(&mut self) -> EmResult {
        self.port.toggle()
    }

    /// Schaltet LED `led` um (`stateled_toggle_pin`).
    pub fn toggle_pin(&mut self, led: impl Into<usize>) -> EmResult {
        self.port.pin(led.into())?.toggle()
    }

    /// Schaltet LED `led` zweimal um, erzeugt also einen kurzen Puls
    /// (`stateled_dtoggle_pin`).
    pub fn dtoggle_pin(&mut self, led: impl Into<usize>) -> EmResult {
        let pin = self.port.pin(led.into())?;
        pin.toggle()?;
        pin.toggle()
    }

    /// Schaltet LED `led` ein (`stateled_on`).
    pub fn on(&mut self, led: impl Into<usize>) -> EmResult {
        self.port.pin(led.into())?.write(true)
    }

    /// Schaltet LED `led` aus (`stateled_off`).
    pub fn off(&mut self, led: impl Into<usize>) -> EmResult {
        self.port.pin(led.into())?.write(false)
    }

    /// Schaltet alle LEDs aus (`stateled_all_off`).
    pub fn all_off(&mut self) -> EmResult {
        (0..N).try_for_each(|i| self.off(i))
    }

    /// Ein Schritt Lauflicht: vorherige LED aus, nächste umschalten
    /// (`stateled_iterate`).
    pub fn iterate(&mut self) -> EmResult {
        if N == 0 {
            return Ok(());
        }
        let last = self.iter_idx;
        self.iter_idx = (self.iter_idx + 1) % N;
        self.off(last)?;
        self.toggle_pin(self.iter_idx)
    }

    fn tick(&mut self) {
        self.cnt = (self.cnt + 1) % self.cycle_size;
    }

    /// Zeigt `state` auf den LEDs an (`stateled_show`).
    ///
    /// LED `i` zeigt die Taste `state.first() + i`: `On` = ein, `Off` = aus,
    /// `Blinking` = erste Hälfte von `cycle_size` ein, zweite Hälfte aus.
    /// Bei [`SystemState::SynchronizeError`] blinken alle LEDs; vor
    /// [`SystemState::Synchronize`] passiert nichts.
    pub fn show(&mut self, state: &State, sync: SystemState) -> EmResult {
        self.tick();
        let blink_on = self.cnt < self.cycle_size / 2;
        if sync == SystemState::SynchronizeError {
            if self.cnt == 0 {
                self.toggle_port()?;
            }
            return Ok(());
        }
        if sync < SystemState::Synchronize {
            return Ok(());
        }
        if self.lstate.first() != state.first() || !self.lstate.is_same(state) {
            self.lstate = state.clone();
        }
        for i in 0..N {
            let nr = i + self.lstate.first() as usize;
            if nr >= MAX_STATE_CNT {
                break;
            }
            let on = match self.lstate.key(nr)? {
                KeyState::On => true,
                KeyState::Off => false,
                KeyState::Blinking => blink_on,
            };
            self.port.pin(i)?.write(on)?;
        }
        Ok(())
    }

    /// Lauflicht während der Synchronisation (`stateled_update`).
    ///
    /// Ab [`SystemState::Synchronize`] wird alle `cycle_size` Aufrufe ein
    /// Schritt [`iterate`](Self::iterate) gemacht. Nach `bli_cnt` Runden über
    /// alle LEDs wird LED 0 ausgeschaltet und `true` geliefert. Bei
    /// [`SystemState::SynchronizeError`] blinken alle LEDs.
    pub fn update(&mut self, sync: SystemState) -> EmResult<bool> {
        self.tick();
        match sync {
            SystemState::SynchronizeError => {
                if self.cnt == 0 {
                    self.toggle_port()?;
                }
            }
            s if s >= SystemState::Synchronize => {
                if self.cnt == 0 {
                    self.iterate()?;
                    self.walk_cnt += 1;
                }
                if self.walk_cnt >= self.walk_target {
                    self.off(0usize)?;
                    self.walk_cnt = 0;
                    return Ok(true);
                }
            }
            _ => {}
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::EmError;
    use crate::gpio::LedPin;
    use crate::gpio::mock::*;

    fn setup<const N: usize>(cycle: u16, bli: u8) -> ([MockPin; N], StateLed<MockPin, N>) {
        let m = pins::<N>();
        let port = LedPort::new(m.clone().map(|p| LedPin::new(p, false, false).unwrap()));
        (m, StateLed::new(port, cycle, bli))
    }

    fn levels(m: &[MockPin]) -> std::vec::Vec<bool> {
        m.iter().map(MockPin::high).collect()
    }

    #[test]
    fn on_off_toggle() {
        let (m, mut led) = setup::<4>(4, 1);
        led.on(StateLedPin::Led2).unwrap();
        assert_eq!(levels(&m), [false, false, true, false]);
        led.toggle_port().unwrap();
        assert_eq!(levels(&m), [true, true, false, true]);
        led.all_off().unwrap();
        assert_eq!(levels(&m), [false; 4]);
        led.dtoggle_pin(1usize).unwrap();
        assert_eq!(levels(&m), [false; 4]);
        assert_eq!(led.on(4usize), Err(EmError::OutOfRange));
    }

    #[test]
    fn walking_leaves_all_off() {
        let (m, mut led) = setup::<3>(4, 1);
        led.walking(&mut NoDelay).unwrap();
        assert_eq!(levels(&m), [false; 3]);
    }

    #[test]
    fn show_state() {
        let (m, mut led) = setup::<4>(4, 1);
        let mut s = State::new();
        s.set_key(0, KeyState::On).unwrap();
        s.set_key(1, KeyState::Blinking).unwrap();
        // Vor der Synchronisation passiert nichts (der Zähler läuft aber: cnt = 1).
        led.show(&s, SystemState::SyncReset).unwrap();
        assert_eq!(levels(&m), [false; 4]);
        // cnt = 2 → zweite Hälfte → Blinken aus
        led.show(&s, SystemState::Synchronize).unwrap();
        assert_eq!(levels(&m), [true, false, false, false]);
        // cnt = 3 → weiterhin aus
        led.show(&s, SystemState::Synchronize).unwrap();
        assert_eq!(levels(&m), [true, false, false, false]);
        // cnt = 0 → erste Hälfte → Blinken an; neuer State wird sofort übernommen
        s.set_key(3, KeyState::On).unwrap();
        led.show(&s, SystemState::SynchronizeReady).unwrap();
        assert_eq!(levels(&m), [true, true, false, true]);
    }

    #[test]
    fn show_with_offset() {
        let (m, mut led) = setup::<2>(2, 1);
        let mut s = State::new();
        s.set_key(5, KeyState::On).unwrap();
        s.set_range(4, 4).unwrap();
        led.show(&s, SystemState::SynchronizeLocked).unwrap();
        assert_eq!(levels(&m), [false, true]);
    }

    #[test]
    fn error_blinks_all() {
        let (m, mut led) = setup::<3>(2, 1);
        led.show(&State::new(), SystemState::SynchronizeError)
            .unwrap(); // cnt 1
        assert_eq!(levels(&m), [false; 3]);
        led.show(&State::new(), SystemState::SynchronizeError)
            .unwrap(); // cnt 0
        assert_eq!(levels(&m), [true; 3]);
        led.update(SystemState::SynchronizeError).unwrap(); // cnt 1
        led.update(SystemState::SynchronizeError).unwrap(); // cnt 0
        assert_eq!(levels(&m), [false; 3]);
    }

    #[test]
    fn update_walks_and_reports_round() {
        let (m, mut led) = setup::<3>(1, 1); // jeder Aufruf ein Schritt
        assert_eq!(led.update(SystemState::Synchronize), Ok(false));
        assert_eq!(levels(&m), [false, true, false]);
        assert_eq!(led.update(SystemState::Synchronize), Ok(false));
        assert_eq!(levels(&m), [false, false, true]);
        assert_eq!(led.update(SystemState::Synchronize), Ok(true)); // 3 Schritte = 1 Runde
        assert_eq!(levels(&m), [false, false, false]);
        assert_eq!(led.update(SystemState::SyncReset), Ok(false));
    }
}
