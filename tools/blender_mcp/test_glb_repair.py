#!/usr/bin/env python3
"""Tests for the GLB validation/repair tool.

Run with the plain interpreter (no Blender needed)::

    python tools/blender_mcp/test_glb_repair.py -v

or through discovery::

    python -m unittest discover -s tools/blender_mcp -p "test_*.py" -v

The fixtures are built byte by byte, including the old malformed shape the
Blender exporter used to produce (the header length left out the 8-byte BIN
chunk header).
"""

from __future__ import annotations

import contextlib
import io
import struct
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import glb_repair  # noqa: E402

JSON_PAYLOAD = b'{"asset":{"version":"2.0"},"scene":0,"nodes":[]}'
BIN_PAYLOAD = bytes(range(16))
JSON_TYPE = glb_repair.CHUNK_TYPE_JSON
BIN_TYPE = glb_repair.CHUNK_TYPE_BIN


def pad(data: bytes, fill: bytes) -> bytes:
    """Pads ``data`` to a 4-byte multiple with ``fill``."""
    return data + fill * ((4 - len(data) % 4) % 4)


def build_glb(
    json_payload: bytes = JSON_PAYLOAD,
    bin_payload: bytes = BIN_PAYLOAD,
    *,
    include_bin: bool = True,
    total_override: int | None = None,
    json_length_override: int | None = None,
    bin_length_override: int | None = None,
) -> bytes:
    """Builds a GLB, with optional lies injected into each length field."""
    json_chunk = pad(json_payload, b" ")
    bin_chunk = pad(bin_payload, b"\x00")
    json_length = (
        len(json_chunk) if json_length_override is None else json_length_override
    )
    body = struct.pack("<II", json_length, JSON_TYPE) + json_chunk
    total = 12 + len(body)
    if include_bin:
        bin_length = (
            len(bin_chunk) if bin_length_override is None else bin_length_override
        )
        body += struct.pack("<II", bin_length, BIN_TYPE) + bin_chunk
        total += 8 + len(bin_chunk)
    header = struct.pack(
        "<4sII", b"glTF", 2, total if total_override is None else total_override
    )
    return header + body


def with_header_length(data: bytes, length: int) -> bytes:
    """Rewrites only the total-length field of an existing GLB."""
    return data[:8] + struct.pack("<I", length) + data[12:]


def old_malformed_glb() -> bytes:
    """The shape the pre-888917f exporter wrote: total excludes the BIN header."""
    good = build_glb()
    return build_glb(total_override=len(good) - 8)


class CorrectGlbTests(unittest.TestCase):
    def test_correct_glb_is_ok(self) -> None:
        data = build_glb()
        inspection = glb_repair.inspect_bytes(data)
        self.assertTrue(inspection.ok, inspection.issues)
        self.assertFalse(inspection.repairable)
        self.assertEqual(inspection.declared_length, len(data))
        self.assertEqual(inspection.actual_length, len(data))
        self.assertEqual([chunk.type_name for chunk in inspection.chunks], ["JSON", "BIN"])
        self.assertEqual(inspection.chunks[0].header_offset, 12)
        self.assertEqual(inspection.chunks[0].payload_offset, 20)
        self.assertEqual(inspection.chunks[1].payload_end, len(data))

    def test_correct_glb_repair_is_a_no_op(self) -> None:
        outcome = glb_repair.repair_bytes(build_glb())
        self.assertIsNone(outcome.repaired)
        self.assertIn("well-formed", outcome.reason)

    def test_json_only_container_is_valid(self) -> None:
        data = build_glb(include_bin=False)
        inspection = glb_repair.inspect_bytes(data)
        self.assertTrue(inspection.ok, inspection.issues)

    def test_report_names_both_chunks(self) -> None:
        report = glb_repair.inspect_bytes(build_glb(), "good.glb").report()
        self.assertIn("good.glb", report)
        self.assertIn("JSON", report)
        self.assertIn("BIN", report)
        self.assertIn("ok:", report)


class OldMalformedExportTests(unittest.TestCase):
    def test_old_shape_is_diagnosed_and_repairable(self) -> None:
        good = build_glb()
        old = old_malformed_glb()
        inspection = glb_repair.inspect_bytes(old, "old.glb")
        self.assertFalse(inspection.ok)
        self.assertTrue(inspection.repairable)
        self.assertEqual(inspection.declared_length, len(good) - 8)
        self.assertEqual(inspection.actual_length, len(good))
        self.assertEqual(len(inspection.chunks), 2)
        self.assertTrue(all(chunk.complete for chunk in inspection.chunks))
        self.assertTrue(
            any("declares" in issue and "holds" in issue and "+8" in issue for issue in inspection.issues),
            inspection.issues,
        )

    def test_repair_reproduces_the_fixed_export(self) -> None:
        good = build_glb()
        outcome = glb_repair.repair_bytes(old_malformed_glb())
        self.assertIsNotNone(outcome.repaired)
        self.assertEqual(outcome.repaired, good)
        self.assertTrue(glb_repair.inspect_bytes(outcome.repaired).ok)

    def test_repair_preserves_both_payloads(self) -> None:
        fixed = glb_repair.repair_bytes(old_malformed_glb()).repaired
        self.assertIsNotNone(fixed)
        assert fixed is not None
        inspection = glb_repair.inspect_bytes(fixed)
        json_chunk, bin_chunk = inspection.chunks
        self.assertEqual(
            fixed[json_chunk.payload_offset : json_chunk.payload_end].rstrip(b" "),
            JSON_PAYLOAD,
        )
        self.assertEqual(
            fixed[bin_chunk.payload_offset : bin_chunk.payload_end], BIN_PAYLOAD
        )

    def test_repair_is_idempotent(self) -> None:
        fixed = glb_repair.repair_bytes(old_malformed_glb()).repaired
        assert fixed is not None
        again = glb_repair.repair_bytes(fixed)
        self.assertIsNone(again.repaired)
        self.assertIn("well-formed", again.reason)


class TruncatedFileTests(unittest.TestCase):
    def test_truncated_file_is_refused_with_measured_numbers(self) -> None:
        truncated = build_glb()[:-10]
        inspection = glb_repair.inspect_bytes(truncated, "cut.glb")
        self.assertFalse(inspection.ok)
        self.assertFalse(inspection.repairable)
        self.assertTrue(
            any("needs" in issue and "remain" in issue for issue in inspection.issues),
            inspection.issues,
        )
        self.assertTrue(
            any(str(len(truncated)) in issue for issue in inspection.issues),
            inspection.issues,
        )
        outcome = glb_repair.repair_bytes(truncated)
        self.assertIsNone(outcome.repaired)
        self.assertIn("refused", outcome.reason)

    def test_truncated_file_is_never_written(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "cut.glb"
            path.write_bytes(build_glb()[:-10])
            before = path.read_bytes()
            result = glb_repair.repair_path(path, write=True)
            self.assertFalse(result.inspection.repairable)
            self.assertIsNone(result.written)
            self.assertEqual(path.read_bytes(), before)

    def test_header_claiming_more_than_the_file_is_refused(self) -> None:
        data = build_glb(total_override=len(build_glb()) + 8)
        inspection = glb_repair.inspect_bytes(data, "short.glb")
        self.assertFalse(inspection.ok)
        self.assertFalse(inspection.repairable)
        self.assertTrue(any("-8" in issue for issue in inspection.issues), inspection.issues)


class TrailingJunkTests(unittest.TestCase):
    def test_trailing_junk_is_refused(self) -> None:
        good = build_glb()
        data = with_header_length(good + b"JUNKJUNK", len(good) + 8)
        inspection = glb_repair.inspect_bytes(data, "junk.glb")
        self.assertFalse(inspection.ok)
        self.assertFalse(inspection.repairable)
        self.assertTrue(
            any("unexpected chunk type" in issue and "trailing" in issue for issue in inspection.issues),
            inspection.issues,
        )
        self.assertIsNone(glb_repair.repair_bytes(data).repaired)

    def test_short_trailing_bytes_are_refused(self) -> None:
        good = build_glb()
        data = with_header_length(good + b"\x00\x01\x02", len(good) + 3)
        inspection = glb_repair.inspect_bytes(data, "junk.glb")
        self.assertFalse(inspection.ok)
        self.assertFalse(inspection.repairable)
        self.assertTrue(
            any("trailing byte" in issue and "too short" in issue for issue in inspection.issues),
            inspection.issues,
        )

    def test_trailing_junk_is_never_truncated_away(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "junk.glb"
            good = build_glb()
            path.write_bytes(with_header_length(good + b"JUNKJUNK", len(good) + 8))
            before = path.read_bytes()
            result = glb_repair.repair_path(path, write=True)
            self.assertIsNone(result.written)
            self.assertEqual(path.read_bytes(), before)


class ChunkLengthLieTests(unittest.TestCase):
    def test_json_chunk_length_lie_is_refused(self) -> None:
        json_length = len(pad(JSON_PAYLOAD, b" "))
        data = build_glb(json_length_override=json_length + 8)
        inspection = glb_repair.inspect_bytes(data, "lie.glb")
        self.assertFalse(inspection.ok)
        self.assertFalse(inspection.repairable)
        # The walk lands inside the BIN payload and reads garbage as a header.
        self.assertTrue(
            any("unexpected chunk type 0x07060504" in issue for issue in inspection.issues),
            inspection.issues,
        )
        self.assertIsNone(glb_repair.repair_bytes(data).repaired)

    def test_bin_chunk_length_lie_is_refused(self) -> None:
        bin_length = len(pad(BIN_PAYLOAD, b"\x00"))
        data = build_glb(bin_length_override=bin_length + 8)
        inspection = glb_repair.inspect_bytes(data, "lie.glb")
        self.assertFalse(inspection.ok)
        self.assertFalse(inspection.repairable)
        self.assertTrue(
            any("needs" in issue and "remain" in issue for issue in inspection.issues),
            inspection.issues,
        )
        self.assertIsNone(glb_repair.repair_bytes(data).repaired)

    def test_unaligned_chunk_length_is_refused(self) -> None:
        data = build_glb(json_length_override=len(pad(JSON_PAYLOAD, b" ")) + 2)
        inspection = glb_repair.inspect_bytes(data, "lie.glb")
        self.assertFalse(inspection.ok)
        self.assertFalse(inspection.repairable)
        self.assertTrue(
            any("not a multiple of 4" in issue for issue in inspection.issues),
            inspection.issues,
        )


class BrokenHeaderTests(unittest.TestCase):
    def test_too_short_file(self) -> None:
        inspection = glb_repair.inspect_bytes(b"glTF", "tiny.glb")
        self.assertFalse(inspection.ok)
        self.assertFalse(inspection.repairable)
        self.assertTrue(any("shorter than" in issue for issue in inspection.issues))

    def test_bad_magic_is_not_repairable(self) -> None:
        data = bytearray(build_glb())
        data[0:4] = b"nope"
        inspection = glb_repair.inspect_bytes(bytes(data), "bad.glb")
        self.assertFalse(inspection.ok)
        self.assertFalse(inspection.repairable)
        self.assertTrue(any("bad magic" in issue for issue in inspection.issues))

    def test_wrong_version_is_not_repairable(self) -> None:
        data = bytearray(build_glb())
        struct.pack_into("<I", data, 4, 1)
        inspection = glb_repair.inspect_bytes(bytes(data), "v1.glb")
        self.assertFalse(inspection.ok)
        self.assertFalse(inspection.repairable)
        self.assertTrue(any("unsupported GLB version 1" in issue for issue in inspection.issues))


class FileRepairTests(unittest.TestCase):
    def test_write_repairs_in_place(self) -> None:
        good = build_glb()
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "old.glb"
            path.write_bytes(old_malformed_glb())
            result = glb_repair.repair_path(path, write=True)
            self.assertIsNotNone(result.written)
            self.assertEqual(path.read_bytes(), good)
            again = glb_repair.repair_path(path)
            self.assertTrue(again.inspection.ok)
            self.assertIsNone(again.written)

    def test_dry_run_leaves_the_file_alone(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "old.glb"
            path.write_bytes(old_malformed_glb())
            before = path.read_bytes()
            result = glb_repair.repair_path(path)
            self.assertIsNone(result.written)
            self.assertIsNotNone(result.repaired)
            self.assertEqual(path.read_bytes(), before)

    def test_output_path_keeps_the_original(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            source = Path(tmp) / "old.glb"
            target = Path(tmp) / "fixed.glb"
            source.write_bytes(old_malformed_glb())
            before = source.read_bytes()
            result = glb_repair.repair_path(source, output=target)
            self.assertEqual(result.written, str(target))
            self.assertEqual(source.read_bytes(), before)
            self.assertEqual(target.read_bytes(), build_glb())


class CommandLineTests(unittest.TestCase):
    def run_cli(self, *args: str) -> int:
        with contextlib.redirect_stdout(io.StringIO()):
            return glb_repair.main(list(args))

    def test_exit_codes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            good = Path(tmp) / "good.glb"
            good.write_bytes(build_glb())
            old = Path(tmp) / "old.glb"
            old.write_bytes(old_malformed_glb())
            self.assertEqual(self.run_cli(str(good)), 0)
            self.assertEqual(self.run_cli(str(old)), 1)
            self.assertEqual(self.run_cli(str(old), "--write"), 0)
            self.assertEqual(self.run_cli(str(old)), 0)

    def test_output_requires_a_single_input(self) -> None:
        with self.assertRaises(SystemExit):
            self.run_cli("a.glb", "b.glb", "--output", "c.glb")


if __name__ == "__main__":
    unittest.main(verbosity=2)
