# Firmware regression reports

Use a disposable V1.03 guest to answer three questions.

- **Which screens changed?** Review the stock LCD, the edited LCD and the highlighted pixels.
- **Do saved settings survive shutdown?** Verify a VFO, channel name, power-on message and FM Radio Mode through the firmware's power path.
- **Does a change reach the receiver?** Check the simulated inputs, ARM responses, tone gates and digital displays at known points in a script.

Start in the [emulator directory](README.md#start-the-desktop-app) after building the CLI. Provide your own verified updater or sections folder.

```sh
emu=./target/release/thd75-emu-cli
sections="$THD75_SECTIONS"
out=$(mktemp -d)
"$emu" "$sections" --survey "$out/stock"
"$emu" "$sections" --project projects/ocean.toml \
    --survey "$out/ocean" --baseline "$out/stock"
```

Open each directory's **index.html** locally. For Ocean, select **Show differences only** and look for `startup`, `grid-1` and `menu-101`. The stock image fingerprint changes with any edited section, even if the tested screens look the same. The page includes only local PNGs, styles and text. The report contains firmware graphics and can include typed text and coordinates. Keep it private.

An unpaired survey creates a baseline. A second run with `--baseline` compares the new observations with the original folder. Use a **new directory** for every run and keep the original PNGs alongside `observations.tsv`. The HTML in a completed comparison includes local copies of changed reference images and works without the old directory. A full run can take several minutes. An interrupted run can leave PNGs in the output directory.

You can compare two finished surveys without loading the firmware again.
This also works with an earlier comparison as either input. The command
checks every observation's PNG against its recorded digest, including
unchanged and removed observations. A missing or altered image stops the
comparison. The resulting folder contains a copy of the current survey.

```sh
"$emu" --compare-surveys "$out/stock" "$out/ocean" --diff-dir "$out/review"
```

| Exit | Meaning |
| --- | --- |
| 0 | Survey completed and any requested comparison matched |
| 1 | Invalid input, a guest error, failed assertion or report error. Read the last error before using the results |
| 2 | The comparison completed and found changes, including any new or missing observations |

Use the same emulator revision for both surveys when comparing firmware.
The `dsp` observation includes device setup, task 6 reaching IDLE and
the first interrupt-driven publication. An older baseline can show a
difference with unchanged firmware. Run [`dsp-handshake`](DSP.md#run-the-startup-handshake),
[`dsp-stream`](DSP.md#follow-the-next-twelve-frames) and
[`dsp-receive`](DSP.md#trace-the-receive-channels) separately to
compare mailbox traffic, subsequent audio frames and the band A
impulse response at the serial output. Use
[`dsp-continuous` or `dsp-run`](DSP.md#step-the-dsp-receiver) to
compare carrier changes while audio is still in the filters and DMA
buffers. These diagnostics run outside the standard survey.

The standard comparison is exact. An intended edit such as Ocean should exit **2**. For routine regression checks, create a second baseline from the accepted project and compare future runs against that. The command also accepts `--patched <directory>`, a catalog preview or an optional `--boot <file>`. The survey controls its startup inputs, clock, actions and modeled DSP replies. It never opens a saved profile, exports a physical backup or accesses hardware.

## What the survey measures

The [survey implementation](thd75-emu-cli/src/survey.rs) observes guest state after each operation. Each record in the tab-separated file has a stable key and a value to compare. Ordinary frames use SHA-256 of top-down little-endian RGB565. The first startup flush uses RGB8 and says so explicitly. Hashes cover actual captured data. The HTML is a view of these observations.

| Key prefix | Evidence |
| --- | --- |
| `firmware`, `startup`, `dsp` | Section fingerprint at input 0, first cold-boot LCD flush with greeting, [DSP initialization report](DSP.md) |
| `grid`, `group` | Selected icon and group on the default menu walk |
| `theme-home`, `theme-grid` | Home and all nine categories after applying the second scheme in 906 |
| `menu`, `open`, `ready` | Each title, each editor or information panel reached by checked Enter, and any extra setup for 102 or 134 |
| `home` | Startup defaults, attempted 145.440 MHz entry, step adjustment if required, then the first clock rollover |
| `power` | [Store, tune, edit, restart, verify and recall](scenarios/first-steps.txt) |
| `devices` | [Leap day, power inputs, CTCSS and DCS](scenarios/hardware.txt) |
| `signals`, `packets`, `dv` | [GPS and tone changes](scenarios/route.txt), [APRS](scenarios/aprs.txt) and [D-STAR DIRECT](scenarios/dstar.txt) |
| `stations`, `messages` | [APRS station list order](scenarios/aprs-stations.txt), [messages and an acknowledgment](scenarios/aprs-messages.txt) |
| `*-storage` | Final settings NOR and complete virtual SD digests for each exercise |

For V1.03, the default menu walk reaches 213 titles. It checks each group against the catalog, scrolls through a full wrap and verifies a return to the original Home frame with unchanged storage. The routine restores an execution snapshot after each editor or information screen. The additional cases cover seven titles hidden by the default startup input and 710 after FM Radio Mode survives a power cycle. Single-band B enables 102. A programmed Pri channel enables 134.

The combined walk displays **221 distinct titles** and opens **203** of them. It leaves 18 outside checked Enter. These include one-time operations, configuration transfers with separate workflows and actions that need an unmodeled device. Select an unavailable item in the desktop app to see its explanation. The survey does not attempt every possible edit, combination of prerequisites or raw switch sequence.

Every time the survey opens another guest, it compares the five loaded
firmware sections against the first guest. Editing a section mid-run can
invalidate the survey. Finish the build before starting the test.

With the bundled scripts, the stock application and Boot Program runs
agreed on all 665 observations. Ocean changed 38 LCD observations and the
firmware fingerprint. For example, compare `theme-home` and `theme-grid-1`
after the second color scheme takes effect. The same image can appear at
multiple steps. All seven final settings and SD digest pairs still matched.

### Startup inputs

Both supported boot paths gave these results with stock sections and fresh settings. The four-bit input is a simulation control. Its correspondence to physical regional versions remains unverified.

| Input | Initial A / B in MHz | Direct entry of 145.440 MHz | Extra menu titles |
| --- | --- | --- | --- |
| 0–6, 14 | 144 / 430 | 145.4375 | None |
| 7 | 144 / 432 | 145.4375 | None |
| 8, 10, 12 | 144 / 440 | 145.440 | 105, 136, 946 |
| 9, 11, 13, 15 | 145 / 433 | 145.440 | 596–599 |

For the first two groups, **F → # → Up → Enter** before entering the frequency gives an exact match. The survey also takes a frame after advancing 200 ticks. A clock redraw, a second VFO or a different indicator can change a Home image while the main digits stay the same.

The startup input also determines which rows the firmware keeps during
a [menu 812 repeater import](README.md#import-a-repeater-list). The
standard survey leaves the list untouched.

### Compare a capture

Use a local, unedited V1.03 **240 × 180, 24-bit BMP** written by the screen capture function. The guest expands RGB565 by shifting each component. The decoder reverses that packing and the bottom-up row order. It rejects unexpected headers, dimensions, low bits or file lengths. For a fully virtual check, compare the same menu reached two ways.

```sh
"$emu" "$sections" --bmp "$out/menu.bmp" menu up up up
"$emu" "$sections" --reference-bmp "$out/menu.bmp" \
    --diff-dir "$out/match" menu up up up up
"$emu" "$sections" --reference-bmp "$out/menu.bmp" \
    --diff-dir "$out/change" menu up up up up up
```

Assigning the capture key before the first command changes which grid icon is selected. The second command starts from the default icon and makes one extra move to reach the same SD Card selection. The last command goes one icon farther. Expect exit status 2 and highlighted differences. The comparison concerns the **final LCD pixels only**. A match cannot establish how the radio reached that state.

The same HTML format is available on ordinary [paired script comparisons](README.md#compare-stock-and-edited-firmware) with `--diff-dir`. Those compare two running guests and can detect differences in storage, peripheral responses and other observations even with identical LCDs. The [audio routing comparison](DSP.md#compare-audio-routing-with-an-arm-edit) demonstrates this with a one-byte ARM edit.

### Match Home conditions

Set both bands, modes, squelch and [indicators](PANEL.md#comparing-home-displays) first. Use a temporary guest at Home with the default `--firmware-dsp` or explicit `--reply` and the default frozen clock. With DSP firmware, set the battery input before long waits and let the meter settle after changing modes. The live ADC filter history can affect the match. Stop scans and remove pending station or GPS events. This example creates a virtual reference, searches for a match, then repeats the printed suffix on a fresh boot.

```sh
"$emu" "$sections" --bmp "$out/home.bmp" \
    rtc:2026-01-01T23:59:00 battery:120 signal:144000:128
"$emu" "$sections" --reference-bmp "$out/home.bmp" --match-home
"$emu" "$sections" --reference-bmp "$out/home.bmp" \
    rtc:2026-12-14T23:59:00 battery:115 signal-hz:144000000:86
```

Expect `All pixels match` on both comparisons. The LCD can look identical on different dates or at several ADC levels. The printed actions reproduce a display and cannot identify the original radio settings.

The [search](thd75-emu-cli/src/home.rs) tries hours, minutes, five battery samples and a short list of signal levels on each receiver without an existing carrier. It keeps only changes that reduce the full-frame mismatch count. Each ADC trial starts from a snapshot to avoid carrying filter history between trials. The best result can still differ. Add `--diff-dir` with a new directory to locate the remaining differences. Exit status 2 means at least one pixel still differs.
