"""Index RNG reads, child launches and effect buffers in TH19 v8 ANM files."""
import argparse
from collections import Counter
import hashlib
import json
from pathlib import Path
import struct

# BE435, BE48B, BE7A6/BE7CC and BF259 or BF2AA. Opcode 122 skips
# the actual draw if its resolved modulus is zero.
IMPLICIT_B = {122: 1, 123: 1, 131: 2, 301: 1}


def reachable(scripts, root):
    """Follow literal launches only, including chains and cycles."""
    seen = set()
    todo = [root]
    while todo:
        index = todo.pop()
        if index in seen:
            continue
        seen.add(index)
        for launch in scripts[index]["children"]:
            child = launch["child"]
            if child is not None and 0 <= child < len(scripts):
                todo.append(child)
    return sorted(i for i in seen if scripts[i]["reads"] or scripts[i]["implicit"])


def scan(data):
    """Use file-wide script ordinals. Some on-disk IDs are negative or repeated."""
    scripts = []
    entry = 0
    while True:
        version, sprites, count = struct.unpack_from("<IHH", data, entry)
        if version != 8:
            raise ValueError(f"expected ANM v8 at {entry:#x}")
        step, = struct.unpack_from("<I", data, entry + 36)
        end = entry + step if step else len(data)
        table = entry + 64 + sprites * 4
        if not table + count * 8 <= end <= len(data):
            raise ValueError(f"invalid ANM entry at {entry:#x}")
        for i in range(count):
            disk_id, offset = struct.unpack_from("<iI", data, table + 8 * i)
            pc = start = entry + offset
            if not table + count * 8 <= pc < end:
                raise ValueError(f"invalid script offset at {pc:#x}")
            reads, children, implicit, jumps, buffers = [], [], [], [], []
            assignments = {}
            while pc + 8 <= end:
                op, size, time, mask = struct.unpack_from("<HHhH", data, pc)
                if op == 0xffff:
                    break
                if size < 8 or size % 4 or pc + size > end:
                    raise ValueError(f"invalid ANM instruction at {pc:#x}")
                args = struct.unpack_from(f"<{size // 4 - 2}i", data, pc + 8)
                site = dict(offset=pc - start, time=time, op=op)
                # Record textual evidence only. Branches can bypass a write.
                if op == 100 and len(args) == 2 and mask == 1:
                    assignments[args[0]] = dict(**site, value=args[1])
                # BECAF dispatches ANM 600 to C06EF. C072B allocates count * 56.
                if op == 600:
                    if not args:
                        raise ValueError(f"missing buffer count at {pc:#x}")
                    if mask & 1:
                        buffers.append(dict(**site, variable=args[0],
                                            prior_literal=assignments.get(args[0])))
                    else:
                        buffers.append(dict(**site, count=args[0], bytes=args[0] * 56))
                if op in IMPLICIT_B:
                    implicit.append(dict(**site, stream="B", max_draws=IMPLICIT_B[op]))
                if op == 200:
                    target, resume = args
                    jumps.append(dict(**site, target=target, resume=resume))
                elif 500 <= op <= 506:
                    if not args:
                        raise ValueError(f"missing launch target at {pc:#x}")
                    children.append(dict(**site, child=None if mask & 1 else args[0]))
                for index, raw in enumerate(args):
                    if not mask & (1 << index):
                        continue
                    value, = struct.unpack("<f", struct.pack("<i", raw))
                    if raw == 10022:
                        value = raw
                    elif value not in (10010, 10011, 10012, 10022, 10030, 10031, 10032):
                        continue
                    reads.append(dict(**site, arg=index,
                                      variable=int(value), stream="A" if value >= 10030 else "B"))
                pc += size
            else:
                raise ValueError(f"unterminated script at {start:#x}")
            scripts.append(dict(id=disk_id, reads=reads, implicit=implicit,
                                children=children, jumps=jumps, buffers=buffers))
        if not step:
            for index, script in enumerate(scripts):
                script["rng_scripts"] = reachable(scripts, index)
            # A back edge around a launch can make RNG consumption depend on
            # the number of parent updates. This is a syntactic candidate only.
            for script in scripts:
                for jump in script["jumps"]:
                    jump["rng_launch_offsets"] = [
                        c["offset"] for c in script["children"]
                        if jump["target"] <= c["offset"] < jump["offset"]
                        and c["child"] is not None and 0 <= c["child"] < len(scripts)
                        and scripts[c["child"]]["rng_scripts"]
                    ]
            return scripts
        entry = end


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("directory", type=Path)
    cli.add_argument("output", type=Path)
    args = cli.parse_args()
    files = {}
    for path in sorted(args.directory.glob("*.anm")):
        data = path.read_bytes()
        files[path.name] = dict(sha256=hashlib.sha256(data).hexdigest(), scripts=scan(data))
    if not files:
        cli.error("no ANM files found")
    with args.output.open("x", encoding="utf8") as handle:
        json.dump(files, handle, indent=2)
        handle.write("\n")
    records = [s for f in files.values() for s in f["scripts"]]
    counts = Counter(r["stream"] for s in records for r in s["reads"])
    print(f"{len(files)} files, {len(records)} scripts, masked RNG operands {dict(counts)}")
    direct = sum(bool(s["reads"] or s["implicit"]) for s in records)
    total = sum(bool(s["rng_scripts"]) for s in records)
    loops = sum(any(j["rng_launch_offsets"] for j in s["jumps"]) for s in records)
    print(f"{direct} direct candidates, {total - direct} additional parents, "
          f"{loops} scripts with a jump around a candidate launch")
