#!/usr/bin/env python3
"""Write a smaller, verified copy of an existing NX archive."""

import argparse
import ctypes as ct
import os
from pathlib import Path
import sys
import tempfile


def compact(library, source, output, level, fast_reads=False, dense=False):
    if os.path.lexists(output):
        raise FileExistsError(f"destination already exists: {output}")
    try:
        from compression import zstd
    except ImportError:
        import zstandard as zstd
        compress = zstd.ZstdCompressor(level=level).compress
    else:
        def compress(data):
            return zstd.compress(data, level=level)

    size = ct.c_size_t
    encoder = ct.CFUNCTYPE(size, ct.c_void_p, size, ct.c_void_p, size)
    lib = ct.CDLL(str(library.resolve()))
    run = lib.pn_nx_compact_dense if dense else lib.pn_nx_compact
    run.argtypes = [ct.c_char_p, ct.c_char_p, encoder, ct.c_char_p, size]
    run.restype = ct.c_int
    error = None

    @encoder
    def encode(src, length, dst, capacity):
        nonlocal error
        try:
            frame = compress(ct.string_at(src, length))
            if len(frame) >= capacity:
                return 0
            # Use the same 16-byte alignment as the archive writer. The
            # encoder can decline a block without changing the C ABI.
            if fast_reads:
                saved = ((length + 15) & ~15) - ((len(frame) + 15) & ~15)
                if saved < (length + 7) // 8:
                    return 0
            ct.memmove(dst, frame, len(frame))
            return len(frame)
        except BaseException as exc:
            # Exceptions cannot unwind across a ctypes callback.
            error = exc
            return capacity + 1

    before = source.stat().st_size
    with tempfile.TemporaryDirectory(dir=output.parent, prefix=".nx-compact-") as tmp:
        staged = Path(tmp) / "archive"
        why = ct.create_string_buffer(512)
        ok = run(str(source).encode(), str(staged).encode(), encode, why, len(why))
        if error is not None:
            raise error
        if not ok:
            raise ValueError(why.value.decode(errors="replace"))
        after = staged.stat().st_size
        if after >= before:
            print("No space saved. No output written.")
            return
        # Publish without overwriting a destination created during compression.
        if os.name == "nt":
            os.rename(staged, output)
        else:
            os.link(staged, output)
            directory = os.open(output.parent, os.O_RDONLY)
            try:
                os.fsync(directory)
            finally:
                os.close(directory)
    print(f"{before:,} to {after:,} bytes ({1 - after / before:.2%} saved)")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--level", type=int, choices=range(1, 20),
                        help="Zstd level (default 3, or 19 for --dense)")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--dense", action="store_true",
                      help="group contiguous unshared raw chunks up to 1 MiB for better compression")
    mode.add_argument("--fast-reads", action="store_true",
                        help="only compress blocks that save at least 12.5%% after alignment")
    parser.add_argument("--library", type=Path, default=os.getenv("DM_NXIMPORT_LIB"),
                        help="nx-romfs built with --features compact (default DM_NXIMPORT_LIB)")
    args = parser.parse_args()
    if not args.library:
        parser.error("set DM_NXIMPORT_LIB or pass --library")
    try:
        level = args.level or (19 if args.dense else 3)
        compact(args.library, args.source, args.output, level, args.fast_reads, args.dense)
    except Exception as exc:
        sys.exit(f"[RED] NX compaction failed: {exc}")


if __name__ == "__main__":
    main()
