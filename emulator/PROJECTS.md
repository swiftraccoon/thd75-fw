# Display projects

Open **Setup → Customize** with a stock V1.03 updater or extracted
folder. Try a theme, draw a character, replace an icon or preview your
own startup picture. The emulator verifies the base, applies edits in
memory and never writes an updater or contacts a radio.

## Try the Ocean example

From the `emulator/` directory, use the [release build](README.md#start-the-desktop-app).

```sh
./target/release/thd75-emu-gui "$THD75_SECTIONS" --project projects/ocean.toml --compare
```

The two temporary radios start paused at Home. Press **M** to see
Ocean's sunset on the first grid tile. Press **1 → 0 → 1** and look for
**Beat Shift Test** with a small mark beside the B. Return Home with
**Esc → M**. Open **M → 9 → 0 → 6** and choose **Down → Enter → M** to
compare White against Custom. Choose **Changes** to highlight the pixels
that differ. Both radios discard their settings on exit.

To see the earlier startup frame, choose **Setup → Customize → Artwork →
Startup → Run startup**. The third image shows the first LCD frame from
a disposable V1.03 guest, including the factory greeting. This check
uses application reset, boot input zero and DSP replies. It reads no
profiles. The main emulator finishes startup before showing Home.

To compare from the command line, run the [Ocean recipe](projects/ocean.toml)
with the menu 906 replay.

```sh
./target/release/thd75-emu-cli "$THD75_SECTIONS" \
  --compare-project projects/ocean.toml --replay scenarios/orange.txt
```

Exit status 2 indicates observed differences. Replace `--compare-project`
with `--project` for a single edited radio.

## Make your own project

In Setup, choose a base and **Customize** beside **Build**. An active
catalog preview carries into the editor. Choose **Open project** or
drop a project TOML file on the editor to restore a previous draft.

### Display and titles

Enable **Theme on black** and choose a preset or click the swatch.
**Separate icon color** sets an independent accent on 127 indexed
graphics. **Preview icons** shows eight samples. Select the second
choice in menu 906 to see the theme in the guest.

Choose **Read titles** to search 221 English titles by code or name.
Each of the 207 rows is one text slot. Editing a shared row such as
800 / 810 changes both menus. Menu 410 also supplies the heading for
group 41-. Use **Reset** to undo a row. A title can contain 1–19
printable ASCII characters with at least one non-space character.
Long labels can clip on narrow screens.

### Artwork

Choose a slot to compare the original graphic with the edited preview.
Use **Ocean drawing** for a built-in test, or **Import PNG** to replace
the whole picture. You can also drop a PNG onto this tab.

| V1.03 index | Size | Use |
| --- | --- | --- |
| 592 | 240 × 180 | Startup picture. Use **Run startup** to check the greeting and the guest's RGB565 output |
| 593 | 240 × 180 | Satellite picture. Its activation in the guest remains unverified |
| 508–516 and 517–525 | 76 × 40 | Black menu grid, ordinary and selected |
| 526–534 and 535–543 | 76 × 40 | White or custom menu grid, ordinary and selected |
| 92 indexed slots among 598–818 | 24 × 24 | Small icons. Some states and schemes use different slots |

Grid tiles run left to right, top to bottom. Edit both states and give
the selected version a visible border. For example, the first Black
tile uses 508 and 517. V1.03 still owns all menu locations and actions.

Use **Startup → Add logo** for a PNG smaller than or equal to the
240 × 180 screen. The editor centers the logo on your custom background
and supplies Ocean if you have none. Position it with **X** and **Y**,
measured from the upper left. Keep the lower right clear for the
greeting. **Remove logo** keeps the background. **Reset slot** restores
the original graphic and removes any logo.

The editor decodes still PNGs of up to 2 MiB. It stores RGB8 pixels
without paths or PNG metadata. Alpha below 128 becomes transparent
magenta. The logo's transparent pixels reveal the background. Avoid
magenta for visible colors. Grid tiles use the nearest colors from
the current firmware palette. A full-screen picture or small icon
has its own palette of up to 256 colors, including any logo. An
explicit replacement takes precedence over automatic icon tinting.

The encoded PNG must fit its original slot. Simplify the picture or
reduce the color count if it overflows. The editor preserves all image
offsets and fills unused space after IEND with `FF`. The artwork preview
shows transparency on black. Check **Run startup** or the running
guest for the final display.

### Font

Choose **8 × 16** or **12 × 24** and a character. Click pixels in the
grid to toggle them, or choose **Reset glyph**. The edit applies wherever
V1.03 uses that character and size. The editor exposes 93 printable
ASCII characters per size. It leaves space and the shared zero glyph
alone. The large frequency numerals, Shift-JIS fonts, cell sizes and
text positions are unchanged.

### PF assignments

Choose a temporary radio with **DSP firmware** or **DSP reply**. Front PF1 and PF2 and
Mic PF1–PF3 can select Battery Level, Balance, LCD Brightness or Screen
Capture. The microphone keys also offer MENU, UP and DOWN. Enable
**PF screen capture** for capture on a front key. The patch extends
the front decoders. Menus 940 and 941 still stop at M.IN.

For a direct test, use [capture.toml](projects/capture.toml).

```sh
./target/release/thd75-emu-cli "$THD75_SECTIONS" \
  --project projects/capture.toml pf1 --sd-list /KENWOOD/TH-D75/CAPTURE
```

Look for a new BMP. The guest exports its factory settings with menu
800, restores the edited assignments with menu 810 and restarts. The
emulator verifies all five slots. A later backup import can replace
those settings. For the [paired decoder test](README.md#test-a-patch),
leave the assignments at Factory and use **Prepare PF1 and restart**
to stage the same choice on both radios.

## Save, run or export

- **Save as** validates the draft and writes a new portable project
  file. Choose a `.toml` filename and use **Folder…** to set its directory.
  Reopen it with the stock base. The project includes your own imported
  artwork, glyph edits and key choices. Review these before sharing.
- **Apply to setup** selects the build for this session without requiring
  a saved file. Use **Compare with stock → Compare builds** or start one
  radio. Give each different firmware build its own profile. Projects
  with key assignments require temporary radios.
- **Export patch** writes a separate, private [patch manifest](../docs/PATCH_FORMAT.md)
  to a new TOML filename. **Keep this file local.** It includes original
  firmware bytes for comparison, edited bytes, a change count and SHA-256
  pins. It cannot be reopened as a project. Clear virtual key assignments
  before exporting. No installation or hardware compatibility is implied.

## Recipe reference

| Field | Meaning |
| --- | --- |
| `format` | Required string `"thd75-v103-project-1"` |
| `theme` | Optional RRGGBB string without `#`. `"ff8c00"` selects catalog orange |
| `icons` | Optional independent accent. Defaults to the theme and requires `theme` |
| `capture` | Optional front PF decoder patch. Defaults to false |
| `[titles]` | Menu codes and replacement English titles |
| `[artwork]` | Decimal slot numbers and `"ocean"` or row-major RGB8 hex pixels |
| `[logo]` | One foreground layer on slot 592. Integer `width`, `height`, `x`, `y` and RGB8 hex `pixels` |
| `[glyphs]` | Width and decimal character code joined by an underscore, such as `12_66`. Values are hex XOR masks on stock cells, MSB first. Large rows include four zero padding bits |
| `[keys]` | Menu numbers 940–944 and exact choice labels. Omitted keys retain factory values |

Choose at least one edit. Projects are limited to 2 MiB. Black and
transparent magenta are reserved accents in RGB565. Unknown slots,
invalid coordinates and conflicting titles fail validation.

The [firmware tests](thd75-emu/src/images/project/tests.rs) check
the first rendered LCD, a menu tile, ASCII rendering, key assignments,
PNG imports and replay of all exported patch bytes. They also compare
the palette results with the independent [theme builder](../src/thd75_fw/theme/build.py).
