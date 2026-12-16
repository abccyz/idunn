#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Validate Windows PE headers for Idunn release binaries.

Checks the MZ/PE signature, machine type and optional-header subsystem so a
Linux ELF or a console-subsystem GUI build cannot silently enter a Windows
release. Exit codes: 0 valid, 1 mismatch/corrupt, 2 usage error.
"""

import argparse
import struct
import sys

SUBSYSTEMS = {1: "native", 2: "windows", 3: "console"}
MACHINES = {0x8664: "x86-64", 0xAA64: "arm64", 0x14C: "x86"}


def parse_pe(data: bytes) -> tuple[int, int, int, int]:
    if len(data) < 0x40 or data[:2] != b"MZ":
        raise ValueError("missing DOS MZ header")
    pe_offset = struct.unpack_from("<I", data, 0x3C)[0]
    if pe_offset + 24 > len(data):
        raise ValueError("PE header offset outside file")
    if data[pe_offset : pe_offset + 4] != b"PE\0\0":
        raise ValueError("missing PE signature")
    machine = struct.unpack_from("<H", data, pe_offset + 4)[0]
    optional_size = struct.unpack_from("<H", data, pe_offset + 20)[0]
    optional = pe_offset + 24
    if optional_size < 70 or optional + 70 > len(data):
        raise ValueError("optional header too small")
    magic = struct.unpack_from("<H", data, optional)[0]
    if magic not in (0x10B, 0x20B):
        raise ValueError(f"unsupported optional-header magic 0x{magic:x}")
    subsystem = struct.unpack_from("<H", data, optional + 68)[0]
    return machine, subsystem, magic, optional_size


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("file")
    parser.add_argument("--subsystem", choices=["native", "windows", "console"], required=True)
    parser.add_argument("--machine", default="x86-64", choices=sorted(MACHINES.values()))
    args = parser.parse_args()

    try:
        data = open(args.file, "rb").read()
        machine, subsystem, magic, _ = parse_pe(data)
    except (OSError, ValueError) as error:
        print(f"check-pe: {args.file}: {error}", file=sys.stderr)
        return 1

    actual_machine = MACHINES.get(machine, f"0x{machine:04x}")
    actual_subsystem = SUBSYSTEMS.get(subsystem, f"0x{subsystem:04x}")
    if actual_machine != args.machine:
        print(
            f"check-pe: {args.file}: machine {actual_machine}, expected {args.machine}",
            file=sys.stderr,
        )
        return 1
    if actual_subsystem != args.subsystem:
        print(
            f"check-pe: {args.file}: subsystem {actual_subsystem}, expected {args.subsystem}",
            file=sys.stderr,
        )
        return 1
    bits = "PE32+" if magic == 0x20B else "PE32"
    print(f"{args.file}: {bits} {actual_machine}, subsystem={actual_subsystem}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
