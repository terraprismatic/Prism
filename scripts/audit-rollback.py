"""Index TH19 v1.10c rollback evidence. No game execution or process access."""
import argparse
from collections import Counter, defaultdict, deque
import hashlib
import json
from pathlib import Path
import re
import runpy
import struct
import subprocess

ROOT = Path(__file__).resolve().parents[1]
SRC = ROOT / "crates/th19/src"
SHA256 = "8918fb39d511c9906ef769c6dd2761e7cb44ded5b7c4c1cd99c8992d12c078e9"
BASE = 0x400000
TARGETS = {0x18c0, 0x1960, 0x2540, 0x633bd, 0x633ed, 0x7a4d0, 0x7a4db, 0xd6b50, 0xd7440}
# These helpers forward ECX to 2540. Keep walking through them for task paths.
RNG_HELPERS = {0x2630, 0x42b0, 0x4b70, 0x4bd0, 0x4c40, 0x4c90}


def source(name):
    return re.sub(r"//.*", "", (SRC / name).read_text(encoding="utf-8"))


def array(text, name):
    return text.split(name, 1)[1].split("= [", 1)[1].split("]", 1)[0]


def hooks():
    lab = source("native/lab.rs")
    layout = source("layout.rs")
    sites = {}

    def add(site, target, name):
        site = int(site, 16)
        if site in sites:
            raise ValueError(f"duplicate hook {site:#x}")
        sites[site] = (target, name)

    for name in ("ALLOCATE", "FREE"):
        block = layout.split(f"const {name}:", 1)[1].split("};", 1)[0]
        site, target = re.findall(r"(?:rva|target): (0x\w+)", block)
        add(site, int(target, 16), name)
    for group in ("releases", "network_releases"):
        for site, name in re.findall(r'\((0x\w+), "(\w+)"\)', array(lab, "let " + group)):
            add(site, 0x633ed, name)
    for site in re.findall(r"0x\w+", array(lab, "let effects")):
        add(site, 0x7a4d0, "effect_allocate")
    for kind, site, name in re.findall(r'(alloc|free)\((0x\w+), "(\w+)"\)', array(lab, "let buffers")):
        add(site, 0x7a4d0 if kind == "alloc" else 0x7a4db, name)
    return sites


def disassemble(exe):
    data = exe.read_bytes()
    if hashlib.sha256(data).hexdigest() != SHA256:
        raise ValueError("expected stock TH19 v1.10c executable")
    listing = subprocess.check_output(["objdump", "-d", "--no-show-raw-insn", "-Mintel", exe])
    code = {}
    for line in listing.decode(errors="replace").splitlines():
        match = re.fullmatch(r"\s*([0-9a-f]+):\s+(\S+)\s*(.*)", line)
        if match:
            addr, op, arg = match.groups()
            code[int(addr, 16) - BASE] = op, arg
    # Embedded tables end one byte into objdump's next linear instruction.
    # Six direct call targets regain alignment after a three-byte prologue.
    for entry in (0xc19c0, 0xd4dc0, 0xd6760, 0x10f1d0, 0x14e490, 0x14f020):
        offset = entry - 0xc00
        prefix = data[offset:offset + 3]
        if entry in code:
            continue
        if prefix not in (b"\x55\x8b\xec", b"\x56\x8b\xf1") or entry + 3 not in code:
            raise ValueError(f"review prologue at {entry:#x}")
        code.pop(entry - 1)
        code.pop(entry + 2)
        code[entry] = ("push", "ebp" if prefix[0] == 0x55 else "esi")
        code[entry + 1] = ("mov", "ebp,esp" if prefix[0] == 0x55 else "esi,ecx")
    return data, dict(sorted(code.items()))


def direct(arg):
    if re.fullmatch(r"0x[0-9a-f]+", arg):
        return int(arg, 16) - BASE


def jump_tables(data, code):
    """Recognize bounded MSVC switches, including byte-indexed tables."""
    tables = {}
    previous = deque(maxlen=4)
    for pc, (op, arg) in code.items():
        match = re.fullmatch(r"DWORD PTR \[(\w+)\*4\+(0x\w+)\]", arg) if op == "jmp" else None
        if match:
            reg, address = match.groups()
            before = list(previous)
            selector = None
            if before[-1][0] == "movzx":
                selector = re.fullmatch(rf"{reg},BYTE PTR \[{reg}\+(0x\w+)\]", before.pop()[1])
            if before[-1][0] == "push":
                before.pop()
            cmp_op, operands = before[-2]
            limit = re.fullmatch(rf"{reg},(0x\w+)", operands)
            if cmp_op == "cmp" and limit and before[-1][0] == "ja":
                count = int(limit[1], 16) + 1
                table = int(address, 16) - BASE
                if not (0 < count <= 4096 and 0x1000 <= table < 0x17b000):
                    raise ValueError(f"review switch bounds at {pc:#x}")
                indices = range(count)
                if selector:
                    offset = int(selector[1], 16) - BASE - 0xc00
                    indices = data[offset:offset + count]
                targets = [struct.unpack_from("<I", data, table - 0xc00 + 4*i)[0] - BASE
                           for i in indices]
                if len(targets) != count or any(target not in code for target in targets):
                    raise ValueError(f"review switch targets at {pc:#x}")
                tables[pc] = targets
        previous.append((op, arg))
    return tables


def walk(entry, code, following, literals, boundaries=(), switches=None):
    """Follow local branches and direct tail jumps. Keep calls as leaves."""
    todo = [entry]
    seen = set()
    calls = {}
    stops = []
    branches = []
    while todo:
        pc = todo.pop()
        if pc in seen or pc in boundaries:
            continue
        seen.add(pc)
        if pc not in code:
            stops.append(hex(pc))
            continue
        op, arg = code[pc]
        if op == "call":
            dest = direct(arg)
            calls[hex(pc)] = hex(dest) if dest is not None else arg
            # Both terminate in int3. Callers border embedded switch tables.
            if dest in (0x27a0, 0x627e2):
                continue
        if op.startswith(("j", "loop")):
            dest = direct(arg)
            if switches and pc in switches:
                branches.append(hex(pc))
                todo.extend(switches[pc])
            elif dest is None:
                stops.append(hex(pc))
            else:
                todo.append(dest)
        if op not in ("jmp", "int3", "ud2") and not op.startswith("ret"):
            todo.append(following[pc])
    globals_used = {}
    for pc in sorted(seen):
        if pc not in code:
            continue
        op, arg = code[pc]
        # Pinned .data virtual span includes zero-initialized storage.
        for address in re.findall(r"\b0x[0-9a-f]+\b", arg):
            rva = int(address, 16) - BASE
            if 0x1c2000 <= rva < 0x239154:
                globals_used[hex(pc)] = [hex(rva), op, arg]
    return dict(entry=hex(entry), calls=calls, unresolved=stops, switches=branches, data_refs=globals_used,
                rng=[hex(pc) for pc in sorted(seen.intersection(literals))])


def task_paths(method):
    """One shortest direct-call witness per site per root, up to five edges."""
    extra = array(source("stage/replay.rs"), "const EXTRA:")
    callback = re.search(r"GAME_TASK_CALLBACK: usize = (0x\w+)", source("layout.rs"))[1]
    roots = dict(re.findall(r"\((\d+), (0x\w+),", extra.replace("layout::GAME_TASK_CALLBACK", callback)))
    managers = array(source("stage.rs"), "const MANAGERS:")
    roots.update(re.findall(r"\(0x\w+, (\d+), (0x\w+),", managers))
    order = re.findall(r"\d+", array(source("stage/replay.rs"), "const ORDER:"))
    if set(order) != roots.keys():
        raise ValueError("incomplete task roster")
    roots.update(reset="0x116d60", setup="0x117790")
    result = {}
    for name, root in roots.items():
        todo = deque([(int(root, 16), [])])
        seen = set()
        hits = {}
        while todo:
            entry, path = todo.popleft()
            if entry in seen:
                continue
            seen.add(entry)
            record = method(entry)
            for pc in record["rng"]:
                hits.setdefault(pc, path)
            for pc, target in record["calls"].items():
                if not target.startswith("0x"):
                    continue
                dest = int(target, 16)
                if dest in TARGETS:
                    hits.setdefault(pc, path)
                elif len(path) < 5:
                    todo.append((dest, path + [pc]))
        result[name] = dict(root=root, witnesses=hits)
    return result


def roster(data, method):
    names = re.findall(r'"(\w+)"', array(source("bridge.rs"), "const CHARACTERS:"))
    text = source("stage/replay/attacks.rs")

    def rows(name):
        return [tuple(int(x, 16) for x in re.findall(r"0x\w+", row))
                for row in re.findall(r"\(([^)]+)\)", array(text, "const " + name + ":"))]

    def slot(vt, offset):
        # Pinned PE .rdata starts at RVA 0x17b000, file offset 0x179600.
        entry = struct.unpack_from("<I", data, vt + offset - 0x1a00)[0] - BASE
        return dict(vtable=hex(vt), **method(entry))

    result = {}
    for name, (controller, attack, size), (bomb, length) in zip(
            names, rows("PRIMARY_ATTACKS"), rows("BOMBS"), strict=True):
        result[name] = dict(attack=dict(size=size, **slot(attack, 20)),
                            bomb=dict(size=length, **slot(bomb, 16)),
                            factory=slot(controller, 0x28), initialize=slot(attack, 4))
    secondary = text.split("const REIMU_SECONDARY:", 1)[1].split(";")[0]
    _, vt, size = [int(x, 16) for x in re.findall(r"0x\w+", secondary)]
    result["Reimu"]["secondary"] = dict(size=size, **slot(vt, 20))
    return result


def card_lifetimes(data, code, following, tables, method, calls):
    """Compare each native factory arm with the snapshot layout, by ID."""
    rows = array(source("stage/replay/world.rs"), "const CARDS:")
    captured = [(int(v, 16), int(n, 16)) for v, n in
                re.findall(r"\((0x\w+), (0x\w+)\)", rows)]
    cases = tables[0xdebe6]
    if len(captured) != 39 or len(cases) != 40:
        raise ValueError("review ability card IDs")
    cards = []
    for number, entry in enumerate(cases):
        # IDs 5 and 6 delegate to separate constructor helpers.
        pc = entry
        if code[pc] == ("push", "ecx"):
            op, arg = code[following[pc]]
            if op != "call" or direct(arg) is None:
                raise ValueError(f"review card helper {number}")
            pc = direct(arg)
        size = allocation = vt = None
        for _ in range(40):
            op, arg = code[pc]
            if op == "push" and arg in ("0x60", "0x64"):
                size = int(arg, 16)
            if op == "call" and direct(arg) == 0xd6b50:
                allocation = pc
            store = re.fullmatch(r"DWORD PTR \[e(?:si|dx)\],(0x5a\w+)", arg)
            if op == "mov" and store:
                vt = int(store[1], 16) - BASE
                break
            if op.startswith(("j", "ret")):
                break
            pc = following[pc]
        if not (size and allocation and vt):
            raise ValueError(f"review card constructor {number}")
        if number < len(captured) and captured[number] != (vt, size):
            raise ValueError(f"card {number} differs from snapshot layout")
        slots = struct.unpack_from("<23I", data, vt - 0x1a00)
        forwarded = {}
        for index, addr in enumerate(slots):
            target = addr - BASE
            if target in (0x8410, 0x8540):
                offset = 0x30 if target == 0x8410 else 0x54
                if (code[target] != ("mov", "eax,DWORD PTR [ecx]") or
                        code[target + 2] != ("jmp", f"DWORD PTR [eax+{offset:#x}]")):
                    raise ValueError(f"review card forwarding at {target:#x}")
                forwarded[hex(index * 4)] = hex(slots[offset // 4] - BASE)
        destructor = method(slots[-1] - BASE)
        deletes = [site for site, dest in destructor["calls"].items() if dest == "0x6338c"]
        if (len(deletes) != 1 or destructor["unresolved"] or
                code[int(deletes[0], 16) - 3] != ("push", hex(size))):
            raise ValueError(f"review card destructor {number}")
        cards.append(dict(id=number, entry=hex(entry), allocation=hex(allocation),
                          size=size, vtable=hex(vt), captured_layout=number < len(captured),
                          slots=[hex(slot - BASE) for slot in slots], forwarded=forwarded,
                          sized_delete=deletes[0]))
    releases = {}
    for entry, invoke, free in [(0xddde0, 0xdde93, 0xddebc), (0xde0e0, 0xde275, 0xde296),
                                (0xde2f0, 0xde312, 0xde33b)]:
        sites = method(entry)["calls"]
        if (code[invoke - 2] != ("push", "0x0") or sites[hex(invoke)] != "DWORD PTR [eax+0x58]"
                or sites[hex(free)] != "0x633ed"):
            raise ValueError(f"review card release at {entry:#x}")
        releases[hex(entry)] = dict(destructor_call=hex(invoke), free=hex(free),
                                    hook=calls["0x633ed"][hex(free)])
    return dict(classes=cards, releases=releases)


def dispatch(data, code, following, literals, ecl, tables):
    """Decode the two compressed switches. Stop at the VM's common continuations."""
    sites = defaultdict(dict)
    for name, routine in ecl["routines"].items():
        for opcode, count in routine["opcodes"].items():
            sites[opcode][name] = count
    result = {}
    # 529, 530, 570 and 571 index a second table using enemy +0x6398.
    switches = {}
    for pc, table, count in [(0x101c28, 0x105848, 4), (0x101cee, 0x105858, 4),
                             (0x101de0, 0x105868, 8), (0x101e45, 0x105888, 8)]:
        entries = struct.unpack_from(f"<{count}I", data, table - 0xc00)
        switches[pc] = [addr - BASE for addr in entries]
        if tables.setdefault(pc, switches[pc]) != switches[pc]:
            raise ValueError(f"conflicting switch at {pc:#x}")
    for opcode in sorted(sites):
        if 0 <= opcode <= 97:
            first, selectors, table = 0, 0x16b0d8, 0x16afbc
            boundaries = {0x168831, 0x168957, 0x16896a, 0x168990, 0x16af39, 0x16af3d}
        elif 300 <= opcode <= 1042:
            first, selectors, table = 300, 0x105560, 0x10524c
            boundaries = set()
        else:
            raise ValueError(f"unknown stock dispatch for {opcode}")
        index = data[selectors - 0xc00 + opcode - first]
        entry = struct.unpack_from("<I", data, table - 0xc00 + 4 * index)[0] - BASE
        if entry not in code or entry == 0x16af16 or (entry == 0x105234) != (opcode in (901, 902)):
            raise ValueError(f"review opcode {opcode} at {entry:#x}")
        result[opcode] = dict(sites=sites[opcode], selector=index,
                              **walk(entry, code, following, literals, boundaries, switches))
        if result[opcode]["unresolved"]:
            raise ValueError(f"unresolved local branch in opcode {opcode}")
    return result


def reachable(roots, method):
    """Store each direct callee once. Keep terminal allocator/RNG calls as edges."""
    pending = deque(roots)
    graph = {}
    while pending:
        record = pending.popleft()
        for target in record["calls"].values():
            if target in graph or not re.fullmatch(r"0x[0-9a-f]+", target):
                continue
            dest = int(target, 16)
            if dest not in TARGETS | {0x27a0, 0x62f2d}:
                graph[target] = method(dest)
                pending.append(graph[target])
    return graph


def native(exe, ecl):
    data, code = disassemble(exe)
    sites = hooks()
    destinations = TARGETS | RNG_HELPERS
    calls = {hex(target): {} for target in sorted(destinations)}
    rng = defaultdict(list)
    stores = defaultdict(list)
    multipliers = []
    for pc, (op, arg) in code.items():
        if arg.endswith(",0xbc8f"):
            multipliers.append(hex(pc))
        for ref in re.findall(r"\b0x5c66(20|24|34|38|3c|4c)\b", arg):
            rng["0x1c66" + ref].append(hex(pc))
            if op == "mov" and arg.partition(",")[0].endswith("ds:0x5c66" + ref):
                stores["0x1c66" + ref].append(hex(pc))
        if op == "call" and (dest := direct(arg)) in destinations:
            calls[hex(dest)][hex(pc)] = sites.get(pc, (None, None))[1]
    for pc, (target, name) in sites.items():
        # .text starts at RVA 0x1000, file offset 0x400.
        opcode, delta = struct.unpack_from("<Bi", data, pc - 0xc00)
        if opcode != 0xe8 or pc + 5 + delta != target or calls[hex(target)].get(hex(pc)) != name:
            raise ValueError(f"hook mismatch at {pc:#x} ({name})")
    addresses = list(code)
    following = dict(zip(addresses, addresses[1:]))
    literals = {int(pc, 16) for group in rng.values() for pc in group}
    cache = {}
    tables = jump_tables(data, code)

    def method(entry):
        if entry not in cache:
            cache[entry] = walk(entry, code, following, literals, switches=tables)
        return cache[entry]

    characters = roster(data, method)
    for name, slots in characters.items():
        for kind, record in slots.items():
            if kind == "initialize":
                continue
            if kind == "factory":
                if "0xd6b50" not in record["calls"].values():
                    raise ValueError(f"review {name} factory")
                continue
            releases = [pc for pc, dest in record["calls"].items() if dest == "0x633ed"]
            if len(releases) != 1 or record["unresolved"]:
                raise ValueError(f"review {name} {kind} control flow")
            record["release_hook"] = calls["0x633ed"][releases[0]]
    handlers = dispatch(data, code, following, literals, ecl, tables)
    tasks = task_paths(method)
    roots = [method(int(task["root"], 16)) for task in tasks.values()]
    roots.extend(record for slots in characters.values() for record in slots.values())
    cards = card_lifetimes(data, code, following, tables, method, calls)
    card_roots = {int(slot, 16) for row in cards["classes"] for slot in row["slots"]}
    card_roots.update(int(entry, 16) for entry in cards["releases"])
    roots.extend(method(entry) for entry in sorted(card_roots))
    graph = reachable([*roots, *handlers.values()], method)
    graph.update((record["entry"], method(int(record["entry"], 16))) for record in roots)
    used = {site for record in graph.values() for site in record["switches"]}
    used.update(site for record in handlers.values() for site in record["switches"])
    return dict(sha256=SHA256, direct_calls=calls, rng_literals=rng, rng_stores=stores,
                cards=cards,
                switches={hex(pc): list(map(hex, targets)) for pc, targets in tables.items()
                          if hex(pc) in used},
                rng_multiplier_sites=multipliers, roster=characters, tasks=tasks,
                handlers=handlers, methods=graph)


def scripts(directory):
    parser = runpy.run_path(str(ROOT / "scripts/inspect-ecl.py"))
    subs = {}
    by_name = defaultdict(list)
    files = {}
    for path in sorted(directory.glob("*.ecl")):
        files[path.name] = hashlib.sha256(path.read_bytes()).hexdigest()
        for name, ops in parser["routines"](path):
            key = f"{path.name}:{name}"
            if key in subs:
                raise ValueError(f"duplicate routine {key}")
            subs[key] = ops
            by_name[name].append(key)
    if not subs:
        raise ValueError("no ECL routines found")
    known = {name.encode("ascii") for name in by_name}
    routines = {}
    edges = defaultdict(set)
    for key, ops in subs.items():
        refs = []
        for index, (time, opcode, raw, _) in enumerate(ops):
            for name in parser["references"](raw, known):
                targets = by_name[name]
                refs.append(dict(index=index, time=time, opcode=opcode, candidates=targets))
                edges[key].update(targets)
        routines[key] = dict(opcodes=Counter(op for _, op, _, _ in ops), references=refs)
    def closure(key, local):
        pending = [key]
        seen = set()
        while pending:
            node = pending.pop()
            if node not in seen:
                seen.add(node)
                for target in edges[node]:
                    if not local or target.partition(":")[0] == key.partition(":")[0]:
                        pending.append(target)
        return sorted(seen)

    for key, record in routines.items():
        record["closure"] = closure(key, False)
        record["same_file"] = closure(key, True)
    return dict(files=files, routines=routines)


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("exe", type=Path)
    cli.add_argument("ecl", type=Path)
    cli.add_argument("output", type=Path)
    args = cli.parse_args()
    ecl = scripts(args.ecl)
    report = dict(native(args.exe, ecl), ecl=ecl)
    with args.output.open("x", encoding="utf-8") as output:
        json.dump(report, output, indent=2)
        output.write("\n")
