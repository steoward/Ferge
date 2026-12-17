#!/usr/bin/env python3
"""Validate and regenerate Ferge GLB exports.

The Blender exporter in ``blender_addon/ferge_gta_pipeline.py`` used to write a
GLB whose 12-byte header declared a total length that left out the 8-byte BIN
chunk header.  The exporter is fixed (commit ``888917f``), but every export made
before the fix is still malformed, and the engine's Rust container reader
(``crates/asset/src/glb.rs``) rejects a header length that does not match the
file exactly by design.

This tool inspects a GLB and reports every length inconsistency with the
measured numbers.  ``--write`` rewrites the header length *only* when the chunk
structure is provably intact: the chunks must start at byte 12, cover the whole
file, be 4-byte aligned, and carry a valid JSON chunk first.  A truncated file,
a lying chunk length or trailing junk is refused with its measured numbers and
never silently "fixed" - re-export those from Blender instead.

Regenerate an old export in one line::

    python tools/blender_mcp/glb_repair.py path/to/old_export.glb --write

Without ``--write`` the tool only reports and exits non-zero when the file is
malformed.  Use ``--output repaired.glb`` to write the repaired container
somewhere else and leave the original untouched.

The module has no ``bpy`` dependency, so it runs in a plain Python interpreter
and is pinned by ``test_glb_repair.py``::

    python tools/blender_mcp/test_glb_repair.py -v
"""

from __future__ import annotations

import argparse
import json
import struct
import sys
from dataclasses import dataclass, field
from pathlib import Path
from typing import Optional

#: ``glTF`` read as a little-endian word.
GLB_MAGIC = 0x46546C67
#: Chunk type of the JSON payload (``JSON``).
CHUNK_TYPE_JSON = 0x4E4F534A
#: Chunk type of the binary payload (``BIN\\0``).
CHUNK_TYPE_BIN = 0x004E4942
#: The 12-byte file header: magic, version, total length.
HEADER_SIZE = 12
#: Every chunk starts with an 8-byte length/type pair.
CHUNK_HEADER_SIZE = 8

_TYPE_NAMES = {CHUNK_TYPE_JSON: "JSON", CHUNK_TYPE_BIN: "BIN"}


def _chunk_name(chunk_type: int) -> str:
    return _TYPE_NAMES.get(chunk_type, f"0x{chunk_type:08X}")


@dataclass(frozen=True)
class GlbChunk:
    """One chunk header found while walking a GLB body."""

    index: int
    #: Byte offset of the chunk's length/type header.
    header_offset: int
    chunk_type: int
    #: Byte offset of the chunk payload (``header_offset + 8``).
    payload_offset: int
    #: Payload length declared by the chunk header.
    length: int
    #: Byte offset one past the payload (``payload_offset + length``).
    payload_end: int
    #: Whether the whole payload lies inside the file.
    complete: bool

    @property
    def type_name(self) -> str:
        return _chunk_name(self.chunk_type)


@dataclass
class GlbInspection:
    """The measured state of one GLB container."""

    source: str
    actual_length: int
    declared_length: Optional[int] = None
    magic_word: Optional[int] = None
    version: Optional[int] = None
    chunks: list[GlbChunk] = field(default_factory=list)
    issues: list[str] = field(default_factory=list)
    #: True when the only defect is the header length and the chunk structure
    #: proves the payload is complete, so the header can be rewritten safely.
    repairable: bool = False

    @property
    def ok(self) -> bool:
        return not self.issues

    def report(self) -> str:
        """A human-readable dump of the header, chunks and issues."""
        lines = [f"{self.source}: {self.actual_length} bytes"]
        if self.magic_word is not None and self.version is not None:
            magic = "glTF" if self.magic_word == GLB_MAGIC else f"0x{self.magic_word:08X}"
            declared = (
                "missing"
                if self.declared_length is None
                else str(self.declared_length)
            )
            lines.append(
                f"  header: magic {magic}, version {self.version}, declared length {declared}"
            )
        for chunk in self.chunks:
            state = "" if chunk.complete else " INCOMPLETE"
            lines.append(
                f"  chunk {chunk.index}: {chunk.type_name} header at byte "
                f"{chunk.header_offset}, {chunk.length} payload bytes "
                f"[{chunk.payload_offset}..{chunk.payload_end}){state}"
            )
        for issue in self.issues:
            lines.append(f"  issue: {issue}")
        if self.repairable:
            lines.append(
                "  repairable: yes - only the header length is wrong; "
                "run with --write to regenerate the container"
            )
        elif self.issues:
            lines.append(
                "  repairable: no - the payload is not provably intact; "
                "re-export from Blender instead"
            )
        else:
            lines.append("  ok: header length and chunk boundaries agree")
        return "\n".join(lines)


@dataclass
class GlbRepair:
    """The outcome of attempting an in-memory repair."""

    inspection: GlbInspection
    repaired: Optional[bytes]
    reason: Optional[str]


@dataclass
class GlbFileRepair:
    """The outcome of :func:`repair_path`."""

    inspection: GlbInspection
    repaired: Optional[bytes]
    reason: Optional[str]
    written: Optional[str] = None


def inspect_bytes(data: bytes, source: str = "<bytes>") -> GlbInspection:
    """Measures a GLB container without copying or modifying it.

    Walks the chunk headers from byte 12 to the end of the *actual* file (not
    the declared length), so an old export whose header is 8 bytes short is
    still described completely.  Every inconsistency is recorded in
    :attr:`GlbInspection.issues` with the offsets and lengths that produced it.
    """
    actual = len(data)
    inspection = GlbInspection(source=source, actual_length=actual)

    if actual < HEADER_SIZE:
        inspection.issues.append(
            f"file is {actual} bytes, shorter than the {HEADER_SIZE}-byte GLB header"
        )
        return inspection

    magic_word, version, declared = struct.unpack_from("<III", data, 0)
    inspection.magic_word = magic_word
    inspection.version = version
    inspection.declared_length = declared

    structural: list[str] = []
    if magic_word != GLB_MAGIC:
        structural.append(
            f"bad magic 0x{magic_word:08X} at byte 0 "
            f"(expected 0x{GLB_MAGIC:08X} 'glTF')"
        )
    if version != 2:
        structural.append(
            f"unsupported GLB version {version} at byte 4 (only 2 is supported)"
        )

    cursor = HEADER_SIZE
    seen_json = False
    seen_bin = False
    stopped = False
    while cursor < actual and not stopped:
        remaining = actual - cursor
        if remaining < CHUNK_HEADER_SIZE:
            structural.append(
                f"{remaining} trailing byte(s) at byte {cursor}: too short for "
                f"an {CHUNK_HEADER_SIZE}-byte chunk header"
            )
            stopped = True
            break

        length, chunk_type = struct.unpack_from("<II", data, cursor)
        payload_offset = cursor + CHUNK_HEADER_SIZE
        payload_end = payload_offset + length
        name = _chunk_name(chunk_type)
        index = len(inspection.chunks)

        if index == 0 and chunk_type != CHUNK_TYPE_JSON:
            structural.append(
                f"first chunk at byte {cursor} has type 0x{chunk_type:08X} "
                f"({name}); the glTF 2.0 spec requires a JSON chunk first"
            )
            stopped = True
            break
        if chunk_type not in (CHUNK_TYPE_JSON, CHUNK_TYPE_BIN):
            structural.append(
                f"unexpected chunk type 0x{chunk_type:08X} at byte {cursor} "
                f"({remaining} bytes remain); trailing junk after the last "
                f"valid chunk?"
            )
            stopped = True
            break
        if chunk_type == CHUNK_TYPE_JSON and seen_json:
            structural.append(f"duplicate JSON chunk at byte {cursor}")
            stopped = True
            break
        if chunk_type == CHUNK_TYPE_BIN and seen_bin:
            structural.append(f"duplicate BIN chunk at byte {cursor}")
            stopped = True
            break
        if length % 4 != 0:
            structural.append(
                f"chunk {index} ({name}) at byte {cursor} declares {length} "
                f"payload bytes, which is not a multiple of 4 (the spec "
                f"requires padded chunk lengths)"
            )

        complete = payload_end <= actual
        inspection.chunks.append(
            GlbChunk(
                index=index,
                header_offset=cursor,
                chunk_type=chunk_type,
                payload_offset=payload_offset,
                length=length,
                payload_end=payload_end,
                complete=complete,
            )
        )
        if not complete:
            available = max(actual - payload_offset, 0)
            structural.append(
                f"chunk {index} ({name}) at byte {cursor} declares {length} "
                f"payload bytes starting at byte {payload_offset} and ending "
                f"at byte {payload_end}, but the file ends at {actual} "
                f"(needs {length}, only {available} remain)"
            )
            stopped = True
            break

        if chunk_type == CHUNK_TYPE_JSON:
            seen_json = True
        else:
            seen_bin = True
        cursor = payload_end

    if not inspection.chunks and not structural:
        structural.append(
            "no chunks after the 12-byte header; a GLB needs a JSON chunk"
        )

    # The JSON chunk is the payload the engine actually parses; check it is
    # readable before claiming the container can be regenerated.
    json_chunk = inspection.chunks[0] if inspection.chunks else None
    if (
        json_chunk is not None
        and json_chunk.chunk_type == CHUNK_TYPE_JSON
        and json_chunk.complete
    ):
        payload = data[json_chunk.payload_offset : json_chunk.payload_end]
        try:
            text = payload.decode("utf-8")
        except UnicodeDecodeError as error:
            structural.append(
                f"JSON chunk payload at bytes {json_chunk.payload_offset}.."
                f"{json_chunk.payload_end} is not valid UTF-8: {error}"
            )
        else:
            try:
                json.loads(text)
            except json.JSONDecodeError as error:
                structural.append(
                    f"JSON chunk payload at bytes {json_chunk.payload_offset}.."
                    f"{json_chunk.payload_end} is not valid JSON: {error}"
                )

    header_issue: Optional[str] = None
    if declared != actual:
        header_issue = (
            f"header at byte 8 declares {declared} bytes but the file holds "
            f"{actual} ({actual - declared:+d})"
        )

    inspection.issues = ([header_issue] if header_issue else []) + structural
    container_complete = (
        not stopped
        and cursor == actual
        and bool(inspection.chunks)
        and all(chunk.complete for chunk in inspection.chunks)
    )
    inspection.repairable = (
        header_issue is not None
        and declared < actual
        and not structural
        and container_complete
        and magic_word == GLB_MAGIC
        and version == 2
    )
    return inspection


def inspect_file(path: str | Path) -> GlbInspection:
    """Reads ``path`` and inspects it."""
    path = Path(path)
    return inspect_bytes(path.read_bytes(), str(path))


def repair_bytes(data: bytes, source: str = "<bytes>") -> GlbRepair:
    """Rewrites a GLB header length when - and only when - the payload is intact.

    The repair is a single 4-byte field write at offset 8.  The chunk structure
    is re-validated after the write, so a "repair" is never returned unless the
    result parses cleanly.  Truncated files, lying chunk lengths and trailing
    junk are refused with the measured numbers.
    """
    inspection = inspect_bytes(data, source)
    if inspection.ok:
        return GlbRepair(inspection, None, "already well-formed")
    if not inspection.repairable:
        return GlbRepair(
            inspection,
            None,
            "refused: " + "; ".join(inspection.issues),
        )

    repaired = bytearray(data)
    struct.pack_into("<I", repaired, 8, len(repaired))
    repaired_bytes = bytes(repaired)
    check = inspect_bytes(repaired_bytes, source)
    if not check.ok:  # defensive: never emit a repair that does not validate
        return GlbRepair(
            inspection,
            None,
            "refused: header rewrite did not validate: " + "; ".join(check.issues),
        )
    return GlbRepair(inspection, repaired_bytes, None)


def repair_path(
    path: str | Path,
    write: bool = False,
    output: Optional[str | Path] = None,
) -> GlbFileRepair:
    """Repairs a GLB on disk.

    ``write=True`` rewrites the file in place; ``output`` writes the repaired
    container to another path.  With neither, nothing is written.  A refused
    file is never touched.
    """
    path = Path(path)
    outcome = repair_bytes(path.read_bytes(), str(path))
    result = GlbFileRepair(outcome.inspection, outcome.repaired, outcome.reason)
    if outcome.repaired is None:
        return result
    if output is not None:
        target = Path(output)
    elif write:
        target = path
    else:
        result.reason = "repair available; pass --write (or --output FILE) to apply"
        return result
    target.write_bytes(outcome.repaired)
    result.written = str(target)
    return result


def main(argv: Optional[list[str]] = None) -> int:
    """Command line entry point; returns the process exit code."""
    parser = argparse.ArgumentParser(
        description=(
            "Validate a GLB container and regenerate the header length of old "
            "malformed exports when the payload is intact."
        )
    )
    parser.add_argument("paths", nargs="+", metavar="GLB")
    parser.add_argument(
        "--write",
        action="store_true",
        help="rewrite the header length in place when the payload is intact",
    )
    parser.add_argument(
        "--output",
        metavar="FILE",
        help="write the repaired container to FILE instead of in place "
        "(single input only)",
    )
    parser.add_argument(
        "--quiet",
        action="store_true",
        help="only print files that have problems",
    )
    args = parser.parse_args(argv)
    if args.output and len(args.paths) != 1:
        parser.error("--output takes exactly one input file")

    exit_code = 0
    for raw in args.paths:
        path = Path(raw)
        if not path.is_file():
            print(f"{path}: not a file", file=sys.stderr)
            exit_code = 1
            continue
        result = repair_path(path, write=args.write, output=args.output)
        if not args.quiet or not result.inspection.ok:
            print(result.inspection.report())
            if result.written is not None:
                print(f"  repaired: wrote {result.written}")
            elif result.repaired is not None:
                print(
                    "  repair available: rerun with --write (or --output FILE) "
                    "to regenerate"
                )
        if not result.inspection.ok and result.written is None:
            exit_code = 1
    return exit_code


if __name__ == "__main__":
    raise SystemExit(main())
