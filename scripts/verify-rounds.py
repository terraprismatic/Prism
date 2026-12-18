"""Validate first-to-two replay logs and optionally compare independent runs."""
import json
import sys
from pathlib import Path


def rows(path):
    for line in Path(path).read_text(encoding="utf8").splitlines():
        yield json.loads(line)


def validate(path):
    path = Path(path)
    tape = [tuple(side["buttons"] for side in row["sides"])
            for row in rows(path.with_name("cpu-source.jsonl")) if row["event"] == "cpu_tick"]
    score = [0, 0]
    number = total = held = 0
    active = ended = started = False
    detail = None
    pid = seed = None
    for row in rows(path):
        event = row["event"]
        if ended:
            raise ValueError("Data after match end")
        if event == "offline_lab_loaded":
            pid = row["pid"]
        elif event == "cpu_seed":
            seed = row["rng"]
        elif event == "cpu_start":
            rules = row["rules"]
            if (started or active or row["matchup"] != 0 or row["chars"] != [6, 2]
                    or rules["wins"] != 2 or rules["minutes"] != 5 or rules["difficulty"] != 3
                    or rules["lives"] != [2, 2]):
                raise ValueError("Invalid round setup")
            started = True
        elif event == "round_start":
            number += 1
            if (not started or row["round"] != number or row["score"] != score
                    or row["frame"] != 1 or row["lives"] != [2, 2] or max(score) >= 2):
                raise ValueError("Invalid round reset")
            active, started = True, False
            index = frame = 0
            lives = [2, 2]
        elif event == "comparison_detail":
            if not (active or started) or detail is not None or row["index"] != (0 if started else index):
                raise ValueError("Wrong detailed update")
            detail = row["sides"]
        elif event == "cpu_tick":
            if (not active or not detail or row["index"] != index
                    or row["frame"] - frame not in (0, 1) or row["frame"] < 1
                    or (not index and row["lives"] != [2, 2])):
                raise ValueError(f"Broken clock at update {total}")
            if tuple(p["buttons"] for p in row["sides"]) != tape[index % len(tape)]:
                raise ValueError(f"Wrong input in round {number} at {index}")
            for side, objects in zip(row["sides"], detail, strict=True):
                if side["bullets"] != len(objects["shots"]) or side["enemies"] != len(objects["actors"]):
                    raise ValueError("Object count mismatch")
            held += row["frame"] == frame
            frame = row["frame"]
            lives = row["lives"]
            index += 1
            total += 1
            detail = None
        elif event == "round_knockout":
            if (not active or detail is not None or row["updates"] != index or row["round"] != number
                    or lives != row["lives"] or lives.count(0) != 1 or row["frame"] != frame):
                raise ValueError("Invalid knockout")
            score[1-lives.index(0)] += 1
            if row["score"] != score:
                raise ValueError("Invalid score")
            active = False
        elif event == "rounds_complete":
            if active or started or row["score"] != score or max(score) != 2 or row["round"] != number:
                raise ValueError("Invalid match result")
            ended = True
    if not ended or not pid or not seed:
        raise ValueError("Incomplete match")
    return dict(pid=pid, score=score, updates=total, held=held, seed=seed)


def gameplay(path):
    return (row for row in rows(path) if row["event"] not in
            {"offline_lab_loaded", "cpu_menu", "cpu_selection", "menu_input"})


if __name__ == "__main__":
    paths = sys.argv[1:]
    if len(paths) not in (1, 2):
        raise SystemExit("Expected one or two archived match logs")
    results = [validate(path) for path in paths]
    if len(paths) == 2:
        if results[0]["pid"] == results[1]["pid"]:
            raise ValueError("Expected independent processes")
        for i, (a, b) in enumerate(zip(*map(gameplay, paths), strict=True)):
            if a != b:
                raise ValueError(f"Difference at event {i}: {a['event']} index {a.get('index')}")
    print(json.dumps(results))
