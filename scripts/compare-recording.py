"""Compare an original Prism match log to a rerun, including partial recordings."""
import argparse
import hashlib
import json
from pathlib import Path
import runpy

open_log = runpy.run_path(str(Path(__file__).with_name("verify-versus.py")))["open_log"]


def digest(world):
    if "hash" in world:
        return world["hash"]
    # Same sorted integer/string JSON as serde_json::Value in the launcher.
    original = {k: v for k, v in world.items() if k != "ecl"}
    data = json.dumps(original, sort_keys=True, separators=(",", ":")).encode()
    return hashlib.sha256(data).hexdigest()[:32]


def check_world(expected, got, label):
    if digest(expected) != digest(got):
        raise ValueError(f"{label} world differs")
    width = 32 if "hash" in expected or "hash" in got else 64
    if "ecl" in expected and expected["ecl"][:width] != got.get("ecl", "")[:width]:
        raise ValueError(f"{label} enemy script state differs or is missing")


def read(path, role):
    rounds = []
    with open_log(path, role) as lines:
        for line in lines:
            row = json.loads(line)
            event = row["event"]
            if event == "network_start":
                rounds.append((row, [], []))
            if event == "victory_input":
                rounds[-1][2].append((row["tick"], row["winner"], row["mask"]))
            for world in row.get("worlds", []):
                start, frames, _ = rounds[-1]
                if world["frame"] != start["frame"] + len(frames) + 1:
                    raise ValueError(f"{path} round {len(rounds)} has a gap at {world['frame']}")
                frames.append(world)
    if not rounds or any(not frames for _, frames, _ in rounds):
        raise ValueError(f"No confirmed states for one or more rounds in {path}")
    return rounds


def compare(source, replay, role):
    original = read(source, role)
    rerun = read(replay, role)
    for number, (start, frames, victory) in enumerate(original, 1):
        if number > len(rerun):
            raise ValueError(f"Missing round {number}")
        other, actual, masks = rerun[number - 1]
        for key in ("picks", "rules", "seed", "equipped_cards", "score"):
            if start.get(key) != other.get(key):
                raise ValueError(f"Round {number} differs at setup in {key}")
        if "enemy_ids" in start and start["enemy_ids"] != other.get("enemy_ids"):
            raise ValueError(f"Round {number} initial enemy ID counters differ")
        check_world(start.get("initial", {}), other.get("initial", {}), f"Round {number} initial")
        if "ecl" not in frames[0]:
            print(f"Round {number}   legacy source lacks the separate enemy script check")
        for index, expected in enumerate(frames):
            label = f"Round {number} update {expected['frame']}"
            if index >= len(actual):
                raise ValueError(f"{label} missing from replay")
            got = actual[index]
            if expected["inputs"] != got["inputs"]:
                raise ValueError(f"{label} inputs {expected['inputs']} vs {got['inputs']}"
                                 f" (delays {start['delay']} vs {other['delay']})")
            check_world(expected, got, label)
        if victory != masks:
            raise ValueError(f"Round {number} victory inputs differ")
        extra = actual[len(frames):]
        if extra and (number != len(original) or any(w["inputs"] != [0, 0] for w in extra)):
            raise ValueError(f"Round {number} continued beyond the recording")
        print(f"Round {number}   {len(frames)} confirmed inputs and hashes match"
              f"   {len(victory)} victory inputs   {len(extra)} extra neutral updates")
    if len(rerun) != len(original):
        raise ValueError("Additional rounds after the recording ended")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("replay", type=Path)
    parser.add_argument("--role", choices=["host", "guest"], default="host")
    args = parser.parse_args()
    try:
        compare(args.source, args.replay, args.role)
    except ValueError as error:
        raise SystemExit(str(error))
