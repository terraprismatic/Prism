"""Read TH19 SCPT files without running them. Report subroutine references by opcode."""
import argparse
import re
import struct
from collections import Counter
from pathlib import Path


def routines(path):
    data = path.read_bytes()
    magic, _, size, start, count = struct.unpack_from("<4sHHI4xI", data)
    table = start + size
    if magic != b"SCPT" or not 0 < count <= 65536 or table + count * 4 > len(data):
        raise ValueError("invalid SCPT directory")
    offsets = [*struct.unpack_from(f"<{count}I", data, table), len(data)]
    names_start = table + count * 4
    names = data[names_start:offsets[0]].split(b"\0")
    if len(names) <= count or not all(names[:count]):
        raise ValueError("invalid name table")
    for name, pos, end in zip(names[:count], offsets, offsets[1:]):
        if not names_start <= pos < end <= len(data) or data[pos:pos+4] != b"ECLH":
            raise ValueError(f"invalid subroutine at {pos:#x}")
        pos += 16
        ops = []
        while pos < end:
            if end - pos < 16:
                raise ValueError(f"truncated instruction at {pos:#x}")
            time, opcode, length = struct.unpack_from("<iHH", data, pos)
            if length < 16 or pos + length > end:
                raise ValueError(f"invalid length at {pos:#x}")
            ops.append((time, opcode, data[pos+16:pos+length]))
            pos += length
        yield name.decode("ascii"), ops


def references(payload, known):
    # Only recognize length-prefixed names in the supplied corpus.
    # A reference may be a callback or spawn, not necessarily a direct call.
    for offset in range(0, len(payload) - 4, 4):
        size, = struct.unpack_from("<I", payload, offset)
        if 0 < size <= len(payload) - offset - 4:
            field = payload[offset+4:offset+4+size]
            if field.endswith(b"\0") and field.rstrip(b"\0") in known:
                yield field.rstrip(b"\0").decode("ascii")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--match", default=".", help="regex for filename:subroutine")
    parser.add_argument("--ops", action="store_true", help="show opcode counts")
    parser.add_argument("--dump", action="store_true", help="show time, opcode and raw operand bytes")
    parser.add_argument("--cards", action="store_true", help="only show scripts with opcode 1043 card keys")
    args = parser.parse_args()
    pattern = re.compile(args.match, re.I)
    files = {}
    for path in sorted(args.directory.glob("*.ecl")):
        if path.stem.endswith("_balanceA"):
            continue  # v1.00a, not the v1.10c patch
        try:
            files[path.name] = list(routines(path))
        except (ValueError, struct.error) as exc:
            parser.error(f"{path}: {exc}")
    if not files:
        parser.error("no ECL files found")
    known = {name.encode("ascii") for subs in files.values() for name, _ in subs}
    print(f"{len(files)} files, {sum(map(len, files.values()))} subroutines")
    for filename, subs in files.items():
        for name, ops in subs:
            label = f"{filename}:{name}"
            if pattern.search(label):
                cards = sorted({key.decode("ascii") for _, op, raw in ops if op == 1043
                                and re.fullmatch(rb"[A-Z0-9_]+", key := raw[4:].rstrip(b"\0"))})
                if args.cards and not cards:
                    continue
                refs = sorted({(op, ref) for _, op, raw in ops for ref in references(raw, known)})
                print(label, *(f"1043[{card}]" for card in cards), *(f"{op}->{ref}" for op, ref in refs))
                if args.ops:
                    print(" ", dict(sorted(Counter(op for _, op, _ in ops).items())))
                if args.dump:
                    for time, opcode, payload in ops:
                        print(f"  {time:6} {opcode:5}  {payload.hex(' ')}")


if __name__ == "__main__":
    main()
