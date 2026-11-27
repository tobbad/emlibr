//! # emlibr
//!
//! Rust-Portierung der Embedded-C-Bibliothek
//! [emLibC](https://github.com/tobbad/emLibC).
//!
//! Die Crate ist `#![no_std]`, alloziert nicht und ist unabhängig von
//! einer bestimmten MCU. GPIOs und Delays werden über die Traits aus
//! [`embedded_hal`] 1.0 angesprochen, sodass jede HAL verwendet werden kann.
//!
//! | Modul        | emLibC                     | Inhalt                               |
//! |--------------|----------------------------|--------------------------------------|
//! | [`common`]   | `common.h`                 | Fehlertyp, CRC16, Hexdump, Helfer    |
//! | [`cycle`]    | `cycle.h`                  | Zeitschlitz-Zyklus, Master/Slave     |
//! | [`buffer`]   | `buffer.h`                 | Linear-/Ringpuffer `Buffer<N>`       |
//! | [`buffer_pool`] | `buffer_pool.h`         | Pool `BufferPool<N, CNT>`            |
//! | [`state`]    | `state.h`                  | Tastenzustände (`State`, `KeyState`) |
//! | [`gpio`]     | `_gpio.h`, `gpio_port.h`   | `LedPin`, `LedPort`                  |
//! | [`stateled`] | `stateled.h`               | LED-Zeile zur Anzeige eines `State`  |
//! | [`xpad`]     | `xpad.h`, `keyboard.h`     | Tastenmatrix, 8-Tasten-Pad           |
//! | [`serial`]   | `wire/serial.h`            | Konsole, `sprintln!` (printf)        |
//!
//! Weitere hardwarenahe Funktionen sind hinter Features versteckt:
//!
//! | Feature     | Inhalt                                                  |
//! |-------------|---------------------------------------------------------|
//! | `cortex-m`  | `common::in_interrupt`                                  |
//! | `stm32l4`   | `common::board_get_unique_id` (liest `UID_BASE`)        |
//! | `stm32l476rg` | `defaults`: Default-Pins aus emLibC mit embassy-stm32 |
//!
//! ## Unterschiede zu emLibC
//!
//! * Statusrückgaben (`em_msg`) werden zu [`EmResult`] bzw. `bool`/`Option`.
//! * Der `UNIT_TEST`-Schalter entfällt: Host-Tests laufen mit `cargo test`.
//! * Statt `printf` wird in einen [`core::fmt::Write`] geschrieben
//!   (z.B. RTT, UART oder [`common::SliceWriter`]).
//! * Globale Zustände (z.B. die State-History) werden explizit übergeben.

#![no_std]
#![deny(unsafe_op_in_unsafe_fn)]
#![warn(missing_docs)]

#[cfg(test)]
extern crate std;

pub mod buffer;
pub mod buffer_pool;
pub mod common;
pub mod cycle;
#[cfg(feature = "stm32l476rg")]
pub mod defaults;
pub mod gpio;
pub mod msc;
pub mod serial;
pub mod state;
pub mod stateled;
#[cfg(feature = "usb")]
pub mod usb;
pub mod xpad;

pub use common::{EmError, EmResult};
