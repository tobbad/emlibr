# emlibr

Embedded-Rust-Utility-Bibliothek – Rust-Portierung von
[emLibC](https://github.com/tobbad/emLibC).

* `#![no_std]`, keine Allokation
* MCU-unabhängig: GPIOs und Delays über [`embedded-hal`](https://docs.rs/embedded-hal) 1.0
* Host-Tests mit `cargo test` (ersetzt GoogleTest und den `UNIT_TEST`-Schalter)

## Module

| Modul      | emLibC                   | Inhalt                                    | Status |
|------------|--------------------------|-------------------------------------------|--------|
| `common`   | `common.h`               | Fehlertyp, CRC16, Hexdump, Helfer         | ✅     |
| `state`    | `state.h`                | Tastenzustände (`State`, `KeyState`)      | ✅     |
| `buffer`   | `buffer.h`               | Linear-/Ringpuffer `Buffer<N>`            | ✅     |
| `buffer_pool` | `buffer_pool.h`       | Pufferpool `BufferPool<N, CNT>`           | ✅     |
| `gpio`     | `_gpio.h`, `gpio_port.h` | `LedPin`, `LedPort`                       | ✅     |
| `stateled` | `stateled.h`             | LED-Zeile zur Anzeige eines `State`       | ✅     |
| `xpad`     | `xpad.h`, `keyboard.h`   | Tastenmatrix 4×4, 8-Tasten-Pad            | ✅     |
| `cycle`    | `cycle.h`                | Zeitschlitz-Zyklus, Master/Slave-Sync     | ✅     |
| `serial`   | `wire/serial.h`          | Konsole: `sprintln!`, Sende-Queue, RX, USB | ✅     |
| `msc`, `usb` | tinyUSB MSC, `msc_disc.c` | Mass Storage (SCSI/BOT), FAT12-RAM-Disk; `usb` hinter Feature | ✅ |
| `defaults` | Default-Pins             | `def_port!`, `default_xscan_dev!`, …      | ✅     |
| …          | `_time`, `slip`, `packet`, `i2c`, `spi`, … |                | offen  |

Das Binärformat von `State` (`State::to_bytes`, 36 Bytes) und dessen CRC sind
kompatibel zu `state_t` aus emLibC.

## Features

| Feature    | Inhalt                                               |
|------------|------------------------------------------------------|
| `cortex-m` | `common::in_interrupt()`                             |
| `stm32l4`  | `common::board_get_unique_id()` (liest `UID_BASE`)   |
| `stm32l476rg` | `defaults`: Default-Geräte aus emLibC (embassy-stm32) |

## Verwendung

```toml
[dependencies]
emlibr = { git = "https://github.com/tobbad/emlibr" }
```

```rust
use emlibr::state::{KeyState, State};

let mut s = State::new();
s.propagate_by_label(b'3')?;          // Off -> Blinking
assert_eq!(s.key_by_label(b'3')?, KeyState::Blinking);
```

## Tests

```bash
cargo test
cargo build --target thumbv7em-none-eabihf --features cortex-m,stm32l4
```

Ein Demo-Projekt für das Nucleo-L476RG ist
[stm32l476rg_emLibR_test](https://github.com/tobbad/stm32l476rg_emLibR_test).

## Lizenz

MIT
