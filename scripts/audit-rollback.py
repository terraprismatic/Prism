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
SIZED_DELETE = 0x6338c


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
    for name, target in (("trial_enemy_factory", 0xd6b50), ("trial_bulk_enemy", 0x633ed)):
        site = re.search(rf'name: "{name}",\s+rva: (0x\w+)', lab).group(1)
        add(site, target, name)
    for group in ("releases", "network_releases"):
        for site, name in re.findall(r'\((0x\w+), "(\w+)"\)', array(lab, "let " + group)):
            add(site, 0x633ed, name)
    deletes = lab.split("let target = 0x6338c;", 1)[0].rsplit("for (rva, name) in [", 1)[1]
    for site, name in re.findall(r'\((0x\w+), "(\w+)"\)', deletes):
        add(site, SIZED_DELETE, name)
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
    # Seven direct call targets regain alignment after a three-byte prologue.
    for entry in (0xc19c0, 0xc5fa0, 0xd4dc0, 0xd6760, 0x10f1d0, 0x14e490, 0x14f020):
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
                selector = re.fullmatch(rf"{reg},BYTE PTR \[(\w+)\+(0x\w+)\]", before[-1][1])
                if selector:
                    # The bounded input and the selected table index can use
                    # different registers, e.g. Ran's EDX -> EAX at 19D0C.
                    reg = selector[1]
                    before.pop()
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
                    offset = int(selector[2], 16) - BASE - 0xc00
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


def separate_frees(code, following, calls):
    """Find short paths from indirect calls with a zero argument to free."""
    result = {}
    for pc, (op, arg) in code.items():
        if op != "call" or "[" not in arg or code.get(pc - 2) != ("push", "0x0"):
            continue
        at = following[pc]
        path = []
        while at in following and len(path) < 16:
            inst, operand = code[at]
            path.append(hex(at))
            if inst == "call":
                target = direct(operand)
                if target in (0x633ed, 0x7a4db, SIZED_DELETE):
                    result[hex(pc)] = dict(operand=arg, free=hex(at), path=path,
                                           hook=calls[hex(target)][hex(at)])
                    break
                if target != 0x6230c:  # Enter the allocator lock.
                    break
            if inst == "jmp":
                at = direct(operand)
            elif inst.startswith("ret") or inst in ("int3", "ud2"):
                break
            else:
                # Stay on the normal fallthrough path for conditional checks.
                at = following[at]
    return result


def projectile_pools(code, calls):
    """Check fixed arrays against the tracked manager boundaries."""
    managers = array(source("stage.rs"), "const MANAGERS:")
    pools = {}
    for priority, count_pc, stride_pc, base_pc, destroy, size_pc, release in (
            (37, 0xdc98, 0xdc9d, 0xdca2, 0xdcaa, 0xdcbb, 0xdcc1),
            (38, 0x14666, 0x1466b, 0x14670, 0x14674, 0x14685, 0x1468b)):
        count, stride, size = (int(code[pc][1], 16) for pc in (count_pc, stride_pc, size_pc))
        offset = int(re.fullmatch(r"eax,\[esi\+(0x\w+)\]", code[base_pc][1])[1], 16)
        captured = int(re.search(rf", {priority}, 0x\w+, (0x\w+),", managers)[1], 16)
        if (code[destroy] != ("call", "0x463474") or size != captured
                or offset + count * stride > size):
            raise ValueError(f"review projectile manager {priority}")
        pools[priority] = dict(size=size, count=count, stride=stride, offset=offset,
                               array_destructor=hex(destroy), sized_delete=hex(release),
                               hook=calls[hex(SIZED_DELETE)][hex(release)])
    return pools


def enemy_lifetimes(data, code, method, calls, handlers, pairs):
    """Join enemy and script allocations to deleting destructors and caller frees."""
    classes = {}
    for name, push, allocations, store, count, slot, releases in [
        ("manager", 0x10b4f3, [0x10b502, 0x1189e2], 0x10d4e, 3, 0, [(0x10b45a, 0x10b47a)]),
        ("enemy", 0x10d444, [0x10d453], 0x10d461, 6, 0,
         [(0x10b34d, 0x10b375), (0x11e60, 0x11e88)]),
        ("scripts", 0x10bc2a, [0x10bc39], 0x10bca5, 3, 2, [(0x10b6b3, 0x10b6d4)]),
    ]:
        size = int(code[push][1], 16)
        vt = int(code[store][1].split(",")[1], 16) - BASE
        slots = [addr - BASE for addr in struct.unpack_from(f"<{count}I", data, vt - 0x1a00)]
        delete = method(slots[slot])
        sized = [pc for pc, dest in delete["calls"].items() if dest == hex(SIZED_DELETE)]
        if (len(sized) != 1 or code[int(sized[0], 16)-6] != ("push", hex(size))
                or any(hex(pc) not in calls["0xd6b50"] or code[pc-15] != ("push", hex(size))
                       for pc in allocations)):
            raise ValueError(f"review {name} allocation and delete")
        owners = {}
        for invoke, free in releases:
            pair = pairs[hex(invoke)]
            operand = "DWORD PTR [eax]" if slot == 0 else f"DWORD PTR [eax+{slot*4:#x}]"
            if pair["free"] != hex(free) or pair["operand"] != operand:
                raise ValueError(f"review {name} release at {invoke:#x}")
            owners[hex(invoke)] = dict(free=pair["free"], hook=pair["hook"])
        classes[name] = dict(size=size, allocations=list(map(hex, allocations)), vtable=hex(vt),
                             slots=list(map(hex, slots)), destructor=delete["entry"],
                             sized_delete=sized[0], releases=owners)

    stage, ecl = source("stage.rs"), source("stage/replay/ecl.rs")
    for text, name, value in [
        (stage, "ENEMY_LEN", classes["enemy"]["size"]), (stage, "ENEMY_IDS", 0x1d1a44),
        (stage, "ENEMY_NODE", 0x152c), (ecl, "HEAD", 0x121c), (ecl, "OWNER", 0x1018),
        (ecl, "CONTEXT", int(code[0x168302][1], 16)), (ecl, "NODE", int(code[0x16832f][1], 16)),
    ]:
        if not re.search(rf"const {name}: usize = {value:#x};", text):
            raise ValueError(f"review snapshot layout {name}")
    for pc, operand in [(0x10d4b2, "ebx,[edi+0x152c]"), (0x168360, "edx,[edi+0x121c]"),
                        (0x10b307, "esi,DWORD PTR [ebx+0x4b50]"),
                        (0x11e40, "ecx,DWORD PTR [esi+0x4b50]"),
                        (0x16836d, "DWORD PTR [esi+0x1018],edi"),
                        (0x10d59b, "eax,DWORD PTR [eax+0x4b48]"),
                        (0x10d5a1, "DWORD PTR [edi+0x1218],eax")]:
        if code[pc][1] != operand:
            raise ValueError(f"review enemy layout at {pc:#x}")
    if any(handlers[op]["calls"].get("0x16894e") != "0x1682d0" for op in (15, 16)):
        raise ValueError("review parallel ECL creation")

    callers = defaultdict(list)
    stores = {}
    for pc, (op, arg) in code.items():
        if op == "call":
            callers[direct(arg)].append(pc)
        if op == "mov" and re.search(r"ds:0x5d1a4[48a]$", arg.partition(",")[0]):
            stores[hex(pc)] = arg
    # F2F0 releases the nodes. F220 initializes the embedded head on reuse.
    resets = {}
    for site in callers[0xf2f0]:
        init = next((pc for pc in callers[0xf220] if 0 < pc - site <= 11), None)
        if init is None and site not in (0x11cf2, 0x10ab6b):
            raise ValueError(f"review parallel ECL reset at {site:#x}")
        resets[hex(site)] = hex(init) if init else None
    return dict(classes=classes, factory_calls=list(map(hex, callers[0x10d410])),
                bulk_clear_calls=list(map(hex, callers[0x11df0])), id_stores=stores,
                parallel_allocations={hex(pc): calls["0xd6b50"][hex(pc)]
                                      for pc in (0x168311, 0x16833b)},
                child_frees={hex(pc): calls["0x633ed"][hex(pc)]
                             for pc in (0x10ab40, 0xf327, 0xf357, 0x16b571, 0x16b5e7)},
                reset_to_init=resets)


def laser_lifetimes(data, code, method, calls, tables, handlers):
    """Follow the factory selectors, virtual initialization and separate owner frees."""
    source_text = source("stage/replay/attacks.rs")
    curve = re.search(r"const CURVE_CLASS: usize = (0x\w+)", source_text)[1]
    layouts = {(int(vt, 16), int(size, 16)) for vt, size in re.findall(
        r"\(Some\((0x\w+)\), (0x\w+)\) =>", source_text.replace("Some(CURVE_CLASS)", f"Some({curve})"))}
    classes = []
    # Opcode, call to manager, factory call, constructor size push and vptr store.
    cases = [(702, 0x1033ed, 0x130e29, 0x160ed, 0x16120),
             (703, 0x1036a0, 0x130e3b, 0x154ef, 0x15532),
             (711, 0x103a81, 0x130e5f, 0x157cf, 0x15812),
             (713, 0x103871, 0x130e4d, 0x1564f, 0x15692)]
    for selector, (opcode, site, factory, push, store) in enumerate(cases):
        arm = tables[0x130e21][selector]
        target = method(0x130df0)["calls"][hex(factory)]
        index = data[0x105560 - 0xc00 + opcode - 300]
        entry = struct.unpack_from("<I", data, 0x10524c - 0xc00 + 4*index)[0] - BASE
        if (not arm <= factory < arm + 12 or method(entry)["calls"].get(hex(site)) != "0x130df0"
                or ("push", hex(selector)) not in [code.get(pc) for pc in range(site-6, site)]):
            raise ValueError(f"review laser dispatch {opcode}")
        size = int(code[push][1], 16)
        vt = int(code[store][1].split(",")[1], 16) - BASE
        slots = [addr - BASE for addr in struct.unpack_from("<35I", data, vt - 0x1a00)]
        delete = method(slots[34])
        sized = [pc for pc, dest in delete["calls"].items() if dest == hex(SIZED_DELETE)]
        if len(sized) != 1 or "0x16260" not in delete["calls"].values():
            raise ValueError(f"review laser destructor {opcode}")
        free_pc = int(sized[0], 16)
        if ("push", hex(size)) not in [code.get(i) for i in range(free_pc - 10, free_pc)]:
            raise ValueError(f"review laser destructor {opcode}")
        classes.append(dict(selector=selector, opcode=opcode, stock=opcode in handlers,
                            site=hex(site), factory=target, size=size, vtable=hex(vt),
                            captured_layout=(vt, size) in layouts, slots=list(map(hex, slots)),
                            sized_delete=sized[0]))
    releases = {}
    for invoke, free in [(0x13473, 0x13497), (0xf9d07, 0xf9d33), (0x115b23, 0x115b4f),
                         (0x115f72, 0x115f9e), (0x13083a, 0x1308c4), (0x1308a0, 0x1308c4)]:
        if code[invoke-2] != ("push", "0x0") or code[invoke] != ("call", "DWORD PTR [eax+0x88]"):
            raise ValueError(f"review laser release at {invoke:#x}")
        releases[hex(invoke)] = dict(free=hex(free), hook=calls["0x633ed"][hex(free)])
    return dict(classes=classes, releases=releases)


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


def shot_attempts(rows, clocks):
    """Count schedule matches before gate occupancy and retirement checks."""
    return [sum(pair[r["clock"] - 1] % r["period"] == r["phase"] for r in rows)
            for pair in clocks]


def shot_patterns(directory, data, code, characters):
    """Resolve stock SHT rows and count schedule matches before any live checks."""
    for pc, op, arg in [
        (0x147b8a, "mov", "edx,0xf0"), (0x147b97, "add", "eax,0x190"),
        (0x14faae, "add", "esi,0x78"), (0x14f9d8, "mov", "al,BYTE PTR [esi+0x32]"),
        (0x14e874, "push", "0xe"), (0x14e8cc, "push", "0x77"),
        (0xde9f8, "cmp", "BYTE PTR [eax+ebx*8+0x29],0x2"),
        (0x14fa72, "cmp", "BYTE PTR [eax+ecx*8+0x29],0x2"),
        (0x14fc90, "cmp", "BYTE PTR [eax+ecx*8+0x29],0x2"),
        (0x2f3ae, "push", "0x78"),
        (0x14eb4b, "mov", "DWORD PTR [eax+ecx*4+0x12894],0x1"),
        (0x14cccd, "mov", "DWORD PTR [eax+ecx*4+0x12894],0x0"),
        (0x14d93c, "mov", "DWORD PTR [eax+ecx*4+0x12894],0x0"),
        (0x14f17f, "je", "0x54f1f6"),
        (0x14e82a, "call", "DWORD PTR [eax+0x1c]"),
        (0x14df5b, "mov", "eax,DWORD PTR [esi+ecx*8+0x34]"),
        (0x14e094, "cmp", "al,0x2"), (0x14e096, "je", "0x54e27b"),
        (0x14e09c, "cmp", "al,0x8"), (0x14e09e, "je", "0x54e27b"),
        (0x14e0d9, "cmp", "DWORD PTR [edi+0x1c],0xf"), (0x14e0dd, "jl", "0x54e27b"),
    ]:
        if code[pc] != (op, arg):
            raise ValueError(f"review shot dispatch at {pc:#x}")

    tables = {}
    layout = [("initialize", 0x1a0440, 23), ("update", 0x1a0400, 16),
              ("unused", 0x1a03fc, 1), ("hit", 0x1a03d0, 11)]
    for index, (role, base, capacity) in enumerate(layout):
        pc = 0x14ea65 + 14 * index
        if (code[pc] != ("mov", f"eax,DWORD PTR [edx+esi*8+{0x48 + 4 * index:#x}]")
                or code[pc + 4] != ("mov", f"eax,DWORD PTR [eax*4+{BASE + base:#x}]")):
            raise ValueError(f"review shot callback table at {pc:#x}")
        tables[role] = dict(base=hex(base), capacity=capacity, slots={})

    files = {}
    for number, name in enumerate(characters):
        path = directory / f"pl{number:02}.sht"
        raw = path.read_bytes()
        if len(raw) < 0x190 or struct.unpack_from("<H", raw, 2)[0] != 40:
            raise ValueError(f"invalid shot header in {path}")
        offsets = struct.unpack_from("<40i", raw, 0xf0)
        if offsets[-2:] != (-1, -1) or offsets[0] != 0:
            raise ValueError(f"unexpected shot directory in {path}")
        starts = [0x190 + offset for offset in offsets[:-2]] + [len(raw)]
        groups = []
        for group, (start, end) in enumerate(zip(starts, starts[1:])):
            if (not 0x190 <= start < end <= len(raw) or (end - start) % 0x78 != 4
                    or raw[end-4:end] != b"\xff" * 4):
                raise ValueError(f"invalid shot group {group} in {path}")
            rows = []
            for pos in range(start, end - 4, 0x78):
                period, phase = struct.unpack_from("<bb", raw, pos)
                alternate, shift = struct.unpack_from("<bb", raw, pos + 0x32)
                kind = raw[pos + 0x29]
                gate = struct.unpack_from("<i", raw, pos + 0x38)[0] if kind == 2 else None
                if (period <= 0 or alternate < 0 or (gate is not None and not 0 <= gate < 30)):
                    raise ValueError(f"review shot timing or gate in {path} at {pos:#x}")
                slots = dict(zip(tables, struct.unpack_from("<4I", raw, pos + 0x48)))
                for role, slot in slots.items():
                    table = tables[role]
                    if slot >= table["capacity"]:
                        raise ValueError(f"invalid {role} slot in {path} at {pos:#x}")
                    at = int(table["base"], 16) - 0x1a00 + slot * 4
                    ptr, = struct.unpack_from("<I", data, at)
                    if (ptr == 0) != (slot == 0) or (ptr and ptr - BASE not in code):
                        raise ValueError(f"invalid {role} target in {path} at {pos:#x}")
                    table["slots"][slot] = hex(ptr - BASE) if ptr else None
                timeout, = struct.unpack_from("<i", raw, pos + 0x34)
                rows.append(dict(offset=hex(pos), kind=kind, gate=gate, slots=slots, timeout=timeout,
                                 clock=2 if alternate else 1, period=alternate or period,
                                 phase=shift if alternate else phase))
            # Hypothetical uninterrupted firing from zero. Ignore deaths and gate occupancy.
            counts = shot_attempts(rows, ((tick % 15, tick) for tick in range(120)))
            groups.append(dict(rows=rows, sha256=hashlib.sha256(raw[start:end]).hexdigest(),
                               attempts_120=sum(counts), peak_attempts=max(counts)))
        files[name] = dict(file=path.name, sha256=hashlib.sha256(raw).hexdigest(), groups=groups)
    return dict(files=files, callbacks=tables)


def shot_sources(shots, code, method, charges, cards):
    """Separate stock shot definitions from direct native firing paths."""
    files = shots["files"]
    card_groups = {}
    for row in cards["classes"]:
        entry = int(row["slots"][7], 16)
        for site, target in method(entry)["calls"].items():
            if target != "0xde910":
                continue
            pushes = [code[pc][1] for pc in range(entry, int(site, 16))
                      if pc in code and code[pc][0] == "push"]
            if len(pushes) < 4 or pushes[-3:] != [
                    "DWORD PTR [ebp+0xc]", "DWORD PTR [ebp+0x8]", "DWORD PTR [ecx+0x60]"]:
                raise ValueError(f"review card shot arguments at {site}")
            group = int(pushes[-4], 16)
            if not 20 <= group < 38 or group in card_groups:
                raise ValueError(f"review card group argument at {site}")
            groups = [f["groups"][group] for f in files.values()]
            if len({g["sha256"] for g in groups}) != 1:
                raise ValueError(f"review shared shot group {group}")
            rng = defaultdict(set)
            for shot in groups[0]["rows"]:
                for role, slot in shot["slots"].items():
                    callback = shots["callbacks"][role]["slots"][slot]
                    if callback:
                        draws = [pc for pc, dest in method(int(callback, 16))["calls"].items()
                                 if dest == "0x2540"]
                        if draws:
                            rng[role].update(draws)
            card_groups[group] = dict(card=row["id"], entry=hex(entry), site=site,
                                      direct_rng_calls={role: sorted(pcs) for role, pcs in rng.items()})
    if set(card_groups) != set(range(20, 38)):
        raise ValueError("review card shot coverage")

    controllers = {}
    for name, entries in charges["controllers"].items():
        update = method(int(entries["update"], 16))
        sites = [pc for pc, target in update["calls"].items() if target == "0x14f990"]
        roots = [method(int(entries[key], 16)) for key in ("lower", "level2", "update")]
        graph = reachable(roots, method)
        controllers[name] = dict(scheduler_calls=sites, reaches_shot_allocator="0x14f150" in graph,
                                 reaches_damage_allocator="0x11eac0" in graph)
    for target, sites in [
        (0x14f990, {"0x14e7f5"} | {pc for r in controllers.values() for pc in r["scheduler_calls"]}),
        (0xde910, {r["site"] for r in card_groups.values()}),
    ]:
        actual = {hex(pc) for pc, (op, arg) in code.items() if op == "call" and direct(arg) == target}
        if actual != sites:
            raise ValueError(f"review unclassified shot callers of {target:#x}")

    # For these handlers both release slots write the same field, read by
    # separate timer-limited branches. Each sample assumes unit timer steps.
    for name, field, stores, limits, pushes, mirror in [
        ("Seiran", 0xd8, (0x18d05, 0x1bf18), (0x14154f, 0x14158f), (0x141554, 0x141596), False),
        ("Aunn", 0xd4, (0x1a995, 0x1aa07), (0x13ed7f, 0x13edbf), (0x13ed84, 0x13edc4), False),
        ("Suika", 0xd8, (0x26add, 0x26b7b), (0x26da0, 0x26e24), (0x26da5, 0x26e2b), True),
        ("Enoko", 0xd8, (0x23f6e, 0x23fe6), (0x2a683, 0x2a714), (0x2a688, 0x2a719), True),
    ]:
        for i, role in enumerate(("lower", "level2")):
            group = 10 + i
            op, arg = code[limits[i]]
            pc = pushes[i]
            if (code[stores[i]] != ("mov", f"DWORD PTR [ecx+{field:#x}],{group:#x}")
                    or op != "cmp" or not arg.startswith("eax,0x")
                    or code[pc] != ("push", f"DWORD PTR [edi+{field:#x}]")
                    or code[pc + 6] != ("push", "eax" if mirror else "0x0")
                    or code[pc + (7 if mirror else 8)] != ("push", "eax")):
                raise ValueError(f"review {name} {role} firing window")
            ticks = int(arg.split(",")[1], 16)
            rows = files[name]["groups"][group]["rows"]
            counts = shot_attempts(rows, ((t, t if mirror else 0) for t in range(ticks)))
            controllers[name][role] = dict(group=group, ticks=ticks, attempts=sum(counts),
                                            peak_attempts=max(counts))
    return dict(card_groups=card_groups, controllers=controllers)


def shot_lifetimes(code, method, cards, shots):
    """Trace shot owners through animation publication, hit and deferred removal."""
    paths = {}
    for entry, edges in [
        (0x14e960, {0x14ed5b: 0xcb960, 0x14ed9c: 0xcb8b0}),
        (0xcb960, {0xcb9c2: 0xcacd0, 0xcbb84: 0xcbf30}),
        (0x14df10, {0x14df6d: 0xcb830, 0x14e062: 0xcb8b0, 0x14e06f: 0x14f020,
                    0x14e2a1: 0x120240}),
        (0x14fba0, {0x14fbba: 0xcb8b0, 0x14fc47: 0x120320}),
        (0x14f020, {0x14f030: 0xcb3d0}),
        (0xcb3d0, {0xcb3de: 0xcb8b0, 0xcb404: 0xcb710}),
        (0xcc980, {0xcc9da: 0xcccc0, 0xcc9e5: 0xcccc0}),
        (0xcca30, {0xccaa4: 0xcce00, 0xccaaf: 0xcce00}),
        (0xcccc0, {0xccd2f: 0xccaf0, 0xccd47: 0xcbbd0}),
        (0xcce00, {0xcce6f: 0xccaf0, 0xcce87: 0xcbbd0}),
    ]:
        calls = method(entry)["calls"]
        paths[hex(entry)] = {}
        for pc, target in edges.items():
            if calls.get(hex(pc)) != hex(target):
                raise ValueError(f"review shot lifetime at {pc:#x}")
            paths[hex(entry)][hex(pc)] = calls[hex(pc)]

    for pc, op, arg in [
        (0x14ed2a, "push", "0x0"), (0x14ed85, "call", "DWORD PTR [eax+0x28]"),
        (0x14edae, "movzx", "ecx,BYTE PTR [edx+0x4cc]"),
        (0xcbf89, "inc", "DWORD PTR [ecx+0x8200f7c]"),
        (0xcbfbe, "mov", "DWORD PTR [edi+0x4d8],ecx"),
        (0xcb932, "cmp", "BYTE PTR [edx+0xd98],0x0"),
        (0xcb943, "cmp", "DWORD PTR [edx+0xc2c],eax"),
        (0x14fbff, "mov", "DWORD PTR [esi+0x9c],0x2"),
        (0x14fc4c, "mov", "DWORD PTR [esi+0xdc],0x0"),
        (0xcb3e7, "mov", "DWORD PTR [eax+0x578],0x1"),
        (0xcb411, "mov", "DWORD PTR [esi],0x0"),
        (0xcccca, "mov", "esi,DWORD PTR [ecx+0x8]"),
        (0xcce0a, "mov", "esi,DWORD PTR [ecx]"),
        (0xccb68, "mov", "DWORD PTR [edi+0x578],0x2"),
        (0xcbd0c, "mov", "BYTE PTR [eax+ecx*1+0xd98],0x0"),
        (0xcbd44, "mov", "DWORD PTR [esi+0x4d8],0x0"),
    ]:
        if code.get(pc) != (op, arg):
            raise ValueError(f"review shot ownership at {pc:#x}")

    hooks = Counter(row["slots"][10] for row in cards["classes"])
    result = dict(paths=paths, card_hooks=dict(hooks))
    if shots:
        targets = {"0xcb8b0", "0xcb830", "0xcb3d0", "0x120240", "0x120320", "0x14fba0"}
        callbacks = result["callbacks"] = {}
        for kind, table in shots["callbacks"].items():
            for slot, entry in table["slots"].items():
                if not entry:
                    continue
                calls = method(int(entry, 16))["calls"]
                edges = {pc: dest for pc, dest in calls.items() if dest in targets}
                if edges:
                    callbacks[f"{kind}.{slot}"] = dict(entry=entry, calls=edges)
    return result


def damage_collection(code, following, method):
    """Index accesses through the saved record pointer across callback retirement."""
    # ESI holds the current record in 120450. Hit 3 and 9 reload ESI
    # from the second lookup (shot +DC), after creating a radial record.
    def accesses(start, stop):
        result = {}
        pc = start
        while pc < stop:
            op, arg = code[pc]
            if "[esi+" in arg:
                result[hex(pc)] = f"{op} {arg}"
            pc = following[pc]
        return result

    for pc, op, arg in [
        (0x109ad1, "push", "0x1"),
        (0x109c4b, "push", "0x0"),
        # The dispatching enemy pass supplies either a radius or an
        # extent pointer. A fresh shot takes the zero shape-mask path.
        (0x109bf6, "mov", "ecx,DWORD PTR [edi+0x516c]"),
        (0x109c03, "test", "cl,0x21"),
        (0x109c06, "jne", "0x509ee0"),
        (0x109c0c, "movss", "xmm0,DWORD PTR [edi+0x120]"),
        (0x109c22, "jbe", "0x509cc7"),
        (0x109c34, "test", "ecx,0x1000"),
        (0x109c42, "push", "DWORD PTR [eax+0x6858]"),
        (0x109c56, "jne", "0x509c6c"),
        (0x109c68, "push", "0x0"),
        (0x109c7b, "push", "edx"),
        (0x109c7d, "call", "0x520450"),
        (0x11eae8, "mov", "esi,DWORD PTR [edi+0x6440]"),
        (0x11eaf0, "je", "0x51eba3"),
        (0x11ebac, "push", "0xc8"),
        (0x11ebbb, "call", "0x4d6b50"),
        (0x11f373, "and", "eax,0xffffffc1"),
        (0x11f498, "mov", "DWORD PTR [edi+0xa8],0x0"),
        (0x11f4ac, "mov", "DWORD PTR [edi+0xb0],0x0"),
        (0x11e67a, "and", "eax,0xe"),
        (0x11e67d, "jne", "0x51e740"),
        (0x11e68b, "je", "0x51e6f5"),
        (0x11e6de, "call", "0x4d2c30"),
        (0x11e736, "call", "0x4d44e0"),
        # The collision probe forwards ECX, XMM3 and three stack words.
        # Its observer uses the collector's preserved EBX and ESI.
        (0x120451, "mov", "ebx,esp"),
        (0x120473, "mov", "eax,DWORD PTR [ebx+0x8]"),
        (0x120480, "mov", "DWORD PTR [ebp-0x3c],eax"),
        (0x120483, "mov", "eax,DWORD PTR [ebx+0xc]"),
        (0x120486, "mov", "DWORD PTR [ebp-0x40],eax"),
        (0x120596, "movss", "xmm0,DWORD PTR [ebx+0x10]"),
        (0x12059b, "movaps", "xmm3,xmm1"),
        (0x1205a4, "mov", "ecx,esi"),
        (0x1205a6, "push", "DWORD PTR [ebp-0x40]"),
        (0x1205a9, "push", "DWORD PTR [ebp-0x3c]"),
        (0x1205b1, "test", "al,al"),
        (0x11e6f2, "ret", "0xc"),
        (0x11e9a5, "ret", "0xc"),
        (0x1205fe, "mov", "eax,DWORD PTR [ebx+0x20]"),
        (0x11f450, "dec", "eax"),
        (0x11f451, "mov", "DWORD PTR [edi+0x7c],eax"),
        (0x11f484, "mov", "DWORD PTR [edi+0xa4],0x1"),
        (0x11f4a2, "mov", "DWORD PTR [edi+0xac],0x0"),
        (0x12052e, "mov", "DWORD PTR [edi+ecx*4+0x6428],eax"),
        (0x12054d, "mov", "DWORD PTR [ebp-0x4c],eax"),
        (0x120554, "mov", "eax,DWORD PTR [eax+0x4]"),
        (0x120557, "mov", "DWORD PTR [edi+ecx*4+0x6428],eax"),
        (0x12055e, "mov", "esi,DWORD PTR [edx]"),
        (0x120560, "mov", "eax,DWORD PTR [esi+0x80]"),
        (0x120566, "cmp", "eax,DWORD PTR [esi+0x7c]"),
        (0x120569, "je", "0x52079e"),
        (0x120570, "idiv", "DWORD PTR [esi+0xa4]"),
        (0x12057e, "cmp", "DWORD PTR [esi+0xac],edx"),
        (0x12058a, "cmp", "DWORD PTR [esi+0x98],edx"),
        (0x1205ac, "call", "0x51e670"),
        (0x1205b3, "je", "0x52079e"),
        (0x1205b9, "mov", "ecx,DWORD PTR [esi+0xb0]"),
        (0x120609, "cmp", "DWORD PTR [esi+0xa8],eax"),
        (0x120615, "mov", "DWORD PTR [esi+0xa8],eax"),
        (0x1206d6, "cmp", "DWORD PTR [ebx+0x1c],0x0"),
        (0x1206e0, "jne", "0x520731"),
        (0x120717, "push", "esi"),
        (0x120718, "call", "eax"),
        (0x12071f, "cmovns", "edi,eax"),
        (0x120722, "mov", "eax,DWORD PTR [esi+0x98]"),
        (0x120728, "add", "DWORD PTR [esi+0x9c],eax"),
        (0x12075c, "test", "BYTE PTR [esi+0x14],0x20"),
        (0x120778, "or", "DWORD PTR [eax+0x63a0],0x2000000"),
        (0x120788, "cmp", "eax,0x98967f"),
        (0x12079e, "mov", "edx,DWORD PTR [ebp-0x4c]"),
        (0x11ffc4, "mov", "DWORD PTR [ebx+0x647c],ecx"),
        (0x11fff8, "mov", "DWORD PTR [ecx*4+0x5d1a90],ebx"),
        (0x14ef32, "push", "0x98967f"),
        (0x11f443, "mov", "eax,DWORD PTR [ebp+0x18]"),
        (0x11f446, "mov", "DWORD PTR [edi+0x80],eax"),
        (0x11f47a, "mov", "DWORD PTR [edi+0xa0],0x98967f"),
        (0x120334, "je", "0x52042f"),
        (0x1203fb, "test", "DWORD PTR [esi],eax"),
        (0x12041c, "push", "esi"),
        (0x14fc4c, "mov", "DWORD PTR [esi+0xdc],0x0"),
        (0x14fc5e, "ret", ""),
    ]:
        if code.get(pc) != (op, arg):
            raise ValueError(f"review damage collection at {pc:#x}")

    copies = {}
    for slot, entry, create, lookup, retire, end in [
        (3, 0x14c5f0, 0x14c649, 0x14c709, 0x14c71a, 0x14c781),
        (9, 0x14a7b0, 0x14a809, 0x14a8c9, 0x14a8da, 0x14a941),
    ]:
        edges = method(entry)["calls"]
        for pc, dest in [(create, 0x1200f0), (lookup, 0x120240), (retire, 0x120320)]:
            if edges.get(hex(pc)) != hex(dest):
                raise ValueError(f"review hit {slot} at {pc:#x}")
        stores = accesses(following[retire], end)
        expected = [f"movups XMMWORD PTR [esi+{offset:#x}],xmm0"
                    for offset in (0x34, 0x44, 0x54, 0x64)]
        if (code[following[lookup]] != ("mov", "esi,eax")
                or code[retire - 2] != ("mov", "ecx,esi")
                or list(stores.values()) != expected + ["movq QWORD PTR [esi+0x74],xmm0"]):
            raise ValueError(f"review post-retirement copy in hit {slot}")
        copies[str(slot)] = dict(entry=hex(entry), radial=hex(create), lookup=hex(lookup),
                                 retire=hex(retire), stores=stores)
    return dict(after_dispatch=accesses(0x12071a, 0x12079e), after_retire=copies,
                shot_collision=dict(enemy_call="0x109c7d", test="0x11e670",
                                    radius="0xd44e0", extents="0xd2c30"))


def damage_records(data, code, following, method, calls):
    """Inventory priority 27 lifetime edges and straight-line radial lookups."""
    targets = {0x11eac0: "allocate", 0x1200f0: "radial", 0x120240: "lookup",
               0x120320: "retire", 0x120450: "collect", 0x14fba0: "shot_hit",
               0x14f150: "shot_allocate", 0x14f020: "shot_retire"}
    sites = {name: [] for name in targets.values()}
    for pc, (op, arg) in code.items():
        if op == "call" and (dest := direct(arg)) in targets:
            sites[targets[dest]].append(hex(pc))

    def straight_line(site):
        pc = int(site, 16)
        while pc in following:
            pc = following[pc]
            op, arg = code[pc]
            if op.startswith(("j", "ret", "loop")) or op == "int3":
                break
            yield pc, op, arg
            if op == "call":
                break

    # The replay probe reads the caller's return PC via the constructor's
    # EBP. Check the entire prologue through the allocator call boundary.
    constructors = {}
    prefix = bytes.fromhex("558bec51538b5d08568bf1f30f115dfc578b86106400008903")
    for site, flags in [(0x11f339, 1), (0x11f4f9, 5), (0x11f6b9, 9),
                        (0x11f879, 7), (0x120109, 3)]:
        entry = site - len(prefix)
        if data[entry - 0xc00:site - 0xc00] != prefix:
            raise ValueError(f"review damage constructor frame at {entry:#x}")
        if (code[site + 0x3d] != ("or", f"eax,{flags:#x}") or
                code[site + 0x40] != ("mov", "DWORD PTR [edi+0x14],eax")):
            raise ValueError(f"review damage flags at {site:#x}")
        callers = [hex(pc) for pc, (op, arg) in code.items()
                   if op == "call" and direct(arg) == entry]
        constructors[hex(site)] = dict(entry=hex(entry), flags=flags, callers=callers)
    constructors["0x2d9f5"] = dict(entry=None, flags=9, callers=[])
    if set(constructors) != set(sites["allocate"]):
        raise ValueError("review damage allocator coverage")
    # A retirement before capture is not necessarily a hit. Keep both
    # active-list drains distinct by RVA, even though they share a label.
    retire_paths = {
        "0x1434e": "active list drain", "0x11ff07": "active list drain",
        "0x11c86e": "world effect cleanup", "0x11fb94": "timer expiry",
        "0x120799": "collector limit", "0x140521": "animation lookup miss",
        "0x14a8da": "shot hit 9", "0x14c3da": "shot hit 4",
        "0x14c71a": "shot hit 3", "0x14cca8": "shot update 9",
        "0x14d917": "shot update 2", "0x14f068": "shot cleanup",
        "0x14fc47": "default shot hit",
    }
    if set(retire_paths) != set(sites["retire"]):
        raise ValueError("review damage retirement paths")
    bomb_update, = struct.unpack_from("<I", data, 0x1a94ec - 0x1a00)
    if bomb_update - BASE != 0x25c80:
        raise ValueError("review Suika bomb update")

    radial = {}
    for site in sites["radial"]:
        row = radial[site] = {}
        for pc, op, arg in straight_line(site):
            if op == "call" and direct(arg) == 0x120240:
                row["lookup"] = hex(pc)
        if not row:
            continue
        for pc, op, arg in straight_line(row["lookup"]):
            if (op, arg) == ("or", "DWORD PTR [eax+0x14],0x10"):
                row["set_bit_10"] = hex(pc)
                break
            if op == "test" and arg in ("eax,eax", "esi,esi", "edx,edx"):
                row["test"] = hex(pc)
                break
            if "[eax+0x14]" in arg:
                row["flags_access"] = hex(pc)
                break
        if len(row) != 2:
            raise ValueError(f"review radial lookup after {site}")

    for entry, edges in [
        (0x1200f0, {0x120109: 0x11eac0}),
        (0x11cc70, {0x11cd74: 0x1200f0, 0x11cd85: 0x120240}),
        (0x11d4e0, {0x11d53d: 0xd6b50, 0x11d800: 0x11cc70}),
        (0x11c8c0, {0x11c911: 0x120240}),
        (0x11c7f0, {0x11c863: 0x120240, 0x11c86e: 0x120320, 0x11c891: 0x633ed}),
        (0x1e750, {0x1ea17: 0x11d4e0}),
        (0x10c1f0, {0x10c436: 0x11d4e0}),
        (0x25c80, {0x25fdb: 0x1200f0, 0x26071: 0x1200f0}),
        (0x11eac0, {0x11ebbb: 0xd6b50, 0x11ebc4: 0x14160}),
        (0x11fa20, {0x11fb94: 0x120320}),
        (0x109980, {0x109b04: 0x120450, 0x109c7d: 0x120450}),
        (0x120450, {0x1205ac: 0x11e670, 0x120799: 0x120320}),
        (0x14e960, {0x14ef4b: 0x11f320, 0x14ef6e: 0x120240}),
        (0x14f150, {0x14f20e: 0xd6b50, 0x14f22a: 0x2f020}),
        (0x14f020, {0x14f05d: 0x120240, 0x14f068: 0x120320, 0x14f114: 0x633ed}),
        (0x11e610, {0x11e616: 0x11e9f0}),
        (0x14fba0, {0x14fc40: 0x120240, 0x14fc47: 0x120320}),
    ]:
        for pc, target in edges.items():
            if method(entry)["calls"].get(hex(pc)) != hex(target):
                raise ValueError(f"review damage path at {pc:#x}")
    for pc, op, arg in [
        (0x120083, "mov", "DWORD PTR [ebx+0x6410],eax"),
        (0x2da10, "or", "eax,0x9"),
        (0x2da28, "mov", "DWORD PTR [esi+0x14],eax"),
        (0x11cd8e, "or", "DWORD PTR [eax+0x14],0x20"),
        (0x11d531, "push", "0x78"),
        (0x11d544, "lea", "edi,[esi+0x50]"),
        (0x11cd7e, "mov", "DWORD PTR [esi+0x64],ecx"),
        (0x11c8f7, "mov", "eax,DWORD PTR [esi+0x64]"),
        (0x11c91a, "movss", "DWORD PTR [eax+0x18],xmm3"),
        (0x11c84e, "mov", "eax,DWORD PTR [esi+0x64]"),
        (0x25fc6, "push", "0x1"),
        (0x25ffd, "lea", "esi,[edi+0x108]"),
        (0x26003, "mov", "ebx,0x2"),
        (0x2605f, "push", "0x1"),
        (0x2606c, "push", "esi"),
        (0x26097, "sub", "ebx,0x1"),
        (0x2609a, "jne", "0x426010"),
        (0x1201aa, "mov", "eax,DWORD PTR [ebp+0x14]"),
        (0x1201ad, "mov", "DWORD PTR [edi+0x80],eax"),
        (0x14181, "mov", "DWORD PTR [edx],0x1000000"),
        (0x11eb64, "mov", "DWORD PTR [esi+0x90],eax"),
        (0x11ec15, "or", "eax,DWORD PTR [esi]"),
        (0x11ec17, "mov", "DWORD PTR [esi+0x90],eax"),
        (0x1201c9, "mov", "ecx,DWORD PTR [edi+0x90]"),
        (0x12021f, "mov", "DWORD PTR [ebx],ecx"),
        (0x120295, "cmp", "DWORD PTR [eax+0x90],esi"),
        (0x257bf, "push", "0x19"), (0x257c1, "push", "0x1"),
        (0x1206ca, "test", "BYTE PTR [esi+0x14],0x10"),
        (0x120743, "add", "DWORD PTR [ebp-0x38],edi"),
        (0x109e68, "sub", "DWORD PTR [edi+0x5008],ecx"),
        (0x14e990, "add", "eax,0x22f8"),
        (0x147bb6, "lea", "ecx,[ebx+0x22f8]"),
        (0x147bbc, "push", "DWORD PTR [ebx+0x14c40]"),
        (0x147bc5, "call", "0x54f340"),
        (0x14f34a, "mov", "ecx,DWORD PTR [ebp+0x8]"),
        (0x14f358, "mov", "DWORD PTR [esi+0x12938],ecx"),
        (0x14f5c7, "mov", "DWORD PTR [esi+0x1288c],0x1"),
        (0x14f39a, "lea", "ebx,[esi+0x12800]"),
        (0x14f412, "add", "ecx,0x128"),
        (0x14f177, "mov", "esi,DWORD PTR [edi+0x12868]"),
        (0x14f1eb, "mov", "eax,DWORD PTR [edi+0x1288c]"),
        (0x14f1f1, "jmp", "0x54f280"),
        (0x14f1ff, "push", "0x128"),
        (0x2f170, "mov", "DWORD PTR [edx+0x118],0x1000000"),
        (0x14f27a, "or", "eax,DWORD PTR [edi+0x1288c]"),
        (0x14f280, "mov", "DWORD PTR [esi+0x10],eax"),
        (0x14f283, "mov", "eax,DWORD PTR [edi+0x1288c]"),
        (0x14f289, "mov", "ecx,DWORD PTR [edi+0x12938]"),
        (0x14f28f, "inc", "eax"),
        (0x14f290, "movzx", "edx,ax"),
        (0x14f293, "mov", "eax,0x1"),
        (0x14f298, "test", "edx,edx"),
        (0x14f29a, "cmove", "edx,eax"),
        (0x14f29d, "shl", "ecx,0x10"),
        (0x14f2a0, "or", "ecx,edx"),
        (0x14f2a4, "mov", "DWORD PTR [edi+0x1288c],ecx"),
        (0x14f0ad, "mov", "eax,DWORD PTR [esi+0x118]"),
        (0x14f0b3, "test", "DWORD PTR [esi+0x10],eax"),
        (0x14f0b6, "jne", "0x54f0e4"),
        (0x14f0be, "add", "ecx,0x12864"),
        (0x14f0e4, "mov", "eax,DWORD PTR [esi+0x10]"),
        (0x14f0e7, "mov", "DWORD PTR [esi+0x10],0x0"),
        (0x14f0ee, "test", "DWORD PTR [esi+0x118],eax"),
        (0x14f0f4, "je", "0x54f126"),
        (0x11f348, "mov", "ecx,DWORD PTR [esi+0x647c]"),
        (0x11f350, "shl", "eax,0x4"),
        (0x11f356, "sub", "eax,ecx"),
        (0x11f363, "lea", "eax,[eax*4+0x5d1a60]"),
        (0x11f36a, "mov", "DWORD PTR [edi+0xc4],eax"),
        (0x14ef5a, "mov", "DWORD PTR [edi+0xdc],eax"),
        (0x14ef77, "mov", "DWORD PTR [eax+0xb8],0x1"),
        (0x14ef81, "mov", "ecx,DWORD PTR [edi+0x10]"),
        (0x14ef84, "mov", "DWORD PTR [eax+0x94],ecx"),
        (0x1206fa, "mov", "eax,DWORD PTR [ecx*4+0x59af54]"),
        (0x120718, "call", "eax"),
        (0x11e9f0, "mov", "eax,DWORD PTR [ecx+0xc4]"),
        (0x11e9f7, "mov", "esi,DWORD PTR [ecx+0x94]"),
        (0x11e9fe, "mov", "edi,DWORD PTR [eax+0x4]"),
        (0x11ea34, "mov", "ecx,DWORD PTR [edi+0x14b38]"),
        (0x11ea4c, "cmp", "DWORD PTR [eax+0x10],esi"),
        (0x11e61d, "mov", "edx,DWORD PTR [eax+0x50]"),
        (0x11e647, "jmp", "0x54fba0"),
        (0x14fc24, "mov", "eax,DWORD PTR [esi+0xdc]"),
        (0x14fc45, "mov", "ecx,eax"),
        (0x120329, "mov", "eax,DWORD PTR [esi+0x90]"),
        (0x1203f0, "mov", "DWORD PTR [esi+0x90],0x0"),
    ]:
        if code[pc] != (op, arg):
            raise ValueError(f"review damage record at {pc:#x}")
    hook = calls["0x633ed"]["0x12041d"]
    if not hook:
        raise ValueError("priority 27 overflow free is unhooked")
    callback, = struct.unpack_from("<I", data, 0x19af58 - 0x1a00)
    if callback - BASE != 0x11e610:
        raise ValueError("review damage callback 1")
    shots = dict(inline_slots=0x12800 // 0x128, callback_1=hex(callback - BASE),
                 pool_offset=0x22f8, counter_offset=0x1288c, initial_id=1,
                 side_offset=0x12938, active_head=0x12840, free_head=0x12868,
                 lookup=dict(damage_owner=0xc4, owner_player=4, damage_shot_id=0x94,
                             shot_id=0x10, shot_damage_id=0xdc),
                 overflow_alloc=calls["0xd6b50"]["0x14f20e"],
                 overflow_free=calls["0x633ed"]["0x14f114"])
    tag_stores = {hex(pc): arg for pc, (op, arg) in code.items()
                  if op == "mov" and arg.startswith("DWORD PTR [") and arg.endswith(",0x1000000")}
    return dict(sites=sites, constructors=constructors, retire_paths=retire_paths, radial=radial,
                overflow_free=hook, shots=shots, tag_stores=tag_stores)


def charge_paths(data, code, characters, method, handlers, lasers, loader):
    """Resolve the virtual calls linking charge release, controller and child updates."""
    dispatch = {}
    for name, row in characters.items():
        entries = {}
        for role, owner, offset in [("lower", "factory", 0xc), ("level2", "factory", 0x10),
                                    ("update", "factory", 0x2c), ("child", "attack", 8)]:
            vt = int(row[owner]["vtable"], 16)
            ptr, = struct.unpack_from("<I", data, vt + offset - 0x1a00)
            entries[role] = hex(ptr - BASE)
        dispatch[name] = entries

    for pc, operand in [
        (0xe82f6, "DWORD PTR [eax+0x10]"), (0xe843b, "DWORD PTR [esi+0xc]"),
        (0x10df5f, "DWORD PTR [eax+0x2c]"), (0x10d680, "DWORD PTR [eax+0x8]"),
        (0x253b0, "DWORD PTR [edi+0x110],0x1"), (0x255ab, "DWORD PTR [esi+0x1c],eax"),
        (0x255b1, "eax,DWORD PTR [esi+0x38]"), (0x256f1, "DWORD PTR [eax+0x28]"),
        (0x25782, "0x0"), (0x103dc2, "0x0"), (0xee9b9, "DWORD PTR [ebp+0xc],0x0"),
        (0xee9bd, "0x4eeb28"), (0x130cd6, "DWORD PTR [eax+0x30]"),
        (0x257f5, "DWORD PTR [eax+0x14],0x10"),
        (0x148d88, "DWORD PTR [edx+0x1c],ecx"), (0x148d8f, "QWORD PTR [edx+0x1d4],xmm0"),
        (0x10e051, "DWORD PTR [esi+0x3c]"), (0x255ce, "ecx,0x5c6620"),
        (0x25629, "ecx,0x5c6620"), (0x2556e, "eax,DWORD PTR [edx*4+0x59f2d8]"),
    ]:
        if code[pc][1] != operand:
            raise ValueError(f"review charge path at {pc:#x}")
    update = method(int(dispatch["Yuuma"]["update"], 16))
    for record, sites in [
        (update, {0x25624: 0x2540, 0x2568c: 0x2540, 0x25798: 0xee770, 0x257af: 0x130c60,
                  0x257d3: 0x1200f0, 0x257f0: 0x120240, 0x2585d: 0x10d640}),
        (method(0xe79e0), {0xe83e3: 0x10d410}),
        (method(int(dispatch["Yuuma"]["child"], 16)), {0x23de3: 0x10d410}),
        (method(0x11c8c0), {0x11cbcd: 0x148d00}),
        (method(0x11d4e0), {0x11d88c: 0x148d00, 0x11d8fd: 0x148d00, 0x11da6a: 0x148d00}),
        (handlers[615], {0x103dcd: 0xee880, 0x103def: 0x130c60}),
        (method(0xee770), {0xee80c: 0xeeb30}), (method(0xee880), {0xee8fe: 0xeeb30}),
        (method(0xeeb30), {0xeece3: 0xee9b0}),
        (method(0xee9b0), {0xeea79: 0x2540, 0xeeaae: 0x2540}),
    ]:
        for pc, target in sites.items():
            if record["calls"].get(hex(pc)) != hex(target):
                raise ValueError(f"review charge call at {pc:#x}")
    pos = int(code[0xe83b4][1], 16) - BASE - 0x1a00
    effect = "default.ecl:" + data[pos:data.index(b"\0", pos)].decode("ascii")
    slots = {row["character"]: row["slots"].index(effect)
             for row in loader["directories"].values() if "slots" in row}
    if slots and handlers[615]["sites"].get(effect) != 1:
        raise ValueError(f"review opcode 615 in {effect}")
    return dict(controllers=dispatch, effect=effect, effect_slots=slots,
                credit_calls=[hex(pc) for pc, (op, arg) in code.items()
                              if op == "call" and direct(arg) == 0x148d00],
                difficulty_thresholds=struct.unpack_from("<4I", data, 0x19f2d8 - 0x1a00),
                laser_clear={row["vtable"]: row["slots"][12] for row in lasers["classes"]})


def script_directories(data, code, ecl, characters, method):
    """Reconstruct fresh versus managers, indexed by the opposing character pick."""
    for pc, operand in [
        (0x11886c, "eax,0x62b194"), (0x118aac, "DWORD PTR [ebp-0x30],0xc8"),
        (0x1189b5, "eax,0x5"), (0x1189bf, "eax,DWORD PTR [eax+0x5c5c24]"),
        (0x118a0c, "0x50bbd0"), (0x10bce9, "DWORD PTR [eax]"),
        (0x10b91d, "0x56bcb0"), (0x16bdfb, "0x56be06"),
        (0x36a77, "ecx,DWORD PTR [ecx+esi*8]"), (0x36adb, "DWORD PTR [eax+0x4],esi"),
        (0x16b16c, "ebx,DWORD PTR [eax+ecx*8+0x4]"),
    ]:
        if code[pc][1] != operand:
            raise ValueError(f"review script directory at {pc:#x}")
    by_file = defaultdict(list)
    for key in ecl["routines"]:
        file, name = key.split(":", 1)
        by_file[file].append(name)
    attacks = {}
    for slot, entry, push, call in [(0x14, 0x10d8a0, 0x10d91f, 0x10d926),
                                    (0x18, 0x10d800, 0x10d87f, 0x10d886),
                                    (0x1c, 0x10d740, 0x10d7e0, 0x10d7e7)]:
        for name, row in characters.items():
            vt = int(row["factory"]["vtable"], 16)
            target, = struct.unpack_from("<I", data, vt + slot - 0x1a00)
            if target != BASE + entry:
                raise ValueError(f"review {name} controller slot {slot:#x}")
        if code[push][0] != "push" or method(entry)["calls"].get(hex(call)) != "0x10d410":
            raise ValueError(f"review enemy spawn at {entry:#x}")
        pos = int(code[push][1], 16) - BASE - 0x1a00
        routine = data[pos:data.index(b"\0", pos)].decode("ascii")
        attacks[hex(slot)] = dict(entry=hex(entry), factory_call=hex(call), routine=routine)

    directories = {}
    for pick, character in enumerate(characters):
        ptr, = struct.unpack_from("<I", data, 0x1c5c24 - 0x2800 + pick * 32)
        offset = ptr - BASE - 0x1a00
        root = data[offset:data.index(b"\0", offset)].decode("ascii")
        if root != f"pl{pick:02}.ecl":
            raise ValueError(f"review character {pick} script {root}")
        pending = [root]
        files = []
        names = {}
        while pending:
            file = pending.pop()
            if file in files:
                continue
            files.append(file)
            pending.extend(reversed(ecl["imports"].get(file, [])))
            # The first file is copied in directory order. Later files are
            # inserted by name. Require unique names before using a sorted map.
            if file == root and by_file[file] != sorted(by_file[file]):
                raise ValueError(f"unsorted initial directory in {root}")
            for name in by_file[file]:
                if name in names:
                    raise ValueError(f"duplicate {name} in {root} load tree")
                names[name] = f"{file}:{name}"
        missing = [file for file in files if file not in ecl["files"]]
        row = dict(character=character, root=root, files=files, missing=missing)
        if not missing:
            row["slots"] = [names[name] for name in sorted(names)]
            row["attacks"] = {slot: row["slots"].index(names[attack["routine"]])
                              for slot, attack in attacks.items()}
            row["unresolved"] = [
                [key, ref["index"]] for key in row["slots"]
                for ref in ecl["routines"][key]["references"]
                if ref["candidates"][0].split(":", 1)[1] not in names]
        directories[pick] = row
    return dict(side_pick_rvas=["0x22b194", "0x22b0cc"], directories=directories, attacks=attacks,
                resolver_calls=[hex(pc) for pc, (op, arg) in code.items()
                                if op == "call" and direct(arg) == 0x36a40])


def native(exe, ecl, sht=None):
    data, code = disassemble(exe)
    sites = hooks()
    destinations = TARGETS | RNG_HELPERS | {SIZED_DELETE}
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
    lasers = laser_lifetimes(data, code, method, calls, tables, handlers)
    laser_roots = {int(slot, 16) for row in lasers["classes"] for slot in row["slots"]}
    roots.extend(method(entry) for entry in sorted(laser_roots | {0x133d0, 0xf9ac0}))
    pairs = separate_frees(code, following, calls)
    enemies = enemy_lifetimes(data, code, method, calls, handlers, pairs)
    enemy_roots = {int(slot, 16) for row in enemies["classes"].values() for slot in row["slots"]}
    roots.extend(method(entry) for entry in sorted(enemy_roots | {0x10afb0, 0x10b440, 0x10b4c0}))
    loader = script_directories(data, code, ecl, characters, method)
    roots.extend(method(int(row["entry"], 16)) for row in loader["attacks"].values())
    charges = charge_paths(data, code, characters, method, handlers, lasers, loader)
    charge_roots = {int(pc, 16) for row in charges["controllers"].values() for pc in row.values()}
    roots.extend(method(entry) for entry in sorted(charge_roots))
    extra = {}
    if sht is not None:
        shots = shot_patterns(sht, data, code, characters)
        shots["sources"] = shot_sources(shots, code, method, charges, cards)
        extra["shot_patterns"] = shots
        entries = {int(entry, 16) for table in shots["callbacks"].values()
                   for entry in table["slots"].values() if entry}
        roots.extend(method(entry) for entry in sorted(entries))
    graph = reachable([*roots, *handlers.values()], method)
    graph.update((record["entry"], method(int(record["entry"], 16))) for record in roots)
    used = {site for record in graph.values() for site in record["switches"]}
    used.update(site for record in handlers.values() for site in record["switches"])
    for site, release in lasers["releases"].items():
        if pairs[site]["free"] != release["free"]:
            raise ValueError(f"review laser free after {site}")
    return dict(sha256=SHA256, direct_calls=calls, rng_literals=rng, rng_stores=stores,
                cards=cards, lasers=lasers, enemies=enemies, separate_frees=pairs,
                script_loader=loader, charges=charges,
                damage_records=damage_records(data, code, following, method, calls),
                damage_collection=damage_collection(code, following, method),
                shot_lifetimes=shot_lifetimes(code, method, cards, extra.get("shot_patterns")),
                pools=projectile_pools(code, calls),
                switches={hex(pc): list(map(hex, targets)) for pc, targets in tables.items()
                          if hex(pc) in used},
                rng_multiplier_sites=multipliers, roster=characters, tasks=tasks,
                handlers=handlers, methods=graph, **extra)


def closure(graph, key, allowed_files=None):
    pending = [key]
    seen = set()
    while pending:
        node = pending.pop()
        if node in seen:
            continue
        seen.add(node)
        for target in graph.get(node, ()):
            if allowed_files is None or target.partition(":")[0] in allowed_files:
                pending.append(target)
    return sorted(seen)


def scripts(directory):
    parser = runpy.run_path(str(ROOT / "scripts/inspect-ecl.py"))
    subs = {}
    by_name = defaultdict(list)
    files = {}
    imports = {}
    for path in sorted(directory.glob("*.ecl")):
        data = path.read_bytes()
        files[path.name] = hashlib.sha256(data).hexdigest()
        imports[path.name] = parser["imports"](data)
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
        instructions = {}
        offset = 0
        for index, (time, opcode, raw, _) in enumerate(ops):
            instructions[offset] = [index, time, opcode]
            offset += 16 + len(raw)
            for name in parser["references"](raw, known):
                targets = by_name[name]
                refs.append(dict(index=index, time=time, opcode=opcode, candidates=targets))
                edges[key].update(targets)
        routines[key] = dict(opcodes=Counter(op for _, op, _, _ in ops), references=refs,
                             instructions=instructions)

    scopes = {name: closure(imports, name) for name in files}
    candidate_counts = Counter()
    for key, record in routines.items():
        root = key.partition(":")[0]
        scope = set(scopes[root])
        for ref in record["references"]:
            ref["in_scope"] = [t for t in ref["candidates"] if t.partition(":")[0] in scope]
            candidate_counts[len(ref["in_scope"])] += 1
        record["closure"] = closure(edges, key)
        record["same_file"] = closure(edges, key, {root})
        # Keep the original root's scope even while traversing imported routines.
        record["with_imports"] = closure(edges, key, scope)
    missing = {name for names in imports.values() for name in names} - files.keys()
    return dict(files=files, imports=imports, scopes=scopes,
                missing_imports=sorted(missing), candidate_counts=candidate_counts,
                routines=routines)


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("exe", type=Path)
    cli.add_argument("ecl", type=Path)
    cli.add_argument("output", type=Path)
    cli.add_argument("--sht", type=Path, help="directory containing stock pl00.sht through pl18.sht")
    args = cli.parse_args()
    ecl = scripts(args.ecl)
    report = dict(native(args.exe, ecl, args.sht), ecl=ecl)
    with args.output.open("x", encoding="utf-8") as output:
        json.dump(report, output, indent=2)
        output.write("\n")
