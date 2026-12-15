# Copyright (C) 2026 Swift Raccoon
# SPDX-License-Identifier: GPL-3.0-only

"""Offline layout of an updater resource, in the updater's block order."""

from __future__ import annotations

import hashlib
import re
from dataclasses import dataclass
from itertools import combinations

from . import intel_hex, kex
from .flash.segments import NOR_CPU_WINDOW_END
from .sections import FLASH_BASE, FlashAddress, name_for_address

_MAX_U32 = 0xFFFF_FFFF
_STOCK_COPY_SIZE = 0x30_0000
_DDR_BASE = 0xC000_0000


@dataclass(frozen=True, slots=True)
class _Section:
    address: int
    size: int
    transfer: int | None
    erase: int | None
    checksum: int | None

    @property
    def name(self) -> str:
        return name_for_address(FlashAddress(self.address - FLASH_BASE))

    @property
    def end(self) -> int:
        return self.address + self.size


def _fields(block: kex.KexBlock, index: int) -> dict[bytes, int]:
    """Keep missing lengths distinct from explicit zero-length operations."""
    fields: dict[bytes, int] = {}
    for raw in block.metadata:
        tag, sep, value = raw.strip().partition(b"=")
        if tag not in (b"$SA", b"$DL", b"$EL", b"$CL"):
            continue
        label = tag.decode("ascii")
        if tag in fields:
            msg = f"Block {index} repeats {label}"
            raise ValueError(msg)
        value = value.strip()
        if not sep or not re.fullmatch(rb"0x[0-9a-fA-F]+|[0-9]+", value):
            msg = f"Block {index} has an invalid {label}"
            raise ValueError(msg)
        number = int(value, 16 if value.startswith(b"0x") else 10)
        if number > _MAX_U32:
            msg = f"Block {index} has an out-of-range {label}"
            raise ValueError(msg)
        fields[tag] = number
    return fields


def _section(block: kex.KexBlock, index: int) -> _Section:
    fields = _fields(block, index)
    address = fields.get(b"$SA")
    if address is None or not FLASH_BASE <= address < NOR_CPU_WINDOW_END:
        msg = f"Block {index} needs a physical $SA in the TH-D75 NOR range"
        raise ValueError(msg)
    parsed = intel_hex.parse(block.records)
    if parsed.errors and not kex.is_d75_v103_nonstandard_overlay_stream(
        block_index=index, physical_address=address, records=block.records
    ):
        msg = f"Block {index} has invalid Intel HEX records"
        raise ValueError(msg)
    row = _Section(
        address,
        len(parsed.data),
        fields.get(b"$DL"),
        fields.get(b"$EL"),
        fields.get(b"$CL"),
    )
    if not row.size or row.end > NOR_CPU_WINDOW_END:
        msg = f"Block {index} has an empty or out-of-range file span"
        raise ValueError(msg)
    if row.transfer is not None and row.transfer > row.size:
        msg = f"Block {index} declares more transfer bytes than its file contains"
        raise ValueError(msg)
    return row


def _length(count: int | None) -> str:
    return "-" if count is None else f"{count:,}"


def _table(rows: list[_Section]) -> list[str]:
    lines = [
        "Byte counts in resource order. NOR offsets are relative to 0x60000000.",
        "A dash means the length is absent.",
        "",
        f"{'Section':<16} {'NOR offset':>10} {'File':>12} {'Transfer':>12} {'Erase':>12} {'Checksum':>12}",
    ]
    lines.extend(
        f"{row.name:<16} 0x{row.address - FLASH_BASE:08X} {row.size:>12,} "
        f"{_length(row.transfer):>12} {_length(row.erase):>12} {_length(row.checksum):>12}"
        for row in rows
    )
    overlaps: list[str] = []
    for first, second in combinations(rows, 2):
        start = max(first.address, second.address)
        end = min(first.end, second.end)
        if start < end:
            overlaps.append(
                f"  {first.name} and {second.name}  "
                f"[0x{start - FLASH_BASE:08X}, 0x{end - FLASH_BASE:08X})  {end - start:,} bytes"
            )
    lines.extend(
        ["", "File overlaps in NOR offsets (end excluded)", *(overlaps or ["  None"])]
    )
    return lines


def render_layout(resource_text: str, *, stock_sha256: str) -> str:
    """Validate a whole resource and report sizes without paths or payloads."""
    try:
        model = kex.parse_encrypted_resource(resource_text)
    except ValueError:
        # The diagnostic from the line decoder can contain the source line.
        msg = "Cannot decode the encrypted updater resource"
        raise ValueError(msg) from None
    rows = [_section(block, i) for i, block in enumerate(model.blocks)]
    if not rows:
        msg = "No firmware sections found"
        raise ValueError(msg)
    if len({row.address for row in rows}) != len(rows):
        msg = "Multiple blocks have the same $SA"
        raise ValueError(msg)

    # Render the original metadata bytes. Decoding comments as ASCII first
    # can change the identity of an otherwise identical stock resource.
    stock = hashlib.sha256(kex.render(model)).hexdigest() == stock_sha256
    title = "TH-D75 V1.03 stock resource" if stock else "Unrecognized resource"
    lines = [title, *_table(rows), ""]
    if stock:
        firmware = next(row for row in rows if row.name == "FIRMWARE")
        lines.extend(
            [
                "Main image copy for Boot Program V1.01.00 (end excluded)",
                f"  DDR [0x{_DDR_BASE:08X}, 0x{_DDR_BASE + _STOCK_COPY_SIZE:08X})  {_STOCK_COPY_SIZE:,} bytes",
                (
                    f"  Outside the file [0x{_DDR_BASE + firmware.size:08X}, 0x{_DDR_BASE + _STOCK_COPY_SIZE:08X})  "
                    f"{_STOCK_COPY_SIZE - firmware.size:,} bytes"
                ),
                "  The physical contents of this extra range are unmeasured.",
            ]
        )
    else:
        lines.append(
            "Runtime copy unknown. Section names are inferred from NOR offsets."
        )
    return "\n".join(lines)
