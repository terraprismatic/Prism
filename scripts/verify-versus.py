"""Compare archived private WebRTC trial logs, including interrupted rounds."""
import argparse
import gzip
import json
import zipfile
from contextlib import contextmanager
from itertools import zip_longest
from pathlib import Path

ROUND_RESULTS = ("confirmed_knockout", "confirmed_timeout")


@contextmanager
def open_log(path, role):
    if path.suffix == ".zip":
        with zipfile.ZipFile(path) as archive:
            candidates = [entry for entry in archive.infolist()
                          if entry.filename.endswith(f"-match-{role}.jsonl.gz")]
            if len(candidates) != 1:
                raise ValueError(f"Expected one {role} diagnostic log in {path}")
            with archive.open(candidates[0]) as member, gzip.open(member, "rt", encoding="utf8") as handle:
                yield handle
    elif path.suffix == ".gz":
        with gzip.open(path, "rt", encoding="utf8") as handle:
            yield handle
    else:
        with path.open(encoding="utf8") as handle:
            yield handle


def match_id(path, role):
    with open_log(path, role) as handle:
        header = json.loads(handle.readline())
    if header.get("event") != "trial_log":
        return None  # Legacy log
    key = header["match_id"]
    if header["role"] != role or len(key) != 16 or any(c not in "0123456789abcdef" for c in key):
        raise ValueError(f"Invalid match ID or wrong seat in {path}")
    if header.get("launcher_error"):
        print(f"{role} launcher   {header['launcher_error']}")
    return key


def trace_round(seat, seed, samples, children):
    """Report distances consistent with uninterrupted draws, without requiring them."""
    steps = {}
    state = seed["seed"][2]
    for count in range(1025):
        steps.setdefault(state, count)
        state = state * 48271 % 2147483647

    changes = []
    previous = None
    for row in samples:
        pair = row["global"][2:]
        if pair != previous:
            distance = steps.get(pair[0], "?") if pair[0] == pair[1] else "?"
            changes.append(f"{row['tick']}/{row['phase']} +{distance}")
            previous = pair
    local, mirror = samples[-1]["local"]
    total = steps.get(local)
    copied = total - 256 if local == mirror and total is not None and total >= 256 else "?"
    print(f"P{seat+1} round {seed['round']} RNG B   {', '.join(changes)}"
          f"   inferred copy +{copied} assuming 256 local draws")
    prior_private = 0
    for row in children:
        before, after = row["before"], row["after"]
        private = row.get("private_draws", 0)
        label = (f"  tick {row['tick']} ANM slot {row['slot']} "
                 f"{row['parent']}+{row['offset']} -> {row['child']}")
        if private > prior_private:
            print(f"{label}   private RNG {private - prior_private} draws")
        prior_private = private
        if before[2:] == after[2:]:
            continue
        start, stop = steps.get(before[2]), steps.get(after[2])
        if (start is not None and stop is not None and stop >= start
                and before[2] == before[3] and after[2] == after[3]):
            print(f"{label}   RNG B +{start} to +{stop}")


def rounds(path, seat, pacing=False, *, allow_interrupted=False, observe=None):
    start = reset = last = None
    seed = None
    samples = []
    children = []
    selection = []
    # The opening checkpoint precedes network_start. Include corrected
    # branches as well, since even a discarded prediction can overflow.
    damage = {}
    with open_log(path, ("host", "guest")[seat]) as handle:
        for line in handle:
            if not line.endswith("\n"):
                break
            row = json.loads(line)
            last = row
            if observe is not None:
                observe(row)
            event = row["event"]
            if pacing and event == "damage_population":
                totals = damage.setdefault(row["side"], dict(samples=0, active=-1, heap=0, shots=0))
                totals["samples"] += 1
                if row["active"] > totals["active"]:
                    totals.update(active=row["active"], frame=row["frame"])
                totals["heap"] = max(totals["heap"], row["overflow"])
                totals["shots"] = max(totals["shots"], row["shot_callbacks"])
            if pacing and event == "round_seed":
                seed = row
                samples = []
                children = []
            elif pacing and event == "anm_child_rng" and seed is not None:
                children.append(row)
            elif pacing and event == "round_trace" and seed is not None:
                samples.append(row)
                if row["frame"] == 90:
                    trace_round(seat, seed, samples, children)
                    seed = None
            if event == "task_result":
                print(f"P{seat+1} task priority {row['priority']} returned {row['code']}",
                      json.dumps(row["round_control"]) if "round_control" in row else "")
            if event == "network_error":
                print(f"P{seat+1} stopped at native frame {row['frame']}   {row['reason']}")
            if event == "selection":
                if start or reset or (selection and row["tick"] <= selection[-1]["tick"]):
                    raise ValueError(f"Out-of-order selection in {path}")
                selection.append(row)
            elif event == "round_reset":
                if start or reset or row["frame"] != 1:
                    raise ValueError(f"Invalid transition in {path}")
                reset = row
            elif event == "network_start":
                if start or row["seat"] != seat or row.get("bridge") is not True:
                    raise ValueError(f"Wrong trial or side in {path}")
                if row.get("round", 1) > 1 and not reset:
                    raise ValueError(f"Missing reset in {path}")
                if reset and any(reset[k] != row[k] for k in ("round", "score", "seed")):
                    raise ValueError(f"Round setup changed after reset in {path}")
                reset = None
                start = row
                if selection:
                    final = selection[-1]["state"]
                    if final["ready"] != [True, True] or final["picks"] != row["picks"]:
                        raise ValueError(f"Selection changed after confirmation in {path}")
                    start["selection"] = selection
                worlds, inputs, depth, intervals = [], [], [], []
            elif event in ("network_tick", "network_complete", *ROUND_RESULTS):
                if not start:
                    raise ValueError(f"Missing round start in {path}")
                worlds.extend(row["worlds"])
                if event != "network_tick":
                    if "victory_ticks" in row:
                        if row["victory_ticks"] != 60 or event not in ROUND_RESULTS:
                            raise ValueError("Incorrect victory interval")
                        row["motion"] = []
                        positions = set()
                        for i in range(row["victory_ticks"]):
                            motion = json.loads(next(handle, "null"))
                            # Native effects can create and retire damage while
                            # the winner moves after the last rollback capture.
                            while motion and motion.get("event") in (
                                    "script_shake", "damage_birth", "damage_collision", "damage_inline_retire",
                                    "damage_retire", "damage_release", "damage_boundary",
                                    "storage_enemy_allocate", "storage_enemy_free"):
                                motion = json.loads(next(handle, "null"))
                            if (not motion or motion.get("event") != "victory_input"
                                    or motion["tick"] != i or motion["winner"] != row["winner"]
                                    or motion["mask"] & ~0xf8):
                                raise ValueError(f"Missing or invalid victory input {i} in {path}")
                            row["motion"].append(motion["mask"])
                            if motion["position"]:
                                positions.add(tuple(motion["position"]))
                        print(f"P{seat+1} saw {len(positions)} distinct winner positions after round end")
                    if pacing:
                        report_pacing(seat, start.get("round", 1), intervals)
                        report_damage(seat, start.get("round", 1), damage)
                    damage.clear()
                    yield summary(seat, start, worlds, inputs, depth, row)
                    start = None
                    continue
                word = row["submitted"]
                if row["index"] != len(inputs) or type(word) is not int or not 0 <= word <= 255:
                    raise ValueError(f"Bad local input at update {len(inputs)}")
                interval = row.get("interval_us")
                # interval_us measures the time since the preceding poll.
                # Associate it with that poll's work and skip the first sample.
                if pacing and depth and type(interval) is int and interval > 0:
                    intervals.append((interval, depth[-1], len(inputs)))
                inputs.append(word)
                depth.append(row["depths"][seat])
    if start:
        if pacing:
            report_pacing(seat, start.get("round", 1), intervals)
            report_damage(seat, start.get("round", 1), damage)
        yield summary(seat, start, worlds, inputs, depth, None)
    if not allow_interrupted and (reset or not last or last["event"] != "replay_end"
                                  or last["result"] != {"Ok": None}):
        raise ValueError(f"Game did not finish successfully in {path}")


def report_damage(seat, round_number, damage):
    for side, peak in sorted(damage.items()):
        print(f"P{seat+1} round {round_number} side {side} damage   {peak['samples']} captures"
              f"   peak {peak['active']} at native frame {peak['frame']}"
              f"   peak shot callbacks {peak['shots']}   peak heap {peak['heap']}")


def report_pacing(seat, round_number, intervals):
    label = f"P{seat + 1} round {round_number} pacing"
    if not intervals:
        print(f"{label}   no frame timing samples")
        return

    durations = sorted(interval for interval, _, _ in intervals)
    count = len(durations)

    def percentile(percent):
        index = (count * percent + 99) // 100 - 1
        return durations[index] / 1000

    worst, rewind, update = max(intervals)
    print(f"{label}   {count} intervals   {count * 1_000_000 / sum(durations):.2f} Hz"
          f"   p95 {percentile(95):.2f} ms   p99 {percentile(99):.2f} ms"
          f"   worst {worst / 1000:.2f} ms after update {update} (rewind {rewind})")
    for description, select in (
        ("after a rewind", lambda depth: depth > 0),
        ("after a 4+ frame rewind", lambda depth: depth >= 4),
        ("without a rewind", lambda depth: depth == 0),
    ):
        group = [interval for interval, depth, _ in intervals if select(depth)]
        if group:
            long = sum(interval > 25_000 for interval in group)
            print(f"  {description}   {long}/{len(group)} over 25 ms ({long / len(group):.1%})")


def summary(seat, start, worlds, inputs, depth, finish):
    initial = start["initial"]["players"][seat][2:4]
    moved = next((i for i, w in enumerate(worlds, 1)
                  if w["players"][seat][2:4] != initial), None)
    print(f"P{seat+1}   {len(inputs)} polls   {sum(d > 0 for d in depth)} corrections"
          f"   peak rewind {max(depth, default=0)}   {len(worlds)} finalized states"
          f"   first movement {moved or 'none'}")
    return start, worlds, inputs, finish


def timeout_winner(world, score):
    result = world.get("timeout")
    combat = world.get("combat")
    if not isinstance(result, dict) or not isinstance(combat, dict):
        raise ValueError("Missing timeout evidence")
    flags = result.get("flags")
    lives = combat.get("lives")
    wins = result.get("wins")
    if (world.get("native_frame") != 18000 or result.get("limit") != 18000
            or type(result.get("remaining")) is not int or result["remaining"] != 0
            or type(flags) is not int or not 0 <= flags <= 0xffffffff
            or not flags & 0x80000 or flags & 0x300000 == 0x300000
            or not isinstance(lives, list) or len(lives) != 2
            or any(type(n) is not int or n not in (1, 2) for n in lives)
            or not isinstance(wins, list) or any(type(n) is not int for n in wins)):
        raise ValueError("Missing decisive timeout")
    winner = (flags >> 22) & 1
    expected = score.copy()
    expected[winner] += 1
    if wins != expected:
        raise ValueError("Native timeout score mismatch")
    return winner


def verify_round(host, guest, score, *, evidence=None):
    a, left, p1, one = host
    b, right, p2, two = guest
    for start in (a, b):
        if start.get("round", 1) != sum(score) + 1 or start.get("score", [0, 0]) != score:
            raise ValueError("Round number or score mismatch")
    for field in ("rules", "delay", "ticks", "frame", "seed", "initial", "human_p1"):
        if a[field] != b[field]:
            raise ValueError(f"Different {field} at setup")
    if a.get("enemy_ids") != b.get("enemy_ids"):
        raise ValueError("Different initial enemy ID counters")
    if a.get("equipped_cards") != b.get("equipped_cards"):
        raise ValueError("Different equipped ability cards at setup")
    if a.get("picks") != b.get("picks"):
        raise ValueError("Different character or card choices")
    if a.get("selection") != b.get("selection"):
        raise ValueError("Different character select inputs or cursor history")
    if a.get("picks") is not None:
        expected = [[p["character"], p["card"]] for p in a["picks"]]
        if expected != [p[:2] for p in a["initial"]["players"]]:
            raise ValueError("Game loaded a different character or card")
    matched = min(len(left), len(right))
    complete = one and two and one["event"] == two["event"]
    if complete:
        if one["matched"] != two["matched"] or not 0 < one["matched"] <= matched:
            raise ValueError("Final confirmations disagree")
        matched = one["matched"]
        if one["event"] == "network_complete" and matched < a["ticks"] + a["delay"]:
            raise ValueError("Incomplete input drain")
    differences = 0
    for i in range(matched):
        # Compact logs add combat to every world in the final batch.
        # Peers can batch different numbers of updates. The digest covers
        # combat even when that optional summary is absent.
        different = left[i] != right[i]
        if (different and complete and one["event"] in ROUND_RESULTS
                and i + 1 < matched and left[i].get("hash")
                and right[i].get("hash") and ("combat" in left[i]) != ("combat" in right[i])):
            different = ({k: v for k, v in left[i].items() if k != "combat"} !=
                         {k: v for k, v in right[i].items() if k != "combat"})
        if different and not differences:
            if evidence is not None:
                evidence["first_difference"] = i + 1
            fields = sorted(left[i].keys() | right[i].keys())
            diff = [f"{key}   host {left[i].get(key)}   guest {right[i].get(key)}"
                    for key in fields if left[i].get(key) != right[i].get(key)]
            print(f"Desync at update {i+1} (frame {left[i]['frame']})\n"
                             + "\n".join(diff))
        differences += different
        if left[i]["frame"] != right[i]["frame"] or left[i]["frame"] != a["frame"] + i + 1:
            raise ValueError(f"Missing world at update {i+1}")
        j = i - a["delay"]
        if j >= min(len(p1), len(p2)):
            raise ValueError(f"Missing submission at update {i+1}")
        expected = [0, 0] if j < 0 else [p1[j], p2[j]]
        if left[i]["inputs"] != expected or right[i]["inputs"] != expected:
            if evidence is not None:
                evidence["input_error"] = dict(update=i + 1, expected=expected,
                                               host=left[i]["inputs"], guest=right[i]["inputs"])
            raise ValueError(f"Incorrect confirmed controls at update {i+1}")
        if evidence is not None and not differences:
            evidence["matching_prefix"] = i + 1
    if differences:
        print(f"{differences} of {matched} compared states disagree")
    else:
        print(f"{matched} shared states and delayed input pairs agree")
    count = min(a["ticks"], max(0, matched - a["delay"]))
    trace = dict(frame=a["frame"], seed=a["seed"], rules=a["rules"], delay=a["delay"],
                 inputs=list(zip(p1[:count], p2[:count])))
    if complete and one["event"] == "confirmed_timeout" and any(
            "round" not in start or "score" not in start for start in (a, b)):
        raise ValueError("Missing timeout round metadata")
    if complete and one["event"] in ROUND_RESULTS and "round" in a:
        if one.get("motion") != two.get("motion"):
            raise ValueError("Winner movement inputs differ after round end")
        if one["event"] == "confirmed_timeout":
            winner = timeout_winner(left[matched - 1], score)
            if timeout_winner(right[matched - 1], score) != winner:
                raise ValueError("Timeout winners disagree")
        else:
            combat = left[matched - 1]["combat"]
            losers = [i for i in range(2) if combat["lives"][i] == 0 and combat["state"][i] == 2]
            if len(losers) != 1 or combat["lives"][1-losers[0]] <= 0:
                raise ValueError("Missing decisive knockout")
            winner = 1 - losers[0]
        score[winner] += 1
        for result in (one, two):
            if result["winner"] != winner or result["score"] != score or result["round"] != sum(score):
                raise ValueError("Incorrect round result")
        print(f"Round {sum(score)}   P{winner+1} wins   {score[0]}-{score[1]}")
        trace.update(winner=winner, score=score.copy())
    return trace, complete, differences


def verify(host, guest, export, pacing=False):
    key = match_id(host, "host")
    if key != match_id(guest, "guest"):
        raise ValueError("Different match IDs. Select the host and guest files with the same ID.")
    if key:
        print(f"Match {key}")
    verify_match(rounds(host, 0, pacing), rounds(guest, 1, pacing), export)


def verify_match(host_rounds, guest_rounds, export=None, *, compare=verify_round):
    score, traces = [0, 0], []
    finished = False
    mismatches = 0
    for a, b in zip_longest(host_rounds, guest_rounds):
        if not a or not b or finished:
            raise ValueError("Unexpected or missing round")
        trace, complete, differences = compare(a, b, score)
        mismatches += differences
        traces.append(trace)
        if not complete:
            break
        finished = "winner" not in trace or max(score) == trace["rules"]["wins"]
    if not traces:
        raise ValueError("No playable round")
    if mismatches:
        raise ValueError(f"{mismatches} mismatched updates. No verified export.")
    if export:
        with export.open("x", encoding="utf8") as file:
            json.dump(traces[0] if len(traces) == 1 else dict(rounds=traces), file)
    if not finished:
        raise ValueError("Only a partial match. At least one game did not finish successfully.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("host", type=Path)
    parser.add_argument("guest", type=Path)
    parser.add_argument("--export", type=Path, help="Write the verified input prefix to a new file")
    parser.add_argument("--pacing", action="store_true", help="Report update timing and rollback per round")
    args = parser.parse_args()
    try:
        verify(args.host, args.guest, args.export, args.pacing)
    except (OSError, ValueError, KeyError, TypeError, zipfile.BadZipFile) as error:
        parser.exit(1, f"{error}\n")
