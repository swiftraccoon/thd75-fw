# Front panel and text entry

[Emulator guide](README.md) · [Firmware tests](thd75-emu/src/panel/tests.rs)

Start a temporary V1.03 radio with the default DSP firmware. Use the [desktop controls](README.md#try-the-controls) or run each command below from `emulator/` on a fresh guest.

## Gestures

- **Hold a key** with the mouse and release over the same switch. At 0.3 seconds or longer the app sends a timed press on release. The guest advances at 100 ticks per second of that press, capped at 500 ticks. Shift-click always sends 120 ticks. Drag away before releasing to abandon the press.
- **Press two keys together** by right-clicking the first key and choosing the second. The virtual keyboard reports both closures in one interrupt and releases them in reverse order in the next. The CLI can insert ticks between those interrupts.
- **Use an F shortcut** by tapping F, releasing it and tapping the next key. The firmware can ignore overlapping keys. For example, on a fresh guest F and Up held together for five ticks left the same display as F alone.
- **Turn the dial** by dragging up or right to increase, down or left to decrease. Faster drags send more detents. Hold Shift while dragging for fine adjustments. The app accelerates the pointer gesture. The guest still receives individual encoder edges and seven ticks per detent.

```sh
emu=./target/release/thd75-emu-cli
sections="$THD75_SECTIONS"
"$emu" "$sections" hold:up:125
"$emu" "$sections" chord:f:up:5
```

## Text editors

Open a supported editor, choose **Tools**, type a replacement and choose **Apply draft**. The virtual keypad enters the text. Inspect the LCD, then press **Enter** to confirm or **Esc** to discard. On menus 201 and 560, select a list entry before opening Tools. Confirming a field can take you back to its list.

| Menu | Maximum draft length | Keypad |
| --- | ---: | --- |
| 201 Group Name, 903 Power-on Message | 16 | Mixed case |
| 560 User Phrases | 32 | Mixed case |
| 564 Reply Message Text | 50 | Mixed case |
| 500 My Callsign, 572 Special Call | 9 | A–Z, digits, hyphen |
| 562 Reply To | 9 | A–Z, digits, hyphen, asterisk |
| 583 UIdigi Aliases | 39 | A–Z, digits, hyphen, comma |
| 585 UIflood Alias, 588 UItrace Alias | 5 | A–Z, digits |
| 594 Message Group Code | 59 | A–Z, digits, hyphen, comma, asterisk |
| 595 Bulletin Group Code | 35 | A–Z, digits, hyphen, comma |
| 598 NAVITRA Group Code | 3 | A–Z, digits |

The limits cover the whole draft, including separators. Confirmation can impose additional restrictions. The [keypad helper](thd75-emu/src/panel/memory/text.rs) reads the character cycles from the active firmware and rejects unsupported characters before pressing any keys. Mixed case fields accept ASCII letters, digits, spaces and a subset of punctuation. Menu 598 is conditional and was tested with startup input 9. Use **Tools → Memories** to rename a stored memory.

```sh
"$emu" "$sections" tune:145500 select:564 enter "text:Back in ten" \
    "expect:draft:Back in ten" cancel expect:menu:564 menu expect:hz:145500000
"$emu" "$sections" select:201 enter enter "text:Local" save left menu
```

**Esc** in a text editor sends the modeled side-key input, then returns to the same numbered menu. The selected row within a nested list can change. On V1.03 the falling edge on GP0[7] followed by the sampling interrupt dismissed the menu without a settings write. The rising edge rearmed the input. This preserved unsaved tuning, scheduled signals and the current execution snapshot in the tests. Physical switch wiring and boot-time levels remain unverified.

## Comparing Home displays

Match both VFOs, the tuning step, active band, mode, clock and indicators before comparing LCD images. On the default startup input a direct entry of 145.440 MHz rounds to a different frequency. On a fresh guest, tap **F → # → Up → Enter** to change the step and try again.

```sh
"$emu" "$sections" f hash tap:up tap:enter tune:145440 expect:hz:145440000 \
    menu up up up up menu expect:view:Home expect:hz:145440000
```

The [round-trip test](thd75-emu/src/panel/tests.rs) checks the SD Card menu and restoration of the guest's Home frame. Four [menu BMPs](thd75-emu/src/stock_tests.rs) match recorded hardware digests. In manual comparisons, four later V1.03 Home captures matched all 43,200 pixels across AM, LSB and DR. The DR check used a one-entry list [imported through menu 812](README.md#import-a-repeater-list) on a disposable virtual profile. The earlier Home digest remains unmatched. Only the digest and summary measurements survive for that screen.

For a connected status icon on a fresh guest, enable menu 930, let the controller start and request a virtual serial peer.

```sh
"$emu" "$sections" --boot-input 8 select:930 enter down save menu wait:400 serial-peer
```

The [UART2 fixture](thd75-emu/src/serial/controller.rs) answers the firmware's startup and serial negotiation messages in memory. The guest renders the indicator. This exercise uses no host Bluetooth adapter and supports neither pairing nor application traffic. A power cycle ends the connection. With menu 930 still enabled, append `power-cycle wait:400 serial-peer` to test a second connection.

Use the [startup table](SURVEY.md#startup-inputs) to choose the initial VFOs and tuning steps, then [compare a local V1.03 capture](SURVEY.md#match-home-conditions) to try different clock, battery and signal inputs.
