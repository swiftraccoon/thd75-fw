# DSP, power and clock experiments

Use the [headless emulator](README.md) with a fresh virtual radio and
your own V1.03 sections or updater. Run these examples from `emulator/`
after building the CLI. They need no radio, sound device or network.

```sh
emu=./target/release/thd75-emu-cli
sections="$THD75_SECTIONS"
"$emu" "$sections" dsp-info
"$emu" "$sections" dsp-handshake
"$emu" "$sections" dsp-stream
"$emu" "$sections" dsp-receive
"$emu" "$sections" dsp-continuous
```

In **Tools → Execution**, choose the question you want to test.

| Diagnostic | What to look for |
| --- | --- |
| **DSP startup report** (`dsp-info`) | Which tasks run, which devices they set up and what the DSP publishes. |
| **DSP handshake** (`dsp-handshake`) | Can the two processors exchange startup messages, reach Home and process twelve more audio frames? |
| **DSP stream** (`dsp-stream`) | What happens to the same tagged input if the ARM leaves the first packet unread? |
| **DSP receive** (`dsp-receive`) | When does band A open, and which serial output words change after an impulse? |
| **DSP continuous** (`dsp-continuous`) | How long does audio already in the filters and DMA buffers last after carrier loss? |

All five use the loaded firmware and leave the running radio alone.
Scroll in either direction, select text or use **Copy report** for the
whole trace. Comparisons include both stock and edited results. The
worker inspects the loaded build only when you request a report or
click **Refresh report**. To pick up changes on disk, select **Back to
execution → Reload edits** in a temporary single-radio session with
edited sections, then request the report again.

## Run the DSP in a radio session

Ordinary GUI, CLI and Rust sessions run the loaded DSP by default.
Start with a temporary radio. The GUI advances time automatically.
Press **F7** to pause or resume, or start with `--paused`. Guest time
can fall behind wall time. Try a menu edit, add a carrier in
**Signals** or run the following stock session from the CLI.

```sh
"$emu" "$sections" --firmware-dsp --stats \
  signal-hz:144075000:128 signal-hz:430000000:155 \
  scan wait:26 inspect stop-scan
```

Band A should pause at 144.075 MHz while B stays at 430 MHz. In this
mode the [running DSP](thd75-emu/src/peer/live.rs) handles commands
from the panel, the sample stream and the ARM. Both processors start
from your images. The DSP keeps its tasks, filter history and DMA
buffers between operations. A temporary snapshot includes that state.
The stock Battery Saver can put the DSP to sleep after carrier loss.
A newly visible signal can register on the meter before receive audio
returns. An unsupported instruction or message stops execution. Rewind to an
earlier snapshot or reopen the radio.

For a longer check, [replay a dual-band scan](scenarios/dsp-receive.txt).
It raises the 800 Hz receive equalizer by 3 dB, opens both receivers,
clears the carriers for 37.5 guest seconds and brings them back.
The replay checks the meter and squelch separately as the DSP wakes.
With stock input 0 it ends at block 157,160 with both receivers open.
The ARM sends 257 commands, crossing the one-byte sequence wrap.

```sh
"$emu" "$sections" --stats --replay scenarios/dsp-receive.txt
```

The [tuning checks](thd75-emu/src/peer/tests/dsp/live/tuning.rs)
compare panel actions with recorded TH-D75 receive steps and saved
settings. For example, 144.390 MHz lands at 144.375 MHz on the
25 kHz grid and exactly at 144.390 MHz on the 5 kHz grid. At
446 MHz the guest matches the 5 kHz receive step while retaining a
25 kHz transmit step. These comparisons cover selected VFO behavior.
Receiver gain and audio quality still need a physical reference.

Stock V1.03 reaches Home after 12 commands and three return packets.
The block counter starts at zero there. The first boot can update the
virtual settings page that records the missing AMBE resource. The
stock V1.03 updater lacks a matching TH-D75 voice resource. This mode
cannot decode D-STAR voice. Choose `--reply` for the faster modeled
peer and simulated tone, APRS and D-STAR reports.

Use `--stats`, `lab` or **Tools → Lab** to check the **current session**.
The startup record holds the first packet's status byte, the AMBE and
voice prompt status bytes and the result ARM task 15 passed to event 9.
For stock V1.03, compare the three paths.

| Source | Packet status | AMBE | Prompts | Event 9 after reply |
| --- | --- | --- | --- | --- |
| DSP firmware | 0 | `0x01` | 0 | 127 |
| Modeled reply | 0 | `0x80` | 0 | 0 |
| Timeout | No reply | None | None | None |

A [timeout can also yield 127](../docs/FORMAT.md#arm-startup-replay).
None means no reply was recorded. The modeled ready bit is a
fixture. Recorded announcements use a separate prompt database.
The stock DSP's [160 KiB destination](../docs/FORMAT.md#dsp-resource-checks)
starts empty and stays empty through Home.

The [FM and DV controls](thd75-emu/src/peer/tests/dsp/fm.rs) open
carrier squelch on one band at a time. In FM, a 700 Hz tone on A or
1,100 Hz on B reaches the output. In DV the same unencoded analog input
yields silence in the measured 40 ms window. These inputs contain no
encoded speech, and no decoded DV is claimed.

The [mixed-mode checks](thd75-emu/src/peer/tests/dsp/live/modes.rs)
run FM on A and AM on B. Both tones mix into one serial stream, dropping
a carrier removes its tone, and a weak carrier at level 40 opens only AM.
A scan pauses on both carriers. NFM selected through menu 103 receives
the same 700 Hz tone, with bandwidth uncalibrated. Broadcast FM mode
gates the VFO mix. A [dual-active throughput check](thd75-emu/src/peer/tests/dsp/fm/throughput.rs)
runs 2,000 measured blocks, about 1 s of guest audio, and records
throughput and a serial TX digest without a timing assertion. An opt-in
20,000-block (10 s guest) run shares the same code. Both are `#[ignore]`
and assert the exact serial TX digest, guest tick count, zero DSP
timeouts and both carriers open. They measure guest DSP execution and
serial TX words, not speaker delivery or audio quality.

The [Bell 202 checks](thd75-emu/src/peer/tests/dsp/live/packets.rs) feed
valid, damaged-FCS and silent synthetic AFSK through band A's FM path.
The two non-silent feeds produce distinct audio. F+5 queues the guest
channel reset, which stays pending through block 29 and completes at
block 30 when the shared filter becomes ready. Live feeds reach at least
block 55. Full valid and damaged-FCS feeds run from block 220 to block
1212, with the shorter damaged waveform padded by silence. With APRS
enabled, the valid feed reaches the guest decoder: the station list
contains `N0CALL`, one native group 3 command `0x91` notification is
sent, and the ring bytes equal the AX.25 frame without flags or FCS.
Damaged-FCS and silent feeds leave the station list empty, send no
notification and leave the ring zero. A second valid frame in the same
session is stored after the first. The same file fills 80 frames of
51 bytes, so the 81st starts at `0xff0` and wraps to the ring head while
retaining earlier bytes. A damaged-FCS frame leaves the station list,
cursor and ring unchanged.

The same file selects 9600 bps through menu 505, presses F then 5, and
opens the carrier at block 345. Menu 505 selects 28 taps and 24 samples
and consumes the channel reset before F+5, so the shared filter is
already ready. F alone leaves the block count and telemetry unchanged,
and 5 advances to block 145 and enables the listener. Valid G3RUH (NRZI
then G3RUH scrambling, 64 preamble and 64 tail flags), damaged-FCS
G3RUH, Bell 202 at the wrong baud and silence then run to block 1337.
The valid feed decodes the full 51-byte AX.25 payload into the shared
source ring at `0x8000b4b0 + 1`, but the guest does not accept it: the
APRS task 3 mailbox stays empty, the station list stays empty, the receive
ring stays zero and no notification is sent. The source ring starts with
a zero byte, then the 51-byte payload, a zero separator and six
descrambled idle-line bytes. The damaged-FCS feed decodes the same payload
and also leaves the station list, ring and notifications empty; its idle
bytes differ. Bell 202 and silence leave the decoded source bytes zero.
The cause of the rejection is not yet identified.

A separate [isolated filter test](thd75-emu/src/dsp/reset/engine/interrupt/middle/tests.rs)
applies only the specific APRS reset bit and checks shared filter
selection. The 48-tap shared FIR has isolated exact dot-product and
history coverage in the [FIR test](thd75-emu/src/dsp/reset/engine/interrupt/last.rs).
These checks cover the Bell 202 and 9600 FM paths on band A only.

The [native D-STAR checks](thd75-emu/src/reception/dstar/waveform/native.rs)
feed encoded GMSK on both bands' DV paths. A real encoded preamble queues
builder `0x80006020` on band A and `0x80006060` on band B, and the ARM
acknowledges group 4/5 with command `0xac`. Silence and steady tones do
not notify, and a header block without preamble advances without
notifying. Both bands produce command `0xa0` and `0xaa` after frame sync.
The [PFCS branch
test](thd75-emu/src/dsp/reset/engine/interrupt/resume/concurrent/tests/live/pfcs.rs)
checks three callsigns on both bands for valid and damaged PFCS. The
[delivery test](thd75-emu/src/dsp/reset/engine/interrupt/resume/concurrent/tests/live/delivery.rs)
checks the real ARM acknowledgment. The [single-symbol correction
test](thd75-emu/src/reception/dstar/waveform/native.rs) feeds a header
with one flipped encoded symbol after FEC on both bands; the guest
corrects it, decodes the original 41-byte header and delivers command
`0xa4` with payload 0 and the original header bytes. Valid headers
arrive as command `0xa4` with payload 0 and 41 header bytes. Damaged
PFCS arrives as command `0xaf` with payload 2 and empty buffers. These
tests cover the ACK, header delivery, correction and controls on both
bands. The [synthetic worker
check](thd75-emu/src/dsp/reset/engine/interrupt/resume/concurrent/tests/live.rs)
feeds a GMSK header from the tested encoder on band A and reaches the DV
flag notification.

The [reply-mode D-STAR test](thd75-emu/src/reception/tests.rs) proves RX
history on both bands. `dstar_direct_calls_reach_both_bands_and_history`
checks the 128-byte DV history records and a second call after dismissal.
The [monitor tests](thd75-emu/src/dsp/audio/monitor.rs) check that a
decoded call advances and writes history. The native waveform path does
not decode slow data or speech because the stock V1.03 updater lacks the
matching TH-D75 AMBE resource.

### Recreate the D-STAR header demo

The native waveform fixtures are generated in Rust from the test-only
`DirectCall` encoder. They need no firmware, published binary or network.
Run the export test and the release CLI from `emulator/` with local
V1.03 sections. The export test fails if the directory exists and never
overwrites a file. It validates the RIFF header, 8080-sample length,
callsign header bytes and the damaged-PFCS and silence controls. The CLI
writes the PNG after the actions, so a failed run leaves no image.

```sh
cargo build --locked --release -p thd75-emu-cli
emu=./target/release/thd75-emu-cli
sections="$THD75_SECTIONS"
out=$(mktemp -d) || exit 1
wav="$out/wav"
THD75_DSTAR_WAV_DIR="$wav" cargo test --offline --locked --release \
  -p thd75-emu --lib dstar_header_wav_fixtures
"$emu" "$sections" --firmware-dsp --stats mode signal-hz:144000000:128 \
  --dsp-audio A "$wav/n0call-d75-a-valid-8080.wav" "$out/a.wav" \
  --png "$out/a.png"
"$emu" "$sections" --firmware-dsp --stats ab mode signal-hz:430000000:128 \
  --dsp-audio B "$wav/w1aw-b-valid-8080.wav" "$out/b.wav" \
  --png "$out/b.png"
"$emu" "$sections" --firmware-dsp --stats mode signal-hz:144000000:128 \
  --dsp-audio A "$wav/n0call-d75-a-damaged-pfcs-8080.wav" "$out/damaged.wav" \
  --png "$out/damaged.png"
"$emu" "$sections" --firmware-dsp --stats mode signal-hz:144000000:128 \
  --dsp-audio A "$wav/silence-8080.wav" "$out/silence.wav" \
  --png "$out/silence.png"
```

The test writes mono 48 kHz PCM16 WAVs of 8080 samples (168.33 ms) at
magnitude 1200. This is the complete header: 808 symbols (16-byte
preamble, 2-byte frame-sync tail and 83-byte header block with four
leading zero bits and all 660 FEC bits) at 10 samples per symbol. It
ends immediately before the first voice bit of the DV frame.

| File | Content |
| --- | --- |
| `n0call-d75-a-valid-8080.wav` | `N0CALL`/`D75`, valid PFCS |
| `w1aw-b-valid-8080.wav` | `W1AW` with no suffix, valid PFCS |
| `n0call-d75-a-damaged-pfcs-8080.wav` | `N0CALL`/`D75`, damaged PFCS |
| `silence-8080.wav` | 8080 zero samples |

The CLI pads the 8080 samples to 337 blocks (8 zero samples) and appends
32 zero tail blocks, for 369 blocks total. Each run reaches DSP block
587 with zero timeouts. The A and B runs show the `DIRECT` popup with
`N0CALL`/`D75` or `W1AW`. The `UR` field is `CQCQCQ`. The [display
test](thd75-emu/src/reception/dstar/waveform/native/display.rs) checks
the ARM UI buffer for `DIRECT  DIRECT  CQCQCQ` and the LCD callsign and
suffix glyphs. The damaged-PFCS and silence controls stay on Home. The
output WAV is 8856 mono PCM32 samples at 48 kHz (369 blocks = 337 input
+ 32 tail), silent with raw peak 0. The PNG is the acceptance signal.
No decoded speech or slow data is claimed; the stock V1.03 updater lacks
a matching TH-D75 AMBE voice resource, so the voice payload remains
undecoded.

The [startup probe](#run-the-startup-handshake) starts a separate guest.
In Rust, `Radio::dsp_startup_status()` reads the active guest's record.

### Recreate the Bell 202 APRS demo

The native Bell 202 fixtures are generated in Rust from the test-only
AX.25 and AFSK encoder in
[afsk.rs](thd75-emu/src/reception/aprs/afsk.rs). The encoder accepts
sample rates that are multiples of 1200 and at least 4800. They need no
firmware, published binary or network. Run the export test and the
release CLI from `emulator/` with local V1.03 sections. The export test
fails if the directory exists and never overwrites a file. It validates
the RIFF header, sample counts, AX.25 address, control and PID fields,
FCS, and the damaged-FCS and silence controls. The CLI writes the PNG
after the actions, so a failed run leaves no image.

```sh
cargo build --locked --release -p thd75-emu-cli
emu=./target/release/thd75-emu-cli
sections="$THD75_SECTIONS"
out=$(mktemp -d) || exit 1
wav="$out/wav"
THD75_APRS_WAV_DIR="$wav" cargo test --offline --locked --release \
  -p thd75-emu --lib aprs_bell202_wav_fixtures
"$emu" "$sections" --firmware-dsp \
  signal-hz:144000000:128 tap:f tap:5 \
  --dsp-audio A "$wav/n0call-position-valid.wav" "$out/first.wav" \
  expect:aprs-station:1:N0CALL tap:5 \
  --dsp-audio A "$wav/k2abc-move-valid.wav" "$out/second.wav" \
  expect:aprs-station:1:K2ABC expect:aprs-station:2:N0CALL \
  aprs-history tap:5 tap:5 expect:view:Panel \
  --png "$out/station-list.png"
"$emu" "$sections" --firmware-dsp \
  signal-hz:144000000:128 tap:f tap:5 \
  --dsp-audio A "$wav/n0call-position-damaged-fcs.wav" "$out/damaged.wav" \
  aprs-history expect:view:Home --png "$out/damaged.png"
"$emu" "$sections" --firmware-dsp \
  signal-hz:144000000:128 tap:f tap:5 \
  --dsp-audio A "$wav/silence.wav" "$out/silence.wav" \
  aprs-history expect:view:Home --png "$out/silence.png"
```

The test writes mono 48 kHz PCM16 WAVs at magnitude 8192:

| File | Content |
| --- | --- |
| `n0call-position-valid.wav` | `N0CALL` position, valid FCS (51-byte payload) |
| `k2abc-move-valid.wav` | `K2ABC` move, valid FCS (57-byte payload) |
| `n0call-position-damaged-fcs.wav` | `N0CALL` position, last FCS bit flipped |
| `silence.wav` | zero samples, same length as the valid `N0CALL` clip |

The first CLI run enables APRS with F+5 and receives both valid frames in
one session. The station list shows `K2ABC` then `N0CALL`, and the final
PNG shows the Station List. The two controls run in fresh guests:
`aprs-history` prints no station, the view stays `Home`, and the PNG
matches the same Home screen without audio. Compare `damaged.png` and
`silence.png` with a fresh run that omits `--dsp-audio`. No `aprs:` action
is used; both frames reach the guest through the DSP demodulator on band
A. This covers 1200 bps Bell 202 only. The [native checks](thd75-emu/src/peer/tests/dsp/live/packets.rs)
verify the exact source-ring bytes, including the payload, separator and
idle-line bytes. Add `--boot "$ROM"` to any command to start from the
boot program instead of application reset.

### Cycle the receive modes

On a fresh V1.03 guest, [replay six MODE presses](scenarios/dsp-modes.txt)
on band B at 162.425 MHz. Each ten-tick pause lets the DSP run the
selected filters before the next change.

```sh
"$emu" "$sections" --firmware-dsp --boot-input 8 --stats \
  --replay scenarios/dsp-modes.txt
```

The display steps through DV, AM, LSB, USB and CW and returns to FM.
The replay checks the final screen against the starting FM image.
Expect 1,226 DSP blocks after Home, 49 ARM commands, 14 replies and
zero timeouts. These checks cover switching modes. They do not
establish that the guest can decode a signal in every mode.

### Key the transmitter

At Home, press and release the simulated PTT key with `ptt:down` and
`ptt:up`. The firmware debounces GP0[7] and sends its transmit
configuration sequence to the DSP. After the first tune, a press with a
closed squelch sends four commands and receives two DSP messages over
four ticks. With an open carrier, it sends five commands and closes both
squelches. The [PTT tests](thd75-emu/src/peer/tests/dsp/live/tx.rs) check
the GPIO pin, interrupt latch and both edges across press, hold and
release. The [microphone
checks](thd75-emu/src/peer/tests/dsp/live/microphone.rs) show that the
microphone columns are silent while keyed, receive audio is inhibited
until release, and release restores the same column-0 speaker path as an
unkeyed radio. The Home LCD does not change.

```sh
"$emu" "$sections" --firmware-dsp --stats wait:4 ptt:down wait:4 ptt:up
```

The command exits at block 160 with zero timeouts. A long hold on stock
V1.03 reaches the transmit state machine's wait for a radio-IC status
response, which the emulator does not produce. The [long-hold
test](thd75-emu/src/peer/tests/dsp/live/tx.rs) checks the timer, mixer
and command absence. At block 1819, mixer enable `0x11834580` is 1 and
mixer gate `0x11834582` is 0. Timer `0x59` expires at block 1900 with
argument 3, and command `0x82 0x04` is never sent. No transmit
modulation is proven.

In Rust, `Radio::set_ptt(PttState::Down)` and
`Radio::set_ptt(PttState::Up)` perform the same transitions. Advance
guest ticks with `Radio::advance` after both a press and a release so the
firmware processes the transition and arms the opposite edge. PTT
requires DSP firmware mode and Home because the same pin cancels a text
editor. Repeated presses or releases, other views or DSP modes, an
unarmed edge, an unexpected low half of the shared interrupt latch,
unreadable guest state and IRQ 42 delivery or acknowledgment failures
return an error. A failure before the GPIO write leaves the pin, latch
and edges unchanged. If the latch write fails after the GPIO write, the
pin is restored. If IRQ delivery fails, the pin is restored when the edge
is still armed and the latch is restored. If the acknowledgment check
fails after IRQ delivery, the pin remains at the new level and the latch
is restored, and the edge may already be consumed. A failed restore is
reported with the earlier error. Synthetic ADC tones on serial columns
are only used in the microphone experiments. The [microphone
checks](thd75-emu/src/peer/tests/dsp/live/microphone.rs) feed a 700 Hz
tone on each serial column 0 through 5, and the guest's [input
scaling](thd75-emu/src/dsp/reset/engine/interrupt/audio/input.rs) writes
24 floats from that channel. The mixer does not consume the microphone
columns while keyed.

### Listen to a receive test

1. Start a **Temporary** radio with the default settings. Leave recording,
   comparison and guides off. Open **Tools → Audio**.
2. On band A choose **Add carrier**, then **FM 700**. Lower the system
   volume before checking **Enable speaker**. Choose **Done** to resume.
   You should hear a 700 Hz tone after the output buffer fills.
3. Tune off 144 MHz and back. The loop stays at 144 MHz. Add **FM 1100**
   on B to hear the second receiver. **Remove** disconnects a loop while
   leaving its carrier. Uncheck **Enable speaker** to close the device.
4. To test tone squelch on a fresh band A, tap **8 TONE** twice. A plain
   **FM 700** signal should go quiet. Select **FM + 88.5** for CTCSS,
   then close Tools. Tap **8 TONE** once more and try **DCS 023**.
   Allow about half a second of guest time after each change.

**WAV…** loops a local clip at that frequency. Up to two clips can run.
They follow live receiver tuning through scans and priority checks.
A snapshot saves the inputs and their positions. Reset clears them.
FM takes discriminator audio. The buttons set the input waveform.
Use **MODE** on the radio to select the matching receiver.

Speaker output starts off. The app queues signed samples from serial
TX column 0, converts to the device rate and limits peaks after the
gain control. Live playback runs at 1×. **Tools** pauses automatic
ticks. If the host struggles to keep up, leave Tools open and choose
**Listen for 2 s** with a loop connected and the speaker on. This
advances the running radio by 200 ticks and plays the buffered result
at normal speed. The CLI can export longer recordings.

#### Adjust the receive equalizer

With **FM 700** playing, open menu 911. Highlight **RX EQ**, press
**ENT** to check the box, then **A/B** to save. Open menu 913, select
**0.8 kHz**, press **A/B**, change the level and press **A/B** again.
Press **MENU** to return Home. Toggle **RX EQ** in menu 911 to compare
the result at the same speaker gain. The [two-receiver tests](thd75-emu/src/peer/tests/dsp/fm/equalizer.rs)
measure all five frequency points from 400 Hz to 6.4 kHz. Bypassing
the equalizer preserves the levels.

#### Hear the band B filters

For a repeatable starting point, launch a temporary radio from
`emulator/` with `./target/release/thd75-emu-gui "$sections" --boot-input 8`.
Select **A/B** to switch to B and tune to 162.425 MHz. From FM,
press **MODE** twice to reach AM, then once each for LSB, USB and CW.
In **Tools → Audio**, add a carrier on B. The second B row supplies
the radio's 10.8 kHz intermediate frequency (IF).

| Mode | Choose | Listen for |
| --- | --- | --- |
| AM | **AM 700** | 700 Hz from an amplitude-modulated carrier |
| LSB or USB | **LSB 1200** or **USB 1200** | 1,200 Hz with the matching sideband, strong attenuation with the other |
| CW | **CW pitch** | The pitch selected in menu 170, initially 800 Hz |
| CW | **CW +200** | At the factory pitch, 1,000 Hz normally or 600 Hz with menu 171 reversed |

Try menu 121 at 0.3 kHz and 2.0 kHz to hear the effect of CW width
on an offset tone. Menus 120 and 122 adjust SSB and AM high cut.
The [filter tests](thd75-emu/src/peer/tests/dsp/live/sideband/filters.rs)
use tones near the filter edges to measure the difference. A tone
well inside both passbands may sound almost unchanged.

#### Select the USB output source

In single-band B operation, menu 102 (**USB Out Select**) chooses AF
(default), IF or Detect on serial TX column 0. The other three serial
lanes stay zero. AF and Detect follow the squelch and are silent without
a carrier when the squelch is closed. IF is present with or without a
carrier and is identical in both cases. The guest IF output is a
low-level baseband residual, not a 12 kHz IF signal. Column 0 is the DSP
serial stream, not a physical USB endpoint.

| Menu 102 choice | No carrier, squelch closed | Carrier open | 1100 Hz test tone |
| --- | --- | --- | --- |
| AF | Silent | Present | Peak 1100 Hz, tone fraction above 0.99 |
| IF | Present | Present | RMS below 1000, peak below 4000 Hz, tone fraction below 0.01 |
| Detect | Silent | Present | Peak 1100 Hz, tone fraction above 0.99 |

The setting persists through power cycle, reload and profile reopen in
`DspMode::Timeout`, and cold boot preserves it in `DspMode::Firmware` and
`DspMode::Reply`. The [menu 102
tests](thd75-emu/src/peer/tests/dsp/live/modes/if_output.rs) check the
carrier gates, spectra, Home frames and persistence.
`menu_102_cold_boot_preserves_af_if_and_detect_in_firmware_and_reply`
covers cold boot in `DspMode::Firmware` and `DspMode::Reply`. They also
cover a modeled receiver configuration with CAT frequencies, squelch and
AGC defaults. No matched USB signal or spectral fidelity is guaranteed.

#### Record a clip from the CLI

Use a nonempty mono 48 kHz PCM16 WAV up to 16 MiB. Choose a new
output path. The first command runs the clip through the active
band A receiver. The second uses the stock band B frequency.

```sh
"$emu" "$sections" --firmware-dsp signal-hz:144000000:128 \
  --dsp-audio A input.wav heard-a.wav
"$emu" "$sections" --firmware-dsp signal-hz:430000000:128 \
  --dsp-audio B input.wav heard-b.wav
```

A carrier controls the meter and squelch. The WAV supplies serial
samples. A fresh guest with no carrier produces silence. Each block
holds 24 rows. The CLI puts the samples in the high half of input
column 0 for A or 3 for B. It pads the last block with zeros and sends
32 more silent blocks to observe the filter tail. The output is a
mono 48 kHz PCM32 WAV from column 0 of the four-word TX rows, scaled
to half the available peak for playback. The reported peak and RMS
refer to the unscaled samples. The digest covers all four raw columns.
Use a fresh session for independent recordings because filter state
can outlast the tail.

A WAV export creates its new file before running the guest and removes
it if the export fails. Earlier exports remain if a later action fails.
A process kill can leave a partial file.

Compare a simulated RX WAV with a local reference using the
[`receive_calibration` example](CALIBRATION.md). It reports lag, gain,
residual error, filter bands and gate or tone latency. Synthetic
validation makes no physical-fidelity claim.

```sh
cargo run --locked --release -p thd75-emu-cli \
  --example receive_calibration -- simulated-rx.wav reference.wav
```

To check AM demodulation, use a 48 kHz PCM16 WAV with a 10.8 kHz sine
whose amplitude varies at 700 Hz by 60%. The two MODE presses select
AM on band B. The virtual signal opens squelch and the WAV supplies
the modulated waveform.

```sh
"$emu" "$sections" --boot-input 8 --firmware-dsp --stats \
  ab tune:162425 mode wait:10 mode wait:10 signal-hz:162425000:128 wait:26 \
  --dsp-audio B am.wav heard-am.wav
```

The input peaks are at 10.1, 10.8 and 11.5 kHz. After the filters
settle, the strongest output tone is 700 Hz. The [band B tests](thd75-emu/src/peer/tests/dsp/live/sideband.rs)
also check the frequency and rejection of the opposite sideband.

| Band B mode | Serial input | Expected strongest audio tone |
| --- | --- | --- |
| AM | 10.8 kHz with 60% modulation at 700 Hz | 700 Hz |
| LSB | 9.6 kHz | 1.2 kHz |
| USB | 12 kHz | 1.2 kHz |
| CW | 10.8 kHz | 800 Hz |

The [48 kHz rate](../docs/FORMAT.md#dsp-in-a-running-session) follows
the board clock and DSP serial setup. It also agrees with the CW pitch
and the [CTCSS and DCS tests](thd75-emu/src/peer/tests/dsp/fm.rs).
Older experimental WAVs labeled 24 kHz play at half speed. Regenerate
those tests at 48 kHz.

For a listening test without an input file, make a sequence of
impulses on a separate receiver. Use `--dsp-wav` for the same output
at the very quiet native sample level.

```sh
"$emu" "$sections" --dsp-wav-normalized \
  hit=240,hit=240,hit=240,off=80,off-hit=320 pulses.wav
```

In Rust, `Radio::dsp_input` exchanges one 144-word input bank for the
96 words just drained. `dsp::serial_pcm` selects the first column.
Twenty consecutive input blocks advance one ARM tick, even during a burst
of ARM commands. The DSP processes at most one command per block.
Panel, microphone and manual ADC operations outside a stream can
also complete commands. `Radio::dsp_blocks` counts those completions too.
Use `Radio::set_dsp_audio` for looping stations and `Radio::drain_dsp_audio`
for recent output. The model has no RF front end. Physical serial clock
phase, speaker routing and gain remain unverified.

### Record with menus 301 and 302

Menu 301 records the guest's receiver audio to a mono 16 kHz PCM16 WAV
on the virtual SD card. Menu 302 selects band A or B. Use a fresh
profile and a real `--dsp-audio` input. A carrier alone records silence.

Supply a mono 48 kHz PCM16 WAV with one second of 700 Hz at
`$out/tone700.wav` and one second of 1200 Hz at `$out/tone1200.wav`. The
[recording tests](thd75-emu/src/peer/live/recording.rs) generate these
tones in Rust. Record two complete seconds on band A. The CLI pads the
input with 32 silent blocks, and `wait:100` adds another second. Wait 250
ticks after stopping so the guest finishes writing the file.

```sh
out=$(mktemp -d) || exit 1
"$emu" "$sections" --firmware-dsp --profile "$out/radio" \
  select:301 enter down enter menu signal-hz:144000000:128 wait:26 \
  --dsp-audio A "$out/tone700.wav" "$out/heard.wav" wait:100 \
  select:301 enter up enter menu wait:250
```

In menu 301, Down then Enter starts recording and Up then Enter stops.
Menu returns Home. Menu 302 selects band A by default. Press Down then
Enter there to record band B. Repeat the recording with a new profile
and a band B carrier and input.

```sh
"$emu" "$sections" --firmware-dsp --profile "$out/radio-b" \
  select:302 enter down enter menu select:301 enter down enter menu \
  signal-hz:430000000:128 wait:26 \
  --dsp-audio B "$out/tone1200.wav" "$out/heard-b.wav" wait:100 \
  select:301 enter up enter menu wait:250
```

Run SD transfers separately from `--dsp-audio`. List the recording
folder, then export the file to a new host path. The guest names the
file from its clock, so use the name shown by `--sd-list`.

```sh
"$emu" "$sections" --profile "$out/radio" --sd-list /KENWOOD/TH-D75/REC
"$emu" "$sections" --profile "$out/radio" \
  --sd-get /KENWOOD/TH-D75/REC/14122026_132158.wav "$out/rec.wav"
```

With the default guest clock, the file is `14122026_132158.wav`. A
2.5 s recording lists as 64044 bytes. The WAV has a 44-byte RIFF header
and 32000 samples at 16 kHz. The 700 Hz export is strongest at 700 Hz,
and the band B export is strongest at 1200 Hz.

The DSP fills two alternating `0x7d00`-byte buffers and the guest writes
only complete 1.000 s buffers. The [stock tests](thd75-emu/src/stock_tests.rs)
check the 1.5 s and 2.5 s exports, the 44-byte early-stop WAV with a zero
data chunk, the default filename, Menu 300 listing and identical reset
and boot WAVs when `THD75_BOOT` is set. The [recording tests](thd75-emu/src/peer/live/recording.rs)
check both bands, silence, the ARM DDR copies and complete-buffer
exports. `recording_exports_only_complete_buffers` covers the 1.5 s,
2.5 s and under-1 s exports. The [descriptor tests](thd75-emu/src/dsp/reset/engine/interrupt/helpers/recording/tests.rs)
check the active descriptor's destination, remaining halfword count and
selector.

Menu 300 opens the recording list, and the stock test checks the empty
and populated list frames. The [playback tests](thd75-emu/src/peer/live/playback.rs)
`playback_menu300_natural_end_plays_distinct_tones_and_silence`,
`playback_menu300_distinct_seconds_and_final_sync` and
`playback_menu300_manual_stop_and_replay` cover natural end, per-second
tones, final sync, manual stop and replay. The first recorded chunk is
overwritten by the ARM's next read because the ARM fills `0xc3d17d00`
before `0xc3d10000` while the DSP descriptor starts at `0xc3d10000`. The
first playback second has no first tone. It is near-silence rather than
exact zeros: the measured four-tone case has a tiny start transition with
peak 4 PCM32 units, the direct tests bound that transition, and the last
three quarters are zero. Natural end clears the playback flag and resets
the descriptor to `0xc3d10000`. Replay after a manual stop continues from
the current descriptor position. Manual stop during the first buffer
reaches block +419 in a fresh session (18 startup blocks, 400 playback
blocks and one stop block). The guest reports `[3,1]` after a second-buffer
manual stop, and the unobserved `[1,1]` payload is rejected. The final
buffer is synced after the guest clears the flag early, and the test
compares the full last 16-byte frame across DSP memory, ARM DDR and the
WAV payload. These checks use modeled serial audio and the guest's virtual
card.

### Build with profile-guided optimization

Install the `llvm-tools-preview` component for the pinned toolchain from
`emulator/` with `rustup component add llvm-tools-preview`. The recipe
builds with thin LTO and a generic CPU for profile generation and use.
It creates a fresh directory under `TMPDIR` or `/tmp`, prints that path
and leaves the profile data and both release build trees there. Allow
about 500 MiB for those two build trees and the profile data. The long test
runs 20,000 blocks, about 10 s of guest audio, and takes longer than the
short test. The profile data comes from the short run.

```sh
(
  set -e
  sections=$(cd "${THD75_SECTIONS:?set THD75_SECTIONS}" && pwd)
  export THD75_SECTIONS="$sections"
  pgo=$(mktemp -d "${TMPDIR:-/tmp}/thd75-pgo.XXXXXXXX")
  printf 'PGO directory %s\n' "$pgo"
  prof=$pgo/profile
  mkdir "$prof"
  profdata="$(rustc --print target-libdir)/../bin/llvm-profdata"
  if [ ! -f "$profdata" ] || [ ! -x "$profdata" ]; then
    printf 'missing %s, install llvm-tools-preview\n' "$profdata" >&2
    exit 1
  fi
  export CARGO_PROFILE_RELEASE_LTO=thin CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1
  RUSTFLAGS="-Cprofile-generate=$prof" CARGO_TARGET_DIR="$pgo/gen" \
    cargo test --offline --locked --release -p thd75-emu --lib \
    peer::tests::dsp::fm::throughput::sustained_dual_active_native_dsp_throughput \
    -- --exact --ignored --nocapture --test-threads=1
  "$profdata" merge -o "$pgo/merged.profdata" "$prof"/*.profraw
  for test in sustained_dual_active_native_dsp_throughput \
              sustained_dual_active_native_dsp_long_throughput; do
    RUSTFLAGS="-Cprofile-use=$pgo/merged.profdata" CARGO_TARGET_DIR="$pgo/use" \
      cargo test --offline --locked --release -p thd75-emu --lib \
      "peer::tests::dsp::fm::throughput::$test" \
      -- --exact --ignored --nocapture --test-threads=1
  done
  RUSTFLAGS="-Cprofile-use=$pgo/merged.profdata" CARGO_TARGET_DIR="$pgo/use" \
    cargo build --offline --locked --release -p thd75-emu-cli
  emu="$pgo/use/release/thd75-emu-cli"
  test -x "$emu"
  "$emu" "$sections" --firmware-dsp --stats \
    signal-hz:144075000:128 signal-hz:430000000:155 scan wait:26 inspect stop-scan
)
```

## Run the startup handshake

Run `dsp-handshake` to follow three DSP messages and twelve ARM commands
through Home. The [diagnostic](thd75-emu/src/peer/bridge.rs)
boots a separate ARM guest with fresh settings, even if your current
radio uses a profile or `--timeout`. It reads the DSP image and resource
headers from the guest after ARM task 15 releases the DSP. It discards
the guest and its virtual NOR on completion or error.

On V1.03 with startup input 0, look for these results.

| Report | Meaning |
| --- | --- |
| `both table builders returned` | The DSP generated four Q15 lookup tables and an 18 × 40 cosine window. See `dsp-info` for their SHA-256 digests. |
| `McASP started after two EDMA passes` | The DSP programmed the serial port and both DMA channels, then ran the rest of task 0. |
| `6 synthetic RX frames` | Before the first packet, each frame supplied 144 zero words, drained 96 transmit words and woke the DSP with INT8. |
| `four audio calls returned` | The DSP processed the first block, ran both channels and the mixer, then posted an audio notification. |
| `IRQ 30 delivered and acknowledged three times` | ARM task 15 read the startup, status and audio messages. Returning each cleared header to the same DSP let the next frame service the ring. The pending count fell from 2 to 1 to 0. |
| `canceled startup timer 0x56` | Task 15 read the status byte and canceled the timer. This distinguishes a reply from a timeout even when both produce result 127. |
| `AMBE 0x01` and `event 9 result 127` | The erased resource leaves the ready bit clear even though the packet status is zero. Three bytes change in the disposable settings NOR. |
| `12 of 12 ARM commands via IRQ 29` | After 16 modeled input samples, the ARM sent six commands at tick 0, two at tick 8 and four at tick 110. DSP INT9 queued each command. The following INT8 ran its callback and signaled the ARM. |
| `Home tick 110` | The DSP serviced 15 messages over 20 paired DMA frames. The first five frames ran before the countdown reached zero. |
| `Post-Home TX` | The ARM paused at Home. The DSP processed twelve more tagged frames with its existing settings, buffers and filter history. Stock source 1 returned 1,152 zero words. |

The [handshake trace](../docs/FORMAT.md#arm-startup-replay) alternates
the two processors at mailbox boundaries. The emulator supplies peripheral
requests at IDLE and assumes immediate register readback. It does not
measure hardware timing or connect to a live audio device. Ordinary
`--reply` sessions keep their modeled peer and ready flag.

A missing INT8 route stops the first publication. A missing INT9 route
leaves the first ARM command pending. Neither failure falls back to a
simulated acknowledgment. Compare the traces from two builds with

```sh
out=$(mktemp -d) || exit 1
"$emu" "$sections" --compare /path/to/edits dsp-handshake --diff-dir "$out/report"
```

Exit status 2 indicates a difference, even if both screens look identical.
The [ARM tests](thd75-emu/src/peer/tests/dsp/bridge.rs) also delay IRQ 30
until the last timer compare before expiration and check a reboot using
the guest's changed settings.

## Follow the next twelve frames

Run `dsp-stream` to keep the DSP running after it publishes the startup
packet. This [test](thd75-emu/src/dsp/reset/engine/interrupt/stream.rs)
starts from a fresh ARM snapshot like `dsp-handshake`. It leaves the
packet unread and sends no IRQ 30 to the ARM. The two later ring entries
should still be pending at the end.

On stock V1.03, look for `6 startup frames and 12 follow-up frames`.
Each follow-up row shows the receive and transmit buffer addresses,
their reloaded DMA links and the number of issue groups through the
next IDLE. The two banks alternate. Each transmit buffer must contain
the words the DSP wrote the last time it processed that bank.

The emulator tags every receive word with its position and frame
number. It checks the input lanes and all four audio calls on each
interrupt. The SHA-256 digests cover only the twelve follow-up frames,
in transfer order, with little-endian words. The stock test receives
1,728 tagged words and transmits 1,152 zero words.

The final `Loopback TX` line comes from an independent copy of the
initial snapshot. The [loopback test](thd75-emu/src/dsp/reset/engine/interrupt/audio/loopback.rs)
sets the source byte at `0x80000421` to 6 before DSP task setup and
repeats the same inputs. Expect **224 nonzero words**. Frame +03 is
the first to drain a buffer refilled with tagged input. An impulse
test checks all six input columns against the firmware's filter taps.
Only the third input column reaches the first output column in this
configuration. The physical connector and audio quality remain unverified.

### Compare audio routing with an ARM edit

The [paired test](thd75-emu-cli/tests/compare.rs) changes one byte in a
temporary copy of the V1.03 **ARM** image. The first entry in the
[source table](../docs/FORMAT.md#dsp-audio-source-selection) changes
from 1 to 6. The DSP image stays identical. To reproduce it locally
with either reset route, run the following from `emulator/`.

```sh
THD75_SECTIONS="${THD75_SECTIONS:?set THD75_SECTIONS}" cargo test --offline --locked --release \
  -p thd75-emu-cli --test compare -- --ignored dsp_source_selected_by_arm
```

| Nonzero serial TX words | Stock | Edited ARM |
| --- | ---: | ---: |
| First packet pending (`Follow-up TX`) | 0 / 1,152 | 224 / 1,152 |
| After all twelve ARM commands (`Post-Home TX`) | 0 / 1,152 | 240 / 1,152 |
| Each receive run (`Tagged TX`) | 0 / 2,976 | 696 / 2,976 |
| After retuning (`Impulse TX`) | 558 / 3,072 | 0 / 3,072 |

Both builds reach the same Home frame. The diagnostics start feeding
tagged input at different points in DSP execution. The comparison
shows why the audio results matter even when the LCD pixels match.

## Trace the receive channels

Run `dsp-receive` or choose **Tools → Execution → DSP receive**.
The report compares two runs from the same fresh Home state. The
first leaves the keys alone. The second taps **Monitor** on band A
at tick 110. The ARM sends command `0x8108` and handles the DSP
acknowledgment on IRQ 29. Each run processes one silent block (+1)
and 31 identical tagged blocks (+2 through +32). The numbers count
DSP blocks after Home, independently of ARM ticks.

In the no-key run the ARM stays paused. B's status waits in the
mailbox and A's waits in the queue. In the Monitor run ARM task 15
reads B's status at +21 and A's at +23 via IRQ 30. Both runs give
the following results on stock V1.03.

| Band | Reaches state 3 | First nonzero filtered sample | Nonzero filtered samples | Nonzero samples in mix buffer at frame ends |
| --- | ---: | ---: | ---: | ---: |
| A | +22 | +28 | 120 | 0 |
| B | +20 | +20 | 312 | 0 |

Monitor allows band A's buffer to survive a late clear. A separate
[receive gate](../docs/FORMAT.md#dsp-receive-gates) still needs an
open squelch indication from the ARM. With squelch closed on both bands,
all 2,976 serial TX words remain zero in each run.

### Follow a carrier through retuning

The Monitor run continues with a synthetic 144 MHz carrier at level
128. The [ARM receiver](thd75-emu/src/peer/bridge/receiver.rs) publishes
command 13 before the ADC reports open squelch. The probe holds that
command until the next sample updates the level words. The DSP then
processes sequences 13 through 29, one command per block. Each
acknowledgment runs through ARM IRQ 29.

| Blocks after Home | What the firmware does |
| --- | --- |
| +33 to +49 | The DSP applies the receiver settings. Both channels leave state 3 and start retuning. |
| +50 to +65 | Both reach state 3 at +63, then restart their countdowns. Task 15 reads A's and B's statuses at +64 and +65. |
| +66 to +90 | Both return to state 3 at +88. Task 15 reads the second pair at +89 and +90. The two processors agree on shared memory and the command queue is empty. |

### Compare an impulse with silence

The [DSP probe](thd75-emu/src/dsp/reset/engine/interrupt/link/receive.rs)
copies the complete DSP state after +90, including filter history
and the two audio buffers. The ARM pauses. One copy gets 32 zero
blocks. The other gets one word of `0x20000000` in input column 0,
row 7 at +91. All other input words are zero. Rows and columns start
at zero.

**On stock V1.03, 558 of 3,072 serial TX words change.** The first
difference is at +99, row 16, column 0. All differences are in
column 0. The silent control stays at zero. These are words drained
from the DSP's serial audio buffers. The trace does not establish
speaker output, RF reception or transmission.

The report shows the signed Q15 samples before and after the first
filter. Band A inverts the input after retuning. The 33-tap filter
feeds two paths in the [channel handler](thd75-emu/src/dsp/reset/engine/interrupt/middle/voice.rs).

| Stock band A | Signed samples |
| --- | --- |
| Every third output starting at index 2 | `[0, 0, 30, -32, -84, 338, -628, -1977]` |
| After the six-tap filter | `[0, 0, 1, 3, 0, -3, 1, -101]` |
| Odd indices into the five-section filter | `[0, 3, -3, -101]` |

The audio path takes the eight samples in the first row, applies gain
and limiting, then runs four biquad sections and an 80-tap FIR before
writing band A's mix buffer. A separate path processes the four
samples in the last row. The first FIR assumes three loads read the
containing aligned word or doubleword. The results agree with scalar
tests. The [alignment assumption](../docs/FORMAT.md#dsp-receive-gates)
remains unverified on hardware.

To check whether the probe can detect a firmware edit, run the
[comparison test](thd75-emu-cli/tests/compare.rs) below. It changes
one byte of the first filter's centre coefficient in a temporary DSP
image. The last decimated sample changes from −1,977 to −953 and the
six-tap filter's last output changes from −101 to −63. The edited
image gives 566 nonzero words starting at +98, row 22, column 0.
The input samples and LCD stay the same.

```sh
THD75_SECTIONS="${THD75_SECTIONS:?set THD75_SECTIONS}" cargo test --offline --locked --release \
  -p thd75-emu-cli --test compare -- --ignored dsp_receive
```

### Check carrier loss and return

The last part of the report resumes the paired ARM and DSP at +90.
Removing the synthetic carrier makes the ARM send command 30 after
eight ADC samples. Restoring the carrier takes four samples to trigger
command 31. On each transition another ADC sample updates the squelch
byte before the DSP services the command.

After each acknowledgment the probe copies the DSP and sends that
copy the same impulse followed by 31 silent blocks. Each copy runs
independently, so the earlier test cannot leave audio in the next
test's buffers.

| Stock band A | Impulse block | First nonzero TX block | Nonzero words | Words different from original impulse |
| --- | ---: | ---: | ---: | ---: |
| After tuning | +91 | +99 | 558 | 0 |
| Carrier removed | +92 | None | 0 | 558 |
| Carrier restored | +93 | +101 | 558 | 0 |

The reopened run matches all 3,072 words of the original response.
To keep the first impulse in flight while the gate closes, use the
continuous receiver below.

## Step the DSP receiver

With a single radio open and recording and playback off, choose
**Tools → Execution → Start DSP receiver**. A temporary ARM and DSP
start at block +90, tuned to a synthetic 144 MHz carrier on band A.
Each step preserves the guest memory, filter history and both DMA
buffers. The table shows the latest 32 blocks, newest first, and
highlights nonzero serial TX output. Here TX means words leaving
the DSP's serial port. The experiment uses no RF or sound device.

1. Choose **Drop carrier**, then **Step 10 blocks** six times. At
   +151 the squelch delay still holds the mix gate open.
2. Choose **Inject impulse**. At +152 the DSP receives one nonzero
   word in row 7, column 0.
3. Choose **Step 10 blocks** twice. Find +170 in the table. The ARM
   received acknowledgment of command 30 and the mix gate closed.
   The TX column still shows 24 nonzero words from a queued bank.
4. Step another ten blocks. Squelch closes at +180. Choose **Restore
   carrier** and step forward to see command 31 and squelch reopen.
   Inject another impulse to check the recovered audio path.
5. **Reset receiver** returns to +90. **Back to execution** discards
   the experiment.

For repeatable comparisons, **DSP continuous** uses a 180-block
experiment with the first impulse at +151. The following two CLI
actions run the same inputs, each starting with a fresh pair.
Compare the final TX counts and SHA-256.

```sh
"$emu" "$sections" dsp-continuous
"$emu" "$sections" dsp-run:off=60,off-hit=30,on=58,hit=32
```

| Phase | Carrier during the phase | Serial input |
| --- | --- | --- |
| `on=N` | Level 128 | Silence |
| `off=N` | Absent | Silence |
| `hit=N` | Level 128 | One impulse on the first block, then silence |
| `off-hit=N` | Absent | One impulse on the first block, then silence |

Use positive decimal counts. Plans can extend beyond 1,000 blocks,
up to the remaining 32-bit service count. WAV files also have a RIFF
size limit. Only this disposable receiver turns Battery Saver off
through menu 920 to keep the same processing path during long silences.
The running radio retains its setting.

Each 0.5 ms block supplies 144 words and drains 96. Twenty blocks
advance the ARM one tick. After tuning, the firmware schedules a
carrier sample every ten blocks, starting at +100. Short changes
between samples can go unnoticed. The physical sampling phase and
first FIR load alignment remain unverified.

The fixed run drops the carrier at +91 and restores it at +181.
Commands 30 and 31 take effect at +170 and +220, ten blocks before
the corresponding squelch updates. Of the 309 nonzero words that
leave while the mix gate is closed, 48 were already queued and 261
come from [later refills](../docs/FORMAT.md#dsp-receive-gates).
The first difference from an always-open control is at +172, row 17,
column 0. The impulse at +239 reproduces all 3,072 control words.
The full run contains 1,113 nonzero words out of 17,280.

Use `--compare` with either action to check a DSP edit even if both
LCDs look identical. This plan injects an impulse while the gate is
closed, then tests the reopened path.

```sh
"$emu" "$sections" --compare /path/to/edited-sections \
  dsp-run:off=90,off-hit=32,on=58,hit=32 --diff-dir /tmp/dsp-comparison
```

## Try the tone gate

For direct waveform detection in the DSP, use [station audio](#listen-to-a-receive-test).
The following commands use the separate host detector and inject decoded
reports with `--reply`.

This example opens band A's CTCSS gate with 88.5 Hz, changes to 91.5 Hz
and checks that the gate closes while the carrier stays present. A third
tap of **8 TONE** selects DCS. Code 023 should open the gate again.

```sh
"$emu" "$sections" --reply tone-hz:144000000:128:885 8 8 wait:10 expect:tone:A:on \
  tone-hz:144000000:128:915 expect:tone:A:off expect:level:A:128 \
  dcs:144000000:128:023 8 wait:10 expect:tone:A:on lab
```

Each action replaces the station at the given carrier frequency in Hz.
The second number sets the signal level from 1 to 255. Use `clear-signals`
to remove stations. These actions require `--reply`.

| Action | What the host analyzes |
| --- | --- |
| `tone-hz:144000000:128:885` | A one-second sine. The last number is tenths of a Hz, from 600 to 2600. |
| `dcs:144000000:128:023` | A repeating two-level waveform built from the DSP word for the three-digit octal code. |
| `audio:144000000:128:clip.wav` | The first second of a local demodulated audio recording. Only direct CLI arguments can read a host file. |

For a recording, supply an uncompressed mono 16-bit little-endian PCM
RIFF/WAVE file, 8–48 kHz, at least one second long and at most 16 MiB
including metadata. Keep the subaudible component intact. A recording
made after a voice high-pass filter may have lost it.

```sh
"$emu" "$sections" --reply "audio:144000000:128:/path/to/clip.wav" 8 8 wait:10 lab
```

Read the detected index and label on stderr. On stock V1.03, `c8` is
88.5 Hz and `d0` is DCS 023. Silence or an unrecognized tone yields
`off`. A plain carrier still has the configured level. The station
stays active after analysis. Use the [Lab scheduler](LAB.md) to change
it later. The sample window runs entirely on the host and does not
advance the guest clock by one second.

The [detector](thd75-emu/src/dsp/audio.rs) removes DC. It first tries
normal-polarity DCS at a modeled 134.4 symbols per second, low bit first.
It tests eight phase offsets and all 23 cyclic rotations. An inverted
signal may match another code. For CTCSS it uses a Hann window and
Goertzel power estimates at the 50 frequencies from the loaded DSP
image. It rejects weak and ambiguous matches and checks both adjacent
1 Hz offsets around the strongest candidate. The thresholds are model
choices. Tests cover ideal waveforms, silence, DC and interference.
Physical receiver recordings and detection latency remain unverified.

The resulting index feeds the same [station model](thd75-emu/src/reception/station.rs)
as Lab. The ARM processes mailbox events and updates the gate.

## Monitor a recording

To hear which parts of an FM recording get through, export a gated WAV.
Use the mono PCM16 format above. This example selects CTCSS #8 on band A.

```sh
out=$(mktemp -d)
"$emu" "$sections" --reply 8 8 --monitor-wav A:144000000:128 /path/to/clip.wav "$out/heard.wav" lab
```

The [monitor](thd75-emu/src/dsp/audio/monitor.rs) detects the tone once
per second, padding the final fraction with zeros for detection only.
It replaces the station at the given frequency and leaves the last tone
active. Avoid scheduling changes on that frequency during the clip.
Every 10 ms of guest time, the host checks the receiver and copies the
original samples for `Open` or writes silence for `Away`, `Squelch`,
`Mode` or `Tone`. The output keeps the input rate and sample count.
For example, an 8 kHz clip with one second each of 88.5 and 91.5 Hz
produces these zero-based, end-exclusive ranges on stderr.

```text
Monitor 8000 Hz, 16000 samples, 200 ticks
  samples 0..8000  c8  Open
  samples 8000..16000  c9  Tone
```

### Monitor decoded D-STAR voice

Start in DV mode with an open carrier. Supply a
[DIRECT call](LAB.md#receive-a-d-star-call) and a raw file containing
160 signed mono PCM16LE samples at 8 kHz per 20 ms voice frame. A
separate decoder must supply the audio.

To test the gate without a decoder, generate 200 ms of silent PCM.
Run from `emulator/` with the release CLI and local V1.03 sections.
Substitute your own decoded audio to hear the effect.

```sh
emu=./target/release/thd75-emu-cli
sections="$THD75_SECTIONS"
out=$(mktemp -d) || exit 1
dd if=/dev/zero of="$out/voice.s16" bs=320 count=10
"$emu" "$sections" --reply --clock tap:mode signal:144000:128 \
  --monitor-dv "dstar:A:N0CALL:D75:Audio check" "$out/voice.s16" "$out/dv.wav" lab
```

Expect 1,600 samples, 20 ticks and an open gate. Insert
`after:10:144000000:0` before `--monitor-dv` and choose a new output
file to test a carrier dropout. The gate changes to `Squelch` on the
tenth tick. Each tick's final state applies to the preceding 10 ms.
The input to `--monitor-dv` must already be decoded.

For a Stargazer v1 archive, use its paired decoded 8 kHz mono PCM16
WAV directly. The `STGZAMBE` format uses a 16-byte header followed by
13-byte records containing a sequence number, nine encoded voice bytes
and three slow data bytes.

```sh
"$emu" "$sections" --reply --clock tap:mode signal:144000:128 \
  --monitor-archive "dstar:A:N0CALL:D75:Fallback" /path/to/call.ambe \
  /path/to/call.wav "$out/call.wav" lab
```

The [archive reader](thd75-emu/src/dsp/audio/monitor/archive.rs) checks
the WAV length, including concealed frames inferred from gaps modulo 21.
Matching length alone cannot verify that the audio belongs to that call.
Before starting the call, the host looks for four complete short text
blocks within one superframe. The first printable message replaces
`Fallback`. Stderr reports which source was used. Both DV commands use
the supplied caller and suffix, hold the call for two ticks per frame,
then end it so the guest can write RX History.

All three commands require direct CLI arguments, DSP replies, local
inputs up to 16 MiB each and a new output path. Exports omit metadata
but may contain private speech. PCM stays on the host. The monitor
does not decode AMBE, demodulate RF or open a speaker.

## What `dsp-info` proves

The [report](thd75-emu/src/dsp.rs) works with both startup routes and
with `--timeout`. It reads the loaded `DATA_00E0` image, including a
local overlay if supplied. The V1.03 image contains the tag
`Dp1.01.00R00` at file offset `0x5FFF0`.

On stock V1.03, expect **matches modeled ARM startup packet** and
**ready bit clear** together. The first result checks a 20-byte
message. The second checks a different byte associated with a resource
that the updater omits. Neither result indicates a damaged updater.

1. **Observed ARM execution.** The emulator compares all three
   [copies](../docs/FORMAT.md#dsp-firmware-data_00e0) before the ARM
   reuses the shared area. The report shows their source digests and
   the actual task 15 register writes. On stock V1.03 the ARM writes
   `0x11800000` to `0x01C14044`.
2. **DSP execution on private RAM.** The [reset stub](thd75-emu/src/dsp/reset/prefix.rs)
   executes 25 active instructions, including the return from
   `0x118290A0`. At `0x11820B40` the [mixed-width interpreter](thd75-emu/src/dsp/reset/engine.rs)
   takes over with B15 at `0x1183E608`, B14 at `0x1183EB20` and A4 at
   `0xC20388C0`. Operations issued together read the same registers.
   Loads and branches have delayed results. The interpreter recognizes
   the loop schedules used by this startup path.
3. **Two independent checks of initialization.** The guest makes 84
   calls to the copy routine. A [record parser](thd75-emu/src/dsp/reset.rs)
   starts at A4 and predicts each destination and byte. After verifying
   four stack pushes, the probe checks all 2,503 payload writes in order.
   The SHA-256 values describe the original segments with just those
   payloads applied. They exclude stack traffic and later callbacks.
4. **Interrupt and cache configuration.** Starting with the documented
   INTMUX reset values, the guest reads 12 times and writes twice.
   The probe compares all 12 selectors against the guest's own table.
   INT9 selects event 67. The guest programs 240 memory attribute
   registers and enables caching for regions 17 and 194. The model
   supports register reads and writes only.
5. **Task creation.** The [task checks](thd75-emu/src/dsp/reset/engine/tasks.rs)
   verify seven non-overlapping stacks, their saved frames, queue links
   and ready mask. The report lists the entry and saved stack pointer
   for each task before the scheduler runs.
6. **First four handoffs.** The [scheduler trace](thd75-emu/src/dsp/reset/engine/schedule.rs)
   follows the firmware's indirect branch to each selected entry.
   Task numbers are zero-based indices in the DSP task table. Stock
   V1.03 runs tasks 2, 4, 1 and 0 in that order. The first three block
   on separate mailboxes. At each switch the [checks](thd75-emu/src/dsp/reset/engine/dispatch.rs)
   compare registers with the saved frame, walk the remaining ready
   queues and verify the previous task's wait node and resume address.
   An edited entry can change the path. At an unfamiliar task the
   report ends before executing its body.
7. **Mailbox setup.** Task 0 enters DDR at `0xC2035AE0` and calls into
   shared memory at `0x80002000`. The [probe](thd75-emu/src/dsp/reset/engine/mailbox.rs)
   verifies eight 20-byte records, three flag clears and 42 configuration
   byte writes in order. The next [configuration checks](thd75-emu/src/dsp/reset/engine/config.rs)
   account for 2,018 more byte writes plus 32 bytes of stack saves.
8. **First delivery.** Task 0 [posts a 24-byte message](thd75-emu/src/dsp/reset/engine/post.rs)
   to `0x1183A200`. Task 2 wakes, preempts task 0 and puts the builder
   address `0x800055E0` and 16 payload bytes in the first ring slot.
   It waits again. Task 0 resumes with one message pending.
9. **Resource checks.** The [interpreter](thd75-emu/src/dsp/reset/engine/resources.rs)
   follows task 0 through the voice header and AMBE footer checks. The
   stock voice header passes with 749 prompts. The AMBE region is
   absent from the updater, so the emulator supplies erased bytes.
   The DSP writes `0x01` to `0x80000118`, with bit 7 clear.
10. **DDR worker.** Task 0 sends two [32-byte messages](../docs/FORMAT.md#ddr-callback-dispatch)
    to task 1. The first installs a callback table. The second selects
    the first entry. On stock firmware the callback at `0xC2037EA0`
    clears its working memory and returns.
11. **Tables and audio setup.** Task 0 generates four 512-entry signed
    Q15 tables and an 18 × 40 cosine window. The report hashes the
    actual output bytes. The [equalizer](thd75-emu/src/dsp/reset/engine/equalizer.rs)
    combines the window rows into 80 filter taps. Both channels send
    a further request to task 1. After mixer setup the DSP configures
    [pins](thd75-emu/src/dsp/reset/engine/pins.rs), clears the frame
    buffers and ten audio lanes, configures McASP and programs EDMA
    twice. The report shows the final pin values and the 20 serial
    words reconstructed from GPIO writes. The section-only trace
    seeds the pins with values observed in the emulated ARM guest.
12. **Task exit and INT8.** Tasks 0 and 5 exit, task 3 blocks and
    [task 6](thd75-emu/src/dsp/reset/engine/interrupt/idle.rs) reaches
    IDLE at `0x80008D10`. The [probe](../docs/FORMAT.md#int8-completion-experiment)
    supplies paired receive and transmit transfers. On the sixth
    completion, firmware splits the input into six lanes and queues
    two messages. The four audio calls run with scheduling locked.
    The last adds a third message. Firmware interleaves four output
    lanes and resumes task 2. It publishes the oldest entry, consumes
    the audio notification and blocks. Task 6 returns to IDLE with
    two ring entries pending.
13. **Isolated service call.** Starting from the earlier resource return
    at `0xC2035AF4` with scheduling unlocked, the [probe](thd75-emu/src/dsp/reset/engine/service.rs)
    keeps the queued message, registers and memory, then sets the PC to
    the call at `0x11814C18`. This supplies the trigger. The firmware
    posts a second message, wakes the receiver, invokes the queued
    builder and publishes to private RAM. It sets and clears CHIPSIG
    bit 2, drains the ring and returns to the receive loop. The probe
    compares the full packet with the simulated startup reply.
14. **Message headers.** The report lists 13 [separate calls](#runtime-message-headers)
    to DSP routines. Their results are independent of the startup trace.
15. **Tone labels.** Each CTCSS frequency and DCS code is compared with
    its ARM menu label. Stock reports 154/154 matches. Editing DSP data
    can change a detected index or create a label disagreement without
    changing the ARM's menu text.

The issue counts cover the startup path after the prefix, up to the
reported stop address. Operation counts exclude disabled instructions
and loop markers handled by the [schedules](thd75-emu/src/dsp/reset/engine/kernels.rs).
The report counts repeated iterations of two verified GPIO delay loops
separately as folded delay groups. The INT8 counts cover the path to
the deferred messages and then to the next receive after publication.
The final context restoration is checked separately. The direct service
call has its own group count.
The isolated header calls have separate budgets. These counts are useful
for comparing paths and cannot predict elapsed hardware time.

The [arithmetic model](thd75-emu/src/dsp/reset/engine/float.rs) rounds
individual floating-point operations and approximates the initial
reciprocal estimates. Tests compare generated values with independent
math and exercise nonzero samples. The hashes identify emulator output.
Hardware coefficient dumps and audio quality remain unverified.

A changed startup path can exceed the supported instructions, loop
shapes, memory map or issue budget. Such an error describes a limit
of the probe. It cannot establish that an edited build would fail on
a physical radio.

To compare an edited section directory, use a fresh output directory.

```sh
out=$(mktemp -d) || exit 1
"$emu" "$sections" --compare /path/to/edits dsp-info --diff-dir "$out/report"
```

Open `report/index.html` under the temporary directory. The report
shows the differing stock and edited lines. Both full traces go to
stderr. A DSP change can produce exit status 2 even when all pixels
agree. Add `dsp-handshake` to compare the ARM handoff too.
Malformed tone tables fail validation, including DCS
parity errors. A label mismatch alone remains visible in the report
with its expected text and ARM file offset.

## Runtime message headers

In reply mode, try a status event with the loaded DSP image.

```sh
"$emu" "$sections" --reply --stats dsp-info dsp-status:1
```

Find `0x80005b20  group=0x00  command=0x90  length=1` in the report.
The [peer](thd75-emu/src/peer.rs) runs this routine on private memory
when you send the event. The routine supplies the group, command and
payload length. The emulator supplies the byte `1`, sequence number,
publication bit and interrupt. The ARM consumes the message. Look for
`dsp_last_status: Some(1)` in the statistics.

Tone indications, decoded APRS reports and D-STAR events use the same
mechanism. The report runs each [routine](thd75-emu/src/dsp/reset/engine/builders.rs)
twice with different initial bytes. Each call must preserve the upper
four flag bits, write only bytes 0, 1 and 3, and return within 16 issue
groups. Before delivery, the emulator repeats both checks and runs the
routine with a copy of the receiver's current header. All three results
must match the requested event. For example, editing the command to
`0x92` in the status routine changes the report and blocks `dsp-status`
before it writes the ARM mailbox. For shared APRS and D-STAR events
the emulator checks all selected receivers before starting delivery.
The [address table](../docs/FORMAT.md#dsp-mailbox-headers) lists the routines.

The INT8 and direct service probes publish the same stock packet.
At `0x80000080` it begins
`80 80 00 01 00`. It contains group 0 with the publication bit set,
command `0x80`, sequence 0, length 1 and status 0. The remaining 15
bytes are zero. The [firmware tests](thd75-emu/src/dsp/tests.rs) change
the queued callback and status independently and check the published bytes.

The service call leaves `0x80000118` unchanged. An [isolated test](thd75-emu/src/dsp/reset/engine/resources/copy.rs)
uses a matching synthetic footer and payload. The DSP sets bit 7,
copies 160 KiB and redirects 15 pointers. Three worker branches reach
addresses inside that range, and the synthetic payload stops before
fetching code there. A [reset-path test](thd75-emu/src/dsp/reset/engine/resources/copy.rs)
runs the same initialization and startup-task path as `reset::inspect`
and stops at the DDR worker entry before the worker dereferences A7 at
the real codec call; the synthetic payload and an optional donor both
reach that entry with the copied bytes and table installed. Setting
`THD75_AMBE_DONOR` to an exact 160 KiB user-supplied experimental
TH-D74 payload also runs a separate isolated MIN2 probe. That probe
starts from the post-copy register state, which differs from the DDR
worker's state at the real call, enters the copied payload through the
first worker thunk and advances to the MIN2 packet. It does not run the
real worker call. The TH-D74 donor is incompatible with the TH-D75 real
worker, so the real worker remains unproven and no radio parity is
claimed. The test builds the footer from the DSP image, while stock
startup leaves the resource erased. A manual full reset experiment with
a synthetic footer still stops on an unmapped read of address zero
before MIN2. The stock V1.03 updater lacks a matching TH-D75 voice
resource. The [startup handshake](#run-the-startup-handshake) uses the
erased footer observed in the fresh guest.

The [ARM replay tests](../docs/FORMAT.md#arm-resource-status) show why
matching the packet alone is insufficient. With identical packet bytes,
the erased-resource value `0x01` produces result 127 for event 9 and
changes a virtual setting on fresh defaults. The modeled value `0x80`
produces result 0 and leaves settings alone. The tests discard their
guest state. Opening the report never feeds a packet to your running
ARM session. The `--timeout` option still lets the ARM timer expire.

For instruction semantics see TI's [C674x CPU and instruction set
reference](https://www.ti.com/lit/ug/sprufe8b/sprufe8b.pdf), especially
§§3.10 and 5.3, ADDKPC, BDEC, B IRP, CALLP, Tables 5-3 and 7-4 and
Figures C-9, D-5, D-8, F-24 and F-30.
The [C674x megamodule reference](https://www.ti.com/lit/ug/sprufk5a/sprufk5a.pdf)
describes L1D write-back in Table 3-6 and interrupt selectors in §7.5.3.1.
The [OMAP-L138 data sheet](https://www.ti.com/lit/ds/symlink/omap-l138.pdf)
identifies DSP event 8 as the EDMA3 CC0 shadow region 1 completion
interrupt and lists CHIPSIG and CHIPSIG_CLR in the system configuration
registers. See the [V1.03 address notes](../docs/FORMAT.md#dsp-reset-and-initialization)
for the firmware-specific checks.

## Exercise power and calendar inputs

```sh
"$emu" "$sections" --clock rtc:2028-02-28T23:59:59 wait:100 \
  expect:rtc:2028-02-29T00:00:00 power-input:120:90:35 \
  expect:power:120:90:35 power-cycle expect:power:120:90:35 --stats
```

The [hardware tutorial](scenarios/hardware.txt) combines these actions
with a tone test. Run it with `--clock --replay scenarios/hardware.txt`.

At Home, `rtc` sets local time in years 2000–2099. It updates the six
calendar registers and delivers IRQ 19. With `--clock`, 100 guest ticks
advance the calendar by one second. Otherwise it stays frozen. Both
`reload` and `power-cycle` retain the calendar within a session. The
power key and sampling operations can advance a running clock.

`power-input` sets VBAT, charge thermistor and DC input together as
uncalibrated 8-bit readings. `battery:121` changes VBAT alone. The
firmware receives the inputs by DMA. `expect:power` reads the three
guest ADC slots. The virtual power button reapplies explicit inputs
after restart. `reload` resets the inputs. No charger IC or battery
chemistry is simulated.

## Reproduce the checks

```sh
export THD75_SECTIONS="${THD75_SECTIONS:?set THD75_SECTIONS}"
cargo test --offline --locked --release -p thd75-emu --lib -- --include-ignored dsp:: peer::tests::dsp peer::live::recording peer::live::playback stock_tests::recording reception::aprs reception::dstar rtc:: power::
cargo test --offline --locked --release -p thd75-emu-cli --test monitor -- --include-ignored
cargo test --offline --locked --release -p thd75-emu-cli --test compare -- --ignored dsp
cargo test --offline --locked --release -p thd75-emu-gui -- --ignored dsp_report station_loops firmware_dsp_tools
cargo test --offline --locked --release -p thd75-emu-cli --test dsp_wav -- --ignored
cargo test --offline --locked --release -p thd75-emu-cli --test ptt -- --ignored
```

Set `THD75_BOOT` to the absolute path of your Boot Program file and repeat to check
that route. The [stock tests](thd75-emu/src/dsp/tests.rs) compare
reset results, reject malformed instructions and destinations, exercise
all 154 tone entries and check the ARM's actual gate transitions.
