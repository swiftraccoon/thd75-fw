# TH-D75 firmware updater formats

Reference for the cipher algorithms, container layout, addresses, and section
structures implemented by `thd75-fw`. For commands, see [usage](USAGE.md);
for TOML manifests, see [patch format](PATCH_FORMAT.md); for hardware
procedures, see [flashing and recovery](FLASHING.md).

## Table of contents

1. [The two ciphers](#the-two-ciphers)
2. [File-storage cipher (firmware-resident)](#file-storage-cipher-firmware-resident)
3. [Serial transfer cipher (USB protocol)](#serial-transfer-cipher-usb-protocol)
4. [Resource extraction from the .NET updater](#resource-extraction-from-the-net-updater)
5. [Encrypted resource versus external KEX](#encrypted-resource-versus-external-kex)
6. [Block / section metadata format](#block--section-metadata-format)
7. [Intel HEX records (packed binary form)](#intel-hex-records-packed-binary-form)
8. [Section catalog](#section-catalog)
9. [OMAP-L138 memory map](#omap-l138-memory-map)
10. [Voice prompt database (DATA_0160)](#voice-prompt-database-data_0160)
11. [Image database (IMAGE_DATA)](#image-database-image_data)
12. [Display palettes and the colour scheme](#display-palettes-and-the-colour-scheme)
13. [Font data (FONT_DATA)](#font-data-font_data)
14. [Menu descriptors and PF button assignments](#menu-descriptors-and-pf-button-assignments)
15. [RTOS task descriptors and queues](#rtos-task-descriptors-and-queues)
16. [DSP firmware (DATA_00E0)](#dsp-firmware-data_00e0)
17. [References and prior work](#references-and-prior-work)

---

## The two ciphers

The Kenwood TH-D75 firmware updater (a Windows .NET 4.8 executable)
uses **two independent ciphers**, never compose:

| Cipher | Where used | Algorithm summary |
|--------|------------|-------------------|
| File-storage | The firmware embedded inside the updater `.exe` (a managed string resource) | Rolling-key XOR + alternating byte inversion. Output is text: hex pairs prefixed with `$` (metadata) or other char (data). |
| Serial transfer | USB packets sent during firmware update | 256-byte substitution table + XOR + 3-bit left rotation. Operates on raw bytes. |

The two ciphers share no key material, no state, and no algorithmic
primitive beyond "XOR with a key." Treat them as completely separate.

---

## File-storage cipher (firmware-resident)

Reverse-engineered from class `j` in `THD75_Updater_E v1.03.000`,
decompiled with [ILSpy](https://github.com/icsharpcode/ILSpy).

### Algorithm

For each hex character pair at 1-based index `i` within a line:

```
raw_byte     = int(hex_pair, 16)
xored        = raw_byte ^ ((i & 1) * 0xFF)
plaintext    = (xored - rolling_key) & 0xFF
rolling_key  = (rolling_key + step) & 0xFF
```

### Critical invariant

> **The rolling key is continuous across all lines.** Every hex pair —
> whether on a `$`-prefixed metadata line or a data line — advances
> the key by `step`. There is no per-line reset.

### Defaults

```python
key = 39  # initial rolling-key value
step = 39  # advance per byte
```

### Line types

| First char of line | Type | Decrypted content |
|--------------------|------|-------------------|
| `$` | Metadata | Raw metadata bytes, including ASCII fields such as `$SA=0x60200000` and opaque header/comment bytes |
| Anything else | Data | Raw bytes (interpreted as packed Intel HEX) |

### Encryption (the inverse)

```
xored        = (plaintext + rolling_key) & 0xFF
raw_byte     = xored ^ ((i & 1) * 0xFF)
hex_pair     = f"{raw_byte:02X}"
rolling_key  = (rolling_key + step) & 0xFF
```

`thd75-fw`'s test suite exposes encoder helpers (`encrypt_line`,
`encrypt_resource`) as pytest fixtures in `tests/conftest.py` that
demonstrate this round-trip.

---

## Serial transfer cipher (USB protocol)

Reverse-engineered from `Form1::b()` (encrypt) and `Form1::a()`
(decrypt) in the same updater.

### Algorithm

**Encrypt (per byte):**

```
index       = (key + plaintext_byte) & 0xFF
substituted = SUBST_TABLE[index]
xored       = substituted ^ key
ciphertext  = ROL3(xored)              # rotate left 3 bits within a byte
```

**Decrypt (per byte):**

```
rotated   = ROR3(ciphertext)
xored     = rotated ^ key
index     = REVERSE_TABLE[xored]
plaintext = (index - key) & 0xFF
```

### Substitution table

A 256-byte permutation (each value 0..255 appears exactly once). The
table is hardcoded in `serial_cipher.py:_SUBST_TABLE` and validated as
a true permutation at module load time.

### Key

- Default during firmware update handshake: `0x75`
- `0x00` disables the cipher (passthrough)

### Properties

- The cipher is **stateless** (no rolling key between bytes).
- Round-trip property is verified by `verify_round_trip()` for all 256
  byte values; `thd75-fw`'s test suite property-tests it via Hypothesis
  with arbitrary lengths and key values.

---

## Resource extraction from the .NET updater

The Kenwood updater (`TH-D75_V103_e.exe`) is a Windows PE32 .NET 4.8
binary obfuscated with Dotfuscator. The firmware data lives as a
managed string resource named:

```
THD75_Updater_E.Resources.TH-D75_Firm_E.txt
```

`thd75-fw` scans the requested PE binary itself for the first `$`-prefixed hex
region of size at least 1 MiB. A sibling ILSpy text export is never selected
implicitly: silently preferring one could substitute a stale resource from a
different updater. Callers may supply an extracted resource only through an
explicit resource-file option.

The byte scanner is O(n) on file size; the worst case (43 MB updater)
runs in roughly 100 ms on modern hardware. Cipher decryption + Intel
HEX parsing dominates the end-to-end runtime, not the scan.

---

## Encrypted resource versus external KEX

These are different containers and must not be selected by filename alone:

| Container | On-disk grammar | Parser |
| --- | --- | --- |
| Embedded updater resource | marker plus encrypted ASCII hex on every line | `parse_encrypted_resource(str)` (`parse_resource` remains a compatibility alias) |
| External `.KEX` | opaque metadata bytes plus literal uppercase `:LLAAAATT...CC` records | `parse_kex_bytes(bytes)` |

The official V1.03 reader proves the distinction: `j.cs` opens a user-selected
file with its encrypted-resource flag false and returns each input line
unchanged; it enables decryption only for the manifest resource embedded in the
updater. A file beginning `$930D67E4...` is encrypted resource text even if it
has been named `.KEX`.

External KEX parsing is byte-oriented because the canonical stock artifact has
opaque comment/header bytes that are not valid UTF-8 (including `0xBF`). The
canonical stock plaintext is 43,137,429 bytes with SHA-256
`e62da10cfb0bb42e1b68f077858d0c64cf26e52818f05ba9d39efa6f9107259e`.
The parser requires exact CRLF, a final CRLF, uppercase text records, complete
record lengths, structural block tags, EOF placement, and no overlap. It
explicitly rejects encrypted-resource grammar rather than guessing and
decrypting it.

The official V1.03 CHECKBYTES and FINAL_ZZZ post-write blocks contain four
nonstandard Intel-record checksum bytes. The parser admits only the two exact
complete official overlay record streams; every other checksum mismatch is an
error. The stock and audited 9R-patched artifacts retain those vendor bytes.

---

## Block / section metadata format

The encrypted resource's `$` line marker identifies metadata before
decryption. Decrypted metadata can contain global `#` fields, section `$`
fields, and `;` comments. External KEX preserves these bytes directly and
uses `:` lines for Intel HEX records. The global header travels with the
first block.

### Recognized metadata fields

Extraction uses `$SA` to identify the section and name its output file. The
KEX parser, patch engine, and flash planner also interpret the following
section fields:

| Fields | Meaning |
| --- | --- |
| `$ST`, `$ED` | Structural section tags. External KEX requires exactly one of each, plus one `$SA`, per block. |
| `$SA` | Section's physical start address. Subtract NOR base `0x60000000` (`thd75_fw.sections.FLASH_BASE`) to obtain the flash-relative filename offset. |
| `$DL`, `$EL` | Data length and erase length. |
| `$TT` | Target compatibility mask, including the vendor's quoted hexadecimal form. |
| `$ET` | Erase wait declared in the loader descriptor, in seconds. |
| `$CB`, `$CA` | Expected before/after 16-bit checksums. Patching recomputes `$CA` over the declared checksum region. |
| `$CS`, `$CL`, `$CT` | Checksum start offset, length, and wait in seconds. A zero `$CL` skips the host's segment-verification command. |
| `$VS`, `$VL`, `$VA` | Version offset, byte length, and expected version bytes. The quoted `$VA` contents are sent without their surrounding quotes. |
| `$DU`, `$DC` | Host-side data-unit and scheduling hints; not fields in the loader's SETUP descriptor. |
| `$EM` | Vendor host's erase-watchdog budget; distinct from the descriptor's `$ET` and not sent in SETUP. |

Vendor address/checksum fields use hexadecimal notation such as
`$SA=0x60200000`; timing and length fields may use decimal notation. The
flash-descriptor parser accepts `0x`-prefixed hexadecimal and decimal integers,
and the vendor's quoted hexadecimal target mask. The patch engine's address
and checksum lookups interpret those fields as hexadecimal. Preserve the
vendor field representation when constructing a container.

Global `#` metadata also matters to native flashing. The planner validates the
V1.03 transfer/completion profile (`#TC`, `#TU`, `#FC`), force policy (`#AF`),
segment count (`#DN`), firmware label (`#FV`), and required baud profile (`#BR`).
The [flashing guide](FLASHING.md) describes the supported transport profile;
retaining a metadata hint does not mean the native flasher adopts it.

Other metadata is preserved for round-tripping. External KEX still rejects
malformed or duplicate section tags; it does not treat unknown metadata as
permission to bypass structural validation.

### Block boundary

In the encrypted resource, a metadata-marked line after accumulated data
starts a new block. In external KEX, metadata after an EOF record starts the
next block; metadata before EOF is rejected. Each block typically represents
one section. Resource order is retained, including the final overlays after
the main image.

---

## Intel HEX records (packed binary form)

The data inside each block is **packed** Intel HEX records — binary
bytes, NOT the usual `:LLAAAATT...` ASCII representation.

### Record layout

```
Byte 0     : LL (data byte count)
Bytes 1-2  : AAAA (16-bit address within the current segment, big-endian)
Byte 3     : TT (record type)
Bytes 4..  : DD... (LL data bytes)
Byte LL+4  : CC (checksum byte)
```

### Record types used

| Type | Name | Purpose |
|------|------|---------|
| `0x00` | Data | Write `LL` bytes at `(base_address + AAAA)` in the section image |
| `0x01` | EOF | End of stream — stops parsing this block |
| `0x04` | Extended Linear Address | Set the upper 16 bits of `base_address` from the 2 data bytes; the lower 16 bits come from each subsequent `0x00` record's `AAAA` field |

### Notes

- `thd75-fw` validates Intel HEX checksums. Truncated records, bad checksums,
  unknown record types, and extended-address records with `byte_count < 2` are
  surfaced via `ParseResult.errors`; external-KEX preflight treats them as
  fatal except for the two exact official overlay streams described above.
- Padding (all-zero 4-byte regions between records) is accepted and
  skipped silently.

---

## Section catalog

V1.03 produces 7 sections. The "Flash address" column below shows
each section's **offset from the NOR flash base** (`0x60000000` in
the OMAP-L138 memory map). The CPU-visible NOR source address is
`0x60000000 + offset` — e.g. `FIRMWARE` is stored at `0x60200000`,
derived from offset `0x00200000`. That is not the main image's code-
analysis base: its flat runtime mapping starts at DDR `0xC0000000`.
The filenames `thd75-fw` writes use these offsets directly, matching
the `$SA=` value in the encrypted resource minus the flash base.
Patch authors should write `offset = <flat-image-offset>` against
the FIRMWARE section's flat image, which starts at offset 0 within
the `FIRMWARE_0x00200000.bin` file (i.e. flash offset `0x00200000`
maps to flat-image offset `0`).

| Section | NOR offset | Extracted size (V1.03) | Purpose |
|---------|---------------|--------------|---------|
| `FIRMWARE` | `0x00200000` | 2.5 MiB | ARM926EJ-S main runtime image and embedded data |
| `IMAGE_DATA` | `0x00600000` | 384 KiB | 862 PNG images (UI, APRS symbols, splash) |
| `DATA_00E0` | `0x00E00000` | 1 MiB | TI C674x DSP image, copied by ARM task 15 |
| `FONT_DATA` | `0x01500000` | 768 KiB | Shift-JIS bitmap fonts (16x16 and 24x24, 1-bit mono) |
| `DATA_0160` | `0x01600000` | 10 MiB | Voice prompt database (749 prompts, 8-bit signed PCM at 8 kHz) |
| `CHECKBYTES` | `0x00200062` | 2 bytes | Stock V1.03 overlay bytes `B0 1D`; stage 0 Boot Program does not consume it and the captured FLDM loader has no reference to it |
| `FINAL_ZZZ` | `0x00200040` | 32 bytes | Stock 32-byte overlay written last; stage 0 validity gate consumes the exact bytes |

`CHECKBYTES` and `FINAL_ZZZ` overlap with `FIRMWARE` (both fall within
`0x00200040..0x0020007F`) and are patched into that range after the main
FIRMWARE write. The official resource proves the byte values, destinations,
and write order. In the captured D75 Boot Program V1.01.00, stage 0
compares 32 bytes at `0x60200040` with the stock `FINAL_ZZZ` marker.
A mismatch selects the FLDM loader. A matching marker alone cannot select
the main image. USB1 bit 0 at `0x01E26048` must be set. In addition, either
bit 7 at `0x01E26020` must be set or the I2C probe must return a value
other than 1. A DDR memory test at `boot_init` precedes the gate; failure prints
`INIT ERROR` and loops. Stage 0 ignores the metadata/name block at `0x80` and
the version string at `0xA0`. The FLDM loader compares the marker and, on a
match, reads the version string at `0xA0` for its display.

Three adjacent fields serve different purposes.

| Main image offset | Field | Evidence from the captured code |
| --- | --- | --- |
| `0x40–0x5F` | `FINAL_ZZZ` | Stage 0 checks all 32 bytes. This is the last overlay sent by the host. |
| `0x60–0x61` | Completion word | After main image setup, the loader's `COMPLETE_UPDATE` handler queues `FF FF` here. |
| `0x62–0x63` | `CHECKBYTES` | The host supplies `B0 1D` as an overlay. Neither stage 0 nor the captured loader refers directly to this address. |

The host sees an acknowledgment for `COMPLETE_UPDATE`. The loader queues
data packet `0x4000D1` for `0x60200060` through endpoint 4; the firmware
channel 17 consumer maps `0x4000D1` to NOR erase and `0x4000C1` to program,
with queued-packet consumption still open. The trace alone cannot establish
the final NOR contents or when programming finished. Preserve both stock
overlays and their original order.

### File, transfer and runtime sizes

The [offline layout report](USAGE.md#inspect-the-layout-without-extracting-files)
measures the file the extractor would produce and separately reads the updater's
declared transfer (`$DL`), erase (`$EL`) and checksum (`$CL`) lengths.
Stock V1.03 has two transfers that are 32 KiB shorter than the extracted files.

| Section | File | Transfer | Erase | Checksum |
| --- | ---: | ---: | ---: | ---: |
| FIRMWARE | 2,560 KiB | 2,560 KiB | 2,560 KiB | 2,560 KiB |
| IMAGE_DATA | 384 KiB | 352 KiB | 384 KiB | 384 KiB |
| FONT_DATA | 768 KiB | 736 KiB | 768 KiB | 768 KiB |

The runtime copy has a separate length. IMAGE_DATA's runtime copy is `0x57400`
(357,376 B), read from source word index 8 (byte offset `0x20`); FONT_DATA's
runtime copy is `0xB7968` (751,976 B), read from source word index 5 (byte
offset `0x14`). The DSP `DATA_00E0` resource is the full 1 MiB extracted image;
`DATA_0160` is the 10 MiB voice prompt database. These differences are expected
for this release. Keep the extracted files at their original lengths.

### Boot stage 0 descriptor consumption

The Boot Program slot header is distinct from the FIRMWARE main-image header:
the Boot Program carries `V1.01.00` at `0x40` and code at `0x100`, while the
FIRMWARE header carries FINAL_ZZZ, CHECKBYTES, metadata, version, and
descriptors. D75 Boot Program V1.01.00 reads only two fields from the first
main-image descriptor:

| Descriptor offset | Stage 0 use |
| --- | --- |
| `0xC8` | Destination/entry address; stock value `0xC0000000` |
| `0xD0` | Copy length; stock value `0x300000` |

The source is fixed at `0x60200000`; `0xC0` (flash start/source), `0xC4`
(flash limit), and `0xCC` (image length) are not read by stage 0. The second
descriptor at `0xE0` has no stage 0 reference. The validity gate at `0xA928`
requires USB1 register `0x1E26048` bit0, `0x1E26020` bit7 or an I2C probe
result other than `1`, and an exact 32-byte FINAL_ZZZ match at `0x60200040`;
`CHECKBYTES` at `0x60200062` has no Boot Program reference. Stage 0 copies
`0x300000` bytes and branches to `0xC0000000`, flat image offset zero.
The stock FIRMWARE transfer ends after `$DL=0x280000` bytes. The copy
therefore includes another 512 KiB beyond the extracted file. The ranges
below include the start address and exclude the end address.

| Part of the copy | NOR source | DDR destination |
| --- | --- | --- |
| FIRMWARE span, including installed overlays | `[0x60200000, 0x60480000)` | `[0xC0000000, 0xC0280000)` |
| Additional 512 KiB | `[0x60480000, 0x60500000)` | `[0xC0280000, 0xC0300000)` |

The [emulator](../emulator/thd75-emu/src/images.rs) models the extra bytes
as erased flash. The SHA-256 of `0x80000` bytes of `FF` is
`043e238a765f7cfbc62596a50e53c8ffb6b188a99357b0ebede251725d67589f`.
The physical tail remains unmeasured in both NOR and DDR. Leave it unmapped
when analyzing the extracted file alone. With the stock descriptor, stage 0
copies any bytes present in this tail and stops before flat offset `0x300000`.

On the invalid path, stage 0 copies the FLDM loader with a fixed source
`0x60020000`, destination/entry `0xC0000000`, and length `0x40000`. The
captured FLDM loader's own header descriptors at `0xC00000C0` and `0xC00000E0`
have no loader-code xrefs; only the source `0x60200000` appears in loader code
(`0xC00109F8`).

---

## OMAP-L138 memory map

The TH-D75's main SoC is the [TI OMAP-L138](https://www.ti.com/product/OMAP-L138)
(ARM926EJ-S + C674x DSP, dual-core).

| Region | Address | Size | Purpose |
|--------|---------|------|---------|
| ARM Internal RAM | `0x80000000` | 128 KB | Boot, fast-access |
| DSP Internal RAM | `0x11800000` | varies | DSP-side code/data |
| External Flash (NOR) | `0x60000000` | 32 MiB | Add the section's NOR offset to this base for its CPU address |
| External DDR | `0xC0000000` | 64 MiB max, end `0xC4000000` | Where most code runs after boot |

Implications for reverse-engineering:

- The `FIRMWARE` blob's stock NOR source is `0x60200000`; its file offset
  zero contains ARM exception vectors.
- Each vector uses `LDR PC, [PC, #imm]` to load its handler address from
  the literal pool following the eight instructions. The handlers are
  in DDR at `0xC0xxxxxx`.
- Main-image bytes follow the direct analysis mapping
  `runtime = 0xC0000000 + flat_offset`. A pointer such as `0xC006F827`
  therefore resolves to Thumb handler bytes at flat offset `0x6F826`.
- The service manual states that the main MPU copies its program from
  flash to DDR. The low-NOR region has since been captured in two matching
  passes through the qualified normal-GM NOR route. The Boot Program occupies
  NOR offsets `[0x000000, 0x020000)` and the FLDM loader occupies
  `[0x020000, 0x060000)`. Captured stage 0 confirms the main-image validity gate
  consumes `FINAL_ZZZ`, reads descriptor fields `0xC8`/`0xD0`, copies
  `0x300000` bytes to `0xC0000000`, and branches there; the invalid FLDM path
  copies `0x40000` bytes from `0x60020000` to `0xC0000000`. See
  [boot stage 0 descriptor consumption](#boot-stage-0-descriptor-consumption).
- That captured region lies below NOR offset `0x00200000` and is absent from
  the updater's main image. Bytes in the extracted `FIRMWARE` section are the
  main runtime, not the separate low-NOR bootloader. Capture tools and their
  hardware status are documented in the repository's
  [firmware workspace](https://github.com/swiftraccoon/thd75-fw/blob/main/firmware/README.md).

For IDA Pro and Ghidra setup, see the [loader guide](../loaders/README.md),
which configures the processor, runtime segment, and vector annotations.

---

## Voice prompt database (DATA_0160)

749 indexed segments of signed 8-bit linear PCM at 8 kHz mono. Three
language groups (V1.03 layout):

- English: indices 0-326 (327 segments, ~131 s)
- Japanese: indices 327-682 (356 segments, ~131 s)
- Chinese: indices 683-748 (66 segments, ~22 s)

The first 36 entries are organized as 12 triplets (EN/JA/ZH) of concept
prompts. After that, digits/letters use 10-step spacing.

### File layout

```
0x0000 - 0x003F   Header (model ID, engine version, entry count at 0x20)
0x0040 - 0x0BF3   Index table (749 × 4-byte LE cumulative offsets)
0x0BF4 - 0x0BF7   End marker (total indexed audio size)
0x0BF8 - EOF      Audio data (8-bit signed PCM, 8 kHz mono)
```

### Header fields

| Offset | Size | Field |
|--------|------|-------|
| `0x00` | 7 | Model ID (ASCII, e.g., `E5210`) |
| `0x07` | 17 | Engine version (ASCII, e.g., `VTE0816SQ1.00.00`) |
| `0x18` | 8 | (unused / reserved) |
| `0x20` | 4 | Entry count (uint32 LE) |
| `0x24` | 28 | (unused / reserved) |

Entries are cumulative end-offsets relative to `AUDIO_BASE = 0x0BF8`.
Prompt N's audio occupies the byte range
`AUDIO_BASE + offsets[N-1]..AUDIO_BASE + offsets[N]` (with prompt 0
starting at `AUDIO_BASE`).

WAV output by `thd75-extract-voice` converts the signed 8-bit samples
to unsigned by flipping the sign bit (XOR `0x80`), which is the
canonical signed↔unsigned 8-bit PCM conversion.

---

## Image database (IMAGE_DATA)

862 PNG images used for the radio's display. Sizes range from 1×10 to
240×180 pixels. Content includes APRS symbols, status icons, splash
screens, menu labels, and UI elements.

### File layout

```
0x0000 - 0x002F   Header (version string at 0x00, table offset at 0x28)
0x0030 - 0x0DA7   PNG offset table (862 × 4-byte LE offsets to PNG data)
0x0DA8 - EOF      Concatenated PNG image data with 0xFF padding between
```

### Extraction algorithm

For each entry `i` in the offset table:

1. PNG starts at `offsets[i]` (absolute file offset).
2. PNG ends just past its IEND chunk, found by walking the PNG chunk
   structure (`length:4 + type:4 + data:length + crc:4`) starting from
   the signature at `offsets[i]`.
3. Padding bytes (typically `0xFF`) between the IEND and the next
   `offsets[i+1]` are correctly excluded by chunk-walking.

The chunk-walk approach is exact, not heuristic — earlier versions of
`thd75-fw` used `data.find(b"IEND")` which can produce false positives
(e.g., when a tEXt chunk contains "IEND" as data) or truncate when a
PNG's CRC happens to end in `0xFF`.

---

## Display palettes and the colour scheme

IMAGE_DATA header word `0x2C` points at 18 little-endian u32 offsets, each
the start of one RGB565 palette (V1.03: table at `0x56AEC`, palettes at
`0x56B34..0x57400`). The firmware loads them as nine pairs
`{palette[i], palette[i + 9]}` and selects the pair member with the menu 906
setting (config byte `0x1065`: 0 Black, 1 White). The palette switch reads RAM
scheme byte `0xC23E5E83`; the exact propagation from config byte `0x1065` to
that byte remains open (setter `util_set_byte_27C0E0` `0xC007BE30` exists, but
no direct call chain was found in the IDB). Grayscale PNGs are
palette-index images mapped through `palette[kind][scheme]` at blit time;
indexed PNGs carry their own PLTE and mostly exist as pixel-identical twins,
one per scheme. Text uses a 10-entry RGB565 pair in FIRMWARE at flat offsets
`0x15FAFC` (Black) and `0x15FB10` (White). The screen background is entry 28
of palette pair 3/12. The runtime framebuffer is `0xC2349A40`, 240×180
RGB565 with a 480-byte stride and extent `0xC2349A40..0xC235EBC0`
(86,400 bytes); composition owner `state_call_2843A2` (`0xC003D708`) fills
and draws records, and LCD command/data writes at `0x64000000`/`0x65000000`
flush pixels. `thd75-theme` edits exactly these tables, plus the
10-byte header version at IMAGE_DATA offset 0 (`$VS=0`, `$VL=10`). During
SETUP the loader compares those bytes with the KEX `$VA` and reports
whether the section needs updating. The host normally skips a current
section. [Stock qualification](FLASHING.md#qualification) explicitly
requests an IMAGE_DATA rewrite even when the section is current.

---

## Font data (FONT_DATA)

The `FONT_DATA` section (768 KiB at flash `0x01500000`) holds Shift-JIS
bitmap fonts at 16×16 and 24×24 (1-bit mono). The firmware copies `0xB7968`
bytes to DDR `0xC2800000`; file tail `0xB7968..0xBFFFF` is `FF`.

Header (V1.03 extracted file):

| Offset | Meaning |
| ---: | --- |
| `0x00..0x0F` | ASCII `5210 FONT DATA ` |
| `0x10..0x13` | ASCII `1.00` |
| `0x14` | Runtime copy length `0xB7968` |
| `0x18` | Packed counts: low16 `524`, high16 `83` |
| `0x1C` | Packed counts: low16 `2965`, high16 `3390` |
| `0x20` | Glyph-table base offset `0x50` |
| `0x28..0x40` | Seven relative table offsets: `0x4598`, `0x509E`, `0x1DA68`, `0x39CA4`, `0x4341C`, `0x44C1A`, `0x7A52C` |

Glyph tables start at `0x50 + relative offset`. 16×16 entries are 34 bytes
(2-byte big-endian Shift-JIS code + 32-byte bitmap); 24×24 entries are
74 bytes (code + 72-byte bitmap). The eight tables end exactly at `0xB7968`.
First codes observed: class0 16×16 `0x8140`, class1 `0x8740`, class3 24×24
`0x989F`. Rendering selects the table by code range
(`lh30_dispatch...` `0xC008397E`), returns the bitmap pointer
(`lh30_dispatch_via_283C94` `0xC0083ACC`), and writes MSB-first bits at the
480-byte framebuffer stride (`lh30_switch_4cases` `0xC008419C`). FIRMWARE
also has ASCII/symbol glyph pointer tables at `0x15A5A0`, `0x13EBC4`,
`0x15F534`, and `0x15F9C0`.

## Menu descriptors and PF button assignments

The V1.03 menu registry has 145 descriptors of 20 bytes each in DDR
`[0xC0043D84, 0xC00448D8)`. The PF rows use bytes `+0` and `+1` as inclusive
option bounds, `+2` as the default function value and `+3` as a flag. The four
pointers at `+4`, `+8`, `+12` and `+16` select the decoder, assignment writer,
menu-enter handler (null for these rows) and label array, respectively.
Menu numbers identify the user-facing settings. The table uses zero-based rows.

| Key | Menu | Row | Descriptor | Config offset | Default value | Stored byte |
| --- | ---: | ---: | --- | --- | ---: | --- |
| Front PF1 | 940 | 105 | `0xC00445B8` | `0x107A` | 9 | `0x0A` |
| Front PF2 | 941 | 106 | `0xC00445CC` | `0x107B` | 10 | `0x0B` |
| Mic PF1 | 942 | 107 | `0xC00445E0` | `0x107C` | 30 | `0x22` |
| Mic PF2 | 943 | 108 | `0xC00445F4` | `0x107D` | 31 | `0x23` |
| Mic PF3 | 944 | 109 | `0xC0044608` | `0x107E` | 32 | `0x24` |

The last column shows factory settings generated by stock V1.03 in emulation.
The assignment table at `0xC0192638` contains 51 two-byte pairs of function
value and stored byte. Entry 27 is Screen Capture, stored as `0x1F`.

- **Menu selection.** Both front rows end at index 26 (`+1 = 0x1A`). The 27th
  choice is M.IN, then the list wraps to 0. Mic rows end at 50 (`+1 = 0x32`)
  and skip index 26, leaving 50 selectable options including Screen Capture.
- **Decoding an assignment.** The decoder's comparison operand counts rows.
  Front decoders search the first 27 rows and mic decoders search all 51.
  The [PF patch](../src/thd75_fw/patches/pf-screen-capture.toml) widens both
  front searches to 51. Menus 940 and 941 still end at M.IN.

The table pointer at `0xC018C88C` selects `0xC018C628`. Front PF1 and PF2
have logical key IDs 19 and 21, with Thumb pointers `0xC0037F29` and
`0xC0037FD3` in that table. Mic PF1 through PF3 use IDs 22 through 24.
Dispatch depends on the current screen. On Home, the active table at
`0xC23DC558` routes the two front keys to `0xC005A4CC` and `0xC005A594`.
The Screen Capture row at `0xC005A5F8 + 6 × 27` holds three 16-bit values
`27, 12, 12`. Press dispatches action 27. The handlers suppress the two
`12` values on release and repeat.

The ARM reads front key transitions over I²C. The physical matrix scan and
debounce timing remain unmeasured. The
[mic input model](../emulator/thd75-emu/src/mic.rs) supplies channel 2
samples and lets the ARM identify the key.

Navigation state is at `0xC23E525C`. Relevant handlers include enter/select
at `0xC0042C18`, option dispatch at `0xC0043094`, exit at `0xC0042F1C`,
restore at `0xC0042FAE`, title render at `0xC0043084` and option-list
render at `0xC0043C74`. Configuration bytes live in
DDR `[0xC0C00000, 0xC0C50000)`. Menu writers send type-4 IPC messages through
`ipc_send_msg_t4` at `0xC00116C6`. In emulation, the storage task commits
the logical settings page to [virtual NOR](../emulator/thd75-emu/src/nor.rs)
and a fresh CPU can read the saved assignments.

## RTOS task descriptors and queues

The 232-byte RTOS configuration starts at DDR `0xC23E189C`. The 25 task
descriptors occupy `[0xC017E670, 0xC017E92C)`. Firmware task IDs run from
1 through 25. For task `id`, the descriptor starts at
`0xC017E670 + 28 × (id - 1)`. Its fields include flags at `+0`, entry
callback at `+8`, priority at `+12`, stack size at `+16`, stack base at
`+20` and a descriptor-record pointer at `+24`. For example, the application
task has ID 16, row 15 and priority 15. Task 25 uses row 24.

The initial IRQ wrapper `0xC00D7657` calls `0xC01702AD`. The scheduler at
`0xC00A4778` maintains a 120-byte task control block per registered task.
The IRQ slots and scheduler priority lists have separate allocations.
The following ranges exclude the end address.

| DDR range | Size | Use |
| --- | ---: | --- |
| `[0xC249A824, 0xC249A9B4)` | 400 bytes | 10 IRQ slots of 40 bytes each |
| `[0xC249A9B4, 0xC249A9BC)` | 8 bytes | Priority list header |
| `[0xC249A9BC, 0xC249AA4C)` | 144 bytes | 18 circular list nodes of 8 bytes each |

The 14 registration table pointers start at configuration offset `0x50`.
Each populated table begins with two 16-bit counts (capacity, used),
followed by pointers indexed from 1. Table 0 holds task control blocks.
In stock V1.03 emulation, occupancy changes between entry to Sys (task 1)
and App (task 16). The remaining seven table pointers are null at both stops.

| Table | Capacity | Used at Sys | Used at App |
| --- | ---: | ---: | ---: |
| 0 (tasks) | 28 | 25 | 25 |
| 1 | 29 | 7 | 9 |
| 2 | 8 | 4 | 4 |
| 3 (endpoints) | 26 | 26 | 26 |
| 5 | 14 | 0 | 8 |
| 9 (allocation pools) | 30 | 29 | 30 |
| 12 | 91 | 89 | 90 |

At App entry, the [Rust emulator](../emulator/thd75-emu/src/startup.rs)
checks each registered task's ID and callback against its descriptor and
verifies the counts for all seven populated tables.

## DSP firmware (DATA_00E0)

On a configured V1.03 boot, ARM task 15 copies the 1 MiB DSP image from
NOR address `0x60E00000` in three parts. The
[emulator](../emulator/thd75-emu/src/devices.rs) compares every byte at
`0xC00BCE90` before shared memory is reused. The file offsets below
exclude the end offset.

| File offsets | Destination address | Length |
| --- | --- | ---: |
| `[0x00000, 0x40000)` | `0x11800000` | 256 KiB |
| `[0x40000, 0x60000)` | `0x80000000` | 128 KiB |
| `[0x60000, 0x100000)` | `0xC2000000` | 640 KiB |

The middle copy overwrites the Boot Program's former translation table at
`0x80010000`. Check that table before DSP loading. The emulator lets the
ARM's startup timer expire or supplies a [simulated reply](../emulator/thd75-emu/src/peer.rs).
It does not execute C674x instructions.

## References and prior work

- **DD4CR's TH-D74 reverse-engineering**:
  https://github.com/cr/thd74
  The D75 ciphers are evolutionary variations of the D74's cipher
  primitives (modular arithmetic, XOR, single-byte keys). The D74
  documentation of the .NET updater structure and XOR permutation
  cipher provided the foundation for the D75 analysis.

- **OMAP-L138 documentation** (TI):
  https://www.ti.com/product/OMAP-L138
  Reference for the ARM926EJ-S processor, memory map, and boot flow.

- **Intel HEX format specification**:
  https://www.kanda.com/files/IntelHexFormat.pdf
  Standard reference (textual `:`-prefixed form). The TH-D75 firmware
  uses the binary-packed equivalent of these records.

- **PNG format specification**:
  https://www.w3.org/TR/png/
  Used by the IMAGE_DATA chunk-walker.
