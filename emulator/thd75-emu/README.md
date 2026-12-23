# thd75-emu

Offline TH-D75 V1.03 ARM926 firmware emulator with optional persistent
storage, virtual SD card, display capture and DSP execution. One [`Radio`]
lives on the thread that constructed it.

## Open a radio

[`Radio::open`] loads the stock sections or updater, optionally boots from
the boot program and keeps settings and card data in a profile directory.
[`Radio::start`] generates factory settings and boots to Home with the
loaded DSP.

```no_run
use std::path::Path;
use thd75_emu::{DspMode, Radio};

# fn main() -> anyhow::Result<()> {
let mut radio = Radio::open(
    Path::new("stock"),
    None,
    None,
    DspMode::Firmware,
    Some(Path::new("my-radio")),
)?;
radio.tune(145_500)?;
assert_eq!(radio.frequency_hz()?, 145_500_000);
# Ok(())
# }
```

## Key the transmitter

[`Radio::set_ptt`] takes a [`PttState`]. Advance guest ticks with
[`Radio::advance`] after both transitions so the firmware processes the
change and arms the opposite edge.

```no_run
use std::path::Path;
use thd75_emu::{DspMode, PttState, Radio};

# fn main() -> anyhow::Result<()> {
let mut radio = Radio::open(Path::new("stock"), None, None, DspMode::Firmware, None)?;
radio.set_ptt(PttState::Down)?;
radio.advance(4)?;
radio.set_ptt(PttState::Up)?;
radio.advance(4)?;
# Ok(())
# }
```

## Documentation

The crate-level documentation covers editing settings, tuning memories and
capturing screenshots. Public methods state their preconditions, errors and
partial state in their rustdoc.

[`Radio`]: https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/lib.rs
[`Radio::open`]: https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/lib.rs
[`Radio::start`]: https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/lib.rs
[`Radio::set_ptt`]: https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/mic.rs
[`PttState`]: https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/lib.rs
[`Radio::advance`]: https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/lib.rs
