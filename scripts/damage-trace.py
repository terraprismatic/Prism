"""Attribute first-round damage pressure in a PRISM_DAMAGE_TRACE paired replay."""
import argparse
from collections import Counter, defaultdict
import json
import math
from pathlib import Path
import runpy

open_log = runpy.run_path(str(Path(__file__).with_name("verify-versus.py")))["open_log"]
HEAP = 0x1000000
INLINE = 128


def birth_pressure(population, changes):
    """Undo one side's events from the capture, without crossing a restore."""
    inline = population["active"] - population["overflow"]
    if not 0 <= inline <= INLINE:
        raise ValueError("invalid captured inline occupancy")
    live = None
    if "records" in population:
        live = {r[0] for r in population["records"]}
        if len(live) != population["active"] or sum(not k & HEAP for k in live) != inline:
            raise ValueError("inconsistent captured damage IDs")
    peak = inline
    retired = {}
    births = []
    for row, caller in reversed(changes):
        key = row["id"]
        heap = bool(key & HEAP)
        if row["frame"] != population["frame"]:
            raise ValueError("damage events span multiple native frames")
        if caller is None:
            if live is not None:
                if key in live:
                    raise ValueError(f"retired damage still active at {row}")
                live.add(key)
            retired[key] = row["site"]
            inline += int(not heap)
        else:
            if live is not None:
                if key not in live:
                    raise ValueError(f"unexplained disappearance at {row}")
                live.remove(key)
            inline -= int(not heap)
            if heap != (inline == INLINE):
                raise ValueError(f"damage tag disagrees with {inline} occupied inline slots at {row}")
            births.append((caller, key, inline, retired.pop(key, None)))
        peak = max(peak, inline)
        if not 0 <= inline <= INLINE:
            raise ValueError(f"invalid inline occupancy at {row}")
    return peak, reversed(births)


def check_audit(marker, correction):
    depth = marker["depth"]
    if (depth <= 0 or marker["native_frame"] - marker["from"] != depth
            or correction["frame"] != marker["frame"]
            or correction["native_frame"] != marker["native_frame"]
            or len(correction["applied"]) != depth
            or correction["applied"] != correction["predicted"]
            or not correction["matched_bytes"]
            or correction["matched_bytes"] != correction["checkpoint_bytes"]):
        raise ValueError("missing identical-input audited correction")


def check_rewind(marker, correction, original, replay):
    """Check a hit window with no intervening corrections or new heap births."""
    check_audit(marker, correction)
    depth = marker['depth']
    # Only the first pass takes snapshots. The second verifies those pages.
    def events(rows, name):
        return [r for r in rows if r["event"] == name]

    if events(original, "damage_birth") or events(replay, "damage_birth"):
        raise ValueError("new heap birth inside retirement window")
    populations = events(original, "damage_population")
    expected = {(marker["frame"] - i, marker["native_frame"] - i, side)
                for i in range(depth) for side in (0, 1)}
    if (len(populations) != 2 * depth
            or {(r["update"], r["frame"], r["side"]) for r in populations} != expected
            or populations != events(replay, "damage_population")):
        raise ValueError("damage populations changed across rewind")
    hits = events(original, "damage_retire")
    repeat = [r for r in original if r["event"] != "damage_population"]
    if not hits or replay != original + repeat:
        raise ValueError("heap collisions or retirements did not repeat in order on both passes")
    if any(r.get("decision") != "deferred" or r.get("serial") is None for r in hits):
        raise ValueError("expected deferred retirements with known generations")
    generations = {(r["id"], r["serial"]) for r in hits}
    if len(generations) != len(hits):
        raise ValueError("repeated generation in original retirement window")
    return generations


def check_reconstruction(windows):
    """Match the first adoption's quarantined slots to the second correction."""
    if len(windows) != 2:
        raise ValueError('expected two birth corrections')
    prior = set()
    adopted = set()
    logical = None
    for number, (marker, rows, correction) in enumerate(windows, 1):
        check_audit(marker, correction)
        if (marker != {**windows[0][0], 'pass': number}
                or correction['applied'] != windows[0][2]['applied']):
            raise ValueError('different birth correction windows')
        births, repeats, restored = [], [], []
        captured, discarded = set(), set()
        pending = None
        auditing = False
        for row in rows:
            event = row['event']
            if event in ('damage_reconstruct', 'damage_repeat'):
                slot, serial = row['arena_slot'], row['serial']
                # Native fallback restores opaque allocator bytes, not a zero image.
                if pending is not None or (slot is not None and row.get('zeroed') is not True):
                    raise ValueError('missing clean constructor image')
                if event == 'damage_reconstruct':
                    if auditing or row['next_serial'] <= serial:
                        raise ValueError('invalid reconstruction serial or order')
                    restored.append((slot, serial))
                    serial = row['next_serial']
                else:
                    auditing = True
                pending = slot, serial
            elif event == 'damage_birth' and row['id'] & HEAP:
                identity = row.get('arena_slot'), row.get('serial')
                needs_image = pending is not None or auditing or number == 2
                if ('arena_slot' not in row or identity[1] is None or row.get('size') != 0xc8 or discarded
                        or (identity[0] is None and not row.get('arena_capacity'))
                        or not marker['from'] < row['frame'] <= marker['native_frame']
                        or (needs_image and pending != identity)):
                    raise ValueError('arena birth does not match constructor image')
                (repeats if auditing else births).append(row)
                pending = None
            elif event == 'damage_population':
                if auditing:
                    raise ValueError('unexpected capture during independent repeat')
                captured.update((row['frame'], key, serial) for key, serial in row.get('heap_generations', []))
            elif event == 'damage_quarantine':
                discarded.add((row['arena_slot'], row['serial']))
            elif event in ('damage_release', 'damage_retire'):
                raise ValueError('expected an isolated birth window')
        if not births or pending or repeats != births:
            raise ValueError('arena births did not repeat in order')
        if any((r['frame'], r['id'], r['serial']) not in captured for r in births):
            raise ValueError('missing arena birth capture')
        current = [(r['frame'], r['id'], r['site'], r['return_rva']) for r in births]
        if number == 2 and (current != logical or discarded != adopted
                            or len(restored) != len(prior) or set(restored) != prior):
            raise ValueError('second correction did not reconstruct the quarantined births')
        adopted = {(r['arena_slot'], r['serial']) for r in births}
        if (len(discarded) != len(births) or len(adopted) != len(births)
                or discarded & adopted
                or {s for s, _ in discarded if s is not None} & {s for s, _ in adopted if s is not None}):
            raise ValueError('incomplete birth quarantine')
        prior, logical = discarded, current
    return logical


def collision_summary(key, rows):
    """Keep nondispatching queries separate and count repeated predictions only once."""
    if not rows:
        return f"collision {key:#x} no observed tests"
    birth = [r for fresh, r in rows if fresh and not r["preview"]]
    preview = [r for fresh, r in rows if fresh and r["preview"]]
    hits = sorted({r["frame"] for _, r in rows if r["hit"] and not r["preview"]})
    summary = (f"collision {key:#x} distinct birth tests {len(birth)} "
               f"overlaps {sum(r['hit'] for r in birth)} preview tests {len(preview)} "
               f"dispatch-enabled overlap frames {hits}")
    if birth:
        def distance(r):
            return math.dist(r["position"], r["target_position"])
        nearest = min(birth, key=distance)
        summary += (f" nearest center {distance(nearest):.2f} target {nearest['target']} "
                    f"shot {nearest['position']} size {nearest['size']} "
                    f"enemy {nearest['target_position']} radius {nearest['radius']} "
                    f"extents {nearest['extents']}")
    return summary


def birth_report(queries):
    rows = {encoded: row for group in queries.values()
            for (fresh, encoded), row in group.items() if fresh}
    counts = Counter((r["preview"], r["hit"]) for r in rows.values())
    parts = [f"{name} {counts[i, False] + counts[i, True]} overlaps {counts[i, True]}"
             for i, name in enumerate(("dispatch-enabled", "preview"))]
    return set(rows), "distinct birth tests " + " ".join(parts)


def summarize(lines, audit, frames, rewind_index=None, pressure=False, collisions=False,
              reconstruct_index=None):
    origins = defaultdict(set)
    births = defaultdict(set)
    releases = defaultdict(set)
    decisions = Counter()
    deferred = set()
    handoffs = {}
    samples = Counter()
    last_capture = None
    pending = defaultdict(dict)
    before_capture = defaultdict(set)
    missing = defaultdict(set)
    changes = defaultdict(list)
    closest = {}
    spills = defaultdict(set)
    bursts = Counter()
    saw_inline_retire = False
    window = []
    marker = None
    replay = []
    repeated = set()
    queries = defaultdict(dict)
    birth_windows = []
    birth_marker = None
    for line in lines:
        row = json.loads(line)
        event = row["event"]
        if event in ("round_reset", "round_seed") and row.get("round", 1) > 1:
            break
        if reconstruct_index is not None:
            if event == 'damage_birth_rewind':
                if birth_marker or row['index'] != reconstruct_index:
                    raise ValueError('unexpected birth rewind')
                birth_marker, events = row, []
            elif birth_marker and event == 'network_corrected':
                birth_windows.append((birth_marker, events, row))
                birth_marker = None
            elif birth_marker and event.startswith('damage_') and event != 'damage_collision':
                events.append(row)
        if rewind_index is not None and (not repeated or event == "damage_rewind"):
            if event == "damage_rewind":
                if marker or row["index"] != rewind_index:
                    raise ValueError("unexpected damage rewind")
                marker = row
                window = [r for r in window if marker["from"] < r["frame"] <= marker["native_frame"]]
            elif event == "network_corrected":
                if marker:
                    repeated = check_rewind(marker, row, window, replay)
                window.clear()
            elif event in ("damage_retire", "damage_population", "damage_collision") or (
                    event == "damage_birth" and row["id"] & HEAP):
                (replay if marker else window).append(row)
        if event == "damage_population":
            last_capture = row["frame"]
            if pressure:
                side = row["side"]
                peak, entries = birth_pressure(row, changes.pop(side, []))
                shots = []
                for caller, key, used, site in entries:
                    if key & HEAP:
                        spills[side, caller].add((last_capture, key))
                    if caller != "0x14ef4b":
                        continue
                    if last_capture in frames:
                        shots.append((key, used, site))
                    if site == 0x14fc47:
                        sample = (used, peak, last_capture, key)
                        closest[side] = max(closest.get(side, ()), sample)
                if last_capture in frames:
                    bursts[last_capture, side, peak, row["active"], row["overflow"], tuple(shots)] += 1
            batch = pending.pop(row["side"], {})
            if row.get("records"):
                live = {r[0] for r in row["records"]}
                for key, (frame, caller, path) in batch.items():
                    if frame == last_capture and key not in live:
                        missing[caller, path].add((frame, key))
        if event in ("network_tick", "network_corrected", "damage_rewind", "damage_birth_rewind"):
            # The independent audit pass takes no population snapshots.
            pending.clear()
            changes.clear()
        if event == "damage_birth":
            site = hex(row["site"])
            constructor = audit["constructors"][site]
            if constructor["entry"] is None:
                caller = site
            else:
                caller = hex(row["return_rva"] - 5)
                if caller not in constructor["callers"]:
                    raise ValueError(f"unknown constructor caller {caller} at {site}")
            origins[row["id"]].add(caller)
            if pressure:
                changes[(row["id"] >> 16) & 15].append((row, caller))
            pending[(row["id"] >> 16) & 15][row["id"]] = row["frame"], caller, "-"
            if row["id"] & HEAP:
                births[row["id"]].add(row["frame"])
        elif event == "damage_collision":
            key = row["id"]
            if not key & HEAP or row["preview"] not in (0, 1) or type(row["hit"]) is not bool:
                raise ValueError(f"invalid collision {row}")
            if collisions:
                birth = pending[(key >> 16) & 15].get(key)
                fresh = birth is not None and birth[0] == row["frame"]
                queries[key][fresh, json.dumps(row, sort_keys=True)] = row
        elif event in ("damage_retire", "damage_inline_retire"):
            site = hex(row["site"])
            heap = bool(row["id"] & HEAP)
            saw_inline_retire |= not heap
            if site not in audit["sites"]["retire"] or heap != (event == "damage_retire"):
                raise ValueError(f"invalid retirement {row}")
            side = (row["id"] >> 16) & 15
            if pressure:
                changes[side].append((row, None))
            birth = pending[side].get(row["id"])
            if birth and birth[0] == row["frame"]:
                pending[side][row["id"]] = birth[0], birth[1], site
                before_capture[heap, birth[1], site, row["callback"]].add((row["frame"], row["id"]))
            if not heap:
                continue
            releases[row["id"]].add((row["frame"], site, row["callback"]))
            if "decision" in row:
                key = row["id"], row["serial"]
                decision = row["decision"]
                if decision not in ("deferred", "immediate", "unobserved"):
                    raise ValueError(f"invalid free decision {row}")
                if decision == "deferred" and row["serial"] is not None:
                    if key in handoffs:
                        raise ValueError(f"retirement after physical release {row}")
                    deferred.add(key)
                decisions[key, decision] += 1
        elif event == "damage_release":
            key = row["id"], row["serial"]
            if marker and not repeated and any(
                    r["event"] == "damage_retire" and (r["id"], r["serial"]) == key
                    for r in window):
                raise ValueError("generation released before rewind adoption")
            if key[1] is None:
                # Speculative storage may have no live registry entry.
                continue
            if key not in deferred or key in handoffs:
                raise ValueError(f"unmatched or duplicate release {row}")
            handoffs[key] = row["frame"]
        elif event == "damage_population" and row.get("records") and row["frame"] in frames:
            records = row["records"]
            if (len(records) != row["active"] or len({r[0] for r in records}) != len(records)
                    or sum(bool(r[0] & HEAP) for r in records) != row["overflow"]
                    or sum(r[1] == 1 for r in records) != row["shot_callbacks"]
                    or any((r[0] >> 16) & 15 != row["side"] for r in records)):
                raise ValueError(f"inconsistent population at {row['frame']}")
            samples[row["frame"], row["side"], tuple(map(tuple, records))] += 1

    # A rewind can reuse a serial for a different constructor. Do not pick
    # the last observed birth or count repeated simulations as new objects.
    def source(key):
        choices = origins.get(key, set())
        if len(choices) != 1:
            raise ValueError(f"missing or ambiguous birth for {key:#x}: {sorted(choices)}")
        return next(iter(choices))

    if not origins or not (samples or bursts):
        raise ValueError("no matching damage samples in first round")
    if pressure and not saw_inline_retire:
        raise ValueError("pressure requires a trace with inline retirements")
    birth_tests = set()
    if collisions:
        if not queries:
            raise ValueError("missing heap collision probes")
        birth_tests, report = birth_report(queries)
        print(report)
        for key in sorted(births.keys() | queries.keys()):
            if source(key) == "0x14ef4b":
                rows = [(fresh, r) for (fresh, _), r in queries[key].items()]
                print(collision_summary(key, rows))
    reconstructed = []
    if reconstruct_index is not None:
        if birth_marker:
            raise ValueError('unfinished birth correction')
        reconstructed = check_reconstruction(birth_windows)
        print(f'rewind {reconstruct_index} reconstructed and repeated {len(reconstructed)} overflow births')
    if rewind_index is not None:
        if not repeated or not repeated.issubset(handoffs):
            raise ValueError("missing audited rewind or delayed handoff")
        print(f"rewind {rewind_index} matched {len(repeated)} deferred generations on both passes")
    for side, (used, peak, frame, key) in sorted(closest.items()):
        print(f"side {side} closest same-update default hit {key:#x} frame {frame} "
              f"inline before birth {used}/{INLINE} update peak {peak}")
    for (side, caller), pairs in sorted(spills.items()):
        print(f"side {side} heap caller {caller} distinct captured-update births {len(pairs)} "
              f"frames {sorted({f for f, _ in pairs})}")

    def path_name(site):
        label = audit.get("retire_paths", {}).get(site)
        return f"{site} ({label})" if label else site

    # Preserve complete ordered bursts across predictions. Combining births
    # by frame alone could pair a spill with a hit on another branch.
    for (frame, side, peak, active, overflow, shots), count in bursts.items():
        print(f"pressure frame {frame} side {side} peak inline {peak} captured {active} "
              f"heap {overflow} shot births {len(shots)} samples {count}")
        for key, used, site in shots:
            retirement = path_name(hex(site)) if site is not None else "-"
            print(f"  shot {key:#x} inline before birth {used}/{INLINE} retirement {retirement}")

    for (heap, caller, site, callback), pairs in sorted(before_capture.items()):
        print(f"same-frame heap {heap} caller {caller} retirement {path_name(site)} callback {callback} "
              f"distinct frame/ID pairs {len(pairs)}")
    for (caller, path), pairs in sorted(missing.items()):
        print(f"absent at detailed capture caller {caller} retirement {path_name(path)} "
              f"distinct frame/ID pairs {len(pairs)} frames {sorted({f for f, _ in pairs})}")
    for (frame, side, records), repeats in sorted(samples.items()):
        groups = Counter((source(key), callback, flags & 63, bool(key & HEAP))
                         for key, callback, flags in records)
        print(f"frame {frame} side {side} active {len(records)} samples {repeats}")
        for (caller, callback, flags, heap), count in sorted(groups.items()):
            print(f"  {caller} callback {callback} flags {flags:#x} heap {heap} count {count}")
    print(f"last population capture {last_capture}")
    for key in sorted(births.keys() | releases.keys()):
        print(f"heap {key:#x} caller {source(key)} born {sorted(births[key])} "
              f"retire {sorted(releases[key])}")
    # Corrections can replay a retirement, cancel it or reuse the damage
    # ID with a different registry serial. Frame numbers can go backwards.
    for (key, decision), count in decisions.items():
        damage_id, serial = key
        print(f"  {damage_id:#x} serial {serial} {decision} x{count} "
              f"handoff {handoffs.get(key, '-')}")
    # Serial numbers depend on each peer's earlier predictions.
    hits = [(r["frame"], r["id"], r["site"], r["callback"])
            for r in window if r["event"] == "damage_retire"]
    return hits, birth_tests, reconstructed


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    parser.add_argument("index", type=Path)
    parser.add_argument("frames", nargs="+", type=int)
    parser.add_argument("--rewind-index", type=int,
                        help="verify an isolated audited rewind of existing heap retirements")
    parser.add_argument('--reconstruct-index', type=int,
                        help='verify two audited corrections over the same arena births')
    parser.add_argument("--pressure", action="store_true",
                        help="reconstruct inline occupancy (requires inline retirement probes)")
    parser.add_argument("--collisions", action="store_true",
                        help="show heap shot geometry tests from PRISM_DAMAGE_COLLISION")
    args = parser.parse_args()
    audit = json.loads(args.index.read_text(encoding="utf8"))["damage_records"]
    hits = {}
    tests = {}
    reconstructed = {}
    for role in ("host", "guest"):
        print(role)
        with open_log(args.archive, role) as lines:
            hits[role], tests[role], reconstructed[role] = summarize(
                lines, audit, set(args.frames), args.rewind_index, args.pressure, args.collisions,
                args.reconstruct_index)
    if args.collisions:
        # Different speculative branches can legitimately add tests on one peer.
        print(f"birth tests shared {len(tests['host'] & tests['guest'])} "
              f"host only {len(tests['host'] - tests['guest'])} "
              f"guest only {len(tests['guest'] - tests['host'])}")
    if reconstructed['host'] != reconstructed['guest']:
        raise ValueError('peers reconstructed different damage births')
    if hits["host"] != hits["guest"]:
        raise ValueError("peers rewound different heap retirements")
