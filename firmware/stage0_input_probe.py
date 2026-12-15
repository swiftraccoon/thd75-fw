#!/usr/bin/env python3
# Copyright (C) 2026 Swift Raccoon
# SPDX-License-Identifier: GPL-3.0-only

r"""Read-only TH-D75 stage-0 input probe over the FLDM SETUP equality oracle.

The Boot Program V1.01.00 gate consumes three runtime inputs before choosing
the valid main image or the invalid FLDM loader:

* 32 exact bytes at NOR ``0x60200040`` (the FINAL_ZZZ marker),
* USB1 ``0x1E26048`` bit 0,
* USB1 ``0x1E26020`` bit 7 (or the I2C probe result).

This checkout tool performs a cleartext ``FPROMOD`` unlock at 576000 baud,
sends the official post-unlock order ENTER_PROGRAM -> TIMED_SESSION ->
QUERY_TARGET -> BAUD_AND_ACK, and then uses SETUP_SEGMENT (0x40) as a pure
equality oracle: a descriptor whose ``$VL`` bytes at ``$SA+$VS`` equal the
``$VA`` candidate returns status ``0``; a mismatch returns ``1``.

It sends no BEGIN_TRANSFER, SEND_CHUNK, END_TRANSFER, VERIFY_SEGMENT, or
COMPLETE_UPDATE verb. SETUP itself is not proven nonmutating on the target
loader, so disconnect USB and fully power-cycle the radio after every run.

The FINAL_ZZZ compare is one SETUP request. USB1 byte reconstruction sweeps
candidates ``0x00..0xFF`` one byte at a time, which is deliberately slow and
opt-in (``--usb1``). CHECKBYTES is optional and is not a stage-0 criterion;
it is retained only as reference evidence.

Usage::

    firmware/stage0_input_probe.py --port /dev/ttyACM0 --json
    firmware/stage0_input_probe.py --port /dev/ttyACM0 --usb1 \\
        --final-zzz-candidate 5a5a7a6f2e2e282d5f2d20292045582d3532313020323032322d30372d323000
"""

from __future__ import annotations

import argparse
import json
import sys
import time
from collections import deque
from dataclasses import dataclass
from typing import TYPE_CHECKING, Final, TypedDict, cast

from thd75_fw.flash.commands import AckCode, Verb, response_verb_for
from thd75_fw.flash.handshake import perform_cleartext_unlock
from thd75_fw.flash.protocol import Frame, ResponseReader, build_frame
from thd75_fw.flash.segments import (
    CHECKBYTES_D75_V103,
    FINAL_ZZZ_D75_V103,
    STOCK_TARGET_TYPE_MASK_D75_V103,
    SegmentDescriptor,
)
from thd75_fw.flash.serial_io import SerialIO
from thd75_fw.flash.session import decode_target_info

if TYPE_CHECKING:
    from collections.abc import Sequence

#: The hardware-proven cleartext-unlock and SETUP line rate.
DEFAULT_BAUD: Final[int] = 576_000

#: NOR address the Boot Program compares against FINAL_ZZZ rodata.
FINAL_ZZZ_ADDRESS: Final[int] = 0x6020_0040

#: NOR address of the optional CHECKBYTES overlay.
CHECKBYTES_ADDRESS: Final[int] = 0x6020_0062

#: USB1 register-window base read by ``boot_validity_check``.
USB1_WINDOW_BASE: Final[int] = 0x1E26_020

#: USB1 register whose bit 0 is required by the gate.
USB1_BIT0_REGISTER: Final[int] = 0x1E26_048

#: SETUP descriptor fixed fields from the hardware-proven calibration control.
_SETUP_DATA_LENGTH_MIN: Final[int] = 2
_SETUP_CHECKSUM_WAIT_SECONDS: Final[int] = 10
_RESPONSE_READ_CEILING: Final[int] = 4096

#: Verbs this tool may send. No erase/write/finalize verb is in this set.
_READ_ONLY_VERBS: Final[frozenset[int]] = frozenset(
    {
        int(Verb.ENTER_PROGRAM),
        int(Verb.TIMED_SESSION),
        int(Verb.QUERY_TARGET),
        int(Verb.BAUD_AND_ACK),
        int(Verb.SETUP_SEGMENT),
    },
)


class Stage0ProbeError(RuntimeError):
    """A stage-0 probe step failed before all evidence was collected."""

    def __init__(self, *, step: str, cause: str) -> None:
        """Record the failed probe step and its cause."""
        self.step = step
        self.cause = cause
        super().__init__(f"{step}: {cause}")


class SetupReplyJson(TypedDict):
    """JSON-safe SETUP equality evidence."""

    address: str
    compare_address: str
    candidate: str
    reply: str
    result: int


class ByteEvidence(TypedDict):
    """JSON-safe reconstruction of one register byte."""

    address: str
    byte_index: int
    compare_address: str
    byte: int | None
    matches: list[str]
    candidates: list[SetupReplyJson]


class GateBits(TypedDict):
    """USB1 gate bits derived from measured bytes."""

    usb1_1e26048_bit0: bool | None
    usb1_1e26020_bit7: bool | None


class Usb1Evidence(TypedDict):
    """USB1 byte evidence and gate bits."""

    registers: list[ByteEvidence]
    gate_bits: GateBits


class TargetEvidence(TypedDict):
    """QUERY_TARGET payload evidence."""

    raw_payload: str
    target_mask_bytes: str
    opaque_bytes_8_15: str
    trailing_status: int
    d75_mismatch_reasons: list[str]


class FinalZzzEvidence(TypedDict):
    """FINAL_ZZZ equality evidence."""

    address: str
    compare_address: str
    candidate: str
    reply: str
    result: int
    expected: str
    matches: bool


class ProbeResult(TypedDict):
    """Complete JSON-safe stage-0 probe result."""

    baud: int
    unlock_reply: str
    target: TargetEvidence
    final_zzz: FinalZzzEvidence
    checkbytes: SetupReplyJson | None
    usb1: Usb1Evidence | None
    verbs_sent: list[int]
    read_only: bool


@dataclass(frozen=True, slots=True)
class SetupReply:
    """One SETUP equality result, preserving address/candidate/reply."""

    address: int
    compare_address: int
    candidate: bytes
    reply: bytes
    result: int

    def to_json(self) -> SetupReplyJson:
        """Render the evidence fields as JSON-safe values."""
        return {
            "address": f"0x{self.address:X}",
            "compare_address": f"0x{self.compare_address:X}",
            "candidate": self.candidate.hex(),
            "reply": self.reply.hex(),
            "result": self.result,
        }


def _parse_hex_bytes(text: str) -> bytes:
    """Parse a hex byte string, accepting spaces, commas, and ``0x`` prefixes."""
    cleaned = text.strip().replace(" ", "").replace(",", "").replace("0x", "")
    if not cleaned:
        msg = "hex byte string is empty"
        raise ValueError(msg)
    if len(cleaned) % 2:
        msg = f"hex byte string has an odd number of digits: {text!r}"
        raise ValueError(msg)
    try:
        return bytes.fromhex(cleaned)
    except ValueError as exc:
        msg = f"invalid hex byte string {text!r}: {exc}"
        raise ValueError(msg) from exc


def _oracle_descriptor(
    address: int,
    candidate: bytes,
    *,
    version_start_offset: int = 0,
) -> SegmentDescriptor:
    """Build the exact SETUP equality descriptor for ``candidate``.

    ``$DL`` is at least the proven calibration control's two bytes and otherwise
    the candidate length; ``$EL`` and both checksum lengths are zero so the
    loader's optional checksum comparison is skipped. ``$VL`` always equals the
    serialized ``$VA`` byte count.
    """
    if not candidate:
        msg = "SETUP equality candidate must not be empty"
        raise ValueError(msg)
    return SegmentDescriptor(
        flash_start_addr=address,
        data_length=max(_SETUP_DATA_LENGTH_MIN, len(candidate)),
        erase_length=0,
        target_type_mask=STOCK_TARGET_TYPE_MASK_D75_V103,
        erase_wait_seconds=0,
        expected_before_checksum=0,
        expected_after_checksum=0,
        checksum_start_offset=0,
        checksum_length=0,
        checksum_wait_seconds=_SETUP_CHECKSUM_WAIT_SECONDS,
        version_start_offset=version_start_offset,
        version_length=len(candidate),
        version_check_bytes=candidate,
    )


def _send_frame(
    transport: object,
    frame: Frame,
    *,
    xor_key: int,
) -> None:
    """Serialize and write one frame, requiring a complete transport write."""
    wire = build_frame(frame, xor_key=xor_key)
    written = transport.write(wire)  # type: ignore[attr-defined]
    if written != len(wire):
        msg = f"short transport write: sent {written} of {len(wire)} bytes"
        raise Stage0ProbeError(step="TRANSPORT_WRITE", cause=msg)


def _read_response(
    transport: object,
    reader: ResponseReader,
    pending: deque[Frame | object],
    *,
    timeout_seconds: float,
) -> Frame | object:
    """Read one complete response, or raise on a bounded timeout."""
    if pending:
        return pending.popleft()
    deadline = time.monotonic() + timeout_seconds
    while time.monotonic() < deadline:
        want = min(max(1, reader.bytes_needed()), _RESPONSE_READ_CEILING)
        chunk = cast("bytes", transport.read(want))  # type: ignore[attr-defined]
        if chunk:
            ready = reader.feed(chunk)
            if ready:
                pending.extend(ready)
                return pending.popleft()
    msg = f"no response within {timeout_seconds:g}s"
    raise Stage0ProbeError(step="RESPONSE_READ", cause=msg)


def _is_ack(response: Frame | object) -> bool:
    """Accept both framed and bare ACK forms."""
    if isinstance(response, Frame):
        return response.verb == int(AckCode.ACK) and not response.payload
    return getattr(response, "code", None) == AckCode.ACK


@dataclass(slots=True)
class ProbeSession:
    """Shared transport, parser, XOR key, and timeout state for probes."""

    transport: object
    reader: ResponseReader
    pending: deque[Frame | object]
    xor_key: int
    reply_timeout: float
    setup_timeout: float


def _send_and_expect_ack(
    session: ProbeSession,
    verb: Verb,
    payload: bytes,
    step: str,
) -> None:
    """Send one verb and require the loader's positive acknowledgement."""
    _send_frame(
        session.transport,
        Frame(header=0, verb=int(verb), payload=payload),
        xor_key=session.xor_key,
    )
    response = _read_response(
        session.transport,
        session.reader,
        session.pending,
        timeout_seconds=session.reply_timeout,
    )
    if _is_ack(response):
        return
    raise Stage0ProbeError(step=step, cause=f"expected ACK, got {response!r}")


def _send_and_expect_framed(
    session: ProbeSession,
    verb: Verb,
    payload: bytes,
    step: str,
) -> bytes:
    """Send one verb and return the payload of its framed reply."""
    _send_frame(
        session.transport,
        Frame(header=0, verb=int(verb), payload=payload),
        xor_key=session.xor_key,
    )
    response = _read_response(
        session.transport,
        session.reader,
        session.pending,
        timeout_seconds=session.reply_timeout,
    )
    if not isinstance(response, Frame):
        raise Stage0ProbeError(
            step=step,
            cause=f"expected framed response, got {response!r}",
        )
    if response.verb != response_verb_for(verb):
        raise Stage0ProbeError(
            step=step,
            cause=f"unexpected response verb 0x{response.verb:02X}",
        )
    return response.payload


def _decode_setup_result(payload: bytes, *, step: str) -> int:
    """Require SETUP's one-byte equality decision: 0 current, 1 mismatch."""
    if len(payload) != 1 or payload[0] not in (0, 1):
        rendered = payload.hex(" ") or "<empty>"
        raise Stage0ProbeError(
            step=step,
            cause=(
                "loader SETUP result must be one byte 0 (current) or 1 "
                f"(update required), got {rendered}"
            ),
        )
    return payload[0]


def _setup_probe(
    session: ProbeSession,
    address: int,
    candidate: bytes,
    version_start_offset: int,
    step: str,
) -> SetupReply:
    """Run one SETUP equality request and retain its raw reply byte."""
    descriptor = _oracle_descriptor(
        address,
        candidate,
        version_start_offset=version_start_offset,
    )
    payload = _send_and_expect_framed(
        session,
        Verb.SETUP_SEGMENT,
        descriptor.to_recovery_wire(),
        step,
    )
    result = _decode_setup_result(payload, step=step)
    return SetupReply(
        address=address,
        compare_address=address + version_start_offset,
        candidate=candidate,
        reply=payload,
        result=result,
    )


def _reconstruct_byte(
    session: ProbeSession,
    address: int,
    byte_index: int,
) -> ByteEvidence:
    """Sweep ``$VL=1`` candidates 0x00..0xFF to recover one register byte."""
    probes: list[SetupReply] = []
    matches: list[int] = []
    for candidate_value in range(0x100):
        probe = _setup_probe(
            session,
            address,
            bytes((candidate_value,)),
            byte_index,
            f"USB1_BYTE[{address:#X}:{byte_index}][0x{candidate_value:02X}]",
        )
        probes.append(probe)
        if probe.result == 0:
            matches.append(candidate_value)
    byte = matches[0] if len(matches) == 1 else None
    return {
        "address": f"0x{address:X}",
        "byte_index": byte_index,
        "compare_address": f"0x{address + byte_index:X}",
        "byte": byte,
        "matches": [f"0x{value:02X}" for value in matches],
        "candidates": [probe.to_json() for probe in probes],
    }


def probe_stage0_inputs(  # noqa: PLR0913
    transport: object,
    *,
    baud: int = DEFAULT_BAUD,
    final_zzz_candidate: bytes = FINAL_ZZZ_D75_V103,
    usb1: bool = False,
    checkbytes_candidate: bytes | None = None,
    reply_timeout: float = 2.0,
    setup_timeout: float = 10.0,
) -> ProbeResult:
    """Run the read-only stage-0 input probe and return JSON-safe evidence.

    Args:
        transport: Any object implementing ``SerialIO``'s write/read/set_baud/
            discard_input contract.
        baud: Line rate; 576000 is the hardware-proven cleartext path.
        final_zzz_candidate: Exactly 32 bytes compared at ``0x60200040``.
        usb1: When true, reconstruct USB1 bytes by sweeping 256 candidates per
            byte. The sweep is slow, so it is opt-in.
        checkbytes_candidate: Optional two bytes compared at ``0x60200062``.
        reply_timeout: Per-ACK/framed-reply read ceiling.
        setup_timeout: SETUP reply ceiling; the loader's version compare is
            immediate, so this is generous margin.

    Returns:
        A deterministic JSON-safe dict with every address/candidate/reply.

    Raises:
        ValueError: For a wrong-length FINAL_ZZZ or CHECKBYTES candidate.
        Stage0ProbeError: If unlock, entry ordering, or a SETUP reply fails.
        HandshakeError: If the cleartext unlock does not answer.

    """
    if len(final_zzz_candidate) != len(FINAL_ZZZ_D75_V103):
        msg = (
            f"FINAL_ZZZ candidate must be exactly {len(FINAL_ZZZ_D75_V103)} "
            f"bytes, got {len(final_zzz_candidate)}"
        )
        raise ValueError(msg)
    if checkbytes_candidate is not None and len(checkbytes_candidate) != len(
        CHECKBYTES_D75_V103,
    ):
        msg = (
            f"CHECKBYTES candidate must be exactly "
            f"{len(CHECKBYTES_D75_V103)} bytes, got {len(checkbytes_candidate)}"
        )
        raise ValueError(msg)

    transport.set_baud(baud)  # type: ignore[attr-defined]
    handshake = perform_cleartext_unlock(transport, baud=baud, timeout=reply_timeout)  # type: ignore[arg-type]
    session = ProbeSession(
        transport=transport,
        reader=ResponseReader(xor_key=handshake.xor_key),
        pending=deque(),
        xor_key=handshake.xor_key,
        reply_timeout=reply_timeout,
        setup_timeout=setup_timeout,
    )
    verbs_sent: list[int] = []

    def _record(verb: Verb) -> None:
        verbs_sent.append(int(verb))

    _record(Verb.ENTER_PROGRAM)
    _send_and_expect_ack(session, Verb.ENTER_PROGRAM, b"\x00", "ENTER_PROGRAM")
    _record(Verb.TIMED_SESSION)
    _send_and_expect_ack(session, Verb.TIMED_SESSION, b"", "TIMED_SESSION")
    _record(Verb.QUERY_TARGET)
    target_payload = _send_and_expect_framed(
        session,
        Verb.QUERY_TARGET,
        b"",
        "QUERY_TARGET",
    )
    try:
        target = decode_target_info(target_payload)
    except ValueError as exc:
        raise Stage0ProbeError(step="QUERY_TARGET", cause=str(exc)) from exc
    _record(Verb.BAUD_AND_ACK)
    _send_and_expect_ack(session, Verb.BAUD_AND_ACK, b"\x12\x01", "BAUD_AND_ACK")

    _record(Verb.SETUP_SEGMENT)
    final_zzz = _setup_probe(
        session,
        FINAL_ZZZ_ADDRESS,
        final_zzz_candidate,
        0,
        "FINAL_ZZZ_EQUALITY",
    )

    checkbytes: SetupReplyJson | None = None
    if checkbytes_candidate is not None:
        _record(Verb.SETUP_SEGMENT)
        checkbytes = _setup_probe(
            session,
            CHECKBYTES_ADDRESS,
            checkbytes_candidate,
            0,
            "CHECKBYTES_EQUALITY",
        ).to_json()

    usb1_evidence: Usb1Evidence | None = None
    if usb1:
        bit0_byte = _reconstruct_byte(session, USB1_BIT0_REGISTER, 0)
        window_byte3 = _reconstruct_byte(session, USB1_WINDOW_BASE, 3)
        # The gate's bit 7 is in byte 0 of the little-endian word; reconstruct
        # it as well so the reported gate bit is directly measured, not inferred.
        window_byte0 = _reconstruct_byte(session, USB1_WINDOW_BASE, 0)
        bit0_value = bit0_byte["byte"]
        bit7_value = window_byte0["byte"]
        gate_bits: GateBits = {
            "usb1_1e26048_bit0": (
                None if bit0_value is None else bool(bit0_value & 0x01)
            ),
            "usb1_1e26020_bit7": (
                None if bit7_value is None else bool(bit7_value & 0x80)
            ),
        }
        usb1_evidence = {
            "registers": [bit0_byte, window_byte3, window_byte0],
            "gate_bits": gate_bits,
        }

    target_evidence: TargetEvidence = {
        "raw_payload": target.raw_payload.hex(),
        "target_mask_bytes": target.target_mask_bytes.hex(),
        "opaque_bytes_8_15": target.opaque_bytes_8_15.hex(),
        "trailing_status": target.trailing_status,
        "d75_mismatch_reasons": target.d75_mismatch_reasons(),
    }
    final_zzz_json = final_zzz.to_json()
    final_zzz_evidence: FinalZzzEvidence = {
        "address": final_zzz_json["address"],
        "compare_address": final_zzz_json["compare_address"],
        "candidate": final_zzz_json["candidate"],
        "reply": final_zzz_json["reply"],
        "result": final_zzz_json["result"],
        "expected": FINAL_ZZZ_D75_V103.hex(),
        "matches": final_zzz.result == 0,
    }
    result: ProbeResult = {
        "baud": baud,
        "unlock_reply": handshake.reply.hex(),
        "target": target_evidence,
        "final_zzz": final_zzz_evidence,
        "checkbytes": checkbytes,
        "usb1": usb1_evidence,
        "verbs_sent": verbs_sent,
        "read_only": set(verbs_sent) <= _READ_ONLY_VERBS,
    }
    return result


def _parse_args(argv: Sequence[str] | None) -> argparse.Namespace:
    """Parse CLI arguments."""
    parser = argparse.ArgumentParser(
        description=(
            "Read-only TH-D75 stage-0 input probe over the FLDM SETUP equality "
            "oracle. Sends no erase/write/finalize verb."
        ),
    )
    _ = parser.add_argument(
        "--port",
        required=True,
        help="USB-C serial port (for example /dev/ttyACM0)",
    )
    _ = parser.add_argument(
        "--baud",
        type=int,
        default=DEFAULT_BAUD,
        help=f"line rate (default {DEFAULT_BAUD})",
    )
    _ = parser.add_argument(
        "--final-zzz-candidate",
        default=FINAL_ZZZ_D75_V103.hex(),
        help=(
            "exactly 32 hex bytes compared at NOR 0x60200040 "
            f"(default stock {FINAL_ZZZ_D75_V103.hex()})"
        ),
    )
    _ = parser.add_argument(
        "--usb1",
        action="store_true",
        help=(
            "reconstruct USB1 0x1E26048 byte 0 and 0x1E26020 bytes 3/0 by "
            "sweeping SETUP $VL=1 candidates 0x00..0xFF (512+ requests)"
        ),
    )
    _ = parser.add_argument(
        "--checkbytes-candidate",
        default=None,
        help=(
            "optional two hex bytes compared at NOR 0x60200062; omit to skip CHECKBYTES"
        ),
    )
    _ = parser.add_argument(
        "--json",
        action="store_true",
        help="emit the evidence as JSON instead of a human summary",
    )
    _ = parser.add_argument(
        "--reply-timeout",
        type=float,
        default=2.0,
        help="per-ACK/framed-reply read ceiling in seconds (default 2.0)",
    )
    _ = parser.add_argument(
        "--setup-timeout",
        type=float,
        default=10.0,
        help="SETUP reply ceiling in seconds (default 10.0)",
    )
    return parser.parse_args(argv)


def _render_human(result: ProbeResult) -> str:
    """Render a concise human summary without hiding the JSON evidence."""
    final_zzz = result["final_zzz"]
    lines = [
        f"baud {result['baud']} unlock {result['unlock_reply']}",
        (
            f"FINAL_ZZZ 0x60200040 candidate {final_zzz['candidate']} "
            f"reply {final_zzz['reply']} matches={final_zzz['matches']}"
        ),
    ]
    checkbytes = result["checkbytes"]
    if checkbytes is not None:
        lines.append(
            f"CHECKBYTES 0x60200062 candidate {checkbytes['candidate']} "
            f"reply {checkbytes['reply']} result={checkbytes['result']}"
        )
    usb1 = result["usb1"]
    if usb1 is not None:
        gate_bits = usb1["gate_bits"]
        lines.append(
            "USB1 gate bits "
            f"0x1E26048.bit0={gate_bits['usb1_1e26048_bit0']} "
            f"0x1E26020.bit7={gate_bits['usb1_1e26020_bit7']}"
        )
    lines.append("verbs " + ",".join(f"0x{verb:02X}" for verb in result["verbs_sent"]))
    return "\n".join(lines)


def main(argv: Sequence[str] | None = None) -> int:
    """Open the port, probe, print evidence, and always close the transport."""
    args = _parse_args(argv)
    try:
        final_zzz_candidate = _parse_hex_bytes(args.final_zzz_candidate)
        checkbytes_candidate = (
            None
            if args.checkbytes_candidate is None
            else _parse_hex_bytes(args.checkbytes_candidate)
        )
    except ValueError as exc:
        print(f"argument error: {exc}", file=sys.stderr)
        return 2
    transport = SerialIO(args.port, args.baud, timeout=args.reply_timeout)
    try:
        result = probe_stage0_inputs(
            transport,
            baud=args.baud,
            final_zzz_candidate=final_zzz_candidate,
            usb1=args.usb1,
            checkbytes_candidate=checkbytes_candidate,
            reply_timeout=args.reply_timeout,
            setup_timeout=args.setup_timeout,
        )
    finally:
        transport.close()
    if args.json:
        print(json.dumps(result, indent=2, sort_keys=True))
    else:
        print(_render_human(result))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
