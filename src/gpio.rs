//! GPIO-Abstraktion, Rust-Pendant zu `port/` (`_gpio.h`, `gpio_port.h`).
//!
//! Statt der STM32-HAL werden die Traits aus [`embedded_hal::digital`]
//! verwendet. Die Pins werden vom Anwender mit seiner HAL konfiguriert und
//! übergeben; emlibr kümmert sich nur noch um Logik (Inversion, Masken, …).

use embedded_hal::digital::{OutputPin, PinState};

use crate::common::{EmError, EmResult};

/// Ausgangspin mit logischem Zustand und optionaler Inversion (`gpio_pin_t`).
///
/// `on == true` bedeutet "aktiv"; bei `inv == true` wird dafür der Pegel
/// low ausgegeben (z.B. LED gegen VCC).
#[derive(Debug)]
pub struct LedPin<P> {
    pin: P,
    inv: bool,
    def: bool,
    on: bool,
}

impl<P: OutputPin> LedPin<P> {
    /// Neuer Pin. `inv`: Polarität invertiert, `def`: Startzustand
    /// (`GpioPinInit`). Der Startzustand wird sofort ausgegeben.
    pub fn new(pin: P, inv: bool, def: bool) -> EmResult<Self> {
        let mut p = Self {
            pin,
            inv,
            def,
            on: def,
        };
        p.write(def)?;
        Ok(p)
    }

    /// Setzt den logischen Zustand (`GpioPinWrite`).
    pub fn write(&mut self, on: bool) -> EmResult {
        self.on = on;
        self.pin
            .set_state(PinState::from(on ^ self.inv))
            .map_err(|_| EmError::Io)
    }

    /// Schaltet den logischen Zustand um (`GpioPinToggle`).
    pub fn toggle(&mut self) -> EmResult {
        self.write(!self.on)
    }

    /// Aktueller logischer Zustand.
    pub fn is_on(&self) -> bool {
        self.on
    }

    /// Invertiert die Polarität und gibt den Startzustand aus.
    pub fn toggle_polarity(&mut self) -> EmResult {
        self.inv = !self.inv;
        self.write(self.def)
    }

    /// Gibt den HAL-Pin zurück.
    pub fn release(self) -> P {
        self.pin
    }
}

/// Gruppe von `N` Ausgangspins (`gpio_port_t`).
///
/// [`set`](Self::set) schreibt nur die Pins, die in der Maske liegen. Die
/// Maske besteht immer aus zusammenhängenden Bits ab Bit 0.
#[derive(Debug)]
pub struct LedPort<P, const N: usize> {
    pins: [LedPin<P>; N],
    mask_size: u8,
}

impl<P: OutputPin, const N: usize> LedPort<P, N> {
    /// Neuer Port mit allen Pins in der Maske (`GpioPortInit`).
    pub fn new(pins: [LedPin<P>; N]) -> Self {
        assert!(N <= 16, "LedPort unterstützt höchstens 16 Pins");
        Self {
            pins,
            mask_size: N as u8,
        }
    }

    /// Anzahl Pins.
    pub const fn len(&self) -> usize {
        N
    }

    /// `true`, wenn der Port keine Pins hat.
    pub const fn is_empty(&self) -> bool {
        N == 0
    }

    /// Aktuelle Maske.
    pub fn mask(&self) -> u16 {
        ((1u32 << self.mask_size) - 1) as u16
    }

    /// Setzt die Maske (`GpioPort_setMask`). Gültig sind nur zusammenhängende
    /// Bits ab Bit 0, höchstens `N` Stück, z.B. `0x000F`.
    pub fn set_mask(&mut self, mask: u16) -> EmResult {
        let size = mask.trailing_ones();
        if size == 0 || size as usize > N || mask >> size != 0 {
            return Err(EmError::OutOfRange);
        }
        self.mask_size = size as u8;
        Ok(())
    }

    /// Schreibt die unteren Bits von `val` auf die Pins in der Maske (`GpioPortSet`).
    pub fn set(&mut self, val: u16) -> EmResult {
        for (i, p) in self
            .pins
            .iter_mut()
            .take(self.mask_size as usize)
            .enumerate()
        {
            p.write(val & (1 << i) != 0)?;
        }
        Ok(())
    }

    /// Logische Zustände aller Pins als Bitmaske.
    pub fn get(&self) -> u16 {
        self.pins
            .iter()
            .enumerate()
            .fold(0, |acc, (i, p)| acc | ((p.is_on() as u16) << i))
    }

    /// Schaltet alle Pins um (`GpioPortToggle`).
    pub fn toggle(&mut self) -> EmResult {
        self.pins.iter_mut().try_for_each(LedPin::toggle)
    }

    /// Invertiert die Polarität aller Pins (`GpioPortTogglePolarity`).
    pub fn toggle_polarity(&mut self) -> EmResult {
        self.pins.iter_mut().try_for_each(LedPin::toggle_polarity)
    }

    /// Zugriff auf Pin `idx`.
    pub fn pin(&mut self, idx: usize) -> EmResult<&mut LedPin<P>> {
        self.pins.get_mut(idx).ok_or(EmError::OutOfRange)
    }

    /// Gibt die Pins zurück.
    pub fn release(self) -> [LedPin<P>; N] {
        self.pins
    }
}

// ---------------------------------------------------------------------------
// Mock-Pins für Host-Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
pub(crate) mod mock {
    use core::convert::Infallible;
    use std::cell::Cell;
    use std::rc::Rc;

    use embedded_hal::delay::DelayNs;
    use embedded_hal::digital::{ErrorType, InputPin, OutputPin};

    /// Pin, dessen Pegel von aussen beobachtet/gesetzt werden kann.
    #[derive(Clone, Default)]
    pub struct MockPin(pub Rc<Cell<bool>>);

    impl MockPin {
        pub fn high(&self) -> bool {
            self.0.get()
        }
        pub fn set(&self, level: bool) {
            self.0.set(level)
        }
    }

    impl ErrorType for MockPin {
        type Error = Infallible;
    }
    impl OutputPin for MockPin {
        fn set_low(&mut self) -> Result<(), Infallible> {
            self.0.set(false);
            Ok(())
        }
        fn set_high(&mut self) -> Result<(), Infallible> {
            self.0.set(true);
            Ok(())
        }
    }
    impl InputPin for MockPin {
        fn is_high(&mut self) -> Result<bool, Infallible> {
            Ok(self.0.get())
        }
        fn is_low(&mut self) -> Result<bool, Infallible> {
            Ok(!self.0.get())
        }
    }

    pub struct NoDelay;
    impl DelayNs for NoDelay {
        fn delay_ns(&mut self, _ns: u32) {}
    }

    pub fn pins<const N: usize>() -> [MockPin; N] {
        core::array::from_fn(|_| MockPin::default())
    }
}

#[cfg(test)]
mod tests {
    use super::mock::*;
    use super::*;

    #[test]
    fn pin_inversion() {
        let m = MockPin::default();
        let mut p = LedPin::new(m.clone(), true, false).unwrap();
        assert!(m.high()); // aus = high bei Inversion
        p.write(true).unwrap();
        assert!(!m.high());
        p.toggle().unwrap();
        assert!(!p.is_on() && m.high());
        p.toggle_polarity().unwrap();
        assert!(!m.high());
    }

    #[test]
    fn port_mask_and_set() {
        let m = pins::<4>();
        let mut port = LedPort::new(m.clone().map(|p| LedPin::new(p, false, false).unwrap()));
        assert_eq!(port.mask(), 0x000F);
        port.set(0b1010).unwrap();
        assert_eq!(
            m.iter().map(MockPin::high).collect::<std::vec::Vec<_>>(),
            [false, true, false, true]
        );
        assert_eq!(port.set_mask(0x0003), Ok(()));
        port.set(0b0101).unwrap();
        assert_eq!(port.get(), 0b1001); // Pins 2/3 unverändert
        assert_eq!(port.set_mask(0x0005), Err(EmError::OutOfRange));
        assert_eq!(port.set_mask(0x001F), Err(EmError::OutOfRange));
        assert_eq!(port.set_mask(0), Err(EmError::OutOfRange));
        port.toggle().unwrap();
        assert_eq!(port.get(), 0b0110);
    }
}
