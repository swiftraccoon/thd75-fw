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

> **The rolling key is continuous across all lines.** Every hex pair,
> whether on a `$`-prefixed metadata line or a data line, advances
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

The Python byte scanner is O(n) on file size. The 43 MB updater scan
takes roughly 100 ms on modern hardware. Most of the time goes to cipher
decryption and Intel HEX parsing.

The [Rust emulator reader](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/images/updater.rs)
supports one exact stock updater. It verifies all 43,324,928 bytes against
SHA-256 `a76f0c80525c942c983bd62494109e15270380a6b5964d6c2a6b4726331f60ad`
before reading the resource at file offsets `[128006, 43267621)`. It
decodes all seven sections in order, then verifies the lengths and hashes
of the sections needed for the chosen startup route. The
`matches_extraction` test compares that result with a local extraction.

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

The data inside each block is **packed** Intel HEX records, binary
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
| `0x01` | EOF | End of stream (stops parsing this block) |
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
`0x60000000 + offset`, for example `FIRMWARE` is stored at `0x60200000`,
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

The [emulator](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/images.rs) models the extra bytes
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

The chunk-walk approach is exact, not heuristic. Earlier versions of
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
[mic input model](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/mic.rs) supplies channel 2
samples and lets the ARM identify the key.

The [front panel](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/panel.rs) encodes transitions
for all 22 switches using the lookup at `0xC01925BC`. The
[encoder](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/encoder.rs) shares GPIO bank 6
interrupt 48 with the keyboard. Task 22 samples `GP6[10]` on each
armed edge of `GP6[11]`. The emulator advances seven guest timer
ticks per detent to let the firmware consume the movement. This interval
is a simulation choice. In the stock application, the same positive
detent selects the next list entry or raises the active VFO frequency.

Navigation state is at `0xC23E525C`. Relevant handlers include enter/select
at `0xC0042C18`, option dispatch at `0xC0043094`, exit at `0xC0042F1C`,
restore at `0xC0042FAE`, title render at `0xC0043084` and option-list
render at `0xC0043C74`. Configuration bytes live in
DDR `[0xC0C00000, 0xC0C50000)`. Menu writers send type-4 IPC messages through
`ipc_send_msg_t4` at `0xC00116C6`. In emulation, the storage task commits
the logical settings page to [virtual NOR](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/nor.rs)
and a fresh CPU can read the saved assignments. The
[profile tests](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/profile.rs) check page migration
when a settings sector fills. They also distinguish a live frequency
change from a channel store. Storing a channel writes two logical pages
and the reloaded guest can recall the frequency.

### Text and channel editors

Menu 903 uses event 8. The [power-on message test](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/panel/memory/text.rs)
observes its 16-byte draft at `0xC23E1E68`. The guest keypad cycles for
0–9 and # occupy eleven 19-byte rows at `0xC014FEFC`. A/B deletes the
character under the cursor or the preceding one at the end. Enter commits
the message. Replacing all 16 characters through panel events left the
settings NOR write counter unchanged until confirmation.

Use menu 200 for channel properties. In the
[channel tests](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/panel/memory/tests.rs), entering
the menu through F, MR and Menu could replace the channel frequency with
the current VFO tuning. The ordinary list uses event 16, the store list
17 and Set Property 18. The selected channel is a halfword at
`0xC23E572E`. The group, name and lockout rows have indices 0, 1 and 2.

| Guest settings address | V1.03 observation |
| --- | --- |
| `0xC0C010A0` | Menu 203 holds 30 group numbers, one byte each. `FF` is unlinked. |
| `0xC0C02000 + 4n` | Byte 0 is `FF` for an empty memory. Bit 0 of byte 1 marks scan lockout. Byte 2 is the group. |
| `0xC0C04000 + 256 × floor(n / 6) + 40 × (n mod 6)` | First word of the channel record is the receive frequency in Hz. |
| `0xC0C10000 + 16n` | Name for ordinary memory `n`, up to 16 bytes. |

Regular slots run from 0 to 999. In the flag and frequency tables the
50 program scan pairs use slots `1000 + 2p` and `1001 + 2p` for lower
and upper limits. Slot 1100 is Pri. The [scan helpers](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/panel/memory/scan.rs)
use firmware keys for writes and read the tables for verification.

### Power and time

In V1.03 the [power key](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/power.rs) maps to
`GP0[1]` on IRQ 42. In an emulated shutdown from Home the debounced press
starts timer 3. After 101 ticks, task 1 enters state 4. The firmware
commits 192 bytes at logical settings offset `0x300` and updates the power
flag at offset `0x01`. It waits in state 5 for release. On the next boot,
the settings restore both receivers, the active band and the VFO or
memory selection. The [keypad tests](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/panel/tests.rs)
also check that holding F toggles the lock at offset `0x10` and that it
persists across a power cycle.

The [RTC model](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/rtc.rs) uses six packed BCD
registers at `0x01C23000` through `0x01C23014` in second, minute, hour,
day, month and year order. Stock V1.03 selects minute interrupts at
`0x01C23048`. Delivering IRQ 19 at a minute boundary lets the firmware
redraw the Home clock. The 100 ticks per second used by the emulator
are a simulation parameter.

### Menu titles and startup inputs

The [V1.03 menu catalog](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/display/catalog.rs)
reads nine category records at `0xC014C0EC`, their 50 group records
and 221 title records at `0xC014C1A8`. A 16-byte title record begins
with a little-endian label index. The English string occupies the first
20 bytes of the 40-byte record at `0xC000026C + 40 × index`. The guest
keeps the current title index at `0xC23E207C`. This distinguishes
repeated labels and identifies a dialog after numeric entry.

The [Boot Program](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/boot.rs) samples bits 5–8
of `0x01E26048` into `0xFFFF1FFE`. Application-only startup supplies the
same byte. With factory settings the 16 modeled inputs produce 11
distinct [settings images](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/startup.rs). The
selector at `0xC23E5765` controls the title filters at `0xC014BD4A`.

| Input | Selector | Additional titles relative to input 0 |
| --- | --- | --- |
| 0–7, 14 | 5–7 or 9–11 | None |
| 8, 10, 12 | 2–4 | 105, 136, 946 |
| 9, 11, 13, 15 | 0–1 | 596–599 |

With FM Radio Mode off, input 0 exposes 213 titles. Enabling it adds
710 independently. A visible title can have a disabled editor. The
[stock tests](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/stock_tests.rs) compare the
catalog with the guest's menu walk and exercise both sets of additional
titles. The modeled inputs have no verified mapping to physical variants.

### Config Data backups

In emulation menu 800 creates a `.d75` under
`KENWOOD/TH-D75/SETTINGS/DATA/` on the virtual FAT16 card. The file has
a 256-byte header and `0x50000` bytes of settings, 327,936 bytes in all.
The [round-trip tests](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/card/config.rs) check
these file offsets, including the header, on stock V1.03.

| Offset | Observed value |
| --- | --- |
| `0x0000`, `0x0008`, `0x0010` | `TH-D75`, `V1.03`, `TH-D75` with `FF` padding between fields |
| `0x0081` | One uppercase hexadecimal character matching the startup selector |
| `0x0400`, `0x0428` | Saved tuning for A and B in Hz, each a little-endian u32 |
| `0x0790`, `0x07C0` | Two 48-byte DR selections. Frequency and offset in Hz at +0 and +4, eight-byte callsign at +23 |
| `0x117A` | Five PF function codes in menu order 940–944, front PF1–2 then mic PF1–3 |
| `0x3230`, `0xF850` | Pri slot 1100. First directory byte `FF` when empty, otherwise a little-endian u32 frequency in Hz at `0xF850` |
| `0x4300` | Channel 012 frequency in Hz, little-endian u32 |
| `0x101C0` | Start of channel 012 name |
| `0x2A100` | First imported repeater record. Name and subname at +0 and +16, callsign and gateway at +32 and +40, frequency and offset in Hz at +48 and +52 |

After [menu 812](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/README.md#import-a-repeater-list) imported
a synthetic list on input 8, both DR selections used the same repeater.
The observed layout fits three 80-byte entries per 256-byte page.
For zero-based index `n` in the retained rows, the record starts at
`0x2A100 + (n / 3) × 256 + (n % 3) × 80`, using integer division. In a
2,558-row import on input 8, all 1,400 callsign and frequency pairs
matched the rows marked `TH-D74A` in source order. A separate four-row
fixture distinguished the three flags on all 16 inputs. Both startup
paths produced identical exports for each input.

The [single-entry test](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/card/files/tests.rs) found
that menu 800 exported `FF FF` at +78 and +79 of the first entry where
the original NOR page held `01 00`. The rest of the page matched.
Menu 810 on a second virtual radio preserved the exported page, and its
next backup was byte-identical to the first.

The firmware commits current tuning during export. After storing 145.500
MHz in channel 020, tuning A to 145.625 MHz and recalling 020, menu 800
saved 145,500,000 at `0x0400`. On import, the emulator stages the bytes
in a guest-created file so menu 810 sees its long filename. It checks
the firmware's restart prompt, then boots from the committed sectors
with the destination card. These observations
cover exchanges between emulated V1.03 instances. A hardware sample is
still needed to verify compatibility with physical radios.

The [disposable check](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/card/config.rs) compares
the header and payload separately after restoring, restarting and exporting
again. In virtual tests a change at file offset `0xFF` survived the import
check and was normalized on export. Setting byte `0x81` to `FF` caused
the guest to reject the file. The regular memory directory starts at
file offset `0x2100`. Each of its 1,000 four-byte records starts with
`FF` for an empty slot. The count excludes the separate priority channel.

For a fresh virtual radio on each [startup input](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/SURVEY.md#startup-inputs),
`tune:145500 store:012` followed by menu 800 produced 11 distinct files.
In input order 0–15 the characters at `0x81` were `95A99697204030B1`,
matching the [factory selector table](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/startup.rs).
Files with the same character were byte-identical in this test.

The [cross-input tests](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/card/config/backup/tests.rs)
show why the marker is only a hint. Menu 810 on input 2 accepted an
input-0 export. The next export changed only `0x81` from ASCII `9` to `A`.
Input 0 declined that re-export with dialog 21 ("Please use MCP-D75.").
Input 8 declined the original with dialog 19 ("This file is invalid.").
Both followed dialog 17 with no settings NOR writes. The emulator does
not rewrite the marker. These tests establish no physical model mapping.

The [backup inspector](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/card/config/backup.rs)
reads the following file ranges for regular memories. For a channel
number `n` from 0 to 999, division rounds down. The offsets include
the 256-byte file header.

| File offset | Size in bytes | V1.03 virtual export |
| --- | ---: | --- |
| `0x11A0` | 30 | Menu 203 group links. Each byte holds 0–29 or `FF` for an empty link |
| `0x11C0` | 16 | Menu 903 power-on message |
| `0x2100 + 4*n` | 4 | Band or empty marker, lockout in bit 0 of byte 1, group in byte 2, fourth byte preserved |
| `0x4100 + 256*(n/6) + 40*(n%6)` | 40 | Channel record beginning with the little-endian frequency in Hz |
| `0x10100 + 16*n` | 16 | Channel name |

The name and message readers stop at the first zero or the end of the
field. The 16 bytes left over after six records on each settings page
are outside a channel copy. The [merge tests](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/card/config/backup/tests.rs)
check the page boundary between 005 and 006, the final slot and an
actual virtual menu 810 restore followed by a byte-identical re-export.
The merged copy retains the base header and all unselected fields.

The [virtual card tests](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/card/files/tests.rs)
also copy a backup under its guest-created long name onto another
virtual card. After a menu 820 remount, menu 810 found the file and
restored a channel that the restarted guest could recall. A short
alias alone did not produce a visible entry in the earlier restore test.

The [paired PF1 test](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/card/config/preview.rs)
changes just the front PF1 assignment in each disposable guest's menu
800 output and restores via menu 810. Both settings and cards matched
before the key press. After one front PF1 tap, only the decoder-patched
guest had a new 129,654-byte BMP in `/KENWOOD/TH-D75/CAPTURE/`.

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

At App entry, the [Rust emulator](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/startup.rs)
checks each registered task's ID and callback against its descriptor and
verifies the counts for all seven populated tables.

## DSP firmware (DATA_00E0)

On a configured V1.03 boot, ARM task 15 copies the 1 MiB DSP image from
NOR address `0x60E00000` in three parts. The
[emulator](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/devices.rs) compares every byte at
`0xC00BCE90` before shared memory is reused. The file offsets below
exclude the end offset.

| File offsets | Destination address | Length |
| --- | --- | ---: |
| `[0x00000, 0x40000)` | `0x11800000` | 256 KiB |
| `[0x40000, 0x60000)` | `0x80000000` | 128 KiB |
| `[0x60000, 0x100000)` | `0xC2000000` | 640 KiB |

The middle copy overwrites the Boot Program's former translation table at
`0x80010000`. Check that table before DSP loading. Ordinary sessions
[run the DSP alongside the ARM](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/DSP.md#run-the-dsp-in-a-radio-session).
Use `--timeout` to let the startup timer expire or `--reply` for a
[simulated peer](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/peer.rs). In reply mode the
emulator acknowledges ARM messages through IRQ 29 and completes the
[outbound UART DMA channels](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/serial.rs)
through IRQ 11. A synthetic group 0 command `0x90` carries one status byte
through IRQ 30. At tick 110, the modeled receiver startup
differs between menu 700 enabled alongside both receivers (mask `0x3800`,
task 15 state 4) and WFM replacing band B (mask `0x2800`, state 7).
The receiver mask is read at `0xC23E5D22`. The separate
[startup handshake](#arm-startup-replay) runs both processors through
the messages observed on a fresh guest.

### DSP reset and initialization

The [startup probe](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/DSP.md) records four ARM writes from
task 15. On V1.03 the PCs and values are as follows.

| ARM PC | Register address | Value |
| --- | --- | --- |
| `0xC00BCDA2` | `0x01C10A3C` | `0` |
| `0xC00BCDB2` | `0x01C14044` | `0x11800000` |
| `0xC00BCDC6` | `0x01C10A3C` | `3` |
| `0xC00BCD24` | `0x01C10A3C` | `0x103` |

The second write selects the first byte of the L2 copy. Starting there,
the [reset interpreter](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/prefix.rs)
follows the stock path to the first compact packet at `0x11820B40`.
Register A4 holds `0xC20388C0`, corresponding to file offset `0x988C0`.
The [record parser](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset.rs) reads
little-endian 32-bit counts and destinations followed by the payload.
Each record ends on an 8-byte boundary. The count at `0x99630` is zero.
Of the 84 records, 82 target L2 and two target shared RAM at
`0x8000B488` and `0x8000B4A0`. The [instruction trace](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine.rs)
reaches the copy routine at `0x11824AC0` 84 times. At `0x118220C0`
the entire sequence of 2,503 payload byte writes agrees with the
parser, including the software-pipelined doubleword transfers.

The following addresses come from interpreting V1.03 with private DSP
memory and modeled [control registers](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/control.rs).
They describe the DSP side only. ARM and DSP task numbers are independent.

| DSP address | Observation |
| --- | --- |
| `0x11825F84` | Byte fill writes `0xBE` across `[0x1183D610, 0x1183E5BC)` before later stack use. |
| `0x11820F10` | First INTMUX read at `0x01800104`. The 12 selectors agree with guest bytes at `0x1183A12C`. INT9 uses event 67. ISTP is `0x1183E800`, IER is `0x0303`. |
| `0x1181FEA0` | This callback programs L2, L1P and L1D modes 0, 4 and 4. It writes MAR16 through MAR255, setting bit 0 only on MAR17 and MAR194. |
| `0x1183D224` | Count of seven task records starting at `0x1183A438`, stride `0x4C`. |
| `0x1183A650` | Ready queue heads at 8-byte intervals. The ready mask at `0x1183A6D8` is `0x1F`. |
| `0x11815920` | The seven initial frames and ready queues are complete at this callback entry. |
| `0x11823DC0` | Scheduler entry. The highest ready bit selects a queue, whose first record runs next. |
| `0x11825D40` | A4 points to the outgoing SP slot. B4 points to the incoming SP slot. |
| `0x11828A94` | After the restore and trampoline, the branch through B2 selects the task entry. |
| `0x11821CC0` | The first three tasks enter with A4 pointing to a mailbox, B4 pointing into their stack and A6 equal to `0xFFFFFFFF`. |

The [task builder checks](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/tasks.rs)
read each record's priority at `+0x08`, saved SP at `+0x10`, stack size
at `+0x1C`, stack base at `+0x20`, entry at `+0x28` and queue address
at `+0x40`. Six stacks contain 1,024 bytes each and one contains 6,144.
The initial SP sits 72 bytes below the end of its stack. The word at
`SP + 60` agrees with the record's entry, including the first entry in
DDR at `0xC2035AE0`.

The [scheduler trace](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/schedule.rs)
uses zero-based task indices. At each entry B15 is 64 bytes above the
original saved SP. A task blocked on a mailbox has state 2 at record
offset `+0x14` and a stack-resident wait node at
the address in `+0x18`. The node links to the queue at mailbox
`+0x38`. Its owner is the suspended task. The new saved frame has
resume address `0x11822A48` at offsets `+4` and `+48`. Tasks 0 and 5
return through `0x11823D00`, leave the ready queues and enter state 3.
The table lists the first entry of each task and its eventual wait or exit.

| Task | Priority | Ready mask | Entry | Wait mailbox | Suspended SP |
| --- | --- | --- | --- | --- | --- |
| 2 | 4 | `0x1F` | `0x1180F420` | `0x1183A200` | `0x11838168` |
| 4 | 3 | `0x0F` | `0x11825540` | `0x1183A2B0` | `0x11838988` |
| 1 | 2 | `0x07` | `0x11825840` | `0x1183A258` | `0x11837D70` |
| 0 | 1 | `0x03` | `0xC2035AE0` | Exits after device setup | None |
| 3 | 1 | `0x03` | `0x11826BA0` | `0x1183A308` | `0x11838588` |
| 5 | 1 | `0x03` | `0x11828220` | Exits | None |
| 6 | 0 | `0x01` | `0x11828CE0` | Idle | None |

Task 0 reaches `0x80002000` through `0xC2037480`. The first setup
routine at `0x800030C0` writes eight 20-byte records at `0x80009800`,
each containing the pointer `0x800069C0` and 16 zero bytes. It clears
bit 7 at `0x80000000`, `0x80000080` and `0x11829C60`. The next routine
at `0x800034A0` copies 40 bytes from selected fields based at
`0x80000100` to corresponding offsets from `0x11829CE0`. It also
rewrites the halfword at `0x11829D00` with mask `0x38C0`. The
[mailbox setup](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/mailbox.rs)
ends at `0x80002060`. The next [configuration routines](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/config.rs)
write 2,018 bytes plus 32 stack bytes. These totals count repeated
writes. In particular, the compact STNDW `0x0874` at `0x80002BE0`
uses an unscaled offset of eight bytes from A4. Patterned inputs and
sentinels on both sides of the destination distinguish this from a
16-byte displacement.

#### First queued message

| DSP address | Observed V1.03 operation |
| --- | --- |
| `0x800023A6` | Task 0 supplies a zero status byte on its stack. |
| `0x80004140` | The wrapper clears 16 bytes, copies the status byte and selects the callback at `0x800055E0`. |
| `0x80005240` | Builds the 24-byte message at `0x118365FC`. Its two little-endian words are type 0 and the callback address, followed by the 16 payload bytes. |
| `0x11822700` | Posts to mailbox `0x1183A200`. The first free node is `0x11839260`. Its first eight bytes are list links. |
| `0x11823A00` | Releases the waiter at mailbox offset `0x38`. The ready mask changes from `0x03` to `0x13`. |
| `0x11822A48` | Task 2 resumes its interrupted wait, copies the 24 bytes onto its stack and returns the node to the free list. |
| `0x1180F920` | Writes the callback and 16 payload bytes to `0x80009800`. The write index and count advance to one. The read index stays zero. |
| `0x1180F46C` | Task 2 waits again. Task 0 resumes and returns from shared startup to `0xC2035AEC`. |

The [post checks](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/post.rs)
follow both copies and the restored registers. The 20-byte ring row
holds a callback pointer in its first word. Only a later dispatch
replaces that pointer with a header in the separate ARM-facing mailbox.

#### DSP resource checks

The [resource checks](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/resources.rs)
read two further regions copied by the ARM. The inputs have different
provenance.

- At `0x1181FD60`, the DSP compares the first 16 bytes of the
  [voice database](#voice-prompt-database-data_0160) at `0xC2A00000`
  against `0x1183D438`, then the next eight against `0x1183D508`.
  It reads the low halfword of the count at offset `0x20`. On V1.03
  it stores 749 at `0x1183EB44` and leaves `0x80000119` at zero.
  Identity failure or a count of at least `0x7F0` gives status 1.
  A version mismatch gives status 2. Both failures store `0xFFFF`
  in place of the count.
- The ARM routine at `0xC006D024` copies 192 KiB from NOR
  `0x60700000` to `0xC3B00000`. No V1.03 updater section covers
  this source. The [emulator](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/startup.rs)
  models erased flash. At `0x1181C860` the DSP compares the last
  16 bytes at `0xC3B2FFF0` with the AMBE identity at `0x1183D418`.
  The erased data fails that check. The DSP writes `0x01` at
  `0x80000118` and skips the resource copy.
- A separate test supplies **only a synthetic footer** using the
  identity and version constants already in the DSP image. The version
  at `0xC3B2FFE0` matches the 16 bytes at `0x1183D428`. The DSP sets
  bit 7 at `0x1181CA04` and enters `0x11828340` with source
  `0xC3B00000`, destination `0xC2000000` and length `0x28000`.
  An [isolated caller test](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/resources/copy.rs)
  supplies deterministic bytes for that transfer. The guest loop at
  `0x1182834C` reads and writes each byte once. The test checks the
  addresses and data without retaining any of the synthetic bytes.
- Both paths reach `0x1181E5C0` and fill 15 pointers starting at
  `0x1183EBBC`. With the matching footer, slot `i` points to
  `0xC2000000 + 64*i`. With erased data, the same slots select
  routines in `0xC2038540..0xC20388A0` (inclusive). Three indirect
  branches from the DDR worker use slots 2, 12 and 5. The test
  follows each branch up to its target without executing it.
  Both callers prepare the same type 6 post with argument 2.
- The destination `[0xC2000000, 0xC2028000)` corresponds to
  `DATA_00E0[0x60000..0x88000]` in task 15's third copy. All 160 KiB
  are zero in V1.03. The [running guest test](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/peer/tests/dsp/live.rs)
  checks those zeros at Home alongside the 192 KiB of modeled `FF`
  bytes in NOR and the ARM copy at `0xC3B00000`. The physical NOR
  contents and the behavior of a matching TH-D75 resource remain unknown.
  A user-supplied experimental TH-D74 payload reaches the MIN2 packet in
  an isolated probe, but the TH-D74 donor is incompatible with the TH-D75
  worker, so the real worker remains unproven.

#### DDR callback dispatch

After the resource checks return to task 0 at `0xC2035AF4`, the
[startup trace](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/ddr.rs)
continues through `0xC20372C0` to `0x80008BC0`. Two 32-byte posts
to `0x1183A258` wake task 1 in turn. Both carry argument 2. The
second post reuses the stack record at `0x11836624` and changes
only the first word. The receiver copies all 32 bytes each time.

| Type | Node | Action |
| --- | --- | --- |
| 6 | `0x118394E0` | Store the table address `0xC2039FD0` at `0xC2035058`, wait again and resume the sender. |
| 0 | `0x11839508` | Load slot zero through the installed pointer and branch through A3 at `0xC20384B8`. |

On stock V1.03 slot zero selects `0xC2037EA0`. The
[worker](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/ddr/worker.rs)
clears two halfwords at `0xC2030000` and executes six pipelined loops
that clear another 20,096 bytes. The [loop checks](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/ddr/clear.rs)
verify every address and byte. The callback makes six indirect calls
through three return stubs and returns at `0x118258BC`. Task 1 waits
again and task 0 resumes at `0xC20372C8`.

Task 0 writes fields at `0x8000E0B0` and resumes at `0xC2035AF8`.
An alternate slot zero stops the trace at its target before execution.

#### DSP startup tables and filters

The [first builder](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/ddr/first.rs)
at `0xC2036BA0` executes four trigonometric calls per row, including
the multiply at `0x118217C4`. It returns to `0xC2035B00`. The
[second builder](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/ddr/second.rs)
at `0xC2036420` constructs a window on the stack and writes the
cosine rows. It returns to `0xC2035B04` with B15 at `0x11836650`.

| Base | V1.03 contents | Dimension |
| --- | --- | --- |
| `0x1182A7E8` | Windowed cosine coefficients | 18 × 40 binary32 values |
| `0x1182B370` | Cosine | 512 signed Q15 values |
| `0x1182B770` | Fine cosine | 512 signed Q15 values |
| `0x1182BB70` | Sine | 512 signed Q15 values |
| `0x1182BF70` | Fine sine | 512 signed Q15 values |

The full and fine angle increments approximate 2π/512 and 2π/262144
respectively. `dsp-info` reports hashes over the four contiguous
Q15 arrays in address order and over the cosine coefficients separately.
The [interpreter](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/pipeline.rs)
overlaps the observed loop stages, applies masked setup once and retires
delayed register writes. Reciprocal estimates are approximate.
The model omits floating-point exception flags.

[Filter initialization](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/interrupt/audio.rs)
at `0xC2035060` sets the descriptor at `0x11833684` to a block of
8 samples and 80 taps. Reset later clears 87 history words. Two loops
clear `0xC3D30000..0xC3D3BB80` and `0xC3D20000..0xC3D2FA00` (end
exclusive). The emulator records each zero write and rejects reads
from these external ranges. Each [channel](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/interrupt/middle/worker.rs)
sends a 32-byte type 3 request through the same mailbox. Task 1
dispatches through slot 3 to `0xC20383C0`.

#### DSP device startup

At `0xC2035BA8` task 0 starts a [pin configuration sequence](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/pins.rs).
The initial values below come from the emulated V1.03 ARM guest.
The section-only trace uses these defaults. The handshake and stream
probes read the three registers from their own guests. DSP writes
stay in the private snapshot.

| Register | Address | Before DSP setup | After DSP setup |
| --- | --- | --- | --- |
| PINMUX10 | `0x01C14128` | `0x11441118` | `0x11441448` |
| DIR01 | `0x01E26010` | `0x7BFFF7D6` | `0x1BFFF7D6` |
| OUT_DATA01 | `0x01E26014` | `0x00000001` | `0x00000001` |

The guest configures bits 29 and 30 as outputs and writes one-bit masks
to `0x01E2601C` to clear bits 29, 30, 3, 5, 29 and 30 in order. The
mode test at `0xC2035C34` selects the stock buffer setup. Task 0 clears
1,920 bytes across the two RX and two TX banks, builds the pointer
table and calls `0x11826900` through `0xC2037430` to clear 960 bytes
across ten lanes.

After 16 EDMA and McASP reset writes, the [registration routine](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/registration.rs)
at `0x11822380` calls `0x1181F720` to configure McASP. It calls
`0x11816E60` twice, with return addresses `0x118223D0` and `0x1182242A`.
Both calls pass the completion callback on the stack and store
`0x118283A0` at `0x1182C670`. The second pass reads back the first
pass's channel grants and parameter fields. The [McASP release](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/registration/mcasp.rs)
at `0xC20356C0` brings transmit and receive controls at `0x01D000A0`
and `0x01D00060` to `0x1F00` and `0x1F`. The model assumes written
control bits are visible on the next read.

The [GPIO trace](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/interrupt/tail.rs)
reconstructs 20 words from writes to `0x01E26040` and `0x01E26044`.
With bit 15 low, each rising edge on bit 13 samples bit 10, most
significant bit first. Each word takes 103 writes and must match
the argument to `0x118234C0`. The guest calls `0x118242A0` with
230,000 and 2,300 iterations. The interpreter verifies the delay loop
instructions, accounts for repeated iterations separately and executes
the final iteration of each call. External devices and clock timing
remain unverified.

#### INT8 completion experiment

The [interrupt probe](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/interrupt.rs)
starts at the first IDLE instruction in task 6, with one type 0 message
in the outgoing ring. Only priority 0 remains ready. The [idle callback](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/interrupt/idle.rs)
checks the flag at `0x8000A7D0` before reaching `0x80008D10` with
B15 at `0x11839238`. A scheduled interrupt wakes the waiting DSP.
IRP points to the following packet, `0x80008D14`, as described in
[TI SPRUFE8B, p. 648](https://www.ti.com/lit/ug/sprufe8b/sprufe8b.pdf#page=648).

The [EDMA model](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/registration/dma.rs)
checks the guest's writes to six parameter sets. Channel 0 reads
`0x01D02000` with ACNT 4, BCNT 3 and CCNT 48. Channel 1 drains
two words per row. The [transfer model](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/registration/dma/stream.rs)
supplies 48 paired peripheral requests per frame. Both channels
reload before INT8. Only RX requests the interrupt.

| Frame | RX filled | RX set / new LINK | TX drained | TX set / new LINK |
| --- | --- | --- | --- | --- |
| Odd | `0x1182C978` | 32 / `0x4420` | `0x1182C678` | 34 / `0x4460` |
| Even | `0x1182CBB8` | 33 / `0x4400` | `0x1182C7F8` | 35 / `0x4440` |

The firmware executes these steps on the supplied frames.

1. With event 8 routed to INT8, the [vector](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/interrupt/vector.rs)
   at `0x1183E900` leads to `0x11827860`. The handler reads bit 0
   at `0x01C02268` (IPR), acknowledges it at `0x01C02270` (ICR)
   and calls `0x118283A0` through the registered pointer.
2. The callback queues software interrupt `0x1183A368` at priority 3.
   The dispatcher calls `0x118149A0` while task scheduling is locked.
   The first five events decrement the counter at `0x11834567` and
   return through IRP. The sixth brings it to zero and clears the
   gate at `0x11834565`. A test that changes the initial count to
   three reaches the same path on the third event.
3. A type 0 post queues `0x80005B20`. The halfword at `0x01C04014`
   (LINK) selects the [input buffer](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/interrupt/buffers.rs).
   Link `0x4440` belongs to channel 1. For each of 24 rows, six input words
   go to lanes 0, 2, 4, 1, 3 and 5. Each lane holds 24 words, starting
   at `0x1182CDF8` with a stride of 96 bytes.
4. Execution reaches the service call at `0x11814C18`. It queues a
   type 1 message containing `0x800069C0`. At the return address
   `0x11814C1C`, mailbox `0x1183A200` holds two 24-byte messages
   in nodes `0x11839280` and `0x118392A0`. Task 2 is ready but
   scheduling remains locked. The first ring entry is still pending.
5. Four [audio calls](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/interrupt/samples.rs)
   at `0x11814D10..0x11814D28` target `0x11807640`, `0x118279A0`,
   `0x118287C0` and `0x11808220`. They run the input and filter
   reset path, process both channels, mix and convert the output.
   The last call posts a type 0 notification with builder `0x80006820`
   in node `0x118392C0`. The [output routine](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/interrupt/output.rs)
   at `0x11818E80` interleaves lanes 6, 8, 7 and 9 as 24 rows of four
   words into `0x1182C678` or `0x1182C7F8` and returns to `0x11814D4C`.
6. At interrupt exit the [scheduler](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/interrupt/resume.rs)
   switches to task 2. The first receive appends builder `0x80005B20`.
   The second requests service of the oldest entry, `0x800055E0`.
   The receiver publishes that packet and pulses CHIPSIG bit 2.
   The third receive appends the audio notification. The ring has
   two entries pending, with write index 3 and read index 1.
   Task 2 blocks again. The scheduler restores task 6 and returns
   through IRP to `0x80008D14`. The second idle callback at
   `0x11825EC0` runs before task 6 reaches IDLE again. Tests check
   the restored registers, task queues, locks and all three mailbox
   copies.

The [stream probe](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/DSP.md#follow-the-next-twelve-frames)
continues for twelve frames without delivering the packet to the ARM.
Each input word is `(position << 8) | frame`, with one-based position
and frame numbers. The countdown stays open. Each service call
advances the word at `0x11829D28` and the halfword at `0x800097D2`.
The audio calls reuse filter state and the last call no longer posts a
notification. The DSP refills the just-drained TX bank. EDMA first
drains the output of frame six on frame eight. The first packet,
the ready flag and the two queued ring entries stay unchanged.

#### Isolated publication

The [service probe](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/service.rs)
uses a fresh copy of the state at `0xC2035AF4`, with scheduling unlocked.
It sets the PC to `0x11814C18` with the existing queue, memory and
registers. The call reaches `0x80004640` through `0x11829940` and
posts type 1 to the same mailbox. Task 2 resumes and calls the queued
builder through A5 at `0x1180F7A4`. It copies the payload, writes
the sequence from `0x800098A0`, increments the sequence and sets
bit 7 of the packet at `0x80000080`. It writes 4 to CHIPSIG
(`0x01C14174`) and CHIPSIG_CLR (`0x01C14178`) in that order.
The pending count returns to zero.

The stock packet begins `80 80 00 01 00` and ends with 15 zero bytes.
All 20 bytes match the modeled reply. The service leaves `0x80000118`
at `0x01`. In firmware mode the ARM receives that value during the
interrupt-driven publication. The simulated peer supplies `0x80`
instead. This isolated call does not deliver a packet to the ARM.

#### ARM startup replay

The [handshake diagnostic](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/DSP.md#run-the-startup-handshake)
boots a disposable ARM guest to the first sleep task. It checks that
task 15 enables IRQ 30 before releasing the DSP, then reads the three
DSP segments from the guest, including changes to shared memory after
the copies. These edits select a different audio path from the
standalone `dsp-info` trace. The [handoff](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/peer/bridge.rs)
requires the INT8 path to publish and pulse CHIPSIG. It transfers the
20-byte packet and the 16 bytes at `0x8000010C`, then delivers IRQ 30.

The [IRQ handler and task 15](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/peer/bridge/ack.rs)
perform separate acknowledgments. The handler clears CHIPSIG at
`0xC00BD2DC`. Task 15 copies the message to `0xC23E457C`, returns
ownership with a word store at `0xC00BD20C` and reads the private
payload. The ARM writes the original header with just bit 7 cleared.

| DSP builder | Header bytes | ARM store to `0x80000080` | Task 15 payload read | Rows left |
| --- | --- | --- | --- | ---: |
| `0x800055E0` | `80 80 00 01` | `0x01008000` | `0xC00D5896` | 2 |
| `0x80005B20` | `80 90 01 01` | `0x01019000` | `0xC00A2B62` | 1 |
| `0x80006820` | `81 A0 02 02` | `0x0202A001` | `0xC00D70AE` | 0 |

The [same DSP](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/interrupt/link.rs)
receives each store. On the next INT8 the routine at `0x80004640`
checks the pending count at B14+`0x4C`, the service flag at B14+`0x50`
and bit 7 of `0x80000080`. With work pending, no post outstanding
and the mailbox free, it posts type 1 to task 2. Each request releases
one row. Delaying the clear keeps both rows waiting. The halfword at
`0x800097D0` is a byte offset into the message log at `0x8000A000`.
It advances to `0x0D`, `0x1A` and `0x28` as these packets are logged.
The next halfword counts service intervals since the last log entry.

After 16 modeled input samples, the [ARM command sequence](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/peer/bridge/commands.rs)
uses six messages at tick 0, two at tick 8 and four at Home, tick 110.
Task 16 starts the Home batch. Task 15 publishes the other commands.
Each command follows this path.

1. The ARM reads the service counter at `0x80000148` from PC
   `0xC006B56A`. It publishes at `0x80000000` and signals CHIPSIG
   bit 3 at `0xC00BD2CA`. Event 67 selects DSP INT9. Its vector
   at `0x1183E920` leads to `0x118278E0` and a type 2 post to
   mailbox `0x1183A200`.
2. DSP task 2 dispatches through the group table at `0x1183E6F0`
   and a [command handler](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/interrupt/link/command.rs).
   It saves the header at `0x11829C60` and the callback at `0x800098A4`.
   The DSP returns to IDLE with both busy bits set.
3. The next INT8 runs the callback from `0x80003000`. Stores at
   `0x80003078` and `0x8000308C` clear the private and shared busy bits.
   The DSP pulses CHIPSIG bit 1 at `0x80003090` and `0x80003094`.
   ARM IRQ 29 clears the signal at `0xC00BD2EC`. The ARM sees counter
   values 3 through 14 before sending. The last reply leaves 15.

The emulator alternates the processors at these boundaries. Stock takes
20 paired frames through Home, including the first six before the first
packet. A three-frame countdown takes 17. These are emulator schedules.
The physical clock ratio, interrupt latency and concurrent accesses
remain unmeasured.

In [timing tests](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/peer/tests/dsp/bridge.rs)
IRQ 30 still cancels the timeout after 600 timer interrupts. With
INT8 rerouted there is no publication. The 601st timer interrupt then
triggers event 9 before any samples. Both paths can yield 127. The
interrupt acknowledgement, status load and sample count distinguish
them. A different startup command stops delivery before raising IRQ 30.
Rerouting INT9 leaves the first outbound command busy with no IRQ 29.

#### ARM resource status

The separate [V1.03 replay tests](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/peer/tests/dsp.rs)
present the published packet and the separate AMBE byte to a fresh ARM
guest with boot input 0. They supply IRQ 30 and the sample transfers.
From application reset completion through the notification, the ARM
makes no write to CHIPSIG at `0x01C14174`. The adjacent CHIPSIG_CLR
is a separate register.

With voice status `0x00` at `0x80000119`, all five cases below cancel
timer `0x56` and advance state `0xC23E455A` from 1 to 2. After 16 samples,
task 15 calls `0xC00D5644` with event 9 in R0 and the result in R1.
The first six outgoing ARM messages are identical in all five cases.

| AMBE byte at `0x80000118` | Packet status at `0x80000084` | Event 9 result | Settings NOR programs |
| --- | --- | ---: | ---: |
| `0x01` from the probe | 0 | 127 | 3 |
| `0x80` from the modeled peer | 0 | 0 | 0 |
| `0x81` | 0 | 0 | 3 |
| `0x00` | 0 | 127 | 0 |
| `0x80` | 1 | 127 | 0 |

On fresh defaults, both `0x01` and `0x81` record 1 at `0xC0C4E3EE`
before sampling starts. The guest issues 141 bus writes. Only the tag
at `0x600C0052` (`3F E3`) and byte `0x600C29EE` (`01`) change in the
virtual settings NOR. Replaying `0x01` or `0x80` on the next boot
retains the recorded byte with no further programs.

With AMBE byte `0x80` and packet status zero, changing the adjacent
voice status to 1 or 2 takes task 15 into a branch to itself at
`0xC00D58B0` before timer cancellation. The test stops on the second
visit. The guest and all settings changes are discarded after each run.

#### DSP audio source selection

On fresh V1.03 settings, Menu 102's USB Out Select byte at settings
offset `0x1002` selects row 0 of the ARM table at `0xC0191848`. The three
rows are `01 01 01`, `01 01 04` and `01 01 03`, corresponding to AF, IF
and Detect. Task 15 loads the first byte at `0xC00BD6DE` during startup.
Task 16 reads it again at `0xC006B9AC` at tick 110. Both copies reach
`0x80000421` in the word store at `0xC001D33E`. Changing rows preserves
this byte. At tick 8, AF sends `[0x8320, 0x8011]` and IF or Detect sends
`[0x8320]`.

The DSP imports the selector at `0x11829D4D` and `0x118335B5`.
The [output helper](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/interrupt/helpers.rs)
at `0x11817800` runs three 24-tap FIR phases for source 1 with the
gate open. On the tested startup path both inputs to this helper are
silent even with nonzero RX words. In a [controlled test](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/interrupt/last.rs),
one impulse at the eight-sample input in B4 (`0x1183E498`) produces
91 nonzero TX words. The same impulse at the 24-sample mix in B6
(`0x1183E438`) produces 25. Both first appear two frames later.
The test writes these impulses directly to the DSP stack.

Source 6 dispatches through `0x1183E71C` to `0x11817990`,
which copies 24 samples from `0x118342D8`. The [impulse test](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/interrupt/audio/loopback.rs)
traces the third word of each six-word RX row through lane 4, a
32-tap filter and lane 6 to the first word of each four-word TX row.

The [ARM overlay test](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/DSP.md#compare-audio-routing-with-an-arm-edit)
changes only the first table byte to 6. The tagged frames produce
nonzero output both while the first packet waits and after the full
exchange. In the latter case the ARM stays at Home and the DSP service
counter advances from 15 to 27. The first two frames drain buffers
filled before the tagged input. TX here denotes the serial audio buffer.
The experiments do not establish a physical audio route or RF transmission.

#### DSP receive gates

The [receive probe](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/DSP.md#trace-the-receive-channels)
counts audio blocks from Home. Both runs begin at service count 15.
At +1 the control runs one silent block. The other run uses the same
input while acknowledging an ARM Monitor command. During the next
31 tagged blocks only the Monitor run delivers channel statuses to
the ARM. No timer ticks advance during these blocks.

Each channel call at `0x1180CE00` clears three buffers starting at
`0x1180D134`. Entering state 3 permits the channel to refill them.
The capture stage also checks a separate enable byte. The first
nonzero filtered sample can therefore arrive later than state 3.

| V1.03 observation | A | B |
| --- | --- | --- |
| State byte and first block in state 3 | `0x11834570`, +22 | `0x11834574`, +20 |
| Capture enable | `0x1182D1F6` | `0x1182D1F7` |
| Filtered buffer (24 floats) and first nonzero block | `0x1182D3C8`, +28 | `0x1182D428`, +20 |
| Mix buffer (8 floats) | `0x1182D388` | `0x1182D3A8` |
| Skip late mix clear | `0x11829DA5` | `0x11829DA6` |
| ARM level word → DSP copy | `0x80000D30` → `0x1182A228` | `0x80001130` → `0x1182A3A0` |

At tick 110 Monitor (scan code `04`) makes task 15 set
`0x80000479` and publish `81 08 0C 00`. DSP task 2 calls
`0x80004AC0`, which copies the four bytes at `0x80000478` to
`0x11829DA4`. The audio interrupt invokes `0x80005520` before
ARM IRQ 29. The A branch at `0x118082D2` now skips the clear at
`0x118082E8`. B still clears at `0x11808380`. The report counts
nonzero mix samples at frame end, after these decisions.

The [status builder](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/interrupt/link/status.rs)
at `0x80005B60` queues B's status at +20. At +21 the DSP publishes
`80 92 03 02 01 03` followed by 14 zero bytes at `0x80000080`.
A's status joins the queue at +22. Without an ARM read, B still
owns the mailbox at +32 and the ring counters at `0x1183EB64`
read `[5, 4, 1, 0]`. In the Monitor run, IRQ 30 lets task 15 read
B at +21 and A at +23. The task clears the shared busy bit and reads
the private channel byte at `0xC00D6F0A`. Both cursors reach 5.

**Receiver commands.** After +32, the [ARM continuation](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/peer/bridge/receiver.rs)
supplies a synthetic 144 MHz carrier at level 128. Sequence 13
(`81 08 0D 00`) is already pending when the next ADC completion
changes A's level word from `0x00008000` to `0x00018000`. B remains
at `0x0000007F`. The probe lets the ARM finish sampling before the DSP
services this command. The [command handler](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/interrupt/link/command.rs)
checks seven changed settings words at handoff. Sequences 14 through
29 change only the header. Sequence 19 carries one zero byte. Each
DSP INT9 and following audio interrupt result in an ARM IRQ 29.

**Retuning.** At +49 the channel state words are `0x000A0401` and
`0x010A0401`. Both reach state 3 at +63, restart the countdown at
+64 and return to state 3 at +88. The reset mask `0x01FF0000` clears
the filter histories while retaining the coefficients. At each
transition task 2 receives two status posts in one wakeup. The DSP
publishes A then B on separate audio interrupts. The ring at
`0x80009800` wraps after eight 20-byte slots. Sequence 8 uses slot 0
and retains its sequence number in the mailbox.

| After ARM acknowledgment | Sequence | Band | Ring counters at `0x1183EB64` |
| --- | ---: | --- | --- |
| +64 | 5 | A | `[7, 6, 1, 0]` |
| +65 | 6 | B | `[7, 7, 0, 0]` |
| +89 | 7 | A | `[1, 0, 1, 0]` |
| +90 | 8 | B | `[1, 1, 0, 0]` |

At +90 the two shared banks agree, the service counter is 105 and
the log cursor is `0x01E5`. The ARM has handled 30 command replies
and nine DSP messages since startup.

**Impulse response.** The ARM pauses after +90. The DSP runs twice
from that state, first with zeros and then with a single impulse.
A's byte at `0x1182A22A` opens the branch at `0x11806508` to the
Q15 converter at `0x11824200`. After retuning the polarity byte at
`0x1182D5AE` is 1. An impulse of `0x20000000` in zero-based RX word
42 at +91 produces seven zeros, −8191 and sixteen ones at `0x1183E3D8`.

The [filter wrapper](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/interrupt/middle/fir.rs)
at `0x11824160` retains 32 halfwords at `0x1182E530` and appends
24 new ones. The descriptor at `0x1182D60C` selects 17 coefficients
at `0x1183D1D8`. The symmetric FIR at `0x1181BEE0` pairs 16 samples
from each side of the centre, adds each pair in 16 bits and computes
four outputs per group. The guest adds `0x4000` before shifting right
by 15. The loop at `0x1180652E` takes indices 2, 5, …, 23 from
`0x1183E408` and stores eight halfwords at `0x1183E438`.

**Alignment assumption.** The two reverse `LDDW` addresses at
`0x1181BF2C` and `0x1181BF38` are four bytes past a doubleword
boundary. The centre `LDW` at `0x1181BF66` points two bytes past
a word boundary. [TI's instruction reference](https://www.ti.com/lit/ug/sprufe8b/sprufe8b.pdf#page=285)
requires alignment. The emulator treats these three sites specially,
reading the containing aligned unit and preserving the pointer's low bits.
The [scalar tests](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/interrupt/middle/fir/tests.rs)
check the result against the [symmetric filter calculation](https://www.ti.com/lit/ug/sprueb8b/sprueb8b.pdf#page=76).
Hardware behavior at those addresses is unverified.

In the tested mode, byte `0x1182E030` is zero and B11 is 255.
The [second filter](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/interrupt/middle/fir/short.rs)
at `0x11827560` takes descriptor `0x1182D634`. The helper at
`0x118266C0` keeps five samples at `0x1182E740` and appends the
eight decimated samples. The kernel at `0x1181CF60` applies six
coefficients from `0x1183D468` in two groups of four outputs.
It reuses `0x1183E3D8` for the eight new halfwords.

The [two paths](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/interrupt/middle/voice.rs)
use separate inputs. Both call `0x11828360` to convert signed Q15
to floats, then use the [biquad routine](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/interrupt/middle/biquad.rs)
at `0x118221C0`.

| Path | Samples | Processing |
| --- | --- | --- |
| Four samples | The conditional loop at `0x11806608` selects indices 1, 3, 5 and 7 of the six-tap output. | Descriptor `0x1182D644` selects five sections. The guest applies gain after filtering. |
| Band A audio | The eight halfwords at `0x1183E438` from the first decimator. | The guest applies gain and clamps both signs to the magnitude encoded by `0x3D813856`. Descriptor `0x1182D618` selects four sections, then `0x1182D624` selects an 80-tap FIR. |

The loop at `0x118068DA` scales the audio result into `0x1182D388`.
The final mixer and interleaver refill the drained TX bank. EDMA
reads that bank two blocks later. Across +91 through +122, stock
source 1 differs from silence in 558 words, all in column 0. The
first difference appears at +99, row 16. The [tests](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/interrupt/middle/voice/tests.rs)
use identity filters to isolate sample selection, gain and clipping.

**Closing and reopening.** The paired run continues from +90 while
the impulse tests use separate DSP copies. The [ARM receiver](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/peer/bridge/receiver.rs)
removes and restores the modeled carrier. Each transition publishes
`0x8108` before the ADC updates the squelch byte at `0x80000D32`.
The probe delivers INT9 after that update and checks both processors'
shared banks after the following audio interrupt and ARM IRQ 29.

| Transition | Sequence | ADC count at publication → next sample | A level word at publication → next sample | Gate at `0x80000479` |
| --- | ---: | --- | --- | ---: |
| Loss | 30 | 8 → 9 | `0x0001007F` → `0x0000007F` | 0 |
| Return | 31 | 4 → 5 | `0x00008000` → `0x00018000` | 1 |

Each ADC count starts at the corresponding signal change. The
emulator holds ARM timer ticks at 110 during these comparisons.
The original and reopened [impulse tests](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/DSP.md#check-carrier-loss-and-return)
give identical serial words. With the carrier absent, the channel
skips Q15 conversion, the mix buffer is silent and all TX words are zero.

**Continuous receive.** The [stepped receiver](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/DSP.md#step-the-dsp-receiver)
starts at +90, with the ARM still at tick 110. Each 24-row serial block
takes 0.5 ms at 48 kHz. The first full 20-block timer interval ends at
+110. The [timer model](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/devices.rs) reads
TIMER2 counter `0x01F0C010`, period `0x01F0C018` and compare 2
`0x01F0C068`. Compare 0 advances by 928,000 counts per tick. The
period is 9,280,000 counts. After tuning, the guest advances compare 2
by 464,000 counts, so one ADC completion occurs every ten blocks.
During tuning and scanning, the guest can request shorter intervals.
The phase relative to the physical serial clock remains unmeasured.

The [bridge](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/peer/bridge/commands/continuous.rs)
delivers a pending command to INT9 on its publication block. INT8
runs its callback and the ARM handles IRQ 29 before the next ADC
completion. Carrier loss at +91 starts the squelch delay. The impulse
at +151 enters while the gate is still open. Command 30 closes the gate
at +170 and the squelch byte changes at +180. Restoring the carrier at
+181 opens the gate at +220 and updates squelch at +230. From +90
through +270 the service counters at `0x80000148` and `0x11829D28`
advance from 105 to 285. The ARM advances from tick 110 to 119.

The band A mix buffer is zero when the gate closes. EDMA still
drains the banks last refilled at +168 and +169. Their 192 words
include 48 nonzero words. Later refills add 261 more before silence.
The first difference from the always-open control is at +172, row 17,
column 0. A second impulse at +239 matches the control for 32 blocks.
Only the control uses a separate DSP copy.

The [history test](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/peer/bridge/commands/continuous/tests.rs)
restarts the same experiment for each row and clears the indicated
arrays just before +170. All four runs drain the same two queued banks
byte for byte. The last nonzero word in each case is in column 0.

| Histories cleared, cumulative | Nonzero TX words from +170 through +190 | Last block and row |
| --- | ---: | --- |
| None | 309 | +183 row 4 |
| Mixer FIR, 87 words at `0x11834030` | 108 | +174 row 14 |
| Also the three-phase interpolator, 31 words at `0x11833B78` | 48 | +171 row 23 |
| Also the 32-tap FIR, 55 words at `0x11834400` | 48 | +171 row 23 |

The normal receiver preserves all three histories. These counts
describe serial data under the first FIR alignment assumption.
The analog audio route remains unverified.

### DSP in a running session

In [firmware mode](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/DSP.md#run-the-dsp-in-a-radio-session),
the ARM and C674x continue from the same startup exchange. The
[scheduler](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/peer/live.rs) services twenty
audio blocks per ARM timer tick and follows TIMER2 compare 2 for
receiver sampling. A timed block transfers 24 rows of six input and
four output words. It delivers at most one pending ARM command on
INT9 before INT8. A burst spans consecutive blocks.

The TH-D75 service manual (RA096 Rev.001, sheets 2-12 and 2-15)
shows X2002 supplying 12.288 MHz to the DSP on AHCLKX. At
`0x1181F720`, [V1.03 configures McASP](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/registration/mcasp.rs)
with `AHCLKXCTL=0`, `ACLKXCTL=0xA3`, `AFSXCTL=0x112` and
`XFMT=0x80F0`. A divider of four and two 32-bit slots give
12,288,000 ÷ 4 ÷ 2 ÷ 32 = 48,000 rows per second. There are three
input and two output serializers in parallel. The 10.8 kHz third IF
on B (manual pages 1-8 and 1-9) produces an 800 Hz CW beat in
[the guest](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/peer/tests/dsp/live/sideband.rs).
Physical pin timing and analog output levels remain unmeasured.

Band B's [paired filters](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/interrupt/middle/active/paired.rs)
use the same 24 input samples. On a full reset the first filter clears
79 history words in AM and 31 in SSB or CW. A bandwidth change can
branch to `0x1181E54C`, preserving the earlier history. The loops at
`0x1181E568` and `0x1181E5A6` clear two words per second-order section
at `0x1182A440` and `0x1182A7B0`. The [coefficient checks](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/interrupt/middle/biquad.rs)
compare the table address, sample count and section count before each cascade.

| Band B setting | First cascade | Second cascade |
| --- | ---: | ---: |
| SSB high cut, menu 120 | 6 or 7 | 4 |
| CW width, menu 121 | 3 to 6 | 4 |
| AM high cut, menu 122 at 3.0 kHz | 10 | 4 |
| AM high cut at 4.5, 6.0 or 7.5 kHz | 11 | 5 |

The [menu tests](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/peer/tests/dsp/live/sideband/filters.rs)
also check all seven pitches in menu 170. With the default 800 Hz
pitch and a serial tone 200 Hz above the IF, menu 171 switches the
beat from 1,000 to 600 Hz. These settings agree with the TH-D75
Operating Tips, sections 5.10.1 through 5.10.3.

The DSP command handler copies the ARM mailbox at `0x80000000` to
`0x11829C60`. Its audio callback must clear the busy bit in both
copies before the host delivers ARM IRQ 29. In the opposite direction,
[task 2](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/interrupt/resume/live.rs)
can consume several posts before blocking again. Its outgoing ring at
`0x80009800` has eight 20-byte rows. The emulator checks the linked
mailbox nodes and each row against the original post. The read and
write cursors wrap independently of the wire sequence byte. Publication
at `0x80000080` requires the ARM to clear the header on IRQ 30.

With the stock Battery Saver enabled, command `80 10` selects
`0x80005A20` and callback `0x80006D60`. The DSP follows a six-frame
countdown in `0x11834567`, updates the state at `0x80000130` and
queues a group 0 command `0x90`. While asleep it skips mixing and TX
refill. Input DMA and mailbox service continue. The wake path resets
the filters before normal output resumes.

The [MODE test](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/peer/tests/dsp/live.rs)
observes group 4 on band A and group 5 on band B. In the tested
channel mode, the guest reports `0xA7` with bytes `B8 0B`, then
`0xAD` with no payload on carrier acquisition. Removing the carrier
produces another `0xA7`. These are status messages. This test supplies
no encoded speech and establishes no voice decoding.

Menus 911 and 913 send group 1 command 6. The [DSP handler](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/interrupt/link/command.rs)
at `0x80003740` compares the five RX EQ level bytes at `0x8000045C`
and `0x11829D88` before copying 12 bytes. The callback at
`0x800064A0` requests a rebuild when a level changes. Bit 7 at
`0x118335A8` selects `0x1181F040`. The following reset consumes
mask `0x10` at `0x118335AC`. After mixing A and B, the DSP uses
the selected 80-tap FIR at `0x11833684` or the flat one at
`0x11833694`. The [dual-tone tests](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/peer/tests/dsp/fm/equalizer.rs)
measure the change in raw sample power at 0.4, 0.8, 1.6, 3.2 and 6.4 kHz.

Switching on FM Radio Mode from a fresh Home screen selects the
`0x80004B20` handler for group 1 command `0x10`. It copies 132 bytes
from `0x80000480` to `0x11829DAC`. The follow-up command `0x12`
selects `0x80003A40`, copies 164 bytes from `0x80000550` to
`0x11829E7C` and installs callback `0x80006E80`. The [live FM
test](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/peer/tests/dsp/live/fm.rs) observes
group 1 commands `0x90` and `0x92` with payload 1 on blocks +1886
and +1887. The payload returns to zero on +1986 and +2487 respectively.
Those numbers include two command completions before the timed input.

### DSP mailbox headers

Separate [interpreter calls](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/dsp/reset/engine/builders.rs)
start at the following V1.03 addresses. Each routine writes the group
in the low nibble of `0x80000080`, the command at `+1` and the length
at `+3`. The upper nibble, sequence at `+2` and payload at `+4` stay
untouched. Paired addresses correspond to groups 4 and 5 respectively.

| Entry | Group | Command | Payload bytes |
| --- | --- | --- | --- |
| `0x800055E0` | 0 | `0x80` | 1 |
| `0x80005B20` | 0 | `0x90` | 1 |
| `0x80005B60` | 0 | `0x92` | 2 |
| `0x80005560` | 1 | `0x90` | 1 |
| `0x80006860` | 1 | `0x92` | 1 |
| `0x80006760` | 3 | `0x91` | 4 |
| `0x80006560`, `0x800066A0` | 4, 5 | `0x90` | 1 |
| `0x800060A0`, `0x800060E0` | 4, 5 | `0xA0` | 1 |
| `0x80005CE0`, `0x80005D20` | 4, 5 | `0xA2` | 0 |
| `0x80005E60`, `0x80005EA0` | 4, 5 | `0xA4` | 1 |
| `0x80005BE0`, `0x80005C20` | 4, 5 | `0xA7` | 2 |
| `0x80005C60`, `0x80005CA0` | 4, 5 | `0xAD` | 0 |

These calls establish header contents in isolation. The
[first queued message](#first-queued-message) and
[publication experiment](#isolated-publication) exercise the first
builder with its caller. See the [runtime model](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/DSP.md#runtime-message-headers)
for how the emulator combines these fields with simulated events.

### Receive inputs

The [receiver model](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/reception.rs) supplies
noise on ADC channels 6 and 7 and signal strength on 8 and 9 via DMA
and IRQ 76. For an exact match in Hz it supplies the selected level.
For other frequencies the level is zero. Noise is modeled as
`max(127 − level, 0)`. The level scale is uncalibrated. During ordinary
ticks the modeled reply path uses four evenly spaced sampling interrupts.
The running DSP session follows the guest timer deadlines.
The firmware filters the inputs and controls squelch and scan timing.

| Observation | Band A | Band B |
| --- | --- | --- |
| Live receiver frequency (Hz, u32) | `0xC23E4E78` | `0xC23E4E9C` |
| Squelch state (byte ≥ 3 when open) | `0xC23E4744` | `0xC23E4754` |
| Scan mode (byte) | `0xC23E2046` | `0xC23E2056` |

Before the initial receiver transaction completes, the emulator reports
the panel targets at `0xC23E3700` and `0xC23E3728`. The live records
can still contain intermediate values at the first Home frame.

Observed scan modes are 0 for off, 1 for band, 2 for program, 3 for MHz,
4 for memory, 5 for call and 7 for linked groups. Bit 4 marks descending
direction. The guest can leave that bit set while idle. In the
[group scan replay](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/scenarios/group-scan.txt), reversing
mode 7 produced `0x17`. With group 0 linked only in slot 29 of menu 203,
V1.03 entered ordinary memory scan. With slot 28 alone it entered mode 7.
Menu 134 controls Priority Scan separately. During a
[priority check](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/scenarios/priority.txt), V1.03 can retune
receiver B before the front-panel frequency at `0xC23E3728` changes.
The [receiver tests](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/reception/tests.rs)
check for the return to the original frequency after the carrier clears.

The ARM routine at `0xC00A749E` unpacks ADC samples into 32-bit slots
at `0xC23E41E4`. The IC2029 schematic in the TH-D75 service manual
(RA096 Rev.001) maps channel 1 to VBAT, 4 to `CHG_TH`, 8 and 9 to the
A/B meters and 10 to VDCIN. On a fresh virtual radio, 120 gave a full battery
indicator and 170 could produce a charge warning. These values are
uncalibrated. The [peer](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/peer.rs) samples the
guest's stored values after DMA.

The ARM publishes receive tone requests at `0x80000C04` for band A and
`0x80001004` for band B. Byte 0 selects mode. Mode 1 reads the
CTCSS index at +1. Mode 2 reads the DCS index at +2. The byte at
+1 can remain nonzero after switching to DCS. A fresh guest selects
CTCSS index 8 and DCS index 0. **F → 8 → Up → Enter** increments
the selected index. DCS index 1 selects 025 (`0x006B7815`).

The DSP image contains two consecutive tone tables. File offset `0x48E40`
(shared address `0x80008E40`) holds 104 little-endian 32-bit words. Each
contains a 23-bit value whose low nine bits match the corresponding octal
DCS label at ARM address `0xC00057C8 + 40 × index`. All 104 words
have zero remainder on binary polynomial division by `0xC75`.
File offset `0x48FE0`
(shared address `0x80008FE0`) holds 50 little-endian 16-bit frequencies
in tenths of a Hz. These agree with the CTCSS labels at
`0xC0004FF8 + 40 × index`. Index 8 gives 88.5 Hz and DCS index 0 gives
023. The [host audio detector](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/DSP.md#try-the-tone-gate)
uses both tables for modeled replies. With DSP firmware,
[serial input tests](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/peer/tests/dsp/fm.rs)
exercise the guest detectors on both bands. An 88.5 Hz sine opens
CTCSS index 8, while 123 Hz leaves it closed. For DCS 023, the tested
input repeats `0x763813` low bit first at 134.4 symbols per second,
with a negative sample for a one bit. The DSP sends command `0x90`
in group 4 or 5. Payload 2 indicates acquisition. Opposite polarity
did not produce an acquisition in this test.

The [recording monitor](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/DSP.md#monitor-a-recording)
combines detected tones with the firmware's tuning, mode, call and
squelch state every 10 ms. Its WAV samples come from the local input.
The guest never receives encoded speech.

### UART inputs and controller status

The [UART input model](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/serial/input.rs)
raises IRQ 25 for UART0 and IRQ 53 for UART1. In V1.03 the handler at
`0xC00EFD48` fills separate 1,024-byte rings. The consumer at
`0xC00EFEDA` advances the read indices. Tests check ring wrap and byte
counts. These events exercise ARM handlers without establishing physical
timing, an external protocol or DSP behavior.

Enabling menu 930 starts an internal controller on UART2
(`0x01D0D000`). V1.03 requests PSC1 module 13 and transmits on DMA
channel 31. The [fixture](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/serial/controller.rs)
answers in memory via IRQ 61. The [Home comparison](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/PANEL.md#comparing-home-displays)
uses the guest-rendered connection indicator. The public UART byte
counters still refer to UART0 and UART1.

For shutdown and reconnection, the guest needs both the timer 5 wakeup
on IRQ 79 and elapsed time on its 64-bit counter at `0x01F0D010`.
The emulator latches both words on the low read. It uses the guest
divisor of `0x16A80` counts per millisecond and also advances on reads
so busy waits can finish between ticks.

### GPS input over the emulated UART

The [GPS model](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/serial/gps.rs) sends stationary
fixes or loss of fix to UART1. Task 17 handles DLE framing at
`0xC00A7F24`. Command `0xD3` passes the sentence to task 16. In the
working sequence RMC, GGA and GSA precede GSV, which triggers batch
processing at `0xC004D084`. Sending plain NMEA alone did not produce a
position in these tests. The fixed sky view and reserved bytes are
synthetic inputs.

The RMC handler at `0xC004D7D2` populates the record at `0xC23E5474`.
Latitude and longitude start at offsets 6 and 10. Each contains degrees,
minutes and a little-endian halfword of ten-thousandths of a minute.
The low two bits of byte 14 equal 1 for a valid fix. Bits 2 and 3 mark
south and west. Time conversion uses the quarter-hour index at
`0xC0C01083`, with 56 representing UTC. The [clock tests](https://github.com/swiftraccoon/thd75-fw/blob/main/emulator/thd75-emu/src/rtc.rs)
cover crossing a date boundary when generating the UTC timestamp.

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
