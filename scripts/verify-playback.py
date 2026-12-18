"""Compare two independent Human vs Human replays and a seeded CPU control."""
import json
import sys
from pathlib import Path


def read(path, cpu):
    ticks, details = [], []
    start = seed = end = pid = None
    for line in Path(path).read_text(encoding="utf8").splitlines():
        row = json.loads(line)
        event = row["event"]
        if end:
            raise ValueError(f"{path}: data after completion")
        if event == "offline_lab_loaded":
            pid = row["pid"]
        elif event == "cpu_start":
            start = row
        elif event == "cpu_seed":
            seed = row["rng"]
        elif event in ("comparison_detail", "cpu_tick"):
            stream = ticks if event == "cpu_tick" else details
            if row["index"] != len(stream) or len(row["sides"]) != 2:
                raise ValueError(f"{path}: invalid {event} sequence")
            stream.append(row)
        elif event == ("control_complete" if cpu else "comparison_complete"):
            end = row
    if not end or not pid or not start or not seed or not ticks:
        raise ValueError(f"{path}: incomplete run")
    if start["matchup"] != (2 if cpu else 0) or start["chars"] != [6, 2]:
        raise ValueError(f"{path}: wrong matchup")
    if len(ticks) != len(details) or end["updates"] != len(ticks):
        raise ValueError(f"{path}: missing updates")
    if cpu and end["different"]:
        raise ValueError("CPU control diverged from source")
    return pid, (seed, start["rules"]), list(zip(ticks, details)), end["different"]


def compare(control, first, second):
    runs = [read(path, i == 0) for i, path in enumerate((control, first, second))]
    if len({run[0] for run in runs}) != 3:
        raise ValueError("Expected separate processes")
    if any(run[1] != runs[0][1] for run in runs):
        raise ValueError("Different seeds or rules")
    earliest = {}
    differences = 0
    for i, (native, a, b) in enumerate(zip(*(run[2] for run in runs), strict=True)):
        if a != b:
            raise ValueError(f"Human vs Human replays diverged at update {i + 1}")
        differences += native[0] != a[0]
        for original, replay in zip(native, a):
            for key in ("frame", "rng", "lives"):
                if original.get(key) != replay.get(key):
                    earliest.setdefault(key, i + 1)
            for left, right in zip(original["sides"], replay["sides"]):
                for key in left:
                    if left[key] != right[key]:
                        earliest.setdefault(key, i + 1)
    if differences != runs[1][3] or differences != runs[2][3]:
        raise ValueError("Mismatch count disagrees with logs")
    return dict(repeated_updates=len(runs[1][2]), cpu_tick_differences=differences,
                first_cpu_difference_by_field=earliest)


if __name__ == "__main__":
    print(json.dumps(compare(*sys.argv[1:]), indent=2))
