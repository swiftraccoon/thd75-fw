# Copyright (C) 2026 Swift Raccoon
# SPDX-License-Identifier: GPL-3.0-only

"""Tests for the read-only stage-0 FLDM SETUP equality probe."""

from __future__ import annotations

import json
from dataclasses import dataclass, field

import pytest
from stage0_input_probe import (
    CHECKBYTES_ADDRESS,
    DEFAULT_BAUD,
    FINAL_ZZZ_ADDRESS,
    USB1_BIT0_REGISTER,
    USB1_WINDOW_BASE,
    ProbeResult,
    Stage0ProbeError,
    _decode_setup_result,
    _parse_args,
    probe_stage0_inputs,
)

from thd75_fw.flash.commands import AckCode, Verb, response_verb_for
from thd75_fw.flash.handshake import CLEARTEXT_MAGIC, UNLOCK_REPLY
from thd75_fw.flash.protocol import Frame, build_frame, parse_frame
from thd75_fw.flash.segments import CHECKBYTES_D75_V103, FINAL_ZZZ_D75_V103

_FLASH_VERBS: frozenset[int] = frozenset(
    {
        int(Verb.BEGIN_TRANSFER),
        int(Verb.SEND_CHUNK),
        int(Verb.END_TRANSFER),
        int(Verb.VERIFY_SEGMENT),
        int(Verb.COMPLETE_UPDATE),
    },
)


@dataclass
class FakeStage0Loader:
    """In-memory FLDM loader answering the read-only probe sequence.

    SETUP_SEGMENT is answered by comparing the descriptor's ``$VA`` bytes with
    the fake memory at ``$SA+$VS``, exactly the equality-oracle semantics the
    probe relies on.
    """

    memory: dict[int, int] = field(default_factory=dict[int, int])
    target_payload: bytes = (
        (0x02).to_bytes(8, "little") + (0x02).to_bytes(8, "little") + b"\x00"
    )
    tx: bytearray = field(default_factory=bytearray)
    writes: list[bytes] = field(default_factory=list[bytes])
    verbs: list[int] = field(default_factory=list[int])
    baud_log: list[int] = field(default_factory=list[int])
    setup_requests: list[bytes] = field(default_factory=list[bytes])

    def _byte_at(self, address: int) -> int:
        return self.memory.get(address, 0xFF)

    def _queue_frame(self, verb: int, payload: bytes) -> None:
        frame = Frame(header=0, verb=verb, payload=payload)
        self.tx.extend(build_frame(frame, xor_key=0))

    def write(self, data: bytes) -> int:
        self.writes.append(bytes(data))
        if data == CLEARTEXT_MAGIC:
            self.tx.extend(UNLOCK_REPLY)
            return len(data)
        frame, trailing = parse_frame(bytes(data), xor_key=0)
        assert trailing == b""
        self.verbs.append(frame.verb)
        if frame.verb in (int(Verb.ENTER_PROGRAM), int(Verb.TIMED_SESSION)):
            self._queue_frame(int(AckCode.ACK), b"")
        elif frame.verb == int(Verb.QUERY_TARGET):
            self._queue_frame(response_verb_for(Verb.QUERY_TARGET), self.target_payload)
        elif frame.verb == int(Verb.BAUD_AND_ACK):
            self._queue_frame(int(AckCode.ACK), b"")
        elif frame.verb == int(Verb.SETUP_SEGMENT):
            self.setup_requests.append(bytes(frame.payload))
            descriptor = frame.payload
            start = int.from_bytes(descriptor[0:4], "little")
            version_start = int.from_bytes(descriptor[44:48], "little")
            version_length = int.from_bytes(descriptor[48:52], "little")
            candidate = descriptor[52 : 52 + version_length]
            current = bytes(
                self._byte_at(start + version_start + index)
                for index in range(version_length)
            )
            result = b"\x00" if current == candidate else b"\x01"
            self._queue_frame(response_verb_for(Verb.SETUP_SEGMENT), result)
        else:
            msg = f"unexpected verb 0x{frame.verb:02X}"
            raise AssertionError(msg)
        return len(data)

    def read(self, max_bytes: int) -> bytes:
        out = bytes(self.tx[:max_bytes])
        del self.tx[:max_bytes]
        return out

    def pending_input(self) -> int:
        return len(self.tx)

    def set_baud(self, baud: int) -> None:
        self.baud_log.append(baud)

    def discard_input(self) -> None:
        pass

    def close(self) -> None:
        pass


def _stock_memory() -> dict[int, int]:
    """Memory containing the exact stock FINAL_ZZZ, CHECKBYTES, and USB1 bytes."""
    memory: dict[int, int] = {}
    for offset, byte in enumerate(FINAL_ZZZ_D75_V103):
        memory[FINAL_ZZZ_ADDRESS + offset] = byte
    for offset, byte in enumerate(CHECKBYTES_D75_V103):
        memory[CHECKBYTES_ADDRESS + offset] = byte
    # USB1 bit0 register byte 0 = 0x03; window byte 0 = 0x80 (bit7 set);
    # window byte 3 = 0xAB is the assignment's byte-3 reconstruction target.
    memory[USB1_BIT0_REGISTER] = 0x03
    memory[USB1_WINDOW_BASE] = 0x80
    memory[USB1_WINDOW_BASE + 3] = 0xAB
    return memory


def _run(**kwargs: object) -> tuple[ProbeResult, FakeStage0Loader]:
    loader = FakeStage0Loader(memory=_stock_memory())
    result = probe_stage0_inputs(loader, **kwargs)  # type: ignore[arg-type]
    return result, loader


def test_final_zzz_match_is_one_shot_and_read_only() -> None:
    """The stock candidate matches once and no erase/write verb is sent."""
    result, loader = _run(reply_timeout=0.2, setup_timeout=0.2)
    final_zzz = result["final_zzz"]
    assert isinstance(final_zzz, dict)
    assert final_zzz["address"] == "0x60200040"
    assert final_zzz["candidate"] == FINAL_ZZZ_D75_V103.hex()
    assert final_zzz["reply"] == "00"
    assert final_zzz["matches"] is True
    assert result["read_only"] is True
    assert result["verbs_sent"] == [
        int(Verb.ENTER_PROGRAM),
        int(Verb.TIMED_SESSION),
        int(Verb.QUERY_TARGET),
        int(Verb.BAUD_AND_ACK),
        int(Verb.SETUP_SEGMENT),
    ]
    assert len(loader.setup_requests) == 1
    assert _FLASH_VERBS.isdisjoint(result["verbs_sent"])
    assert loader.baud_log == [DEFAULT_BAUD]
    assert result["unlock_reply"] == UNLOCK_REPLY.hex()


def test_final_zzz_mismatch_reports_one() -> None:
    """A non-stock 32-byte candidate reports SETUP mismatch status 1."""
    wrong = b"Z" * len(FINAL_ZZZ_D75_V103)
    result, _loader = _run(
        final_zzz_candidate=wrong,
        reply_timeout=0.2,
        setup_timeout=0.2,
    )
    final_zzz = result["final_zzz"]
    assert isinstance(final_zzz, dict)
    assert final_zzz["candidate"] == wrong.hex()
    assert final_zzz["reply"] == "01"
    assert final_zzz["matches"] is False


def test_checkbytes_optional_compare() -> None:
    """CHECKBYTES is omitted unless a candidate is supplied, then reports 00."""
    without, _loader = _run(reply_timeout=0.2, setup_timeout=0.2)
    assert without["checkbytes"] is None

    with_checkbytes, loader = _run(
        checkbytes_candidate=CHECKBYTES_D75_V103,
        reply_timeout=0.2,
        setup_timeout=0.2,
    )
    evidence = with_checkbytes["checkbytes"]
    assert isinstance(evidence, dict)
    assert evidence["address"] == "0x60200062"
    assert evidence["candidate"] == CHECKBYTES_D75_V103.hex()
    assert evidence["reply"] == "00"
    assert evidence["result"] == 0
    assert len(loader.setup_requests) == 2  # FINAL_ZZZ + CHECKBYTES


def test_usb1_byte_reconstruction_and_gate_bits() -> None:
    """The 0x00..0xFF sweeps recover both bytes and derive the gate bits."""
    result, _loader = _run(
        usb1=True,
        reply_timeout=0.2,
        setup_timeout=0.2,
    )
    usb1 = result["usb1"]
    assert isinstance(usb1, dict)
    registers = usb1["registers"]
    assert isinstance(registers, list)

    bit0_register = registers[0]
    assert isinstance(bit0_register, dict)
    assert bit0_register["address"] == "0x1E26048"
    assert bit0_register["byte_index"] == 0
    assert bit0_register["compare_address"] == "0x1E26048"
    assert bit0_register["byte"] == 0x03
    assert len(bit0_register["candidates"]) == 256
    assert bit0_register["candidates"][0x03]["candidate"] == "03"
    assert bit0_register["candidates"][0x03]["reply"] == "00"
    assert bit0_register["candidates"][0x02]["reply"] == "01"

    window_byte3 = registers[1]
    assert isinstance(window_byte3, dict)
    assert window_byte3["address"] == "0x1E26020"
    assert window_byte3["byte_index"] == 3
    assert window_byte3["compare_address"] == "0x1E26023"
    assert window_byte3["byte"] == 0xAB
    assert window_byte3["candidates"][0xAB]["reply"] == "00"

    window_byte0 = registers[2]
    assert isinstance(window_byte0, dict)
    assert window_byte0["byte_index"] == 0
    assert window_byte0["byte"] == 0x80

    gate_bits = usb1["gate_bits"]
    assert isinstance(gate_bits, dict)
    assert gate_bits["usb1_1e26048_bit0"] is True
    assert gate_bits["usb1_1e26020_bit7"] is True

    # Every SETUP evidence row carries address/candidate/reply.
    for register in registers:
        assert isinstance(register, dict)
        for candidate in register["candidates"]:
            assert set(candidate) == {
                "address",
                "compare_address",
                "candidate",
                "reply",
                "result",
            }


def test_reconstruction_is_deterministic() -> None:
    """Identical fake memory produces byte-identical JSON evidence."""
    first, _loader = _run(
        usb1=True,
        checkbytes_candidate=CHECKBYTES_D75_V103,
        reply_timeout=0.2,
        setup_timeout=0.2,
    )
    second, _loader = _run(
        usb1=True,
        checkbytes_candidate=CHECKBYTES_D75_V103,
        reply_timeout=0.2,
        setup_timeout=0.2,
    )
    assert json.dumps(first, sort_keys=True) == json.dumps(second, sort_keys=True)


def test_bad_setup_payload_is_rejected() -> None:
    """SETUP must return exactly one byte 0 or 1."""
    assert _decode_setup_result(b"\x00", step="SETUP") == 0
    assert _decode_setup_result(b"\x01", step="SETUP") == 1
    with pytest.raises(Stage0ProbeError):
        _ = _decode_setup_result(b"\x02", step="SETUP")
    with pytest.raises(Stage0ProbeError):
        _ = _decode_setup_result(b"", step="SETUP")


def test_cli_defaults() -> None:
    """CLI defaults use 576000 baud and the stock FINAL_ZZZ candidate."""
    args = _parse_args(["--port", "/dev/ttyACM0", "--json"])
    assert args.port == "/dev/ttyACM0"
    assert args.baud == 576000
    assert args.final_zzz_candidate == FINAL_ZZZ_D75_V103.hex()
    assert args.usb1 is False
    assert args.json is True
    assert args.checkbytes_candidate is None
