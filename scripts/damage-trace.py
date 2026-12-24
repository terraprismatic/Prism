"""Attribute first-round damage pressure in a PRISM_DAMAGE_TRACE paired replay."""
import argparse
from collections import Counter, defaultdict
import json
from pathlib import Path
import runpy

open_log = runpy.run_path(str(Path(__file__).with_name("verify-versus.py")))["open_log"]
HEAP = 0x1000000


def summarize(lines, audit, frames):
    origins = defaultdict(set)
    births = defaultdict(set)
    releases = defaultdict(set)
    decisions = Counter()
    deferred = set()
    handoffs = {}
    samples = Counter()
    last_capture = None
    for line in lines:
        row = json.loads(line)
        event = row["event"]
        if event in ("round_reset", "round_seed") and row.get("round", 1) > 1:
            break
        if event == "damage_population":
            last_capture = row["frame"]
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
            if row["id"] & HEAP:
                births[row["id"]].add(row["frame"])
        elif event == "damage_retire":
            site = hex(row["site"])
            if site not in audit["sites"]["retire"] or not row["id"] & HEAP:
                raise ValueError(f"invalid heap retirement {row}")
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

    if not origins or not samples:
        raise ValueError("no matching detailed samples in first round")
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


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    parser.add_argument("index", type=Path)
    parser.add_argument("frames", nargs="+", type=int)
    args = parser.parse_args()
    audit = json.loads(args.index.read_text(encoding="utf8"))["damage_records"]
    for role in ("host", "guest"):
        print(role)
        with open_log(args.archive, role) as lines:
            summarize(lines, audit, set(args.frames))
