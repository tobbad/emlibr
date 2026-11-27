//! Zeitschlitz-Zyklus mit Master/Slave-Rolle, Rust-Pendant zu `cycle.h` / `cycle.c`.
//!
//! Ein Rahmenzyklus besteht aus [`CYCLE_SLOT_CNT`] Slots zu je
//! [`CYCLE_SUB_SLOT_CNT`] Sub-Slots, zusammen [`CYCLE_MODULO`] (256) Ticks.
//! Die Position steckt in `sub_slot`: oberes Nibble = Slot, unteres Nibble =
//! Sub-Slot (z.B. `0xDF` → Slot 13, Sub-Slot 15). [`Cycle::increment`] wird
//! einmal pro Sub-Slot aufgerufen, typischerweise aus einem Timer-Interrupt;
//! nach jedem Durchlauf über alle Slots zählt [`Cycle::cycle`] eins weiter.
//!
//! Synchronisation zwischen Geräten:
//!
//! * Jedes Gerät hat einen eigenen Slot ([`set_my_slot`](Cycle::set_my_slot),
//!   ungerade 1..15, siehe [`check_slot`]).
//! * Die Rolle ([`DevRole`]) wird einmal mit [`set_role`](Cycle::set_role)
//!   gesetzt. Danach übernimmt [`set_slot`](Cycle::set_slot) beim Empfang
//!   eines Frames aus Slot `rx_slot` die Phase:
//!   * **Master**: einmaliger Claim, springt beim nächsten Tick an den Anfang
//!     des eigenen Slots.
//!   * **Slave**: übernimmt beim ersten Frame `rx_slot` als Master und zieht
//!     bei jedem weiteren Frame des Masters die Phase nach
//!     (`rx_slot * 16 + rx_ss`).
//! * Der Sprung wird vorgemerkt und erst im nächsten
//!   [`increment`](Cycle::increment) ausgeführt, ebenso ein mit
//!   [`set_state`](Cycle::set_state) gesetzter [`SystemState`].
//! * Watchdog: Ein Slave, der [`CYCLE_SLAVE_LOOSE_CYCLE_CNT`] Rahmenzyklen
//!   nichts von seinem Master hört, verliert seine Rolle.
//!
//! ```
//! use emlibr::common::SystemState;
//! use emlibr::cycle::{Cycle, DevRole};
//!
//! let mut c = Cycle::new(-5, -2, 3, 12); // tx_ss, rx_ss, postrx, Keep-Alive
//! c.set_state(SystemState::Synchronize).unwrap();
//! c.increment();                          // übernimmt den Zustand
//! c.set_role(DevRole::Slave).unwrap();
//! c.set_slot(5).unwrap();                 // Frame vom Master in Slot 5
//! c.increment();
//! assert_eq!(c.sub_slot(), 5 * 16 - 2 + 1);
//! assert_eq!(c.master(), Some(5));
//! ```
//!
//! ## Unterschiede zu emLibC
//!
//! * Keine globalen Variablen `cycle`/`mcycle` und kein Timer-Handle: der
//!   Anwender besitzt den [`Cycle`] (z.B. in einem `critical_section::Mutex`)
//!   und ruft [`increment`](Cycle::increment) aus seinem Timer auf.
//! * Das LED-Debugging (`stateled_dtoggle_pin(..., cycle_upd)`,
//!   `OPTION_SHOW_TIMING`) und die Abfrage `rb_system.doSend` in
//!   `cycle_doSend` gehören zur Anwendung und fehlen;
//!   [`sync_applied`](Cycle::sync_applied) meldet den Phasensprung.
//! * `cycle_timer_add` (in C deaktiviert) und `cycle_master_seen` (in C nur
//!   deklariert) fehlen; `set_slot` hat keinen ungenutzten `isKa`-Parameter.
//! * Slots werden als `Option<u8>` geliefert statt `SLOT_NOT_SET` (-1).
//! * `set_idx` liefert bei gültigem Index `Ok` (C: immer `EM_ERR`),
//!   `set_master` bei ungültigem Slot `Err` (C: den Slot).
//! * Die Sub-Slot-Messung meldet einen Überlauf des Zählers als `None` und
//!   setzt den Fehler beim TX-Zähler korrekt für TX (C: RX).
//! * Der Text aus `cycle_text_char`/`cycle_text_print(_s)` wird mit
//!   [`write_text`](Cycle::write_text) auf einen `fmt::Write` geschrieben.

use core::fmt;

use crate::common::{CYCLE_POSITION, EmError, EmResult, IDX_NA, NL, SystemState};

/// Zweierpotenz der Sub-Slots pro Slot (`CYCLE_SUB_SLOT_POW2`).
pub const CYCLE_SUB_SLOT_POW2: u8 = 4;
/// Sub-Slots pro Slot (`CYCLE_SUB_SLOT_CNT`).
pub const CYCLE_SUB_SLOT_CNT: u8 = 1 << CYCLE_SUB_SLOT_POW2;
/// Maske des Sub-Slots in `sub_slot` (`CYCLE_SUB_SLOT_MASK`).
pub const CYCLE_SUB_SLOT_MASK: u8 = CYCLE_SUB_SLOT_CNT - 1;
/// Zweierpotenz der Slots pro Zyklus (`CYCLE_SLOT_POW2`).
pub const CYCLE_SLOT_POW2: u8 = 4;
/// Slots pro Zyklus (`CYCLE_SLOT_CNT`).
pub const CYCLE_SLOT_CNT: u8 = 1 << CYCLE_SLOT_POW2;
/// Maske des Slots (`CYCLE_SLOT_MASK`).
pub const CYCLE_SLOT_MASK: u8 = CYCLE_SLOT_CNT - 1;
/// Position des Slots in `sub_slot` (`CYCLE_SLOT_SHIFT`).
pub const CYCLE_SLOT_SHIFT: u8 = CYCLE_SLOT_POW2;
/// Sub-Slots pro Rahmenzyklus (`CYCLE_MODULO`).
pub const CYCLE_MODULO: u16 = CYCLE_SUB_SLOT_CNT as u16 * CYCLE_SLOT_CNT as u16;
/// Halber Ring (`CYCLE_MODULO_HALF`).
pub const CYCLE_MODULO_HALF: u16 = CYCLE_MODULO / 2;
/// Grösster Betrag von [`Cycle::difference`].
pub const CYCLE_DIFF_MAX: i16 = (CYCLE_MODULO as i16 - CYCLE_SUB_SLOT_CNT as i16) / 2;
/// Keep-Alive-Periode des Masters in Rahmenzyklen (`CYCLE_MASTER_KEEP_ALIVE_CYCLE_CNT`).
pub const CYCLE_MASTER_KEEP_ALIVE_CYCLE_CNT: u8 = 12;
/// Keep-Alive-Periode eines Slaves in Rahmenzyklen; zugleich Länge der
/// "einmal pro Zyklus"-Zählung (`CYCLE_SLAVE_KEEP_ALIVE_CYCLE_CNT`).
pub const CYCLE_SLAVE_KEEP_ALIVE_CYCLE_CNT: u8 = 3;
/// Faktor für [`CYCLE_MASTER_LOOSE_CYCLE_CNT`] (`CYCLE_MASTER_LOOSE`).
pub const CYCLE_MASTER_LOOSE: u16 = 8;
/// Watchdog-Budget eines Masters in Rahmenzyklen (`CYCLE_MASTER_LOOSE_CYCLE_CNT`).
pub const CYCLE_MASTER_LOOSE_CYCLE_CNT: u16 =
    CYCLE_MASTER_LOOSE * CYCLE_MASTER_KEEP_ALIVE_CYCLE_CNT as u16;
/// Watchdog-Budget eines Slaves in Rahmenzyklen (`CYCLE_SLAVE_LOOSE_CYCLE_CNT`):
/// muss mehrere Keep-Alives des Masters überdauern.
pub const CYCLE_SLAVE_LOOSE_CYCLE_CNT: u16 = 3 * CYCLE_MASTER_KEEP_ALIVE_CYCLE_CNT as u16;

/// Slot aus einer gepackten Position (`CYCLE_ACT_SLOT_N`).
pub const fn act_slot_n(ss: u8) -> u8 {
    (ss >> CYCLE_SLOT_SHIFT) & CYCLE_SLOT_MASK
}

/// Sub-Slot aus einer gepackten Position (`CYCLE_ACT_SUB_SLOT_N`).
pub const fn act_sub_slot_n(ss: u8) -> u8 {
    ss & CYCLE_SUB_SLOT_MASK
}

/// Prüft eine Slot-Nummer (`cycle_check_slot`): gültig sind die ungeraden
/// Slots 1..15.
pub const fn check_slot(slot: i8) -> Option<u8> {
    if slot > 0 && slot <= CYCLE_SLOT_CNT as i8 && slot % 2 == 1 {
        Some(slot as u8)
    } else {
        None
    }
}

/// Rolle eines Geräts (`dev_role_e`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum DevRole {
    /// Noch keine Rolle.
    #[default]
    NotSet = 0,
    /// Folgt der Phase des Masters.
    Slave = 1,
    /// Zeitreferenz des Netzes.
    Master = 2,
}

impl DevRole {
    /// Name wie in emLibC (`cycle_role_str`).
    pub const fn as_str(self) -> &'static str {
        match self {
            DevRole::Slave => "SLAVE ",
            DevRole::Master => "MASTER",
            DevRole::NotSet => IDX_NA,
        }
    }
}

/// Richtung einer Sub-Slot-Messung (`cycle_measure_e`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Measure {
    /// Senden.
    RadioTx = 0,
    /// Empfangen.
    RadioRx = 1,
}

const RADIO_CNT: usize = 2;

/// Zeitschlitz-Zyklus eines Geräts (`cycle_t`).
#[derive(Debug, Clone)]
pub struct Cycle {
    sub_slot: u8,
    psub_slot: u8,
    sync_state: SystemState,
    psync_state: SystemState,
    act_slot: u8,
    l_slot: Option<u8>,
    s_slot: u8,
    cycle: u16,
    lcycle: u16,
    cycle_is_set: bool,
    slot: Option<u8>,
    master: Option<u8>,
    is_slave: bool,
    is_master: bool,
    master_age: u16,
    slave_age: u16,
    tx_ss: i8,
    rx_ss: i8,
    postrx: u8,
    role: DevRole,
    ka_cnt: u8,
    ka_left: u8,
    ss_cnt: [u16; RADIO_CNT],
    do_measure: [bool; RADIO_CNT],
    cnt_error: [bool; RADIO_CNT],
    idx: u8,
    set: bool,
    sync_applied: bool,
}

impl Cycle {
    /// Neuer Zyklus (`cycle_init`).
    ///
    /// * `tx_ss`: Sende-Offset in Sub-Slots relativ zum eigenen Slot (meist negativ).
    /// * `rx_ss`: Empfangs-Offset: auf diesen Sub-Slot relativ zum Slot des
    ///   Senders wird beim Synchronisieren gesprungen.
    /// * `postrx`: Sub-Slots nach dem Empfang (nur gespeichert).
    /// * `ka_cnt`: Startwert des Keep-Alive-Zählers.
    pub const fn new(tx_ss: i8, rx_ss: i8, postrx: u8, ka_cnt: u8) -> Self {
        Self {
            sub_slot: 0,
            psub_slot: 0,
            sync_state: SystemState::SyncReset,
            psync_state: SystemState::SyncReset,
            act_slot: 0,
            l_slot: None,
            s_slot: 0,
            cycle: u16::MAX,
            lcycle: u16::MAX, // kein Altern vor dem ersten echten Zyklus
            cycle_is_set: false,
            slot: None,
            master: None,
            is_slave: false,
            is_master: false,
            master_age: 0,
            slave_age: 0,
            tx_ss,
            rx_ss,
            postrx,
            role: DevRole::NotSet,
            ka_cnt,
            ka_left: ka_cnt,
            ss_cnt: [0; RADIO_CNT],
            do_measure: [false; RADIO_CNT],
            cnt_error: [false; RADIO_CNT],
            idx: 0,
            set: false,
            sync_applied: false,
        }
    }

    /// Setzt Position und Rollen-Watchdog zurück (`cycle_reset`). Eigener
    /// Slot, Rolle, Zykluszähler und Synchronisationszustand bleiben.
    pub fn reset(&mut self) {
        self.sub_slot = 0;
        self.psub_slot = 0;
        self.s_slot = 0;
        self.act_slot = 0;
        self.l_slot = None;
        self.is_master = false;
        self.is_slave = false;
        self.slave_age = 0;
        self.master_age = 0;
    }

    /// Setzt nur die Position zurück (`cycle_reset_subslot`).
    pub fn reset_subslot(&mut self) {
        self.psub_slot = 0;
        self.sub_slot = 0;
        self.s_slot = 0;
        self.act_slot = 0;
        self.l_slot = Some(0);
    }

    // --- Position --------------------------------------------------------------

    /// Gepackte Position im Zyklus (`subSlot`).
    pub const fn sub_slot(&self) -> u8 {
        self.sub_slot
    }

    /// Vorgemerkter Sprung, 0 = keiner (`psubSlot`).
    pub const fn pending_sub_slot(&self) -> u8 {
        self.psub_slot
    }

    /// Aktueller Slot (`cycle_act_slot`).
    pub const fn act_slot(&self) -> u8 {
        act_slot_n(self.sub_slot)
    }

    /// Aktueller Sub-Slot im Slot (`cycle_act_sub_slot`).
    pub const fn act_sub_slot(&self) -> u8 {
        act_sub_slot_n(self.sub_slot)
    }

    /// Rahmenzyklus-Zähler (`cycle_cycle`); `u16::MAX` bis zur ersten
    /// Synchronisation.
    pub const fn cycle(&self) -> u16 {
        self.cycle
    }

    /// Übernimmt die Position in die zwischengespeicherten Felder, sofern
    /// der eigene Slot gesetzt ist (`cycle_update`).
    pub fn update(&mut self) {
        if self.slot.is_some() {
            self.s_slot = self.act_sub_slot();
            self.act_slot = self.act_slot();
            self.l_slot = Some(act_slot_n(self.sub_slot.wrapping_sub(1)));
        }
    }

    /// Vorzeichenbehafteter Abstand in Sub-Slots von der aktuellen Position
    /// zum Fenster von `rx_slot` (`cycle_difference`): `< 0` davor, `0`
    /// innerhalb, `> 0` danach. Der kürzere Weg im Ring gewinnt, das Ergebnis
    /// liegt in `-CYCLE_DIFF_MAX ..= CYCLE_DIFF_MAX`. `rx_slot` wird maskiert.
    pub fn difference(&self, rx_slot: i8) -> i16 {
        let m = CYCLE_MODULO as i16;
        let lower = (rx_slot as u8 & CYCLE_SLOT_MASK) as i16 * CYCLE_SUB_SLOT_CNT as i16;
        let last = lower + CYCLE_SUB_SLOT_CNT as i16 - 1;
        let ss = self.sub_slot as i16;
        if (lower..=last).contains(&ss) {
            return 0;
        }
        let above = (ss - last + m) % m;
        let below = (lower - ss + m) % m;
        if above < below { above } else { -below }
    }

    // --- Takt ------------------------------------------------------------------

    /// Ein Sub-Slot-Tick (`cycle_increment`), z.B. aus dem Timer-Interrupt.
    ///
    /// Übernimmt einen vorgemerkten Zustand bzw. Sprung, lässt den
    /// Rollen-Watchdog einmal pro Rahmenzyklus altern, zählt die Position
    /// weiter und erhöht beim Übergang von Slot 15 auf 0 den Zyklus.
    pub fn increment(&mut self) {
        if self.psync_state > SystemState::SyncReset {
            self.sync_state = self.psync_state;
            self.psync_state = SystemState::SyncReset;
        }
        if self.sync_state == SystemState::Synchronize {
            self.sync_state = SystemState::SynchronizeReady;
        }
        if !self.sync_ok() {
            return;
        }
        if self.psub_slot > 0 {
            self.sub_slot = if self.role == DevRole::Slave {
                self.psub_slot
            } else {
                // Master: an den Anfang des eigenen Slots (nach dem ++ unten)
                (self.slot.unwrap_or(0) * CYCLE_SUB_SLOT_CNT).wrapping_sub(1)
            };
            self.psub_slot = 0;
            self.sync_applied = true;
        }
        if self.lcycle != self.cycle {
            self.set = true;
            self.age_role();
            self.lcycle = self.cycle;
        }
        self.sub_slot = self.sub_slot.wrapping_add(1); // modulo CYCLE_MODULO
        self.act_slot = self.act_slot();
        self.s_slot = self.act_sub_slot();
        for dir in 0..RADIO_CNT {
            if self.do_measure[dir] {
                match self.ss_cnt[dir].checked_add(1) {
                    Some(v) => self.ss_cnt[dir] = v,
                    None => self.cnt_error[dir] = true,
                }
            }
        }
        // Neuer Rahmenzyklus = Schritt von Slot 15 auf 0. Nach new()/reset()
        // ist l_slot unbekannt: der erste Tick in Slot 0 zählt nicht.
        let wrapped = self.l_slot.is_some();
        if Some(self.act_slot) != self.l_slot {
            self.l_slot = Some(self.act_slot);
            if self.act_slot == 0 && wrapped {
                self.idx = 0;
                self.lcycle = self.cycle;
                self.cycle = self.cycle.wrapping_add(1);
            }
        }
    }

    /// Rollen-Watchdog, einmal pro Rahmenzyklus (`cycle_age_role`).
    fn age_role(&mut self) {
        let (age, limit) = match self.role {
            DevRole::Master => (&mut self.master_age, CYCLE_MASTER_LOOSE_CYCLE_CNT),
            DevRole::Slave => (&mut self.slave_age, CYCLE_SLAVE_LOOSE_CYCLE_CNT),
            DevRole::NotSet => return,
        };
        *age = age.saturating_add(1);
        if *age >= limit {
            self.reset_role();
        }
    }

    /// `true`, wenn seit dem letzten Aufruf ein Rahmenzyklus abgeschlossen
    /// wurde (`cycle_ask_set`); setzt das Flag zurück.
    pub fn ask_set(&mut self) -> bool {
        core::mem::take(&mut self.set)
    }

    /// `true`, wenn seit dem letzten Aufruf ein vorgemerkter Phasensprung
    /// ausgeführt wurde (in C: LED `cycle_upd`); setzt das Flag zurück.
    pub fn sync_applied(&mut self) -> bool {
        core::mem::take(&mut self.sync_applied)
    }

    // --- Synchronisationszustand -------------------------------------------------

    /// Merkt einen Zustand vor, übernommen beim nächsten
    /// [`increment`](Self::increment) (`cycle_set_state`). `SyncNa` ist
    /// ungültig.
    pub fn set_state(&mut self, state: SystemState) -> EmResult {
        if state < SystemState::SyncReset {
            return Err(EmError::OutOfRange);
        }
        self.psync_state = state;
        Ok(())
    }

    /// Aktueller Synchronisationszustand (`cycle_get_state`).
    pub const fn state(&self) -> SystemState {
        self.sync_state
    }

    /// `true` ab [`SystemState::Synchronize`] (`cycle_sync_ok`).
    pub fn sync_ok(&self) -> bool {
        self.sync_state >= SystemState::Synchronize
    }

    // --- Rolle und Slots ----------------------------------------------------------

    /// Rolle (`cycle_role`).
    pub const fn role(&self) -> DevRole {
        self.role
    }

    /// `true`, wenn eine Rolle gesetzt ist (`cycle_role_is_set`).
    pub fn role_is_set(&self) -> bool {
        self.role != DevRole::NotSet
    }

    /// Setzt die Rolle, nur wenn noch keine gesetzt ist (`cycle_set_role`).
    pub fn set_role(&mut self, role: DevRole) -> EmResult {
        if self.role != DevRole::NotSet {
            return Err(EmError::InvalidState);
        }
        if role == DevRole::NotSet {
            return Err(EmError::OutOfRange);
        }
        self.role = role;
        Ok(())
    }

    /// Löscht die Rolle eines Slaves (`cycle_reset_role`); ein Master
    /// behält seine Rolle (wie in emLibC).
    pub fn reset_role(&mut self) {
        if self.is_slave {
            self.role = DevRole::NotSet;
        }
    }

    /// Eigener Slot (`cycle_get_slot`).
    pub const fn slot(&self) -> Option<u8> {
        self.slot
    }

    /// Setzt den eigenen Slot einmalig, z.B. aus dem EEPROM (`cycle_set_my_slot`).
    pub fn set_my_slot(&mut self, slot: i8) -> EmResult {
        let s = check_slot(slot).ok_or(EmError::OutOfRange)?;
        if self.slot.is_some() {
            return Err(EmError::InvalidState);
        }
        self.slot = Some(s);
        Ok(())
    }

    /// Slot des Masters (`cycle_get_master`).
    pub const fn master(&self) -> Option<u8> {
        self.master
    }

    /// Setzt den Master einmalig (`cycle_set_master`).
    pub fn set_master(&mut self, slot: i8) -> EmResult {
        let s = check_slot(slot).ok_or(EmError::OutOfRange)?;
        if self.master.is_some() {
            return Err(EmError::InvalidState);
        }
        self.master = Some(s);
        Ok(())
    }

    /// `true`, wenn `slot` der Slot des Masters ist (`cycle_slot_is_master`).
    pub fn slot_is_master(&self, slot: i8) -> bool {
        slot >= 0 && self.master == Some(slot as u8)
    }

    fn rx_target(&self, rx_slot: i8) -> u8 {
        let m = CYCLE_MODULO as i16;
        ((rx_slot as i16 * CYCLE_SUB_SLOT_CNT as i16 + m + self.rx_ss as i16) % m) as u8
    }

    /// Synchronisiert auf einen Frame aus Slot `rx_slot` (`cycle_set_slot`).
    ///
    /// Nur mit gesetzter Rolle und ab [`SystemState::Synchronize`]:
    ///
    /// * **Master**: einmaliger Claim; `rx_slot` wird eigener und Master-Slot,
    ///   der Sprung an den Slotanfang wird vorgemerkt. Weitere Aufrufe → `Err`.
    /// * **Slave**, erster Frame: Position zurücksetzen, `rx_slot` als Master
    ///   übernehmen, Sprung auf `rx_slot * 16 + rx_ss` vormerken.
    /// * **Slave**, weitere Frames: nur Frames des Masters werden angenommen;
    ///   sie ziehen die Phase nach und setzen den Watchdog zurück.
    ///
    /// Beim ersten erfolgreichen Claim wird der Zykluszähler auf 0 gesetzt.
    pub fn set_slot(&mut self, rx_slot: i8) -> EmResult {
        if self.role == DevRole::NotSet || !self.sync_ok() {
            return Err(EmError::InvalidState);
        }
        match self.role {
            DevRole::Master => {
                if self.is_master {
                    return Err(EmError::InvalidState);
                }
                let s = Some(rx_slot as u8 & CYCLE_SLOT_MASK);
                self.master = s;
                self.slot = s;
                self.psub_slot = self.rx_target(rx_slot);
                self.master_age = 0;
                self.slave_age = 0;
                self.start_cycle();
                self.is_slave = false;
                self.is_master = true;
                Ok(())
            }
            DevRole::Slave if !self.is_slave => {
                self.reset();
                self.psub_slot = self.rx_target(rx_slot);
                self.start_cycle();
                self.master_age = 0;
                self.slave_age = 0;
                self.is_slave = true;
                self.is_master = false;
                let _ = self.set_master(rx_slot);
                Ok(())
            }
            DevRole::Slave if self.slot_is_master(rx_slot) => {
                self.psub_slot = self.rx_target(rx_slot);
                self.slave_age = 0; // der Master lebt
                Ok(())
            }
            _ => Err(EmError::Mismatch),
        }
    }

    /// Nullt den Zykluszähler beim ersten Claim. `lcycle` mit, sonst sähe
    /// `increment` den Sprung 65535 → 0 als neuen Zyklus.
    fn start_cycle(&mut self) {
        if !self.cycle_is_set {
            self.cycle = 0;
            self.lcycle = 0;
            self.cycle_is_set = true;
        }
    }

    /// Sende-Offset (`cycle_tx_ss`).
    pub const fn tx_ss(&self) -> i8 {
        self.tx_ss
    }

    /// Empfangs-Offset (`cycle_rx_ss`).
    pub const fn rx_ss(&self) -> i8 {
        self.rx_ss
    }

    /// Sub-Slots nach dem Empfang (`cycle_postrx`).
    pub const fn postrx(&self) -> u8 {
        self.postrx
    }

    /// `true`, wenn jetzt gesendet werden darf (`cycle_doSend`): ohne
    /// eigenen Slot immer, sonst in den letzten `|tx_ss|` Sub-Slots vor dem
    /// eigenen Slot.
    pub fn do_send(&self) -> bool {
        match self.slot {
            None => true,
            Some(slot) => {
                self.act_slot() as i16 == slot as i16 - 1
                    && ((CYCLE_SUB_SLOT_CNT - self.act_sub_slot()) as i16)
                        < (self.tx_ss as i16).abs()
            }
        }
    }

    // --- Keep-Alive und "einmal pro Zyklus" ------------------------------------------

    /// Keep-Alive-Zähler auf den Startwert (`cycle_reset_ka`).
    pub fn reset_ka(&mut self) {
        self.ka_left = self.ka_cnt;
    }

    /// Keep-Alive-Zähler um eins verringern, nicht unter 0 (`cycle_dec_ka`).
    pub fn dec_ka(&mut self) {
        self.ka_left = self.ka_left.saturating_sub(1);
    }

    /// `true`, wenn ein Keep-Alive fällig ist (`cycle_is_ka`).
    pub const fn is_ka(&self) -> bool {
        self.ka_left == 0
    }

    /// Setzt den Index für "einmal pro Zyklus" (`cycle_set_idx`),
    /// gültig `0 .. CYCLE_SLAVE_KEEP_ALIVE_CYCLE_CNT`.
    pub fn set_idx(&mut self, idx: u8) -> EmResult {
        if idx >= CYCLE_SLAVE_KEEP_ALIVE_CYCLE_CNT {
            return Err(EmError::OutOfRange);
        }
        self.idx = idx;
        Ok(())
    }

    /// Index erhöhen (`cycle_idx_increment`); wird bei jedem neuen
    /// Rahmenzyklus auf 0 gesetzt.
    pub fn idx_increment(&mut self) {
        self.idx = self.idx.wrapping_add(1);
    }

    /// Index für "einmal pro Zyklus".
    pub const fn idx(&self) -> u8 {
        self.idx
    }

    /// `true` für einen Master beim letzten Index
    /// (`cycle_monce_in_cycle`).
    pub fn master_once_in_cycle(&self) -> bool {
        self.role == DevRole::Master && self.idx == CYCLE_SLAVE_KEEP_ALIVE_CYCLE_CNT - 1
    }

    // --- Sub-Slot-Messung -------------------------------------------------------------

    /// Messung zurücksetzen (`cycle_sscnt_init`).
    pub fn sscnt_init(&mut self, dir: Measure) {
        let d = dir as usize;
        self.cnt_error[d] = false;
        self.ss_cnt[d] = 0;
        self.do_measure[d] = false;
    }

    /// Messung starten: jeder Tick zählt (`cycle_sscnt_start`).
    pub fn sscnt_start(&mut self, dir: Measure) {
        self.do_measure[dir as usize] = true;
    }

    /// Messung anhalten (`cycle_sscnt_stop`).
    pub fn sscnt_stop(&mut self, dir: Measure) {
        self.do_measure[dir as usize] = false;
    }

    /// Gezählte Sub-Slots, `None` nach einem Überlauf (`cycle_sscnt_get`).
    pub fn sscnt(&self, dir: Measure) -> Option<u16> {
        let d = dir as usize;
        (!self.cnt_error[d]).then_some(self.ss_cnt[d])
    }

    // --- Ausgabe -------------------------------------------------------------------------

    /// Zeile mit `text` (auf [`CYCLE_POSITION`] Zeichen aufgefüllt bzw.
    /// gekürzt), der Position `"(c:%5d, %1x, %1x)"` und optional `extra`
    /// (`cycle_text_print` / `cycle_text_print_s`).
    pub fn write_text<W: fmt::Write>(
        &self,
        w: &mut W,
        text: &str,
        extra: Option<&str>,
    ) -> fmt::Result {
        let n = text
            .char_indices()
            .nth(CYCLE_POSITION as usize)
            .map_or(text.len(), |(i, _)| i);
        write!(
            w,
            "{:<width$}{}",
            &text[..n],
            self,
            width = CYCLE_POSITION as usize
        )?;
        if let Some(e) = extra {
            w.write_str(e)?;
        }
        w.write_str(NL)
    }

    /// Ausgabe des Zustands (`cycle_print`).
    pub fn write_to<W: fmt::Write>(&self, w: &mut W, title: Option<&str>) -> fmt::Result {
        if let Some(t) = title {
            write!(w, "{t}{NL}")?;
        }
        write!(w, "subSlot    = {}{NL}", self.sub_slot)?;
        write!(w, "actSlot    = {:x}{NL}", self.act_slot())?;
        write!(w, "actSubSlot = {}{NL}", self.act_sub_slot())?;
        write!(w, "cycle      = {}{NL}", self.cycle)?;
        write!(w, "state      = {}{NL}", self.sync_state.as_str())?;
        write!(w, "my role    = {}{NL}", self.role.as_str())?;
        match self.master {
            Some(m) => write!(w, "master is  = {m}{NL}")?,
            None => write!(w, "master is  = -{NL}")?,
        }
        write!(w, "master age = {}{NL}", self.master_age)
    }
}

/// Position als `"(c:%5d, %1x, %1x)"` (`cycle_string`).
impl fmt::Display for Cycle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "(c:{:5}, {:x}, {:x})",
            self.cycle,
            self.act_slot(),
            self.act_sub_slot()
        )
    }
}

// ---------------------------------------------------------------------------
// Tests (Portierung von cycle_test.cpp)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::string::String;

    const TX_SS: i8 = -5;
    const RX_SS: i8 = -2;
    const POSTRX: u8 = 3;
    const MASTER: i8 = 5;
    const SLAVE: i8 = 3;
    const M: u16 = CYCLE_MODULO;
    const SC: u16 = CYCLE_SUB_SLOT_CNT as u16;

    fn new_cycle() -> Cycle {
        Cycle::new(TX_SS, RX_SS, POSTRX, CYCLE_MASTER_KEEP_ALIVE_CYCLE_CNT)
    }

    /// Initialisiert und synchronisiert (`SYNCHRONIZE` → `SYNCHRONIZE_READY`).
    fn synced() -> Cycle {
        let mut c = new_cycle();
        c.set_state(SystemState::Synchronize).unwrap();
        c.increment();
        assert_eq!(c.sync_state, SystemState::SynchronizeReady);
        c
    }

    fn advance_frame_cycles(c: &mut Cycle, cycles: u16) {
        let target = c.cycle.wrapping_add(cycles);
        for _ in 0..(cycles as u32 + 1) * M as u32 {
            if c.cycle == target {
                break;
            }
            c.increment();
        }
        assert_eq!(c.cycle, target);
    }

    fn exp(slot: i8) -> u8 {
        ((slot as i16 * SC as i16 + RX_SS as i16 + M as i16) % M as i16) as u8
    }

    #[test]
    fn act_slot_macros() {
        assert_eq!(act_slot_n(223), 13);
        assert_eq!(act_sub_slot_n(223), 15);
        let mut c = new_cycle();
        c.sub_slot = 223;
        assert_eq!((c.act_slot(), c.act_sub_slot()), (13, 15));
    }

    #[test]
    fn check_slot_odd_only() {
        assert_eq!(check_slot(-1), None);
        assert_eq!(check_slot(-3), None);
        for slot in 0..2 * CYCLE_SLOT_CNT as i8 {
            let valid = slot % 2 == 1 && slot < CYCLE_SLOT_CNT as i8;
            assert_eq!(check_slot(slot), valid.then_some(slot as u8), "slot={slot}");
        }
    }

    #[test]
    fn init_state() {
        let c = new_cycle();
        assert_eq!(
            (c.psub_slot, c.s_slot, c.act_slot, c.sub_slot),
            (0, 0, 0, 0)
        );
        assert_eq!((c.master, c.slot, c.l_slot), (None, None, None));
        assert_eq!(c.role, DevRole::NotSet);
        assert_eq!(c.state(), SystemState::SyncReset);
        assert_eq!(c.cycle(), u16::MAX);
    }

    #[test]
    fn set_slot_slave_role() {
        let mut c = new_cycle();
        assert!(c.set_state(SystemState::SyncNa).is_err());
        assert_eq!(c.state(), SystemState::SyncReset);
        c.set_state(SystemState::Synchronize).unwrap();
        assert_eq!(c.psync_state, SystemState::Synchronize);
        c.increment();
        assert!(c.sync_ok());
        assert_eq!(c.sync_state, SystemState::SynchronizeReady);
        c.set_my_slot(SLAVE).unwrap();
        assert_eq!(c.slot, Some(SLAVE as u8));
        assert!(!c.is_slave);
        c.set_role(DevRole::Slave).unwrap();
        c.set_slot(MASTER).unwrap();
        assert!(c.slot_is_master(MASTER));
        assert!(c.is_slave && !c.is_master);
        assert_eq!(c.role.as_str(), "SLAVE ");
        assert_eq!(c.psub_slot, exp(MASTER));
        assert_eq!(c.master, Some(MASTER as u8));
        c.set_slot(MASTER).unwrap();
        assert_eq!(c.psub_slot, exp(MASTER));
        assert_eq!(c.sub_slot, 0);
        assert_eq!((c.slave_age, c.master_age), (0, 0));
        c.increment();
        assert_eq!(c.sync_state, SystemState::SynchronizeReady);
        assert_eq!(c.sub_slot, exp(MASTER) + 1);
        assert_eq!(c.psub_slot, 0);
        assert_eq!(c.role, DevRole::Slave);
        assert!(c.sync_applied());
        assert!(!c.sync_applied());
    }

    #[test]
    fn set_slot_master_role() {
        let mut c = synced();
        c.set_role(DevRole::Master).unwrap();
        assert!(!c.is_master);
        let ss = c.sub_slot;
        let jmp = MASTER as u8 * CYCLE_SUB_SLOT_CNT;
        c.set_slot(MASTER).unwrap();
        assert_eq!(c.psub_slot, exp(MASTER));
        assert_eq!(c.sub_slot, ss);
        c.increment();
        assert_eq!(c.psub_slot, 0);
        assert_eq!(c.sub_slot, jmp);
        assert_eq!(c.set_slot(MASTER), Err(EmError::InvalidState));
        assert_eq!(c.role.as_str(), "MASTER");
        assert_eq!((c.slot, c.master), (Some(MASTER as u8), Some(MASTER as u8)));
        assert!(c.set_role(DevRole::Master).is_err());
        assert!(c.is_master && !c.is_slave);
        assert_eq!(c.sub_slot, jmp); // abgelehnter zweiter Claim: kein Sprung
        c.increment();
        assert_eq!(c.state(), SystemState::SynchronizeReady);
        assert_eq!(c.sub_slot, jmp + 1);
    }

    #[test]
    fn slave_claims_age_out() {
        let slave: i8 = 1;
        let mut c = synced();
        c.set_role(DevRole::Slave).unwrap();
        c.set_slot(slave).unwrap();
        assert_eq!(c.psub_slot, exp(slave));
        let mut dropped = false;
        for tick in 0..(CYCLE_SLAVE_LOOSE_CYCLE_CNT as u32 + 1) * M as u32 {
            c.increment();
            assert!(c.sync_ok());
            assert_eq!(
                c.sub_slot as u32,
                (exp(slave) as u32 + 1 + tick) % M as u32,
                "tick={tick}"
            );
            if !dropped && c.role == DevRole::NotSet {
                dropped = true;
                assert_eq!(c.cycle, CYCLE_SLAVE_LOOSE_CYCLE_CNT);
                assert_eq!(c.psync_state, SystemState::SyncReset);
                assert_eq!(c.sync_state, SystemState::SynchronizeReady);
                assert_eq!(c.slave_age, CYCLE_SLAVE_LOOSE_CYCLE_CNT);
            } else if !dropped {
                assert_eq!(c.role, DevRole::Slave, "tick={tick}");
            }
        }
        assert!(dropped, "der Slave ist nie abgelaufen");
    }

    #[test]
    fn set_slot_rejects_invalid_role() {
        let mut c = synced();
        assert!(c.set_role(DevRole::NotSet).is_err());
        assert!(c.set_slot(3).is_err());
        assert_eq!(c.sync_state, SystemState::SynchronizeReady);
    }

    #[test]
    fn set_slot_needs_sync() {
        let mut c = new_cycle();
        c.set_role(DevRole::Slave).unwrap();
        assert_eq!(c.set_slot(3), Err(EmError::InvalidState));
    }

    #[test]
    fn set_slot_frozen_when_locked() {
        let mut c = synced();
        c.set_role(DevRole::Slave).unwrap();
        c.set_slot(3).unwrap();
        let claimed = c.psub_slot;
        c.set_state(SystemState::SynchronizeLocked).unwrap();
        c.increment();
        assert!(c.set_slot(MASTER).is_err());
        assert_eq!(c.sub_slot, claimed + 1);
        assert_eq!(c.role.as_str(), "SLAVE ");
    }

    #[test]
    fn reset_slave_role() {
        let slot: i8 = 1;
        let mut c = synced();
        c.set_my_slot(slot).unwrap();
        c.set_role(DevRole::Slave).unwrap();
        c.set_slot(slot).unwrap();
        assert_eq!((c.sub_slot, c.psub_slot, c.cycle), (0, exp(slot), 0));
        assert!(c.is_slave && !c.is_master);
        c.reset();
        assert_eq!(
            (c.psub_slot, c.sub_slot, c.s_slot, c.act_slot),
            (0, 0, 0, 0)
        );
        assert_eq!(c.slot, Some(slot as u8)); // eigener Slot überlebt reset
        assert_eq!(c.sync_state, SystemState::SynchronizeReady);
        assert_eq!(c.l_slot, None);
        assert_eq!(c.cycle, 0);
        assert_eq!((c.slave_age, c.master_age), (0, 0));
    }

    #[test]
    fn reset_master_role() {
        let slot: i8 = 1;
        let mut c = synced();
        c.set_my_slot(slot).unwrap();
        c.set_role(DevRole::Master).unwrap();
        c.set_slot(slot).unwrap();
        assert_eq!(c.psub_slot, exp(slot));
        assert_eq!(c.cycle, 0);
        assert!(c.is_master && !c.is_slave);
        assert_eq!((c.slot, c.master), (Some(1), Some(1)));
        c.reset();
        assert_eq!((c.sub_slot, c.psub_slot), (0, 0));
        assert_eq!(c.slot, Some(1));
        assert_eq!(c.l_slot, None);
        assert_eq!(c.cycle, 0);
    }

    #[test]
    fn reset_role_drops_slave_keeps_master() {
        let mut c = synced();
        c.set_role(DevRole::Slave).unwrap();
        c.set_slot(1).unwrap();
        c.reset_role();
        assert_eq!(c.role, DevRole::NotSet);
        c.set_role(DevRole::Slave).unwrap();
        c.set_slot(1).unwrap();
        assert_eq!(c.role, DevRole::Slave);

        let mut c = synced();
        c.set_role(DevRole::Master).unwrap();
        c.set_slot(1).unwrap();
        c.reset_role();
        assert_eq!(c.role, DevRole::Master);
    }

    #[test]
    fn master_keeps_role_beyond_watchdog() {
        let mut c = synced();
        c.set_role(DevRole::Master).unwrap();
        c.set_slot(MASTER).unwrap();
        for i in 0..2 * CYCLE_MASTER_LOOSE_CYCLE_CNT + 1 {
            advance_frame_cycles(&mut c, 1);
            assert_eq!(c.role, DevRole::Master, "cycle {i}");
            assert_eq!(c.master, Some(MASTER as u8));
        }
        assert!(c.ask_set());
        assert!(!c.ask_set());
    }

    #[test]
    fn check_slot_as_slave() {
        let dslot: i8 = 1;
        let mut c = synced();
        assert!(!c.is_slave);
        c.set_role(DevRole::Slave).unwrap();
        c.set_slot(dslot).unwrap();
        assert!(c.is_slave);
        assert_eq!(c.psub_slot, exp(dslot));
        assert_eq!(c.slot, None); // eigener Slot nur über set_my_slot
        c.increment();
        assert_eq!(c.sub_slot, exp(dslot) + 1);
        assert_eq!(c.master, Some(dslot as u8));
        assert!(c.set_role(DevRole::Slave).is_err());
        c.set_slot(dslot).unwrap();
        assert_eq!(c.set_slot(MASTER), Err(EmError::Mismatch)); // fremder Slot
    }

    #[test]
    fn difference_symmetric() {
        let mut c = new_cycle();
        for slot in 0..CYCLE_SLOT_CNT as i16 {
            let lower = slot * SC as i16;
            let last = lower + SC as i16 - 1;
            for k in 0..SC as i16 {
                c.sub_slot = (lower + k) as u8;
                assert_eq!(c.difference(slot as i8), 0);
            }
            for n in 1..=CYCLE_DIFF_MAX {
                c.sub_slot = ((last + n) % M as i16) as u8;
                assert_eq!(c.difference(slot as i8), n, "slot={slot} n=+{n}");
                c.sub_slot = ((lower - n + M as i16) % M as i16) as u8;
                assert_eq!(c.difference(slot as i8), -n, "slot={slot} n=-{n}");
            }
        }
    }

    #[test]
    fn difference_sweep_and_mask() {
        let mut c = new_cycle();
        for ss in 0..M as i16 {
            for rx in 0..CYCLE_SLOT_CNT as i8 {
                c.sub_slot = ss as u8;
                let got = c.difference(rx);
                let lower = rx as i16 * SC as i16;
                let last = lower + SC as i16 - 1;
                assert!((-CYCLE_DIFF_MAX..=CYCLE_DIFF_MAX).contains(&got));
                assert_eq!(got == 0, (lower..=last).contains(&ss));
                let edge = (ss - got + M as i16) % M as i16;
                if got > 0 {
                    assert_eq!(edge, last);
                } else if got < 0 {
                    assert_eq!(edge, lower);
                }
                assert_eq!(c.difference(rx + CYCLE_SLOT_CNT as i8), got);
                assert_eq!(c.difference(rx - CYCLE_SLOT_CNT as i8), got);
            }
        }
    }

    #[test]
    fn slave_resync() {
        let mut c = synced();
        c.set_my_slot(SLAVE).unwrap();
        c.set_role(DevRole::Slave).unwrap();
        c.set_slot(MASTER).unwrap();
        c.increment();
        // Keep-Alives des Masters ziehen die Phase nach und setzen den Watchdog zurück.
        for ka in 0..2 * CYCLE_SLAVE_LOOSE_CYCLE_CNT {
            for _ in 0..CYCLE_MASTER_KEEP_ALIVE_CYCLE_CNT as u32 * M as u32 {
                c.increment();
            }
            assert_eq!(c.role, DevRole::Slave, "ka={ka}");
            c.set_slot(MASTER).unwrap();
            assert_eq!((c.psub_slot, c.slave_age), (exp(MASTER), 0));
            c.increment();
            assert_eq!((c.sub_slot, c.psub_slot), (exp(MASTER) + 1, 0));
        }
        // Fällt die Rolle weg, holt der nächste Frame des Masters sie zurück.
        for _ in 0..(CYCLE_SLAVE_LOOSE_CYCLE_CNT as u32 + 1) * M as u32 {
            c.increment();
        }
        assert_eq!(c.role, DevRole::NotSet);
        assert!(c.set_slot(MASTER).is_err());
        c.set_role(DevRole::Slave).unwrap();
        c.set_slot(MASTER).unwrap();
        assert_eq!((c.slave_age, c.psub_slot), (0, exp(MASTER)));
    }

    #[test]
    fn keep_alive_and_once_in_cycle() {
        let mut c = Cycle::new(TX_SS, RX_SS, POSTRX, 2);
        assert!(!c.is_ka());
        c.dec_ka();
        c.dec_ka();
        c.dec_ka();
        assert!(c.is_ka());
        c.reset_ka();
        assert!(!c.is_ka());

        assert!(c.set_idx(CYCLE_SLAVE_KEEP_ALIVE_CYCLE_CNT).is_err());
        c.set_idx(1).unwrap();
        c.idx_increment();
        assert!(!c.master_once_in_cycle()); // keine Master-Rolle
        let mut c = synced();
        c.set_role(DevRole::Master).unwrap();
        c.set_idx(2).unwrap();
        assert!(c.master_once_in_cycle());
        advance_frame_cycles(&mut c, 1);
        assert_eq!(c.idx(), 0);
    }

    #[test]
    fn do_send_window() {
        let mut c = new_cycle();
        assert!(c.do_send()); // ohne eigenen Slot immer
        c.set_my_slot(3).unwrap();
        c.sub_slot = 2 * 16 + 11; // Slot 2, Sub-Slot 11: 16-11 = 5, nicht < 5
        assert!(!c.do_send());
        c.sub_slot = 2 * 16 + 12;
        assert!(c.do_send());
        c.sub_slot = 3 * 16 + 12;
        assert!(!c.do_send());
    }

    #[test]
    fn sscnt_measure() {
        let mut c = synced();
        c.sscnt_init(Measure::RadioRx);
        c.sscnt_start(Measure::RadioRx);
        for _ in 0..7 {
            c.increment();
        }
        c.sscnt_stop(Measure::RadioRx);
        c.increment();
        assert_eq!(c.sscnt(Measure::RadioRx), Some(7));
        assert_eq!(c.sscnt(Measure::RadioTx), Some(0));
        c.ss_cnt[Measure::RadioTx as usize] = u16::MAX;
        c.sscnt_start(Measure::RadioTx);
        c.increment();
        assert_eq!(c.sscnt(Measure::RadioTx), None);
        assert_eq!(c.sscnt(Measure::RadioRx), Some(7));
    }

    #[test]
    fn text_output() {
        let mut c = new_cycle();
        c.cycle = 42;
        c.sub_slot = 0xDF;
        assert_eq!(std::format!("{c}"), "(c:   42, d, f)");
        let mut s = String::new();
        c.write_text(&mut s, "Ready to send", None).unwrap();
        assert_eq!(s, "Ready to send         (c:   42, d, f)\r\n");
        s.clear();
        c.write_text(
            &mut s,
            "ein sehr langer Text, der gekuerzt wird",
            Some(" x"),
        )
        .unwrap();
        assert_eq!(s, "ein sehr langer Text, (c:   42, d, f) x\r\n");
        s.clear();
        c.write_to(&mut s, Some("cycle")).unwrap();
        assert!(s.starts_with("cycle\r\nsubSlot    = 223\r\nactSlot    = d\r\n"));
        assert!(s.contains("my role    = NA "));
    }

    #[test]
    fn update_and_reset_subslot() {
        let mut c = new_cycle();
        c.sub_slot = 0x20;
        c.update(); // ohne eigenen Slot: nichts
        assert_eq!(c.l_slot, None);
        c.set_my_slot(1).unwrap();
        c.update();
        assert_eq!((c.act_slot, c.s_slot, c.l_slot), (2, 0, Some(1)));
        c.reset_subslot();
        assert_eq!((c.sub_slot, c.l_slot), (0, Some(0)));
    }
}
