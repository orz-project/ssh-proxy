#!/usr/bin/env python3
"""Verify Android ARM64 ELF executables for PIE, linker64, and page alignment."""

import argparse
import pathlib
import struct
import sys

ELF_MAGIC = b"\x7fELF"
ELFCLASS64 = 2
ELFDATA2LSB = 1
ET_DYN = 3
EM_AARCH64 = 183
PT_LOAD = 1
PT_INTERP = 3

EHDR_STRUCT = struct.Struct("<HHIQQQIHHHHHH")
EHDR_SIZE = 16 + EHDR_STRUCT.size
PHDR_STRUCT = struct.Struct("<IIQQQQQQ")


def check_binary(path: pathlib.Path, expected_interpreter: str, min_page_size: int) -> tuple[bool, str]:
    try:
        file_size = path.stat().st_size
    except OSError as exc:
        return False, f"cannot stat file: {exc}"

    if file_size < EHDR_SIZE:
        return False, f"file too small for ELF64 header ({file_size} bytes)"

    errors: list[str] = []
    interpreter: str | None = None
    loads = 0

    try:
        with path.open("rb") as stream:
            ident = stream.read(16)
            if ident[:4] != ELF_MAGIC:
                return False, "missing ELF magic"
            if ident[4] != ELFCLASS64:
                return False, f"expected 64-bit ELF (class {ELFCLASS64}), got class {ident[4]}"
            if ident[5] != ELFDATA2LSB:
                return False, f"expected little-endian ELF (data {ELFDATA2LSB}), got data {ident[5]}"

            (
                e_type,
                e_machine,
                _e_version,
                _e_entry,
                e_phoff,
                _e_shoff,
                _e_flags,
                _e_ehsize,
                e_phentsize,
                e_phnum,
                _e_shentsize,
                _e_shnum,
                _e_shstrndx,
            ) = EHDR_STRUCT.unpack(stream.read(EHDR_STRUCT.size))

            if e_type != ET_DYN:
                errors.append(f"expected PIE/ET_DYN (type {ET_DYN}), got type {e_type}")
            if e_machine != EM_AARCH64:
                errors.append(f"expected AArch64 (machine {EM_AARCH64}), got machine {e_machine}")

            if e_phentsize < PHDR_STRUCT.size:
                errors.append(
                    f"program header entry size too small ({e_phentsize} < {PHDR_STRUCT.size})"
                )
            elif e_phnum == 0:
                errors.append("no program headers present")
            elif e_phoff + e_phentsize * e_phnum > file_size:
                errors.append(
                    f"program header table exceeds file size "
                    f"({e_phoff} + {e_phentsize} * {e_phnum} > {file_size})"
                )
            else:
                for index in range(e_phnum):
                    stream.seek(e_phoff + index * e_phentsize)
                    raw_phdr = stream.read(PHDR_STRUCT.size)
                    (
                        p_type,
                        _p_flags,
                        p_offset,
                        _p_vaddr,
                        _p_paddr,
                        p_filesz,
                        _p_memsz,
                        p_align,
                    ) = PHDR_STRUCT.unpack(raw_phdr)

                    if p_type == PT_INTERP:
                        if p_offset + p_filesz > file_size:
                            errors.append(
                                f"PT_INTERP segment {index} exceeds file size "
                                f"({p_offset} + {p_filesz} > {file_size})"
                            )
                        else:
                            stream.seek(p_offset)
                            raw_interp = stream.read(p_filesz).rstrip(b"\x00")
                            interpreter = raw_interp.decode("utf-8", errors="replace")
                    elif p_type == PT_LOAD:
                        loads += 1
                        if p_align < min_page_size:
                            errors.append(
                                f"LOAD segment {index} alignment {p_align} < {min_page_size} bytes"
                            )
    except OSError as exc:
        return False, f"cannot read file: {exc}"

    if interpreter != expected_interpreter:
        got = repr(interpreter) if interpreter is not None else "missing"
        errors.append(f"expected interpreter {expected_interpreter!r}, got {got}")
    if loads == 0:
        errors.append("no LOAD segments found")

    if errors:
        return False, "; ".join(errors)

    return (
        True,
        f"PIE AArch64, interpreter={interpreter}, {loads} LOAD segments >= {min_page_size} B",
    )


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Verify Android ARM64 ELF executables for PIE, interpreter, and LOAD alignment."
    )
    parser.add_argument("binaries", nargs="+", type=pathlib.Path, help="ELF binaries to verify")
    parser.add_argument(
        "--min-page-size",
        type=int,
        default=16384,
        help="Minimum required PT_LOAD alignment in bytes (default: 16384)",
    )
    parser.add_argument(
        "--interpreter",
        default="/system/bin/linker64",
        help="Expected PT_INTERP dynamic linker path (default: /system/bin/linker64)",
    )
    args = parser.parse_args()

    if args.min_page_size <= 0:
        parser.error("--min-page-size must be a positive integer")

    failed = False
    for binary in args.binaries:
        ok, detail = check_binary(binary, args.interpreter, args.min_page_size)
        if ok:
            print(f"PASS {binary} ({detail})")
        else:
            print(f"FAIL {binary}: {detail}", file=sys.stderr)
            failed = True

    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
