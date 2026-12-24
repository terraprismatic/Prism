"""Read TH19 SCPT files without running them. Report subroutine references by opcode."""
import argparse
import re
import struct
from collections import Counter, defaultdict
from pathlib import Path


def imports(data):
    """Read the aligned ANIM and ECLI string lists before the SCPT offset table."""
    magic, _, size, start = struct.unpack_from("<4sHHI", data)
    end = start + size
    if magic != b"SCPT" or end > len(data):
        raise ValueError("invalid SCPT header")
    pos = start
    names = []
    for tag in (b"ANIM", b"ECLI"):
        if pos + 8 > end or data[pos:pos+4] != tag:
            raise ValueError(f"missing {tag!r} at {pos:#x}")
        count, = struct.unpack_from("<I", data, pos + 4)
        pos += 8
        for _ in range(count):
            stop = data.find(b"\0", pos, end)
            if stop <= pos:
                raise ValueError(f"invalid {tag!r} name at {pos:#x}")
            if tag == b"ECLI":
                names.append(data[pos:stop].decode("ascii"))
            pos = stop + 1
        pos = (pos + 3) & ~3
    if pos != end:
        raise ValueError("unexpected SCPT import directory size")
    return names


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
            time, opcode, length, mask = struct.unpack_from("<iHHH", data, pos)
            if length < 16 or pos + length > end:
                raise ValueError(f"invalid length at {pos:#x}")
            ops.append((time, opcode, data[pos+16:pos+length], mask))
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


def audit(files, pattern):
    """Count static instruction sites, including direct reads of the wave gate."""
    counts = Counter()
    owners = defaultdict(set)
    wave_reads = 0
    for filename, subs in files.items():
        for name, ops in subs:
            if not pattern.search(f"{filename}:{name}"):
                continue
            for _, op, raw, mask in ops:
                counts[op] += 1
                owners[op].add(filename)
                # pushi can also push a literal with the same value.
                if op == 42 and mask & 1 and raw == struct.pack("<i", -9889):
                    wave_reads += 1
    print(f"{sum(counts.values())} instructions, {len(counts)} distinct opcodes, "
          f"{wave_reads} direct -9889 reads via pushi")
    for opcode, description in [
        (15, "async"), (16, "async with ID"), (550, "named callback"),
        (700, "laser setup"), (1037, "opposing attack controller"),
        (1039, "wave membership"), (1041, "enemy flag 29"),
        (1042, "enemy flag 23"), (1043, "patch card key"),
    ]:
        print(f"{opcode:4} {description:28} {counts[opcode]:4} sites in {len(owners[opcode])} files")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--match", default=".", help="regex for filename:subroutine")
    parser.add_argument("--ops", action="store_true", help="show opcode counts")
    parser.add_argument("--opcode", type=int, help="only show routines using this opcode")
    parser.add_argument("--audit", action="store_true", help="summarize static rollback-related sites")
    parser.add_argument("--dump", action="store_true", help="show time, opcode and raw operand bytes")
    parser.add_argument("--cards", action="store_true", help="only show scripts with opcode 1043 card keys")
    args = parser.parse_args()
    if args.audit and (args.opcode is not None or args.ops or args.dump or args.cards):
        parser.error("--audit only takes the optional --match filter")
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
    if args.audit:
        audit(files, pattern)
        return
    for filename, subs in files.items():
        for name, ops in subs:
            label = f"{filename}:{name}"
            if pattern.search(label):
                if args.opcode is not None and not any(op == args.opcode for _, op, _, _ in ops):
                    continue
                cards = sorted({key.decode("ascii") for _, op, raw, _ in ops if op == 1043
                                and re.fullmatch(rb"[A-Z0-9_]+", key := raw[4:].rstrip(b"\0"))})
                if args.cards and not cards:
                    continue
                refs = sorted({(op, ref) for _, op, raw, _ in ops for ref in references(raw, known)})
                print(label, *(f"1043[{card}]" for card in cards), *(f"{op}->{ref}" for op, ref in refs))
                if args.ops:
                    print(" ", dict(sorted(Counter(op for _, op, _, _ in ops).items())))
                if args.dump:
                    for time, opcode, payload, mask in ops:
                        print(f"  {time:6} {opcode:5} mask={mask:04x}  {payload.hex(' ')}")


if __name__ == "__main__":
    main()
