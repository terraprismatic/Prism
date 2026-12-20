"""Compare archived private WebRTC trial logs, including interrupted rounds."""
import argparse
import gzip
import json
import zipfile
from contextlib import contextmanager
from itertools import zip_longest
from pathlib import Path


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


def rounds(path, seat):
    start = reset = last = None
    selection = []
    with open_log(path, ("host", "guest")[seat]) as handle:
        for line in handle:
            if not line.endswith("\n"):
                break
            row = json.loads(line)
            last = row
            event = row["event"]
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
                worlds, inputs, depth = [], [], []
            elif event in ("network_tick", "network_complete", "confirmed_knockout"):
                if not start:
                    raise ValueError(f"Missing round start in {path}")
                worlds.extend(row["worlds"])
                if event != "network_tick":
                    if "victory_ticks" in row:
                        if row["victory_ticks"] != 60 or event != "confirmed_knockout":
                            raise ValueError("Incorrect post-knockout interval")
                        row["motion"] = []
                        positions = set()
                        for i in range(row["victory_ticks"]):
                            motion = json.loads(next(handle, "null"))
                            if (not motion or motion.get("event") != "victory_input"
                                    or motion["tick"] != i or motion["winner"] != row["winner"]
                                    or motion["mask"] & ~0xf8):
                                raise ValueError(f"Missing or invalid victory input {i} in {path}")
                            row["motion"].append(motion["mask"])
                            if motion["position"]:
                                positions.add(tuple(motion["position"]))
                        print(f"P{seat+1} saw {len(positions)} distinct winner positions after KO")
                    yield summary(seat, start, worlds, inputs, depth, row)
                    start = None
                    continue
                word = row["submitted"]
                if row["index"] != len(inputs) or type(word) is not int or not 0 <= word <= 255:
                    raise ValueError(f"Bad local input at update {len(inputs)}")
                inputs.append(word)
                depth.append(row["depths"][seat])
    if start:
        yield summary(seat, start, worlds, inputs, depth, None)
    if reset or not last or last["event"] != "replay_end" or last["result"] != {"Ok": None}:
        raise ValueError(f"Game did not finish successfully in {path}")


def summary(seat, start, worlds, inputs, depth, finish):
    initial = start["initial"]["players"][seat][2:4]
    moved = next((i for i, w in enumerate(worlds, 1)
                  if w["players"][seat][2:4] != initial), None)
    print(f"P{seat+1}   {len(inputs)} polls   {sum(d > 0 for d in depth)} corrections"
          f"   peak rewind {max(depth, default=0)}   {len(worlds)} finalized states"
          f"   first movement {moved or 'none'}")
    return start, worlds, inputs, finish


def verify_round(host, guest, score):
    a, left, p1, one = host
    b, right, p2, two = guest
    for start in (a, b):
        if start.get("round", 1) != sum(score) + 1 or start.get("score", [0, 0]) != score:
            raise ValueError("Round number or score mismatch")
    for field in ("rules", "delay", "ticks", "frame", "seed", "initial", "human_p1"):
        if a[field] != b[field]:
            raise ValueError(f"Different {field} at setup")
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
        if left[i] != right[i] and not differences:
            fields = sorted(left[i].keys() | right[i].keys())
            diff = [f"{key}   host {left[i].get(key)}   guest {right[i].get(key)}"
                    for key in fields if left[i].get(key) != right[i].get(key)]
            print(f"Desync at update {i+1} (frame {left[i]['frame']})\n"
                             + "\n".join(diff))
        differences += left[i] != right[i]
        if left[i]["frame"] != right[i]["frame"] or left[i]["frame"] != a["frame"] + i + 1:
            raise ValueError(f"Missing world at update {i+1}")
        j = i - a["delay"]
        if j >= min(len(p1), len(p2)):
            raise ValueError(f"Missing submission at update {i+1}")
        expected = [0, 0] if j < 0 else [p1[j], p2[j]]
        if left[i]["inputs"] != expected or right[i]["inputs"] != expected:
            raise ValueError(f"Incorrect confirmed controls at update {i+1}")
    if differences:
        print(f"{differences} of {matched} compared states disagree")
    else:
        print(f"{matched} shared states and delayed input pairs agree")
    count = min(a["ticks"], max(0, matched - a["delay"]))
    trace = dict(frame=a["frame"], seed=a["seed"], rules=a["rules"], delay=a["delay"],
                 inputs=list(zip(p1[:count], p2[:count])))
    if complete and one["event"] == "confirmed_knockout" and "round" in a:
        if one.get("motion") != two.get("motion"):
            raise ValueError("Winner movement inputs differ after knockout")
        combat = left[matched - 1]["combat"]
        losers = [i for i in range(2) if combat["lives"][i] == 0 and combat["state"][i] == 2]
        if len(losers) != 1 or combat["lives"][1-losers[0]] <= 0:
            raise ValueError("Missing decisive knockout")
        winner = 1 - losers[0]
        score[winner] += 1
        for result in (one, two):
            if result["winner"] != winner or result["score"] != score or result["round"] != sum(score):
                raise ValueError("Incorrect result at knockout")
        print(f"Round {sum(score)}   P{winner+1} wins   {score[0]}-{score[1]}")
        trace.update(winner=winner, score=score.copy())
    return trace, complete, differences


def verify(host, guest, export):
    key = match_id(host, "host")
    if key != match_id(guest, "guest"):
        raise ValueError("Different match IDs. Select the host and guest files with the same ID.")
    if key:
        print(f"Match {key}")
    score, traces = [0, 0], []
    finished = False
    mismatches = 0
    for a, b in zip_longest(rounds(host, 0), rounds(guest, 1)):
        if not a or not b or finished:
            raise ValueError("Unexpected or missing round")
        trace, complete, differences = verify_round(a, b, score)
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
    args = parser.parse_args()
    try:
        verify(args.host, args.guest, args.export)
    except (OSError, ValueError, KeyError, TypeError, zipfile.BadZipFile) as error:
        parser.exit(1, f"{error}\n")
