# TH-D75 firmware emulator

Run the TH-D75 V1.03 application on a desktop. Edit settings, scan for
simulated signals, manage memory channels and try local patches offline. The
firmware handles key presses, draws the 240 × 180 LCD and writes its own
screenshots to a simulated card. No radio, account or network service is
required to run it.

[Guides](#try-a-guided-session) · [Front panel](PANEL.md) · [Display projects](PROJECTS.md) · [Virtual stations](LAB.md) · [Backup comparison](#compare-and-combine-virtual-backups) · [Replay checks](#record-and-verify-a-session) · [DSP](DSP.md) · [Regression reports](SURVEY.md)

The ARM and DSP run together by default. To hear the receiver, open
[**Tools → Audio**](DSP.md#listen-to-a-receive-test), add a carrier
and select an FM tone or local WAV. On band B, try the
[AM, sideband and CW presets](DSP.md#hear-the-band-b-filters).
Speaker output is opt-in.

## Start the desktop app

Supply the original Kenwood `TH-D75_V103_e.exe` or a folder created by
[thd75-extract](../README.md#quickstart). The emulator checks file lengths
and SHA-256 hashes. It can read the updater directly in memory without
running Windows code, writing extracted files or requiring Python.

Install Rust with rustup, a C toolchain, libclang, CMake and pkg-config.
The [toolchain file](rust-toolchain.toml) selects Rust 1.99.1 for builds
and checks. Ninja is optional. The desktop app uses OpenGL through eframe.
On Linux, install the development packages for X11, Wayland, libxkbcommon
and OpenGL, plus ALSA (`libasound2-dev` on Debian and Ubuntu). Run Cargo
from this directory so it reads the
[Unicorn build configuration](.cargo/config.toml).

Start in the repository root.

```sh
cd emulator
cargo build --locked --release --workspace
./target/release/thd75-emu-gui
```

Drag the updater or sections folder onto **Setup**, or use **Browse**.
Keep **Temporary** for a trial or choose **Named radio** and enter a name.
Select **Start radio** and allow a few seconds for Home. A new radio
starts with factory settings. To skip Setup, pass the file or directory
as the first argument. Both frontends accept either source.

The desktop runs idle ticks automatically. **F7** pauses or resumes them.
Use `--paused` with a firmware path to start paused. Keys, the dial and
**Wait** still run the guest. The calendar starts at `2026-12-14 13:21:58`
each launch and advances one second per 100 simulated ticks. It survives
in-session restarts. This is a model rate. A slow host can fall behind,
and the app limits catch-up after sleep. Click **1×** to cycle through
2×, 4×, 8× and back to 1×. This changes automatic ticks only. Holds,
dial steps and **Wait** keep their durations.

## Try a guided session

In **Setup → Learn**, choose **First steps** and select **Open guide**.
Use **Step** to tune, store channel 012, change the startup message and
verify all three after a power cycle. The next instruction appears beside
the guest LCD. **Play** advances automatically. **Pause** waits for any
active command to finish. **Fast** shortens the pause between instructions
while keeping the same guest timing.

**Back** restarts a fresh radio and repeats the earlier steps, including
any power cycles. For a long recording, this can take a while. **Restart**
returns to the start. **Take over** leaves the same temporary radio and
its virtual card available for manual operation. Press **F7** to resume
automatic ticks. Reopen Setup and choose **Free play** to start a new radio.

Built-in guides in Setup use input 0 and stock firmware. Guides with
decoded reports automatically select **DSP reply**. For your own files,
select the matching DSP mode in Setup or pass `--reply` for those reports.
**Open replay…** also accepts a local recording or a single-radio
action file. You can drop a `.txt` file on Setup. Use the same V1.03 build
and startup settings as the recording. A `//>` comment gives the next
action a caption. Playback excludes saved profiles, file transfers to the
host, live edit reloads and paired-only actions.

```sh
gui=./target/release/thd75-emu-gui
sections="$THD75_SECTIONS"
"$gui" "$sections" --demo first-steps
"$gui" "$sections" --demo aprs-stations
"$gui" "$sections" --demo dstar
"$gui" "$sections" --reply --replay scenarios/route.txt --check
```

The last command runs the GUI worker without opening a window. All
guides accept `--check`. The other names are `aprs`, `aprs-messages`,
`hardware`, `route`, `band-scan` and `checks`. See the [first guide](scenarios/first-steps.txt)
for a complete example.

## Try the controls

- **Edit Beat Shift.** Press **M → 1 → 0 → 1**. Use **Down** or **Dial +**
  to change the selection. Press **Esc** to discard it. Press **Enter**
  to reopen the setting, change the choice and press **Enter** to save.
  **M** closes the item list. **F5** restarts with committed settings.
- **Tune the VFO.** From Home, press **Enter → 1 → 4 → 5 → 5 → 0 → 0**
  for 145.500 MHz. **A** switches control to band B. Try
  **Enter → 4 → 3 → 3 → 5 → 0 → 0**, then **A** to return to band A.
  Drag the round dial up or right to increase frequency and down or left
  to decrease it. Fast drags accelerate. Hold **Shift** while dragging
  for finer control. **Dial +** and **Dial -** move one detent at a time.
  Shift-click **Right** or **Left** to change frequency bands on the
  selected receiver.
  On factory settings, a positive detent advances band A by 12.5 kHz and
  band B by 25 kHz. Each detent uses seven guest ticks.
- **Store a channel.** On the virtual keypad press
  **F → 2 MR → 0 → 1 → 2 → Enter → Left**. This replaces channel 012
  if occupied. To recall it, press **2 MR → Enter → 0 → 1 → 2 → Enter**.
  **1 VFO** returns to tuning.
  The keyboard shortcut for the panel's **F** key is **X**.
- **Edit a memory.** Open **Tools → Memories → Read channels**, select
  a row and change its name with **Rename**. On the keypad use menu 200
  to open the list before selecting **Set Property**. **F → 2 MR** is
  the store shortcut and can replace the frequency.
- **Try a held key.** Shift-click the panel's **F** key to lock the keypad.
  Shift-click it again to unlock. Hold an arrow and release over the same
  key to repeat a movement. The app sends the duration on release.

Drag the vertical divider to resize the keypad. Double-click it to reset
the width. The LCD keeps its native aspect ratio. See the
[front-panel guide](PANEL.md) for two-key gestures and tuning steps.

**Keys** lets you remap 18 shortcuts. Select a shortcut and press its
replacement. Choose **Save shortcuts** to apply it to all virtual radios
on this account. The app stores the map in `$HOME/.thd75-fw/keys.txt`.
Digits, `*`, `#` and Esc stay fixed. The table shows the defaults.

| Keyboard or mouse | Action |
| --- | --- |
| M | Menu |
| Arrows and Enter | Navigate, open an available editor, confirm a field or enter a frequency from Home |
| Esc | Back out of a menu or cancel an edit |
| 0–9, * and # | Number pad and secondary functions as marked on the panel |
| X, A, D, N | Front-panel F, A/B, Mode, Monitor |
| Page Up / Page Down, scroll wheel or Dial + / Dial - | Turn the encoder |
| Shift-click | Hold a front-panel switch for 120 guest ticks |
| Hold and release | Send a measured hold of 0.3 to 5 seconds |
| Right-click a key | Choose a second switch to press simultaneously |
| Space | Advance 120 guest ticks without pressing a switch |
| F or R at Home | Toggle FM Radio Mode or remount the virtual SD card |
| F5 | Cold restart with committed settings and card contents |
| F6 at Home | Hold and release the simulated power key, save tuning and restart |
| F7 | Pause or resume automatic ticks |

### Scan for a simulated signal

1. Start a fresh **Temporary** radio with the default startup input. At Home on band A, press **F7** to pause automatic ticks.
2. Open **Tools → Signals**. Leave **144.075** MHz and level **128** in
   place. Click **Set signal**, **Start scan**, then **Done**.
3. Press **Space** once. The guest advances 120 ticks. Reopen **Tools**.
   Band A should show **144.075000 MHz**, **Level 128** and **Squelch OPEN**.
4. Under **Execution**, choose **Save snapshot**. Under **Signals**, click
   **Clear all**. Squelch closes. Click **Done** and press **F7** to resume.
   Give the firmware a few seconds to resume scanning.
5. Open **Tools → Execution → Rewind**. Check **Signals** to see the
   carrier and open squelch again. **Stop scan** stops the active band.

Each signal matches an exact frequency. Levels 1–255 are synthetic,
without a conversion to dBm. **Use frequency** copies a receiver's
current tuning. You can add multiple signals and scan both bands.
Automatic ticks pause while Tools is open. Signal changes run the guest
briefly so it can sample the new inputs. Signals survive an in-session
restart and disappear when you close the session.

The firmware handles scan direction, pauses and resumption. Menu 130
selects Time, Carrier or Seek. Try Shift-clicking **1 VFO** or **2 MR**
to start a scan from the keypad. Memory scan needs at least two eligible
channels. The [priority example](scenarios/priority.txt) programs Pri and
enables menu 134. Watch the live receiver frequencies during a priority
check. They can change before the LCD updates.

### Manage channels and scans

Open **Tools → Memories → Read channels** at unlocked Home with both
scans stopped and either DSP firmware or DSP reply enabled. The list reads programmed memories 000–999
from the guest. Search by name, number, MHz, group (e.g. `G02`) or `Skip`.

- Enter MHz in whole kHz, for example `145.500`, and choose **Tune VFO**.
  Check the frequency the firmware actually selected. Set the destination
  channel and choose **Store current**. Replacing or clearing a channel
  requires confirmation in the desktop app. CLI stores overwrite directly.
- Select a row to recall it, change the name or group, or choose **Lock out**
  to skip the channel during scanning. Manual recall still works. If the
  band cannot recall a channel, try the other band with **A/B**. Names
  accept up to 16 ASCII characters from the firmware keypad.
- In **Program scan**, tune and store a lower and upper limit such as
  144.050 MHz in L0 and 144.125 MHz in U0. Tune inside the range and choose
  **Start VFO scan**. V1.03 selects a matching pair, or scans the band
  outside all programmed ranges. Pair numbers run from 0 to 49.
- For a group scan, store two eligible channels in the same group, set
  slot 0 to that group under **Group links**, recall a channel and choose
  **Start group scan**. Both slots and groups run from 0 to 29. In tests
  the guest selected ordinary memory scan with no links or with a single
  link in slot 29. **Signals** shows the actual mode and lets you change
  direction or stop the active band.

### Try scheduled signals and peripherals

The [Lab guide](LAB.md) walks through matching and mismatched tones,
GPS routes and simulated APRS reception. For the decoded report examples,
choose **DSP reply** in Setup. For a quick test, tap **F → 5**
on the virtual keypad at Home, then open **Tools → Lab → Receive position**.
Close Tools to see the firmware's station popup. Tap **5** twice to open
the Station List. **More reports** adds moving stations, objects, weather,
telemetry, messages, acknowledgments and [D-STAR DIRECT](LAB.md#receive-a-d-star-call).
The ARM receives decoded reports. The guest handles filters, history
and display. The CLI can also [monitor a local recording](DSP.md#monitor-a-recording)
and export the audio that passes the modeled receiver gates.

**Tools → Lab** supports scheduled carriers in either receive mode. On a fresh radio, queue a signal
on A with a 20-tick delay and press **Advance** for 30 ticks. The guest
should now report level 128 on meter A. Queue another event at level 0
to remove the carrier. Equal delays can change both bands together.
A later event for the same frequency and deadline replaces the earlier
one. **Cancel pending** leaves active carriers alone. A restart clears
the queue. **Rewind** restores it along with the guest clock.

**Send fix** supplies a synthetic stationary GPS position through UART1.
Enter signed millionths of a degree, positive for north and east.
**Lose fix** sends a loss of position. The readout shows the firmware's
result, rounded through its degrees and minutes representation. No
location service or connected receiver is used.

**Set VBAT** supplies an uncalibrated 0–255 sample. Try 120 on a fresh
radio before enabling signals, then open menu 922. The guest filters
later changes. A raw value of 170 can trigger a charge warning.
The DSP row shows the ARM's requested tone mode and code.
From Home, try pressing **8 TONE** twice on a fresh radio. The
[DSP guide](DSP.md) shows how to model CTCSS and DCS from synthetic
waveforms or the first second of a local mono PCM16 WAV. It also
covers raw power inputs and setting the simulated clock.

### Run several receivers

Use `--receivers` for two to eight temporary radios on the same firmware
build. Each has its own startup input, settings, virtual SD, execution
snapshot, receiver state and clock. The [first example](scenarios/receivers.txt)
tunes two guests to different frequencies, checks the signal levels,
delivers the same APRS report and opens the list on just one radio.
The [second](scenarios/dstar-receivers.txt) delivers a shared DIRECT call.
Both scripts include modeled reports and require `--reply`.

```sh
emu=./target/release/thd75-emu-cli
"$emu" "$THD75_SECTIONS" --reply --receivers scenarios/receivers.txt
"$emu" "$THD75_SECTIONS" --reply --receivers scenarios/dstar-receivers.txt
```

Declare each guest with `receiver NAME INPUT` before any actions. Use a
unique name of 1–24 ASCII letters, digits or hyphens and a startup GPIO
input from 0 to 15. Use `Ridge> tap:f`
for one guest or `*> wait:30` for every guest. Actions run in file order.
A broadcast station delay is relative to each guest's current timer.
A shared digital report first checks every selected receiver for readiness.
An execution error stops the script and can leave an earlier radio ahead.
The output gives the source line, receiver name, LCD digest and operating
state. Add `--clock` for advancing calendar time. The radios share scripted
inputs only. None transmits to the others.

### Find and edit settings

Use **Tools → Menus** to search the firmware's English titles by number,
category, group or name. From unlocked Home with scans stopped, choose
a visible result. The radio navigates to the item and waits for your
next key. A visible item can still have prerequisites. For example, 102
requires single-band B operation and 134 requires a stored Pri channel.

In a checklist such as **181 LED Control**, use **Enter** to toggle a
row, **A/B** to save the list and **Esc** to discard the changes. This
also applies to 406, 509, 551, 631, 911 and 960. In Group Name (201)
and the equalizer menus (912 and 913), confirm the individual field,
then use **Left** to leave the list. **Esc** sends Mode to cancel the
date and time editor (950).

For the power-on message, press **M → 9 → 0 → 3** and open **Tools**.
Replace the text and choose **Apply draft**. The emulator uses the guest
keypad to enter up to 16 characters. Check the LCD, then press **Enter**
to save or **Esc** to discard the draft. The CLI equivalent is
`select:903 enter "text:Local 1" save menu`. The same workflow covers
[13 text editors](PANEL.md#text-editors) with different lengths and
keypad alphabets. For Group Name (201) and User Phrases (560), select a
list entry first.

Menu 100 takes two confirmations for the low and high limits. In a text
editor such as 903, use the keypad or dial to select characters, the arrows
to move and A/B to clear a character. **Esc** sends the virtual side-key
input to close the editor and returns to the menu number. Unsaved tuning,
scheduled signals and execution snapshots survive cancellation.

### Keep a virtual radio

**Named radio** stores each radio under `$HOME/.thd75-fw/<name>`.
Select **Open saved radio** to reopen one. **Profile folder** lets you
choose your own directory. The CLI and GUI can open the same directory
at different times. For example, to open the radio named `demo`, run

```sh
profile="$HOME/.thd75-fw/demo"
./target/release/thd75-emu-gui "$THD75_SECTIONS" --profile "$profile"
```

Both frontends save committed settings and SD contents together after
successful actions. A new session starts at Home. A stored memory survives
a restart. To keep the current VFO frequencies, active band and memory
selection, choose **Power cycle** at Home before closing a saved radio.
Closing the window or pressing **F5** skips the shutdown write. An
unfinished edit and live CPU state are lost. Temporary storage disappears
when you close or replace that radio.

**Setup** pauses the current session. **Resume current radio** returns
without applying edits. **Start radio** closes the current session before
opening the next one. Profiles and exports can include callsigns, channel
names and screenshots. Keep them private.

To keep an experiment, choose **Tools → Profiles**, enter a new name and
choose **Save a copy**. This works for temporary and saved radios. The
copy includes committed settings, channels and the entire virtual SD card.
Use **Power cycle** first if you want to include the current tuning.
The original radio stays open. Reopen the copy from **Setup → Named radio**
using the same firmware and startup input.

The [profile store](thd75-emu/src/profile.rs) locks `radio.lock` while in
use and replaces `radio.profile` atomically. It checks the file length,
checksum and firmware fingerprint. Use a separate directory for each
modified build and startup input. You can change the DSP mode or boot
path. If an error stops the guest, **Retry** reopens the saved profile
or starts a fresh temporary session.

### Back up or restore settings

1. Choose an existing folder under **Save files to**. On a running radio
   use **Setup → Apply folder and resume** after changing the folder.
   This applies only the output location and keeps live tuning.
2. At Home, choose **Back up**. The firmware commits tuning, runs menu
   800 and leaves a copy on the virtual SD card. The desktop writes
   `thd75-0001.d75` in the output folder, skipping existing names.
3. To restore into a fresh radio, open **Setup** and choose **Temporary**
   or a new radio name. Choose **Restore .D75** or drop a trusted backup
   onto Setup. Confirm replacement and choose **Start radio**.

Restore replaces the destination settings and memory channels. The
emulator runs menu 810 on a temporary card and checks that the restored
settings boot with the destination's original virtual card before saving.
If the restore fails, **Retry** opens the destination without importing.
Select the file again in Setup to retry the restore.

Use DSP firmware or DSP reply and an unlocked keypad. **Shift+X** toggles the lock.
The [V1.03 Config Data format](../docs/FORMAT.md#config-data-backups)
has been tested between virtual radios. Interoperability with files
from a physical TH-D75 remains unverified.

To check a trusted virtual backup without replacing any saved radio, run

```sh
./target/release/thd75-emu-cli "$THD75_SECTIONS" --check-config /path/to/demo.d75
```

The CLI runs a restore, restart and fresh export on a disposable guest.
It prints the occupied memory count and the number of changed bytes in
the header and settings. It leaves the source file alone. Exit status 0
means the guest completed the round trip. Check **Re-export identical**
separately. A changed header can still pass the restore.

### Find a compatible virtual startup input

**Restore .D75** shows a hint when the backup header matches other
startup inputs but excludes the selected one. Expand **Preview and
combine backups** to see matching inputs, saved A/B tuning, Pri and
readable DR selections. The hint leaves your selection unchanged. For a quick check,
choose a suggested input on a **Temporary** radio or run the first two
commands below.

```sh
emu=./target/release/thd75-emu-cli
sections="$THD75_SECTIONS"
"$emu" "$sections" --inspect-config demo.d75
"$emu" "$sections" --boot-input 0 --check-config demo.d75
"$emu" "$sections" --check-config-all demo.d75
"$emu" "$sections" --check-config-all demo.d75 --boot /path/to/boot-program.bin
```

Replace `0` with an input listed by the inspector. To test every input
from 0 through 15, choose one of the last two commands. The first sweep
starts the application directly. Adding `--boot` runs both startup paths
and compares the results, including every byte of successful re-exports.
Allow several minutes. Each trial runs on a fresh disposable virtual radio.

The report groups inputs by **identical**, **changed**, **invalid**
(guest dialog 19) and **MCP-D75** (dialog 21). Changed means the restore
worked and the next menu 800 export differed. The first changed byte
uses the file offsets in the [format notes](../docs/FORMAT.md#config-data-backups).
For example, an input-0 backup with channel 012, Pri and a power-on
message reproduced exactly on inputs 0, 3, 4 and 6. Input 2 changed one
header byte. Input 14 requested MCP-D75. The remaining inputs reported
an invalid file.
Both startup paths agreed. The check does not launch MCP-D75.

For `--check-config-all`, exit status 0 requires at least one identical
export, no changed exports and agreement between startup paths when
both ran. Status 2 flags a failed condition. Expected guest refusals
alone do not fail a sweep with an exact match. Status 1 indicates an
error such as an unreadable file or unexpected guest response.

### Compare and combine virtual backups

Select a base file under **Restore .D75**. Expand **Preview and combine
backups** to search its programmed channels, then choose **Compare another
backup…**. Select channels from the second file, plus its power-on message
or group links if desired. Occupied slots need a separate replacement
confirmation. **Use base alone** clears the selection.

Choose **Temporary** when experimenting. Starting a saved radio with
restore confirmed replaces its full configuration with the base plus your
selected changes. To preserve a saved radio's other settings, first export
it and use that export as the base. The original files stay unchanged.
A merged restore must pass a disposable guest restore and byte-identical
re-export. Use **Back up** to keep the result as a new file.

The CLI can create the same merge without opening a profile. Run from
`emulator/` with two trusted V1.03 virtual backups. The first two commands
read the files without booting. The third starts a temporary guest to
verify the result before creating the output file.

```sh
emu=./target/release/thd75-emu-cli
sections="$THD75_SECTIONS"
"$emu" "$sections" --inspect-config other.d75
"$emu" "$sections" --diff-config base.d75 other.d75
"$emu" "$sections" --merge-config base.d75 other.d75 \
  --take 012,020-025,message,links --export-config combined.d75
```

Each selected channel must be occupied in the second file. The merge
copies the full channel record, flags and name into the same numbered
slot. Add `--replace-channels` to overwrite occupied slots in the new copy.
`message` selects menu 903. `links` replaces all 30 menu 203 links.
Inspection and comparison also report saved A/B tuning, Pri, DR selections
and PF codes for menus 940–944. DR slots 1 and 2 follow file order.
Each shows the callsign, frequency and offset when those fields can be
read. These settings stay with the base during a merge.
Inspection supports printable ASCII labels. On inputs 9, 11, 13 and 15,
scripted channel names and power-on messages now select the guest's
ASCII keypad mode. Pri storage also traverses the extra 30 rows on these
inputs. The [layout notes](../docs/FORMAT.md#config-data-backups)
explain which fields are known. An offline round trip only tests the
emulator's V1.03 configuration.

### Browse and transfer virtual SD files

Under **Tools → SD card**, select a directory to open it or a file to
export it to a new host path. To import, return to unlocked Home with
scans stopped. Navigate to an existing card directory, drop a trusted
file into the dialog or enter its local path, check the proposed name
and choose **Import and remount**. Use a printable ASCII FAT name up to
255 characters without a leading dot or space. Existing files and short
aliases are protected.

The emulator validates the virtual FAT16 volume, ejects the card through
menu 820 and mounts the edited copy. It restores the previous guest state
if remount fails. Copying a `.D75` file onto the card leaves settings
unchanged. Use the restore procedure above to apply a backup.

For a CLI round trip, use an existing folder on the host and a fresh name
on the card. These commands run from `emulator/`.

```sh
emu=./target/release/thd75-emu-cli
sections="$THD75_SECTIONS"
out=$(mktemp -d)
printf 'test file\n' > "$out/example.txt"
"$emu" "$sections" --profile "$out/demo" --sd-put "$out/example.txt" "/Example File.txt"
"$emu" "$sections" --profile "$out/demo" --sd-list /
"$emu" "$sections" --profile "$out/demo" --sd-get "/Example File.txt" "$out/copy.txt"
cmp "$out/example.txt" "$out/copy.txt"
```

Choose one transfer per run. It happens after scripted actions. Guest
paths start with `/`. Only `--sd-put` requires a saved profile. Exports
use a new path and never overwrite a host file.

### Import a repeater list

Menu 812 reads a TH-D75 repeater list from the virtual SD card. Use a
fresh profile with just one list, since the example accepts the first
file and replaces the guest's repeater data. Run from `emulator/` with a
local tab-separated file in the Kenwood format. The tested files used
UTF-16LE, a byte order mark, a header and CRLF line endings.

```sh
emu=./target/release/thd75-emu-cli
sections="$THD75_SECTIONS"
profile=$(mktemp -d) || exit 1
"$emu" "$sections" --boot-input 8 --profile "$profile" \
  --sd-put /path/to/list.tsv /KENWOOD/TH-D75/SETTINGS/RPT_LIST/TEST.tsv
"$emu" "$sections" --boot-input 8 --profile "$profile" \
  select:812 tap:enter tap:enter tap:enter tap:ab expect:view:Home
"$emu" "$sections" --boot-input 8 --profile "$profile" select:210 tap:enter
```

The three presses open the file list, select the file and confirm the
import. A large list can take a minute or more. **A/B** at the restart
prompt boots from the guest's committed settings. The final command
opens the region picker on a new launch. You can also use **Tools → SD
card** and the on-screen keys.

If an entry is missing, check its three list flags. On both startup
paths, menu 812 retained the rows with **On** in the column below. The
names come from the 31-column TH-D75 TSV header. The
[startup inputs](SURVEY.md#startup-inputs) are emulator settings. Their
physical model equivalents remain unverified.

| Virtual startup input | TSV column |
| --- | --- |
| 0–7, 14 | `TH-D74E` |
| 8, 10, 12 | `TH-D74A` |
| 9, 11, 13, 15 | `TH-D74` |

The [synthetic tests](thd75-emu/src/card/files/tests.rs) demonstrate
the flags and verify [backup and restore](../docs/FORMAT.md#config-data-backups)
with a fictional repeater. Inspect the saved DR selections with
`--inspect-config` after exporting a backup.

### Test a patch

**Setup → Customize** lets you combine the display and PF capture previews,
choose colors, edit English titles, draw ASCII glyphs, replace icons and
set virtual PF key assignments. Add a startup background and logo,
then choose **Artwork → Startup → Run startup** to see the firmware
greeting. Save a portable TOML project or export a private patch manifest. Try the [Ocean project](projects/ocean.toml)
with the [display project guide](PROJECTS.md). Use `--project <file>` with
either frontend. For a comparison, add `--compare` in the GUI or use
`--compare-project <file>` in the CLI.

In **Setup → Build** choose **orange-on-black**. Check **Compare with
stock** and choose **Compare builds**. Both temporary radios start paused.
Open menu 906 with **M → 9 → 0 → 6**. Stock lists White and the changed
guest lists Orange. Choose **Down → Enter → M** to compare the two Home
screens. **Both**, **Stock**, **Edited** and **Changes** switch views.
The last view highlights changed pixels. Hover over the result below the
LCDs for other differences. **Tools → Execution** can save and rewind
both radios together. The first change indicator retains the first step
that differed during the session, including after a rewind.

```sh
./target/release/thd75-emu-gui "$THD75_SECTIONS" --catalog orange-on-black --compare
```

For a single radio, pass `--catalog orange-on-black` or
`--catalog pf-screen-capture` to either frontend. The [preview loader](thd75-emu/src/images/catalog.rs)
applies the selected repository manifest to a verified stock
base, checks expected bytes and full section hashes, and keeps the
result in memory. The PF decoder patch leaves factory assignments and
the choices in menus 940 and 941 unchanged.

To exercise the PF decoder, select **pf-screen-capture**, compare with
stock and open **Tools → Execution → Prepare PF1 and restart**. This uses
menus 800 and 810 to simulate the same external assignment on both guests.
It needs unlocked Home, factory PF1 and DSP service. It restarts both
radios from committed settings, losing unsaved tuning and snapshots.
Close Tools and press **9 PF1** at Home. Expect **SD changed**. The
patched guest wrote a BMP to its virtual card and stock did not.

To test your own edits, use **Build → Edited sections**. Desktop
`--compare` works with `--patched` too. Linked sessions disable profiles,
imports, file exports and live edit reload. Both guests receive the same
request. A difference in their responses, such as a declined memory
recall, appears in the comparison. A guest execution error stops the pair.

#### Load a local directory

Supply a stock updater or extraction first. Put trusted replacement sections
in a second directory using the exact extracted filenames. For example,
supply just the edited `FIRMWARE_0x00200000.bin`, or use a full extraction
of an edited updater. Both frontends accept the same option.

```sh
./target/release/thd75-emu-gui "$THD75_SECTIONS" --patched /path/to/edited
```

In Setup, expand **Edited firmware, boot and timing** and select
**Edited sections**. Use a separate profile for each edited build.

The [overlay loader](thd75-emu/src/images/overlay.rs) checks the stock
hashes before applying replacements in memory. At least one modeled
section must differ. Sections must keep their lengths and the application
must retain its first 512 bytes except for the version field at offsets
`0xA0..0xC0`. Unknown `.bin` files and changes to FINAL_ZZZ or CHECKBYTES
are rejected. The optional Boot Program uses the same edited application.
Edits that change the expected memory layout, startup behavior or guest
interfaces may fail. Only load code you trust. A successful test cannot
qualify a hardware installation.

For repeated experiments use **Temporary** and start with an edited
section. Change a file in that same folder, then choose **Tools →
Execution → Reload edits**. Changes confined to printable English menu
titles with the original V1.03 descriptors load in place. Reopen the menu
to see the new title. Other accepted changes restart at Home with the
committed settings and SD contents. An incomplete file or failed startup
leaves the running radio available.

**Execution** shows the ARM registers, current task, panel event and
settings activity. **Save snapshot** keeps one execution point in memory
(about 100 MiB), including unsaved edits, signals, clock, settings and
card. **Rewind** can return to that point repeatedly. A restart or
successful firmware change discards it. Files already exported to the
host stay on disk. Saved profiles disable rewind and edit reload.

### Export a screenshot

Choose **Save files to** or add `--capture-dir <existing-directory>`
at launch. Choose **Assign Mic PF1**
at Home, navigate to a supported screen and choose **Save BMP**. This changes
the microphone assignment through menu 942. Home indicators can update
as the firmware processes the simulated microphone press. The emulator
verifies every pixel against the LCD when the firmware writes the BMP.
The virtual card keeps the guest's file, and the host gets a copy named
`thd75-0001.bmp` through
`thd75-9999.bmp`, skipping existing files. A host write failure leaves the
guest running. Host exports remain after closing the app.

## Record and verify a session

1. In Setup, choose a fresh **Temporary** radio with no restore or paired
   comparison. Choose an existing **Save files to** directory and enable
   **Record a replay** before starting the radio. The command-line
   equivalent is `--record --capture-dir <directory>`.
2. Use the controls. Keys, dial steps and automatic ticks are recorded.
   Under **Tools → Execution**, choose **Add replay checks** at any point
   that should be reproducible. Use **Save replay** to write a new file
   such as `thd75-0001.txt` with a final checkpoint. Saving again creates
   another file with the entire session so far.
3. From `emulator/`, replay on the same build, DSP mode, boot path and
   startup input. Include `--clock` even if the GUI started paused. The
   recorded waits supply idle time. Use the same project for edited builds.

```sh
./target/release/thd75-emu-gui "$THD75_SECTIONS" --replay /path/to/thd75-0001.txt
./target/release/thd75-emu-cli "$THD75_SECTIONS" --clock --replay /path/to/thd75-0001.txt
```

Recordings can contain typed text, channel names and coordinates. They
stay in memory until you save. Loading external SD contents or refreshing
firmware during recording prevents export because a replay cannot
reconstruct those inputs. Save before either operation. Opening a new
session or closing the app discards the in-memory recording. Guest BMP
and backup actions in a script affect only its virtual card.

Checks are read-only. The first mismatch stops execution with status 1
and reports the step, expected value and observation. A comparison checks
both guests and names the one that failed. Earlier saved profile writes
stay committed. Use a temporary radio for tests. The [channel example](scenarios/checks.txt)
checks cancel, storage and rewind. The [route example](scenarios/route.txt)
checks GPS, carrier strength and tone behavior.

| Example | What must match |
| --- | --- |
| `expect:view:Editor`, `expect:menu:903`, `expect:draft:Local` | Current screen, menu code or text |
| `expect:hz:145500000`, `expect:band:A`, `expect:memory:012` | Active frequency in Hz, receiver or recalled channel. Use `vfo` for no memory |
| `expect:count:1`, `expect:channel:012:145500000`, `expect:name:012:Ridge` | Memory count, stored Hz or label. Use `empty` in place of Hz for a free slot |
| `expect:fm:off`, `expect:locked:off`, `expect:gps:on` | FM Radio Mode, key lock or valid GPS position |
| `expect:scan:A:1`, `expect:level:A:128`, `expect:squelch:A:on`, `expect:tone:A:off` | Firmware scan byte, meter, squelch or tone result. Use `none` for an inactive tone check |
| `expect:lcd:HASH`, `expect:settings:HASH`, `expect:sd:HASH` | SHA-256 in 64 hex digits for raw RGB565LE, settings NOR or full card, including filesystem metadata |

## Run a script

All examples below start in `emulator/`. For headless use, building just
`cargo build --locked --release -p thd75-emu-cli` is sufficient.
The emulator itself has no Python runtime dependency.

```sh
emu=./target/release/thd75-emu-cli
sections="$THD75_SECTIONS"  # Or use the path to TH-D75_V103_e.exe.
out=$(mktemp -d)

# Browse to 101 and export a host-rendered RGB image.
"$emu" "$sections" --png "$out/101.png" menu enter enter down

# Have the firmware save the SD Card menu as a BMP.
"$emu" "$sections" --bmp "$out/sd-card.bmp" menu up up up enter

# Save FM Radio Mode, restart and open the conditional FM Radio List.
"$emu" "$sections" fm-on reload menu left left left enter down enter

# List hidden and visible titles and their category and group.
"$emu" "$sections" --menus
"$emu" "$sections" --boot-input 12 --menus

# Run each experiment on a fresh temporary radio.
"$emu" "$sections" --clock --replay scenarios/band-scan.txt
"$emu" "$sections" --clock --replay scenarios/priority.txt
"$emu" "$sections" --replay scenarios/program-scan.txt
"$emu" "$sections" --replay scenarios/group-scan.txt
"$emu" "$sections" --replay scenarios/stations.txt
"$emu" "$sections" --replay scenarios/peripherals.txt
"$emu" "$sections" --clock --replay scenarios/checks.txt
"$emu" "$sections" --reply --clock --replay scenarios/route.txt
"$emu" "$sections" --reply --clock --replay scenarios/aprs.txt
```

Use [band-scan.txt](scenarios/band-scan.txt) as a starting point.
`--replay` inserts the file's actions at that position in the command.
Use one action per line, up to 1 MiB per file. Blank lines and lines
starting with `//` are ignored. A single `#` presses PF2. Options such
as profile paths and output files belong on the command line. Inspect
scripts before running them on a saved profile. The firmware can change
memories and settings through key presses.

The CLI reports the current view, menu code and SHA-256 of the raw RGB565LE
display. `--png` expands each color channel to the full 8-bit range.
`--bmp` assigns Mic PF1 **before** the first action. On a fresh profile
this initially selects Configuration. The emulator reads the BMP from
the guest FAT16 card and checks every pixel against the LCD. Both options
refuse to overwrite files. When both are requested, the BMP is written
first and remains if the PNG fails. The firmware uses left shifts for
its BMP color channels, so PNG and BMP channel values can differ slightly.

The following commands save channel 012, export a backup and restore it
into a second radio. Use a fresh `out` directory for each run.

```sh
"$emu" "$sections" select:101 enter turn:1 cancel enter down save menu reload
"$emu" "$sections" --profile "$out/radio" tune:145500 store:012 rename:012:Local \
  ab tune:433500 power-cycle --export-config "$out/demo.d75"
"$emu" "$sections" --profile "$out/second" --import-config "$out/demo.d75" \
  ab recall:012 --stats

# Copy the entire saved radio, including SD files, then edit the copy.
"$emu" "$sections" --profile "$out/radio" --copy-profile "$out/trial"
"$emu" "$sections" --profile "$out/trial" clear:012
```

`--copy-profile` creates a new directory after all actions and exports
finish. It refuses existing paths. The source can also be a temporary
radio. Signals, pending edits and execution snapshots stay in memory.

`--import-config` replaces settings before the first action. Finish at
Home for `--export-config`, which runs after the last action and requires a
new output path. Both require a single scripted guest with DSP service.
For screenshots alongside a backup use `--png` to leave Mic PF1 unchanged.
`--bmp` assigns Mic PF1 after any restore and before any export.

| Action | Behavior |
| --- | --- |
| `select:101`, `select:91A` | From Home, select the item without activating it |
| `menu`, `up`, `down`, `left`, `right`, `enter` | Checked menu navigation. Enter opens available settings and confirms a field |
| `save`, `cancel`, `back` | Confirm an editor field, discard an edit, or go back. Back cancels in an editor |
| `tap:enter`, `tap:up`, `0`…`9`, `star`, `hash`, `ab`, `mode`, `f`, `moni` | Send a physical switch directly. Raw inputs can invoke operations outside the menu browser |
| `vfo`, `mr`, `call`, `pf1`, `pf2` | Key aliases for 1, 2, 3, 9 and # |
| `hold:f`, `hold:up:140`, `turn:-2`, `wait:120` | Hold for a tick count (default 120), turn by signed detents, or run idle ticks |
| `chord:f:up:5` | Press two switches together for five ticks. For an ordinary F shortcut, send separate taps |
| `tune:145500`, `ab` | From Home, select a VFO frequency in kHz or switch bands |
| `store:012`, `recall:012` | Save or recall a memory from 000 to 999. Store overwrites an occupied slot |
| `prepare-pf1` | Simulate a front PF1 capture assignment and restart both radios. Requires `--compare-catalog pf-screen-capture` or a `--compare-project` recipe with capture enabled |
| `text:Hello`, `expect:draft:Hello` | Replace or check a supported text draft. Use `save` or `cancel` separately. `message:Hello` remains specific to menu 903 |
| `memories` | List programmed channels, group links and program limits on stderr |
| `group:012:2`, `lockout:012:on` | Change the group or scan lockout (`on` or `off`) of a programmed channel |
| `link:0:2`, `link:0:off`, `group-scan` | Set or clear a link in menu 203, or request a group scan from MR |
| `store:l0`, `store:u0`, `scan-up`, `scan-down` | Store a program endpoint or change the direction of an active scan |
| `store:pri` | Replace the priority channel with the current frequency |
| `signal:144075:128`, `signal-hz:144012500:128` | Set a carrier by kHz or exact Hz with level 1–255. Level 0 removes it |
| `clear-signals`, `scan`, `stop-scan` | Remove all carriers, start VFO or memory scan, or stop the active band's scan |
| `after:20:144000000:128`, `cancel-schedule` | Queue a carrier by delay in ticks, exact Hz and level, or cancel future changes |
| `station:20:144000000:128:c8:Ridge` | Schedule a carrier with a name and tone index in `--reply` mode. Use `off`, `c8` for CTCSS index 8 or `d0` for DCS index 0 |
| `waypoint:50:40101000:-76200000`, `waypoint:85:lost`, `cancel-route` | Schedule a fix, loss of fix or clear pending waypoints |
| `aprs:N0CALL:40100000:-76200000` | Use `--reply` to receive a virtual fixed position after `tap:f tap:5` on a fresh guest |
| `gps:40101222:-76222333`, `gps-lost` | Send a stationary fix or loss of fix to the guest |
| `battery:120`, `tone`, `lab` | Set a raw VBAT sample, tap key 8, or inspect peripherals and pending signal changes on stderr |
| `inspect` | Write CPU, receiver, squelch and scan state to stderr |
| `snapshot`, `rewind` | Save or restore a temporary radio's execution point |
| `refresh-edits` | Reread the `--patched` folder on a temporary radio, for example during a `--pipe` session |
| `rename:012:Local`, `rename:012:` | Set or remove a channel name. Use up to 16 keypad characters and quote arguments with spaces |
| `clear:012` | Delete the virtual channel, including confirmation |
| `fm-on`, `fm-off`, `remount` | From Home, change menu 700 or cycle the card via menu 820 |
| `frame`, `reload`, `power-cycle` | Read the display, cold restart or perform a saving shutdown and restart from Home |
| `--reply` | Enable simulated status, tone, APRS and D-STAR reports and recording monitors |
| `--timeout` | Let the startup timer expire for menu experiments without receiver service |
| `--firmware-dsp` | [Run the DSP with the ARM](DSP.md#run-the-dsp-in-a-radio-session) in the current session (default) |
| `--dsp-audio A input.wav heard.wav` | [Send mono 48 kHz PCM16](DSP.md#listen-to-a-receive-test) through running band A or B and save a normalized WAV |
| `--dsp-wav hit=1001 raw.wav`, `--dsp-wav-normalized hit=1001 heard.wav` | Save native or scaled serial audio from a temporary receiver |
| `dsp-info`, `dsp-handshake`, `dsp-stream`, `dsp-receive` | Inspect [DSP startup, mailbox traffic and audio processing](DSP.md) on a separate guest without advancing the running radio |
| `dsp-continuous`, `dsp-run:off=60,off-hit=30,on=58,hit=32` | [Step the same ARM and DSP](DSP.md#step-the-dsp-receiver) through carrier changes with audio in flight |
| `dsp-status`, `dsp-status:1` | Use `--reply` to send a simulated status byte (0–255, default 0) using the DSP's group 0 command `0x90` header |
| `samples:128:0` | Supply raw A/B noise inputs (0–255) with signals and scans off |
| `uart0:490d`, `uart1:ff` | Feed 1–256 bytes as pairs of hex digits to a guest receive ring |
| `ptt:down`, `ptt:up` | With `--firmware-dsp` at Home, press or release the simulated PTT key. The firmware sends its transmit configuration to the DSP. Advance ticks after press and release. Repeated transitions, other views or DSP modes and an unexpected latch fail. In Rust, `Radio::set_ptt` takes `PttState::Down` or `PttState::Up`. Microphone modulation remains unverified |

Actions run in order. The first rejected action ends the session. Earlier
profile writes remain. WAV exports create their new file before running
the guest and remove it if the export fails. Earlier exports remain if a
later action fails. A process kill can leave a partial file. Home lines
include the selected band, frequency in Hz and recalled memory when
applicable. CLI scripts have no idle thread. The calendar stays fixed
unless you supply `--clock`. For example, `--clock wait:200 --stats`
advances across a minute boundary. Statistics on stderr include the
calendar, ticks, DSP activity, raw samples and UART counts. Counters reset
on restart.

### Compare stock and edited firmware

Run the same actions on two independent temporary guests. Substitute the
directory of edited sections from [Test a patch](#test-a-patch).

```sh
"$emu" "$sections" --compare /path/to/edited --diff-dir "$out/frames" \
  select:101 menu --stats
"$emu" "$sections" --compare /path/to/edited --replay scenarios/band-scan.txt
# Expected exit status 2. Four of eight frames differ, then rewind restores Home.
"$emu" "$sections" --compare-catalog orange-on-black --replay scenarios/orange.txt
# Expected exit status 2. The two cards differ after PF1.
"$emu" "$sections" --compare-catalog pf-screen-capture --replay scenarios/front-capture.txt
```

Step `0000` is Home. Each subsequent step follows one accepted action.
The report compares LCD pixels, navigation, tuning at Home, clock,
receiver frequencies, signal levels, squelch, scan modes, GPS fix, ADC samples,
DSP tone requests and match results,
peripheral counts and inputs, UART output digests, settings NOR and SD
contents. For a changed LCD it reports a pixel count and inclusive bounds
from the top left. The optional `--diff-dir` must be a new directory.
Open `index.html` locally and select **Show differences only** to see
the changed steps. Each changed display produces a pair such as
`0001-stock.png` and `0001-patched.png` plus a highlighted pixel mask.

Use the [regression survey](SURVEY.md) to check the startup picture, all
221 menu titles, 16 startup inputs, saved settings, DSP and digital
reception against a saved baseline. Use `--reference-bmp` for a pixel
comparison with a local V1.03 screen capture. On an operating display,
[`--match-home`](SURVEY.md#match-home-conditions) tries clock, battery
and signal inputs and prints the actions that improved the match.

Exit status **0** means all observations matched, **2** means differences
were found and **1** means an error stopped the run. An identical display
can still have different storage or peripheral activity. The comparison
does not cover all CPU or RAM state. Omit `--profile`, `--patched`,
`--pipe`, configuration transfers and individual screenshot options.

### Local subprocess interface

Start one guest with `thd75-emu-cli <sections-dir> --pipe`. Read the first
frame before sending an action. Each response starts with one ASCII line
followed immediately by exactly 129,600 bytes of RGB8, top row first.

```text
LCD1 Group 10- 1 129600
```

The fields after `LCD1` are the view (`Home`, `Grid`, `Group`, `Item`,
`Editor` or `Panel`), menu code (`-` when absent), Enter availability
(`0` or `1`) and byte count.
The availability field applies to checked `enter`. At Home, use `tap:enter`
for direct frequency entry. `Panel` covers non-menu input such as frequency
entry and memory selection. Write one action per line, up to 64 bytes
including LF. Use a replay file for longer actions such as SHA-256
checks. Read the complete header and payload
before sending the next action. The command `quit` or EOF between commands
closes the session without another frame. An invalid command, including
`back` at Home, ends the session with a diagnostic on stderr and a nonzero
exit status. Discard any partial frame on an I/O error. Omit file export
options and positional actions in this mode.
See the [subprocess test](thd75-emu-cli/tests/pipe.rs) for a working client.

## What runs

- The [Rust library](thd75-emu/src/lib.rs) runs the application on Unicorn's
  ARM926 core. The default entry point is application reset. It uses the
  extracted FIRMWARE, IMAGE_DATA, FONT_DATA, DATA_00E0 and DATA_0160 sections.
  Run `cargo doc --locked -p thd75-emu --no-deps --open` for the Rust API
  and a screenshot example. Use `DspMode` for DSP behavior and `MicKey`
  for the three microphone keys.
- Both front ends accept `--boot <file>` to execute a separately supplied
  128 KiB V1.01.00 Boot Program. This also uses FINAL_ZZZ and CHECKBYTES
  from the extraction. Stage 0 copies 3 MiB. The last 512 KiB are modeled
  as erased flash. See [the image checks](thd75-emu/src/images.rs).
- The GUI, CLI and [`Radio::start`](thd75-emu/src/lib.rs) run the loaded
  DSP by default. Unsupported execution stops the session. Choose
  `--reply` for simulated DSP responses or `--timeout` to let the startup
  timer expire. Fixed surveys and batch backup tools use modeled replies.
  Both receive modes service ARM mailbox traffic, receiver inputs, UART receive
  interrupts and outbound UART DMA. For UART0 and UART1,
  `Radio::uart_output` retains the latest 4,096 bytes per port and
  `Radio::uart_digest` covers every transmitted byte since boot. UART2
  has a separate [virtual peer](PANEL.md#comparing-home-displays).
  A successful input means the driver consumed the bytes.
  Protocol handling depends on what the firmware expects on that port.
  In **Tools → Execution**, choose **DSP startup report** (`dsp-info`)
  to inspect task switches, table digests, startup audio processing
  and DMA buffer selection.
  Choose [**DSP handshake**](DSP.md#run-the-startup-handshake)
  (`dsp-handshake`) to follow three DSP messages and twelve ARM commands
  through Home with fresh, disposable settings. The report shows how the
  ARM handles an absent AMBE resource and how the DSP processes twelve
  tagged audio frames after Home.
  Choose [**DSP stream**](DSP.md#follow-the-next-twelve-frames)
  (`dsp-stream`) to compare the ARM's audio source with a separate DSP
  loopback test while the first packet waits for the ARM.
  Choose [**DSP receive**](DSP.md#trace-the-receive-channels)
  (`dsp-receive`) to compare both channels with and without Monitor,
  then check the DSP's serial audio output as a synthetic band A
  carrier appears, drops and returns.
  Choose [**Start DSP receiver**](DSP.md#step-the-dsp-receiver) to
  inject impulses and step by one or ten blocks. **DSP continuous**
  runs a fixed loss and recovery experiment for comparison.
  In reply mode, runtime messages use the loaded DSP's [header routines](DSP.md#runtime-message-headers)
  with simulated payloads and delivery. No live RF or serial port is connected.
- The [receiver model](thd75-emu/src/reception.rs) supplies ADC samples.
  The firmware decides whether to open squelch and how to scan. The
  [live receiver](DSP.md#listen-to-a-receive-test) processes local audio.
  In reply mode the [station model](LAB.md) supplies synthetic tone detections. The optional host detector accepts demodulated
  tone recordings. The CLI accepts [externally decoded voice](DSP.md#monitor-decoded-d-star-voice).
  The [`receive_calibration` example](CALIBRATION.md) compares simulated and
  reference RX WAVs offline using synthetic validation.
  RF propagation, the analog front end and native digital voice remain unverified.
- The [stock checks](thd75-emu/src/stock_tests.rs) cover 213 visible
  titles with factory input 0. Checked Enter is available on 194,
  including editors, lists and information screens. The remaining
  items include conditional settings and actions such as reset and
  format. Raw panel keys can still run those actions.
- The [catalog](thd75-emu/src/display/catalog.rs) contains 221 titles.
  FM Radio Mode adds 710. In Setup under **Edited firmware, boot and
  timing**, **Startup input** selects a modeled four-bit GPIO value
  (`--boot-input 0` through `15`). Inputs 8, 10 and 12 add 105, 136 and
  946. Inputs 9, 11, 13 and 15 add 596–599. These inputs can also change
  tuning defaults. Their correspondence to physical models is unverified.
  The [startup table](SURVEY.md#startup-inputs) lists the VFO defaults
  and rounding observed on each input.

## Verification

The ordinary tests use synthetic inputs and require no firmware. From
`emulator/`, run the same formatting, Clippy, test and rustdoc checks as CI.

```sh
make -C .. check-emulator
```

Use absolute paths for firmware tests because Cargo runs tests from each
crate's directory. Set `THD75_BOOT` to a local Boot Program path for the
stage-0 route. Set `THD75_REPLY=1` to run the menu walk with simulated
replies. Set `THD75_UPDATER` to the absolute path of the original updater
to compare its decoded sections with the directory in `THD75_SECTIONS`.
The reset-path check runs with a synthetic payload and, when set, the
donor. Set `THD75_AMBE_DONOR` to an exact 160 KiB user-supplied
experimental TH-D74 payload to add it to that check and run the separate
isolated probe that advances to MIN2. The physical resource is
unavailable. Neither check completes a full reset or decodes DV.
Unset each variable to return to its default. Several tests cover multiple
DSP modes in either configuration. The 213-title walk also runs separately
with the default firmware DSP.

```sh
export THD75_SECTIONS="${THD75_SECTIONS:?set THD75_SECTIONS}"
cargo test --offline --locked --release --workspace -- --ignored --test-threads=2
cargo run --offline --locked --release -p thd75-emu-gui -- "$THD75_SECTIONS" --check
```

The checks above leave the host speaker closed. To test the default
output device separately with 120 ms of digital silence, run the
following command. For audible tests see [Tools → Audio](DSP.md#listen-to-a-receive-test).

```sh
THD75_SPEAKER_TEST=1 cargo test --offline --locked --release -p thd75-emu-gui \
  default_device_drains_silence -- --ignored
```

To verify a recording end to end, add `--record` to the GUI check
with an empty temporary capture directory. This creates a BMP and
`thd75-0001.txt`. Run the CLI with the same firmware, `--clock` and
`--replay` pointing to that text file. The final LCD and both storage
hashes should match. Use the same boot option for both commands.

The GUI check exercises navigation, editing, LCD, restart, FM mode and
card remount without opening a window. With DSP service it also exercises
tuning and memory keys. Use a temporary session without `--profile`.
The `THD75_BOOT` and `THD75_REPLY` environment variables apply only to the
tests. To run the GUI check through the Boot Program, set `THD75_BOOT` to
its absolute path and pass it explicitly. This also tests clicks and
exports one BMP in a fresh temporary directory.

```sh
capture_dir="$(mktemp -d)"
cargo run --offline --locked --release -p thd75-emu-gui -- "$THD75_SECTIONS" \
  --boot "$THD75_BOOT" --check --capture-dir "$capture_dir"
```
