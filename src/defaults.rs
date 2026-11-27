//! Default-Geräte für den STM32L476RG mit embassy-stm32 (Feature `stm32l476rg`).
//!
//! Entspricht der Initialisierung in emLibC:
//!
//! | emLibC                                   | emlibr                                   |
//! |------------------------------------------|------------------------------------------|
//! | `stateled_init(…, NULL, …)` → `def_port` | [`def_port!`](crate::def_port)`(p)`      |
//! | `stateled_init(…, port, …)`              | [`led_port`]`([pins…])`                  |
//! | `xpad_init(…, XSCAN, NULL)`              | [`default_xscan_dev!`](crate::default_xscan_dev)`(p)` |
//! | `xpad_init(…, XSCAN, dev)`               | [`xscan_dev`]`(spalten, zeilen)`         |
//! | `xpad_init(…, EIGHTKEY, NULL)`           | [`default_eight_dev!`](crate::default_eight_dev)`(p)` |
//! | `xpad_init(…, EIGHTKEY, dev)`            | [`eight_dev`]`([pins…])`                 |
//!
//! Die Makros nehmen die Default-Pins aus den `embassy_stm32::Peripherals`
//! (`p`), die Funktionen akzeptieren beliebige Pins und konfigurieren sie
//! genau wie emLibC. Ein doppelt belegter Pin (z.B. PA5 für LD2 und
//! `default_xscan_dev`) ist ein Compilerfehler (`use of moved value`).
//!
//! ```ignore
//! let p = embassy_stm32::init(Default::default());
//! let mut line = StateLed::new(emlibr::def_port!(p), 50, 1);
//! let mut pad = emlibr::default_xscan_dev!(p);
//! // oder mit eigenen Pins:
//! let mut keys = emlibr::defaults::eight_dev([p.PB0.into(), p.PB1.into()]);
//! ```
//!
//! Default-Pins (wie in emLibC `stateled.c` / `xpad.c`):
//!
//! * `def_port`: PC8, PC6, PB15, PB14, PB13, PB12, PB2, PC14, PB5, PB6
//!   (Push-Pull, Speed Low, aktiv low, Start aus)
//! * `default_xscan_dev`: Spalten PC1, PC2, PC3, PA0 (Push-Pull, Start high),
//!   Zeilen PA4, PA5, PC15, PC9 (Eingang, Pull-up)
//! * `default_eight_dev`: PC1, PC2, PC3, PA0, PA4, PA5, PC15, PC9
//!   (Eingang, Pull-up)
//!
//! Achtung Nucleo-L476RG: PA5 ist dort LD2, PC14/PC15 hängen ab Werk am
//! LSE-Quarz (Lötbrücken SB48/SB49).

pub use embassy_stm32;
use embassy_stm32::Peri;
use embassy_stm32::gpio::{AnyPin, Input, Level, Output, Pull, Speed};

use crate::gpio::{LedPin, LedPort};
use crate::xpad::{EIGHT_BUTTON_CNT, EightKey, XScan};

/// Beliebiger GPIO-Pin (`p.PXn.into()`).
pub type Pin = Peri<'static, AnyPin>;

/// Anzahl LEDs in `def_port`.
pub const DEF_PORT_CNT: usize = 10;
/// Anzahl Spalten des Default-Tastenfelds (`SPALTEN_CNT`).
pub const SPALTEN_CNT: usize = 4;
/// Anzahl Zeilen des Default-Tastenfelds (`ZEILEN_CNT`).
pub const ZEILEN_CNT: usize = 4;

/// Default-LED-Zeile (`def_port`).
pub type DefPort = LedPort<Output<'static>, DEF_PORT_CNT>;
/// Default-Tastenmatrix (`default_xscan_dev`).
pub type XScanDev = XScan<Output<'static>, Input<'static>, SPALTEN_CNT, ZEILEN_CNT>;
/// Default-8-Tasten-Pad (`default_eight_dev`).
pub type EightDev = EightKey<Input<'static>, EIGHT_BUTTON_CNT>;

/// LED-Zeile mit eigenen Pins, konfiguriert wie `def_port`:
/// Push-Pull, Speed Low, aktiv low (`inv = true`), Start aus (`def = false`).
pub fn led_port<const N: usize>(pins: [Pin; N]) -> LedPort<Output<'static>, N> {
    LedPort::new(pins.map(|p| {
        // Level::High = aus bei aktiv low (inv ^ def), wie GpioPinInit().
        let out = Output::new(p, Level::High, Speed::Low);
        LedPin::new(out, true, false).unwrap_or_else(|_| unreachable!())
    }))
}

/// Tastenmatrix mit eigenen Pins, konfiguriert wie `default_xscan_dev`:
/// Spalten Push-Pull (Start high), Zeilen Eingang mit Pull-up,
/// Labels [`XSCAN_LABELS`](crate::xpad::XSCAN_LABELS).
pub fn xscan_dev<const S: usize, const Z: usize>(
    spalten: [Pin; S],
    zeilen: [Pin; Z],
) -> XScan<Output<'static>, Input<'static>, S, Z> {
    let spalten = spalten.map(|p| Output::new(p, Level::High, Speed::Low));
    let zeilen = zeilen.map(|p| Input::new(p, Pull::Up));
    XScan::new(spalten, zeilen).expect("xscan_dev: S * Z <= 16")
}

/// Direkt angeschlossene Tasten mit eigenen Pins, konfiguriert wie
/// `default_eight_dev`: Eingang mit Pull-up, Labels
/// [`EIGHT_LABELS`](crate::xpad::EIGHT_LABELS).
pub fn eight_dev<const N: usize>(pins: [Pin; N]) -> EightKey<Input<'static>, N> {
    EightKey::new(pins.map(|p| Input::new(p, Pull::Up))).expect("eight_dev: N <= 16")
}

/// Default-LED-Zeile aus emLibC `stateled.c` (`def_port`), liefert [`DefPort`].
///
/// `p` sind die `embassy_stm32::Peripherals`; die Pins werden daraus entnommen.
#[macro_export]
macro_rules! def_port {
    ($p:ident) => {
        $crate::defaults::led_port([
            $p.PC8.into(),  // 0 data 0                         led 0
            $p.PC6.into(),  // 1 data 1                         led 1
            $p.PB15.into(), // 2 data 2                         led 2
            $p.PB14.into(), // 3 data 3                         led 3
            $p.PB13.into(), // 4 subslot toggle                 led 4
            $p.PB12.into(), // 5 slot toggle                    led 5
            $p.PB2.into(),  // 6 cycle toggle                   led 6
            $p.PC14.into(), // 7 1 when tx active               led 7
            $p.PB5.into(),  // 8 1 when rx active               led fehler
            $p.PB6.into(),  // 9 0->1->0 when cycle is updated  led normal
        ])
    };
}

/// Default-Tastenmatrix aus emLibC `xpad.c` (`default_xscan_dev`), liefert
/// [`XScanDev`](crate::defaults::XScanDev).
#[macro_export]
macro_rules! default_xscan_dev {
    ($p:ident) => {
        $crate::defaults::xscan_dev(
            // Spalten (Output)
            [$p.PC1.into(), $p.PC2.into(), $p.PC3.into(), $p.PA0.into()],
            // Zeilen (Input, Pull-up)
            [$p.PA4.into(), $p.PA5.into(), $p.PC15.into(), $p.PC9.into()],
        )
    };
}

/// Default-8-Tasten-Pad aus emLibC `xpad.c` (`default_eight_dev`), liefert
/// [`EightDev`](crate::defaults::EightDev).
#[macro_export]
macro_rules! default_eight_dev {
    ($p:ident) => {
        $crate::defaults::eight_dev([
            $p.PC1.into(),  // Taste 1
            $p.PC2.into(),  // Taste 2
            $p.PC3.into(),  // Taste 3
            $p.PA0.into(),  // Taste 4
            $p.PA4.into(),  // Taste 5
            $p.PA5.into(),  // Taste 6
            $p.PC15.into(), // Taste 7
            $p.PC9.into(),  // Taste 8
        ])
    };
}
