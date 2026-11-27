//! Serielle Konsole, Rust-Pendant zu `wire/serial.h` / `wire/serial.c`.
//!
//! [`SerialCore`] enthält die gesamte Logik von `serial.c` ohne Hardware:
//!
//! * **Ausgabe** (`_write` / `serial_formatOut`): Text wird zeilenweise
//!   gesammelt (wie newlib-`stdout`), jede Zeile optional mit Zeitstempel
//!   (`TIMESTAMP`: `"%010ld: "`) und Gap-Index (`GAP_DETECT`: `" %x "`)
//!   versehen, auf [`TX_BUFFER_SIZE`] gekürzt (`"?\r\n"`) und in einen
//!   [`BufferPool`] (Ring, [`POOL_SIZE`] Zeilen) gestellt. Ist der Pool
//!   voll, wird die Zeile verworfen und [`overflow`](SerialCore::overflow)
//!   erhöht.
//! * **Senden** (`serial_dma_tx_start` / `HAL_UART_TxCpltCallback`): Die
//!   Hardware-Anbindung holt mit [`tx_take`](SerialCore::tx_take) alle
//!   wartenden Zeilen am Stück (soweit sie in ihren Puffer passen), sendet
//!   sie in einem Transfer (z.B. per DMA) und meldet
//!   [`tx_done`](SerialCore::tx_done) bzw. [`tx_failed`](SerialCore::tx_failed).
//! * **Empfang** (`HAL_UARTEx_RxEventCallback`): Die Hardware-Anbindung
//!   übergibt jeden empfangenen Block (z.B. "receive to idle") an
//!   [`rx_event`](SerialCore::rx_event). Eine Zahl `n` schaltet Taste `n`
//!   im internen [`State`] weiter (`serial_apply_change`); im Zeilenmodus
//!   ([`set_line_mode`](SerialCore::set_line_mode)) erst bei CR/LF, mit
//!   Backspace/DEL.
//! * **USB** (`USE_USB`, `tud_cdc_write`): Jede Zeile geht zusätzlich in
//!   einen Ringpuffer, den die USB-Anbindung (CDC-ACM, z.B. über
//!   Modul `usb` mit embassy-usb) mit
//!   [`usb_take`](SerialCore::usb_take) leert. Empfangene Daten werden wie bei
//!   der UART an [`rx_event`](SerialCore::rx_event) übergeben.
//! * **Tastatur** (`serial_dev`): [`SerialCore`] implementiert
//!   [`Keyboard`]; [`scan`](SerialCore::scan) gibt die Meldung
//!   `"Key applied: …"` aus dem Hauptprogramm aus,
//!   [`take_key`](SerialCore::take_key) liefert die Taste ohne Meldung.
//!
//! Für `printf`-artige Ausgabe gibt es die globale Instanz [`SERIAL`] und die
//! Makros [`sprint!`](crate::sprint) / [`sprintln!`](crate::sprintln):
//!
//! ```ignore
//! emlibr::serial::with(|s| s.set_mode(PrintMode::USE_UART | PrintMode::TIMESTAMP));
//! emlibr::sprintln!("Hallo {}", 42);   // "0000001234: Hallo 42\r\n"
//! ```
//!
//! ## Unterschiede zu emLibC
//!
//! * Die UART-Ansteuerung (HAL, DMA, Interrupts) ist nicht Teil der
//!   Bibliothek; siehe das Demo-Projekt für eine embassy-Anbindung.
//! * Die Zeitmessung (`_time`) fehlt noch.
//! * USB: statt `tud_cdc_write()` direkt im `_write` landen die Zeilen in
//!   einem Ringpuffer ([`USB_TX_BUFFER_SIZE`]), den die USB-Anbindung mit
//!   [`usb_take`](SerialCore::usb_take) leert. Was nicht hineinpasst oder
//!   ohne verbundenes Terminal ausgegeben wird, zählt
//!   [`usb_dropped`](SerialCore::usb_dropped) (`usb_drop_cnt`).
//! * Zu lange Zeilen werden gekürzt und mit `"?\r\n"` abgeschlossen
//!   (C: verworfen bzw. ohne Markierung abgeschnitten).
//! * `"\n"` wird beim Senden zu `"\r\n"` (wie `NL` in emLibC), damit
//!   `writeln!` im Terminal korrekt aussieht.
//! * Ohne Zeilenmodus ersetzt jeder empfangene Block die letzte Eingabe
//!   (C: hängte an, wertete aber ab Pufferanfang aus).
//! * [`byte_per_second`](SerialCore::byte_per_second) liefert den Zähler
//!   (C lieferte immer 0).

use core::cell::RefCell;
use core::fmt::{self, Write};
use core::ops::{BitAnd, BitOr, BitOrAssign, Not};

use critical_section::Mutex;
use embedded_hal::delay::DelayNs;

use crate::buffer::{Buffer, BufferType};
use crate::buffer_pool::BufferPool;
use crate::common::{EmResult, RX_BUFFER_SIZE, TX_BUFFER_SIZE, cuint82int};
use crate::state::{KeyState, State};
use crate::xpad::{Keyboard, KeyboardType};

/// Anzahl Zeilen in der Sende-Queue (`POOL_SIZE`).
pub const POOL_SIZE: usize = 90;
/// Timeout für blockierendes Senden in ms (`UART_TIMEOUT_MS`).
pub const UART_TIMEOUT_MS: u32 = 100;
/// Abschluss einer gekürzten Zeile (`TRUNCT_NL`).
pub const TRUNCATE_NL: &[u8] = b"?\r\n";
/// Grösse des USB-Sende-Ringpuffers in Bytes (ersetzt `CFG_TUD_CDC_TX_BUFSIZE`
/// plus Wiederholschleife in `_write`).
pub const USB_TX_BUFFER_SIZE: usize = 512;
/// Der Gap-Index läuft modulo 0x40 (C: `% USE_DMA_TX`).
const GAP_MOD: u8 = 0x40;

// ---------------------------------------------------------------------------
// PrintMode (print_e)
// ---------------------------------------------------------------------------

/// Ausgabemodus als Bitmaske (`print_e`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PrintMode(u16);

impl PrintMode {
    /// Keine Flags.
    pub const NONE: Self = Self(0);
    /// Rohdaten (`RAW`).
    pub const RAW: Self = Self(0x01);
    /// Zeitstempel `"%010ld: "` vor jeder Zeile (`TIMESTAMP`).
    pub const TIMESTAMP: Self = Self(0x02);
    /// Laufender Index `" %x "` vor jeder Zeile (`GAP_DETECT`).
    pub const GAP_DETECT: Self = Self(0x04);
    /// Einmalige Zeitmessung (`ONE_SHOT`).
    pub const ONE_SHOT: Self = Self(0x08);
    /// Ausgabe über die UART (`USE_UART`); ohne dieses Flag wird nichts gesendet.
    pub const USE_UART: Self = Self(0x10);
    /// Empfang per DMA (`USE_DMA_RX`), informativ für die Hardware-Anbindung.
    pub const USE_DMA_RX: Self = Self(0x20);
    /// Senden per DMA (`USE_DMA_TX`), informativ für die Hardware-Anbindung.
    pub const USE_DMA_TX: Self = Self(0x40);
    /// Zusätzliche Ausgabe über USB-CDC (`USE_USB`), siehe [`SerialCore::usb_take`].
    pub const USE_USB: Self = Self(0x80);
    /// Nur Bytes zählen, nichts senden (`MEASURE_BYTE_PER_SECONDS`).
    pub const MEASURE_BYTE_PER_SECONDS: Self = Self(0x100);

    /// Rohwert.
    pub const fn bits(self) -> u16 {
        self.0
    }

    /// Aus Rohwert.
    pub const fn from_bits(bits: u16) -> Self {
        Self(bits)
    }

    /// `true`, wenn alle Flags aus `other` gesetzt sind.
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Setzt die Flags aus `other`.
    pub fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }

    /// Löscht die Flags aus `other`.
    pub fn remove(&mut self, other: Self) {
        self.0 &= !other.0;
    }
}

impl BitOr for PrintMode {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for PrintMode {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl BitAnd for PrintMode {
    type Output = Self;
    fn bitand(self, rhs: Self) -> Self {
        Self(self.0 & rhs.0)
    }
}

impl Not for PrintMode {
    type Output = Self;
    fn not(self) -> Self {
        Self(!self.0)
    }
}

// ---------------------------------------------------------------------------
// SerialCore
// ---------------------------------------------------------------------------

/// Ergebnis einer Tasteneingabe über das Terminal (`key_applied_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyApplied {
    /// Eingegebene Tastennummer.
    pub idx: u8,
    /// `true`, wenn die Taste weitergeschaltet wurde.
    pub ok: bool,
    /// Neuer Zustand der Taste.
    pub value: KeyState,
}

fn no_tick() -> u32 {
    0
}

/// Serielle Konsole ohne Hardware (`isio_t`), mit `POOL` Zeilen Sende-Queue.
pub struct SerialCore<const POOL: usize = POOL_SIZE> {
    mode: PrintMode,
    tick: fn() -> u32,
    on_tx: Option<fn()>,
    on_usb_tx: Option<fn()>,
    usb: Buffer<USB_TX_BUFFER_SIZE>,
    usb_connected: bool,
    usb_drop: u32,
    gap_idx: u8,
    line: Buffer<TX_BUFFER_SIZE>,
    line_truncated: bool,
    pool: BufferPool<TX_BUFFER_SIZE, POOL>,
    send_idx: usize,
    /// Anzahl Zeilen ab `send_idx`, die gerade gesendet werden.
    sending: usize,
    collect: Buffer<RX_BUFFER_SIZE>,
    input: Buffer<RX_BUFFER_SIZE>,
    line_mode: bool,
    state: State,
    pending: Option<KeyApplied>,
    overflow: u32,
    tx_bytes: u32,
}

impl<const POOL: usize> Default for SerialCore<POOL> {
    fn default() -> Self {
        Self::new(PrintMode::USE_UART)
    }
}

impl<const POOL: usize> SerialCore<POOL> {
    /// Neue Konsole mit Modus `mode` (`serial_init`).
    pub const fn new(mode: PrintMode) -> Self {
        Self {
            mode,
            tick: no_tick,
            on_tx: None,
            on_usb_tx: None,
            usb: Buffer::new(BufferType::Ring),
            usb_connected: false,
            usb_drop: 0,
            gap_idx: 0,
            line: Buffer::new(BufferType::Linear),
            line_truncated: false,
            pool: BufferPool::new(BufferType::Linear, BufferType::Ring),
            send_idx: 0,
            sending: 0,
            collect: Buffer::new(BufferType::Linear),
            input: Buffer::new(BufferType::Linear),
            line_mode: false,
            state: State::new(),
            pending: None,
            overflow: 0,
            tx_bytes: 0,
        }
    }

    /// Zeitquelle in ms für den Zeitstempel (`HAL_GetTick`).
    pub fn set_tick(&mut self, tick: fn() -> u32) {
        self.tick = tick;
    }

    /// Wird aufgerufen, nachdem eine Zeile in die Sende-Queue gestellt wurde,
    /// z.B. um den Sende-Task zu wecken.
    pub fn set_tx_notify(&mut self, notify: fn()) {
        self.on_tx = Some(notify);
    }

    /// Ausgabemodus (`serial_mode_get`).
    pub const fn mode(&self) -> PrintMode {
        self.mode
    }

    /// Setzt den Ausgabemodus (`serial_mode_set`).
    pub fn set_mode(&mut self, mode: PrintMode) {
        self.mode = mode;
    }

    /// Anzahl verworfener oder gekürzter Zeilen (`ser_overflow`).
    pub const fn overflow(&self) -> u32 {
        self.overflow
    }

    /// Gesendete Bytes seit dem letzten Aufruf (`serial_get_byte_per_second`).
    pub fn byte_per_second(&mut self) -> u32 {
        core::mem::take(&mut self.tx_bytes)
    }

    /// Setzt den Byte-Zähler zurück (`serial_reset_byte_per_second`).
    pub fn reset_byte_per_second(&mut self) {
        self.tx_bytes = 0;
    }

    // --- Ausgabe -------------------------------------------------------------

    /// Gibt eine angefangene Zeile ohne Zeilenende aus (wie `fflush(stdout)`).
    pub fn flush_line(&mut self) {
        if !self.line.is_empty() || self.line_truncated {
            self.emit(false);
        }
    }

    fn put_byte(&mut self, b: u8) {
        if b == b'\n' {
            self.emit(true);
        } else if self.line.push(b).is_err() {
            self.line_truncated = true;
        }
    }

    /// Formatiert die gesammelte Zeile (`serial_formatOut`) und stellt sie in
    /// die Sende-Queue.
    fn emit(&mut self, newline: bool) {
        let mut out = Buffer::<TX_BUFFER_SIZE>::new(BufferType::Linear);
        if self.mode.contains(PrintMode::TIMESTAMP) {
            let _ = write!(out, "{:010}: ", (self.tick)());
        }
        if self.mode.contains(PrintMode::GAP_DETECT) {
            let _ = write!(out, " {:x} ", self.gap_idx);
            self.gap_idx = (self.gap_idx + 1) % GAP_MOD;
        }
        let mut content = self.line.contiguous();
        if newline {
            while let [rest @ .., b'\r'] = content {
                content = rest;
            }
        }
        let tail: &[u8] = if newline { b"\r\n" } else { b"" };
        if !self.line_truncated && content.len() + tail.len() <= out.writeable() {
            for part in [content, tail] {
                if !part.is_empty() {
                    let _ = out.set(part);
                }
            }
        } else {
            let keep = out
                .writeable()
                .saturating_sub(TRUNCATE_NL.len())
                .min(content.len());
            if keep > 0 {
                let _ = out.set(&content[..keep]);
            }
            let _ = out.set(&TRUNCATE_NL[..TRUNCATE_NL.len().min(out.writeable())]);
            self.overflow += 1;
        }
        self.line.clear();
        self.line_truncated = false;
        self.enqueue(&mut out);
    }

    /// Stellt eine fertig formatierte Zeile in die Sende-Queue (`_write`).
    fn enqueue(&mut self, out: &mut Buffer<TX_BUFFER_SIZE>) {
        if out.is_empty() {
            return;
        }
        self.tx_bytes = self.tx_bytes.wrapping_add(out.used() as u32);
        if self.mode.contains(PrintMode::MEASURE_BYTE_PER_SECONDS) {
            return;
        }
        if self.mode.contains(PrintMode::USE_USB) {
            self.usb_enqueue(out.contiguous());
        }
        if !self.mode.contains(PrintMode::USE_UART) {
            return;
        }
        match self.pool.alloc() {
            None => self.overflow += 1, // alle Puffer belegt
            Some(i) => {
                if out.transfer_to(&mut self.pool[i]).is_err() {
                    let _ = self.pool.release(i);
                    self.overflow += 1;
                } else if let Some(notify) = self.on_tx {
                    notify();
                }
            }
        }
    }

    /// Zeile in den USB-Ringpuffer (`_write`, Zweig `USE_USB`).
    fn usb_enqueue(&mut self, data: &[u8]) {
        if !self.usb_connected {
            self.usb_drop = self.usb_drop.wrapping_add(data.len() as u32);
            return;
        }
        let n = data.len().min(self.usb.writeable());
        if n > 0 {
            let _ = self.usb.set(&data[..n]);
            if let Some(notify) = self.on_usb_tx {
                notify();
            }
        }
        self.usb_drop = self.usb_drop.wrapping_add((data.len() - n) as u32);
    }

    // --- USB (Hardware-Anbindung) ---------------------------------------------

    /// Wird aufgerufen, nachdem Daten in den USB-Ringpuffer gestellt wurden,
    /// z.B. um den CDC-Sende-Task zu wecken.
    pub fn set_usb_notify(&mut self, notify: fn()) {
        self.on_usb_tx = Some(notify);
    }

    /// Meldet, ob ein Terminal an USB-CDC verbunden ist (`tud_cdc_connected`,
    /// DTR gesetzt). Beim Trennen werden wartende Daten verworfen.
    pub fn usb_set_connected(&mut self, connected: bool) {
        if !connected && !self.usb.is_empty() {
            self.usb_drop = self.usb_drop.wrapping_add(self.usb.used() as u32);
            self.usb.clear();
        }
        self.usb_connected = connected;
    }

    /// `true`, wenn ein Terminal an USB-CDC verbunden ist.
    pub const fn usb_connected(&self) -> bool {
        self.usb_connected
    }

    /// Holt bis zu `out.len()` Bytes (z.B. ein 64-Byte-Paket) aus dem
    /// USB-Ringpuffer; 0, wenn nichts wartet (`tud_cdc_write`).
    pub fn usb_take(&mut self, out: &mut [u8]) -> usize {
        self.usb.get(out)
    }

    /// `true`, wenn Daten für USB warten.
    pub fn usb_pending(&self) -> bool {
        !self.usb.is_empty()
    }

    /// Verworfene USB-Bytes: kein Terminal verbunden oder Ringpuffer voll
    /// (`usb_drop_cnt`).
    pub const fn usb_dropped(&self) -> u32 {
        self.usb_drop
    }

    // --- Senden (Hardware-Anbindung) ------------------------------------------

    /// `true`, wenn noch Zeilen auf das Senden warten oder gesendet werden.
    pub fn tx_pending(&self) -> bool {
        self.pool.free_count() < POOL
    }

    /// `true`, wenn gerade Zeilen gesendet werden (`isio.cbuffer != NULL`).
    pub const fn tx_busy(&self) -> bool {
        self.sending > 0
    }

    /// Kopiert die ältesten wartenden Zeilen am Stück nach `out`, so viele
    /// hineinpassen, und markiert sie als "wird gesendet"
    /// (`serial_dma_tx_start`). Liefert die Länge, 0 wenn nichts zu senden
    /// ist. Danach [`tx_done`](Self::tx_done) oder
    /// [`tx_failed`](Self::tx_failed) aufrufen.
    ///
    /// Ein erneuter Aufruf vor `tx_done` liefert denselben Block. Ist
    /// schon die erste Zeile länger als `out`, wird sie gekürzt geliefert.
    pub fn tx_take(&mut self, out: &mut [u8]) -> usize {
        if self.sending == 0 {
            // Älteste Zeile suchen; der Pool ist ein Ring, die folgenden
            // Zeilen liegen dahinter.
            match (0..POOL)
                .map(|k| (self.send_idx + k) % POOL)
                .find(|&i| self.pool[i].is_used())
            {
                Some(i) => self.send_idx = i,
                None => return 0,
            }
        }
        let limit = if self.sending == 0 { POOL } else { self.sending };
        let (mut n, mut cnt) = (0, 0);
        while cnt < limit {
            let i = (self.send_idx + cnt) % POOL;
            if !self.pool[i].is_used() {
                break;
            }
            let data = self.pool[i].contiguous();
            if n + data.len() > out.len() {
                if cnt == 0 {
                    n = out.len();
                    out.copy_from_slice(&data[..n]);
                    cnt = 1;
                }
                break;
            }
            out[n..n + data.len()].copy_from_slice(data);
            n += data.len();
            cnt += 1;
        }
        self.sending = cnt;
        n
    }

    /// Die mit [`tx_take`](Self::tx_take) geholten Zeilen sind gesendet
    /// (`HAL_UART_TxCpltCallback` / `serial_tx_done`).
    pub fn tx_done(&mut self) {
        for k in 0..self.sending {
            let _ = self.pool.release((self.send_idx + k) % POOL);
        }
        self.send_idx = (self.send_idx + self.sending) % POOL;
        self.sending = 0;
    }

    /// Senden der geholten Zeilen ist fehlgeschlagen; sie werden verworfen
    /// und als Überlauf gezählt (`HAL_UART_ErrorCallback`).
    pub fn tx_failed(&mut self) {
        self.overflow += self.sending as u32;
        self.tx_done();
    }

    // --- Empfang ---------------------------------------------------------------

    /// Zeilenmodus ein/aus (`serial_set_line_mode`): Eingaben werden erst bei
    /// CR/LF übernommen, Backspace/DEL löscht das letzte Zeichen.
    pub fn set_line_mode(&mut self, on: bool) {
        self.line_mode = on;
        self.collect.clear();
    }

    /// `true`, wenn der Zeilenmodus aktiv ist.
    pub const fn line_mode(&self) -> bool {
        self.line_mode
    }

    /// Verarbeitet einen empfangenen Block (`HAL_UARTEx_RxEventCallback`).
    pub fn rx_event(&mut self, data: &[u8]) {
        if self.line_mode {
            self.rx_collect_line(data);
        } else {
            self.input.clear();
            let n = data.len().min(RX_BUFFER_SIZE);
            if n > 0 {
                let _ = self.input.set(&data[..n]);
            }
            self.input.to_lower();
            self.apply_change();
        }
    }

    /// `serial_rx_collect_line`
    fn rx_collect_line(&mut self, data: &[u8]) {
        for &c in data {
            match c {
                b'\r' | b'\n' => {
                    if !self.collect.is_empty() {
                        self.input.clear();
                        let _ = self.collect.transfer_to(&mut self.input);
                        self.input.to_lower();
                        self.apply_change();
                    }
                }
                b'\x08' | 0x7f => {
                    self.collect.pop();
                }
                _ => {
                    let _ = self.collect.push(c);
                }
            }
        }
    }

    /// Wertet die Eingabe als Tastennummer aus (`serial_apply_change`).
    fn apply_change(&mut self) {
        let text = self.input.contiguous().trim_ascii();
        let Some(idx) = cuint82int(text).filter(|&v| v >= 0) else {
            return;
        };
        if !self.state.is_dirty() {
            let ok = self.state.propagate(idx as usize).is_ok();
            let value = self.state.key(idx as usize).unwrap_or_default();
            self.pending = Some(KeyApplied {
                idx: idx as u8,
                ok,
                value,
            });
        }
    }

    /// Letzte vollständige Eingabe (klein geschrieben).
    pub fn input(&self) -> &[u8] {
        self.input.contiguous()
    }

    /// Verwirft die letzte Eingabe.
    pub fn clear_input(&mut self) {
        self.input.clear();
    }

    /// Letzte Eingabe als Zahl (`serial_waitForNumber`, wie `strtol`):
    /// führende Leerzeichen, optionales Vorzeichen, Ziffern bis zum ersten
    /// anderen Zeichen. `None`, wenn keine Ziffern vorhanden sind (z.B. `"r"`).
    pub fn wait_for_number(&self) -> Option<i32> {
        let s = self.input().trim_ascii_start();
        let (neg, digits) = match s {
            [b'-', rest @ ..] => (true, rest),
            [b'+', rest @ ..] => (false, rest),
            _ => (false, s),
        };
        let n = digits.iter().take_while(|c| c.is_ascii_digit()).count();
        if n == 0 {
            return None;
        }
        let mut v: i64 = 0;
        for &d in &digits[..n] {
            v = (v * 10 + (d - b'0') as i64).min(i32::MAX as i64 + 1);
        }
        let v = if neg { -v } else { v };
        i32::try_from(v).ok()
    }

    /// Gibt eine anstehende `"Key applied"`-Meldung aus und liefert das
    /// Label der weitergeschalteten Taste (`serial_scan`).
    pub fn scan(&mut self) -> Option<u8> {
        let k = self.pending.take()?;
        let _ = writeln!(
            self,
            "Key applied: res={}, propagate={}, isio.state[{}]={}",
            k.idx,
            if k.ok { 0 } else { -1 },
            k.idx,
            k.value as u8
        );
        if k.ok {
            self.state.label(k.idx as usize)
        } else {
            None
        }
    }

    /// Wie [`scan`](Self::scan), aber ohne `"Key applied"`-Meldung: liefert
    /// das Label der zuletzt per Zahl weitergeschalteten Taste.
    pub fn take_key(&mut self) -> Option<u8> {
        let k = self.pending.take()?;
        if k.ok {
            self.state.label(k.idx as usize)
        } else {
            None
        }
    }

    /// Setzt Ein-/Ausgabepuffer und State zurück (`serial_reset`).
    pub fn reset(&mut self) {
        self.collect.reset();
        self.input.reset();
        self.line.reset();
        self.line_truncated = false;
        self.pending = None;
        self.state.reset();
    }
}

/// Text an die Konsole (`_write`). Ausgegeben wird zeilenweise.
impl<const POOL: usize> fmt::Write for SerialCore<POOL> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for &b in s.as_bytes() {
            self.put_byte(b);
        }
        Ok(())
    }
}

/// Das Terminal als Tastatur (`serial_dev`).
impl<const POOL: usize> Keyboard for SerialCore<POOL> {
    fn kind(&self) -> KeyboardType {
        KeyboardType::Terminal
    }

    fn scan<D: DelayNs>(&mut self, _delay: &mut D) -> EmResult<Option<u8>> {
        Ok(SerialCore::scan(self))
    }

    fn state(&self) -> &State {
        &self.state
    }

    fn state_mut(&mut self) -> &mut State {
        &mut self.state
    }
}

// ---------------------------------------------------------------------------
// Globale Konsole (isio) und printf-Ersatz
// ---------------------------------------------------------------------------

/// Konsole mit [`POOL_SIZE`] Zeilen Sende-Queue.
pub type Serial = SerialCore<POOL_SIZE>;

/// Globale Konsole (`isio`), geschützt durch eine Critical Section.
pub static SERIAL: Mutex<RefCell<Serial>> =
    Mutex::new(RefCell::new(Serial::new(PrintMode::USE_UART)));

/// Führt `f` mit exklusivem Zugriff auf [`SERIAL`] aus.
pub fn with<R>(f: impl FnOnce(&mut Serial) -> R) -> R {
    critical_section::with(|cs| f(&mut SERIAL.borrow_ref_mut(cs)))
}

/// [`fmt::Write`] auf die globale Konsole, z.B. für
/// `state.write_to(&mut Printer, …)`.
#[derive(Debug, Clone, Copy, Default)]
pub struct Printer;

impl fmt::Write for Printer {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        with(|ser| ser.write_str(s))
    }
}

/// `printf` auf die globale Konsole [`SERIAL`](crate::serial::SERIAL).
#[macro_export]
macro_rules! sprint {
    ($($arg:tt)*) => {{
        let _ = ::core::fmt::Write::write_fmt(&mut $crate::serial::Printer, format_args!($($arg)*));
    }};
}

/// Wie [`sprint!`](crate::sprint) mit Zeilenende (`"\r\n"`).
#[macro_export]
macro_rules! sprintln {
    () => {
        $crate::sprint!("\n")
    };
    ($($arg:tt)*) => {{
        $crate::sprint!($($arg)*);
        $crate::sprint!("\n");
    }};
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::string::String;
    use std::vec::Vec;

    type Core = SerialCore<4>;

    fn tick() -> u32 {
        1234
    }

    /// Holt alle wartenden Zeilen wie der Sende-Task und trennt die Blöcke
    /// wieder in Zeilen.
    fn drain(s: &mut Core) -> Vec<String> {
        let mut lines = Vec::new();
        let mut buf = [0u8; 4 * TX_BUFFER_SIZE];
        loop {
            let n = s.tx_take(&mut buf);
            if n == 0 {
                break;
            }
            let text = String::from_utf8_lossy(&buf[..n]).into_owned();
            lines.extend(text.split_inclusive("\r\n").map(String::from));
            s.tx_done();
        }
        lines
    }

    #[test]
    fn plain_lines_get_crlf() {
        let mut s = Core::new(PrintMode::USE_UART);
        write!(s, "Hallo {}\nWelt\r\n", 42).unwrap();
        assert_eq!(drain(&mut s), ["Hallo 42\r\n", "Welt\r\n"]);
        assert_eq!(s.byte_per_second(), 16);
        assert_eq!(s.byte_per_second(), 0);
    }

    #[test]
    fn timestamp_and_gap() {
        let mut s = Core::new(PrintMode::USE_UART | PrintMode::TIMESTAMP | PrintMode::GAP_DETECT);
        s.set_tick(tick);
        writeln!(s, "a").unwrap();
        writeln!(s, "b").unwrap();
        assert_eq!(
            drain(&mut s),
            ["0000001234:  0 a\r\n", "0000001234:  1 b\r\n"]
        );
    }

    #[test]
    fn long_line_is_truncated() {
        let mut s = Core::new(PrintMode::USE_UART | PrintMode::TIMESTAMP);
        let long = "x".repeat(200);
        writeln!(s, "{long}").unwrap();
        let lines = drain(&mut s);
        assert_eq!(lines[0].len(), TX_BUFFER_SIZE);
        assert!(lines[0].starts_with("0000000000: xxx"));
        assert!(lines[0].ends_with("x?\r\n"));
        assert_eq!(s.overflow(), 1);
        // Genau passend: keine Kürzung
        let fit = "y".repeat(TX_BUFFER_SIZE - 12 - 2);
        writeln!(s, "{fit}").unwrap();
        assert!(drain(&mut s)[0].ends_with("y\r\n"));
        assert_eq!(s.overflow(), 1);
    }

    #[test]
    fn partial_line_needs_flush() {
        let mut s = Core::new(PrintMode::USE_UART);
        write!(s, "> ").unwrap();
        assert!(!s.tx_pending());
        s.flush_line();
        assert_eq!(drain(&mut s), ["> "]);
    }

    #[test]
    fn pool_full_counts_overflow() {
        let mut s = Core::new(PrintMode::USE_UART);
        for i in 0..6 {
            writeln!(s, "{i}").unwrap();
        }
        assert_eq!(s.overflow(), 2);
        assert_eq!(drain(&mut s), ["0\r\n", "1\r\n", "2\r\n", "3\r\n"]);
        writeln!(s, "neu").unwrap();
        assert_eq!(drain(&mut s), ["neu\r\n"]);
    }

    #[test]
    fn tx_order_and_failure() {
        let mut s = Core::new(PrintMode::USE_UART);
        writeln!(s, "a").unwrap();
        writeln!(s, "b").unwrap();
        // Puffer für genau eine Zeile: Zeilen einzeln
        let mut buf = [0u8; 3];
        assert_eq!(s.tx_take(&mut buf), 3);
        assert!(s.tx_busy());
        assert_eq!(s.tx_take(&mut buf), 3); // gleiche Zeile, solange nicht fertig
        assert_eq!(&buf[..3], b"a\r\n");
        s.tx_failed();
        assert_eq!(s.overflow(), 1);
        assert_eq!(drain(&mut s), ["b\r\n"]);
        assert!(!s.tx_pending());
    }

    #[test]
    fn tx_takes_all_lines_at_once() {
        let mut s = Core::new(PrintMode::USE_UART);
        writeln!(s, "a").unwrap();
        writeln!(s, "b").unwrap();
        writeln!(s, "c").unwrap();
        let mut buf = [0u8; TX_BUFFER_SIZE];
        assert_eq!(s.tx_take(&mut buf), 9);
        assert_eq!(&buf[..9], b"a\r\nb\r\nc\r\n");
        // Neue Zeile während des Sendens: derselbe Block, die neue folgt danach
        writeln!(s, "d").unwrap();
        assert_eq!(s.tx_take(&mut buf), 9);
        s.tx_done();
        assert_eq!(s.tx_take(&mut buf), 3);
        assert_eq!(&buf[..3], b"d\r\n");
        s.tx_failed();
        assert_eq!(s.overflow(), 1);
        assert!(!s.tx_pending());

        // Nur so viele Zeilen wie in den Puffer passen
        for _ in 0..3 {
            writeln!(s, "x").unwrap();
        }
        let mut small = [0u8; 7];
        assert_eq!(s.tx_take(&mut small), 6);
        s.tx_done();
        assert_eq!(s.tx_take(&mut small), 3);
        s.tx_done();
        assert!(!s.tx_pending());
    }

    #[test]
    fn no_uart_or_measure_sends_nothing() {
        let mut s = Core::new(PrintMode::NONE);
        writeln!(s, "x").unwrap();
        assert!(!s.tx_pending());
        s.set_mode(PrintMode::USE_UART | PrintMode::MEASURE_BYTE_PER_SECONDS);
        writeln!(s, "abc").unwrap();
        assert!(!s.tx_pending());
        assert_eq!(s.byte_per_second(), 3 + 5);
    }

    #[test]
    fn take_key_is_silent() {
        let mut s = Core::new(PrintMode::USE_UART);
        s.rx_event(b"5");
        assert_eq!(s.take_key(), Some(b'5'));
        assert_eq!(s.take_key(), None);
        assert_eq!(s.state().key(5), Ok(KeyState::Blinking));
        assert!(!s.tx_pending()); // keine Ausgabe
    }

    #[test]
    fn rx_number_propagates_key() {
        let mut s = Core::new(PrintMode::USE_UART);
        s.rx_event(b"3");
        assert_eq!(s.wait_for_number(), Some(3));
        assert_eq!(s.scan(), Some(b'3'));
        assert_eq!(s.state().key(3), Ok(KeyState::Blinking));
        assert_eq!(
            drain(&mut s),
            ["Key applied: res=3, propagate=0, isio.state[3]=1\r\n"]
        );
        // dirty → keine weitere Übernahme, bis undirty
        s.rx_event(b"3");
        assert_eq!(s.scan(), None);
        s.undirty();
        s.rx_event(b"3\r\n");
        assert_eq!(s.scan(), Some(b'3'));
        assert_eq!(s.state().key(3), Ok(KeyState::On));
    }

    #[test]
    fn rx_command_is_lowercased_and_not_a_number() {
        let mut s = Core::new(PrintMode::USE_UART);
        s.rx_event(b"R");
        assert_eq!(s.input(), b"r");
        assert_eq!(s.wait_for_number(), None);
        assert_eq!(s.scan(), None);
        s.rx_event(b" -12x");
        assert_eq!(s.wait_for_number(), Some(-12));
    }

    #[test]
    fn line_mode_collects_until_cr() {
        let mut s = Core::new(PrintMode::USE_UART);
        s.set_line_mode(true);
        s.rx_event(b"1");
        assert_eq!(s.input(), b"");
        s.rx_event(b"x\x082"); // "1", "x", Backspace, "2"
        s.rx_event(b"\r\n");
        assert_eq!(s.input(), b"12");
        assert_eq!(s.wait_for_number(), Some(12));
        assert_eq!(s.scan(), Some(b'C'));
        s.rx_event(b"\r\n"); // leere Zeile ändert nichts
        assert_eq!(s.input(), b"12");
    }

    #[test]
    fn usb_output_alongside_uart() {
        let mut s = Core::new(PrintMode::USE_UART | PrintMode::USE_USB);
        writeln!(s, "ohne Terminal").unwrap();
        assert_eq!(s.usb_dropped(), 15); // nicht verbunden: verworfen wie in C
        assert!(!s.usb_pending());
        s.usb_set_connected(true);
        writeln!(s, "Hallo USB").unwrap();
        let mut pkt = [0u8; 4];
        let mut got = Vec::new();
        loop {
            let n = s.usb_take(&mut pkt);
            if n == 0 {
                break;
            }
            got.extend_from_slice(&pkt[..n]);
        }
        assert_eq!(got, b"Hallo USB\r\n");
        // die UART bekommt beide Zeilen
        assert_eq!(drain(&mut s), ["ohne Terminal\r\n", "Hallo USB\r\n"]);
    }

    #[test]
    fn usb_only_and_overflow() {
        let mut s = Core::new(PrintMode::USE_USB);
        s.usb_set_connected(true);
        let line = "x".repeat(90);
        for _ in 0..6 {
            writeln!(s, "{line}").unwrap(); // 6 x 92 Bytes > 512
        }
        assert!(!s.tx_pending()); // keine UART
        assert_eq!(s.usb_dropped(), 6 * 92 - USB_TX_BUFFER_SIZE as u32);
        s.usb_set_connected(false); // Trennen verwirft den Rest
        assert!(!s.usb_pending());
        assert_eq!(s.usb_dropped(), 6 * 92);
    }

    #[test]
    fn global_printer() {
        with(|s| {
            s.set_mode(PrintMode::USE_UART);
            while s.tx_take(&mut [0u8; TX_BUFFER_SIZE]) > 0 {
                s.tx_done();
            }
        });
        crate::sprintln!("Wert {}", 7);
        crate::sprint!("a");
        crate::sprintln!();
        let mut buf = [0u8; TX_BUFFER_SIZE];
        let n = with(|s| s.tx_take(&mut buf));
        assert_eq!(&buf[..n], b"Wert 7\r\na\r\n");
        with(|s| s.tx_done());
    }
}
