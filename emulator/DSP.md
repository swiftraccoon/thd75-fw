# DSP, power and clock experiments

Use the [headless emulator](README.md) with a fresh virtual radio and
your own V1.03 sections or updater. Run these examples from `emulator/`
after building the CLI. They need no radio, sound device or network.

```sh
emu=./target/release/thd75-emu-cli
sections=../ref/extracted
"$emu" "$sections" dsp-info
```

In the desktop emulator, open **Tools → Execution → DSP startup report**.
Scroll in either direction, select text or use **Copy report** for the
whole trace. Comparisons include both stock and edited results. The
worker inspects the loaded build only when you request a report or
click **Refresh report**. To pick up changes on disk, select **Back to
execution → Reload edits** in a temporary single-radio session with
edited sections, then request the report again.

## Try the tone gate

This example opens band A's CTCSS gate with 88.5 Hz, changes to 91.5 Hz
and checks that the gate closes while the carrier stays present. A third
tap of **8 TONE** selects DCS. Code 023 should open the gate again.

```sh
"$emu" "$sections" tone-hz:144000000:128:885 8 8 wait:10 expect:tone:A:on \
  tone-hz:144000000:128:915 expect:tone:A:off expect:level:A:128 \
  dcs:144000000:128:023 8 wait:10 expect:tone:A:on lab
```

Each action replaces the station at the given carrier frequency in Hz.
The second number sets the signal level from 1 to 255. Use `clear-signals`
to remove stations. These actions require the default reply mode.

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
"$emu" "$sections" "audio:144000000:128:/path/to/clip.wav" 8 8 wait:10 lab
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
"$emu" "$sections" 8 8 --monitor-wav A:144000000:128 /path/to/clip.wav "$out/heard.wav" lab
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
sections=../ref/extracted
out=$(mktemp -d) || exit 1
dd if=/dev/zero of="$out/voice.s16" bs=320 count=10
"$emu" "$sections" --clock tap:mode signal:144000:128 \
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
"$emu" "$sections" --clock tap:mode signal:144000:128 \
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
but may contain private speech. PCM stays on the host. The emulator
has no AMBE decoder, RF demodulator, speaker or volume model.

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
    the first entry. The uninterrupted trace stops before the callback
    runs, at `0xC2037EA0` on stock firmware.
11. **Isolated INT8 experiment.** Starting from the resource return at
    `0xC2035AF4`, the [probe](../docs/FORMAT.md#int8-completion-experiment)
    runs selected setup instructions and supplies six DMA completion
    interrupts. The firmware counts down, separates 144 input words
    into six lanes and reaches the service call at `0x11814C18`.
    Two messages are waiting when the call returns. The receiver is
    ready, but a scheduler lock still prevents it from running.
12. **Isolated service call.** Starting again from the resource return,
    with scheduling unlocked, the [probe](thd75-emu/src/dsp/reset/engine/service.rs)
    keeps the queued message, registers and memory, then sets the PC to
    the call at `0x11814C18`. This supplies the trigger. The firmware
    posts a second message, wakes the receiver, invokes the queued
    builder and publishes to private RAM. It sets and clears CHIPSIG
    bit 2, drains the ring and returns to the receive loop. The probe
    compares the full packet with the simulated startup reply.
13. **Message headers.** The report lists 13 [separate calls](#runtime-message-headers)
    to DSP routines. Their results are independent of the startup trace.
14. **Tone labels.** Each CTCSS frequency and DCS code is compared with
    its ARM menu label. Stock reports 154/154 matches. Editing DSP data
    can change a detected index or create a label disagreement without
    changing the ARM's menu text.

The issue counts cover the startup path after the prefix, up to the
reported stop address. Operation counts exclude disabled instructions
and loop markers handled by the [schedules](thd75-emu/src/dsp/reset/engine/kernels.rs).
The two isolated experiments each report how many additional groups
they executed on a private copy of the state at the resource return.
The isolated header calls have separate budgets. These counts are useful
for comparing paths and cannot predict elapsed hardware time.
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
agree. Without `dsp-info`, the comparison checks guest behavior.
Malformed tone tables fail validation, including DCS
parity errors. A label mismatch alone remains visible in the report
with its expected text and ARM file offset.

## Runtime message headers

In reply mode, try a status event with the loaded DSP image.

```sh
"$emu" "$sections" --stats dsp-info dsp-status:1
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

The startup handshake remains simulated. With the service trigger
supplied, the first stock packet at `0x80000080` begins
`80 80 00 01 00`. It contains group 0 with the publication bit set,
command `0x80`, sequence 0, length 1 and status 0. The remaining 15
bytes are zero. The [firmware tests](thd75-emu/src/dsp/tests.rs) change
the queued callback and status independently and check the published bytes.

The service call leaves `0x80000118` unchanged. A [separate test](thd75-emu/src/dsp/reset/engine/resources.rs)
supplies a synthetic matching footer and observes bit 7 set before the
AMBE copy begins. The test stops there. The INT8 experiment omits
part of device setup, DMA transfers and interrupt timing.

The [ARM replay tests](../docs/FORMAT.md#arm-startup-replay) show why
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
export THD75_SECTIONS="$PWD/../ref/extracted"
cargo test --locked --release -p thd75-emu --lib -- --include-ignored dsp:: rtc:: power::
cargo test --locked --release -p thd75-emu-cli --test monitor -- --include-ignored
cargo test --locked --release -p thd75-emu-gui -- --ignored dsp_report
```

Set `THD75_BOOT` to the absolute path of your Boot Program file and repeat to check
that route. The [stock tests](thd75-emu/src/dsp/tests.rs) compare
reset results, reject malformed instructions and destinations, exercise
all 154 tone entries and check the ARM's actual gate transitions.
