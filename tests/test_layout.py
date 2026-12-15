# Copyright (C) 2026 Swift Raccoon
# SPDX-License-Identifier: GPL-3.0-only

"""Exercise the read-only section report through the extractor's CLI."""

from __future__ import annotations

import sys
from pathlib import Path
from typing import TYPE_CHECKING

import pytest

from thd75_fw import _layout, cli

if TYPE_CHECKING:
    from collections.abc import Callable

    from _pytest.capture import CaptureFixture
    from _pytest.monkeypatch import MonkeyPatch

    from tests.conftest import IntelHexRecordBuilder

    EncryptResource = Callable[[list[tuple[bytes, list[bytes]]]], str]

_REAL_EXE = Path(__file__).resolve().parents[1] / "ref/TH-D75_V103_E/TH-D75_V103_e.exe"


def _inspect(monkeypatch: MonkeyPatch, tmp_path: Path, text: str) -> None:
    source = tmp_path / "private-resource.txt"
    _ = source.write_text(text, encoding="utf-8")
    monkeypatch.chdir(tmp_path)
    monkeypatch.setattr(
        sys, "argv", ["thd75-extract", "--layout", "--resource", str(source)]
    )
    cli.main_extract()


def test_file_spans_include_gaps_while_lengths_come_from_metadata(
    tmp_path: Path,
    monkeypatch: MonkeyPatch,
    capsys: CaptureFixture[str],
    encrypt_resource: EncryptResource,
    intel_hex_record: IntelHexRecordBuilder,
) -> None:
    eof = intel_hex_record(0, 0, 1)
    text = encrypt_resource(
        [
            (b";private-comment", []),
            (b"$SA=0x60600000", []),
            (b"$DL=4", []),
            (b"$EL=0x10", []),
            (b"$CL=16", [intel_hex_record(4, 12, 0, b"TEST") + eof]),
            (b"$SA=0x60200000", [intel_hex_record(100, 0, 0, b"\xff" * 100) + eof]),
            (b"$SA=0x60200062", []),
            (b"$EL=0", []),
            (b"$CL=0", [intel_hex_record(2, 0, 0, b"AB") + eof]),
            (b"$SA=0x60200040", [intel_hex_record(32, 0, 0, bytes(32)) + eof]),
            (b"$SA=0x60200064", [intel_hex_record(1, 0, 0, b"X") + eof]),
        ]
    )
    _inspect(monkeypatch, tmp_path, text)
    out, err = capsys.readouterr()
    assert not err
    assert "private" not in out
    assert "TEST" not in out
    assert str(tmp_path) not in out
    assert [p.name for p in tmp_path.iterdir()] == ["private-resource.txt"]
    assert out.index("IMAGE_DATA") < out.index("FIRMWARE")
    compact = " ".join(out.split())
    assert "IMAGE_DATA 0x00600000 16 4 16 16" in compact
    assert "CHECKBYTES 0x00200062 2 - 0 0" in compact
    assert "UNKNOWN_00200064 0x00200064 1 - - -" in compact
    assert out.count(" and ") == 2
    assert "FIRMWARE and CHECKBYTES  [0x00200062, 0x00200064)" in out
    assert "FIRMWARE and FINAL_ZZZ  [0x00200040, 0x00200060)" in out
    assert "Runtime copy unknown" in out
    assert "V1.03" not in out


@pytest.mark.parametrize(
    ("fields", "reason"),
    [
        ([b"$DL=1"], "$SA"),
        ([b"$SA=0x60200000", b"$SA=0x60600000"], "repeats $SA"),
        ([b"$SA=0x60200000", b"$EL=0", b"$EL=1"], "repeats $EL"),
        ([b"$SA=0x60200000", b"$CL=private"], "invalid $CL"),
        ([b"$SA=0x60200000", b"$DL=9"], "more transfer bytes"),
        ([b"$SA=0x60200000", b"$EL=0x100000000"], "out-of-range $EL"),
        ([b"$SA=0x61ffffff"], "out-of-range file span"),
        ([b"$SA=12"], "NOR range"),
    ],
)
def test_bad_descriptor_is_rejected(
    fields: list[bytes],
    reason: str,
    encrypt_resource: EncryptResource,
    intel_hex_record: IntelHexRecordBuilder,
) -> None:
    records = intel_hex_record(2, 0, 0, b"xy") + intel_hex_record(0, 0, 1)
    blocks: list[tuple[bytes, list[bytes]]] = [(tag, []) for tag in fields[:-1]]
    blocks.append((fields[-1], [records]))
    text = encrypt_resource(blocks)
    with pytest.raises(ValueError, match=r".+") as exc:
        _ = _layout.render_layout(
            text, stock_sha256=cli._OFFICIAL_V103_PLAINTEXT_KEX_SHA256
        )
    assert reason in str(exc.value)
    assert "private" not in str(exc.value)


def test_rejects_duplicate_blocks_and_damaged_data(
    tmp_path: Path,
    monkeypatch: MonkeyPatch,
    capsys: CaptureFixture[str],
    encrypt_resource: EncryptResource,
    intel_hex_record: IntelHexRecordBuilder,
) -> None:
    records = intel_hex_record(2, 0, 0, b"xy") + intel_hex_record(0, 0, 1)
    first = (b"$SA=0x60200000", [records])
    for text, reason in [
        ("", "No firmware sections"),
        ("$private", "Cannot decode"),
        (encrypt_resource([first, first]), "same $SA"),
        (
            encrypt_resource([first, (b"$SA=0x60200062", [records[:-1]])]),
            "invalid Intel HEX",
        ),
    ]:
        with pytest.raises(SystemExit) as exc:
            _inspect(monkeypatch, tmp_path, text)
        out, err = capsys.readouterr()
        assert exc.value.code == 1
        assert not out
        assert reason in err
        assert "private" not in err


@pytest.mark.parametrize(
    "options",
    [
        [],
        ["input.exe"],
        ["--layout"],
        ["input.exe", "out", "--layout"],
        ["input.exe", "--layout", "--verify", "ref"],
        ["input.exe", "--layout", "--section", "FIRMWARE"],
    ],
)
def test_layout_argument_errors(monkeypatch: MonkeyPatch, options: list[str]) -> None:
    monkeypatch.setattr(sys, "argv", ["thd75-extract", *options])
    with pytest.raises(SystemExit) as exc:
        cli.main_extract()
    assert exc.value.code == 2


@pytest.mark.slow
@pytest.mark.skipif(not _REAL_EXE.is_file(), reason="local V1.03 updater absent")
def test_stock_layout(
    monkeypatch: MonkeyPatch, capsys: CaptureFixture[str], tmp_path: Path
) -> None:
    monkeypatch.chdir(tmp_path)
    monkeypatch.setattr(sys, "argv", ["thd75-extract", str(_REAL_EXE), "--layout"])
    cli.main_extract()
    out, err = capsys.readouterr()
    assert not err
    assert not list(tmp_path.iterdir())
    assert str(_REAL_EXE) not in out
    assert "TH-D75 V1.03 stock resource" in out
    compact = " ".join(out.split())
    assert "IMAGE_DATA 0x00600000 393,216 360,448 393,216 393,216" in compact
    assert "FONT_DATA 0x01500000 786,432 753,664 786,432 786,432" in compact
    assert "FIRMWARE and CHECKBYTES" in out
    assert "FIRMWARE and FINAL_ZZZ" in out
    assert "[0xC0280000, 0xC0300000)  524,288 bytes" in out
    assert "unmeasured" in out
