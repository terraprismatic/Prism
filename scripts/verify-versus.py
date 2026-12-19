"""Compare archived private WebRTC trial logs, including interrupted rounds."""
import argparse
import json
from pathlib import Path


def load(path, seat):
    worlds, inputs = [], []
    start = finish = last = None
    depth = []
    with path.open(encoding="utf8") as handle:
        for line in handle:
            if not line.endswith("\n"):
                break  # allow a torn final write after a crash
            row = json.loads(line)
            last = row
            event = row["event"]
            if event == "network_start":
                if start or row["seat"] != seat or row.get("bridge") is not True:
                    raise ValueError(f"Wrong trial or side in {path}")
                start = row
            elif event == "network_tick":
                word = row["submitted"]
                if row["index"] != len(inputs) or type(word) is not int or not 0 <= word <= 255:
                    raise ValueError(f"Bad local input at update {len(inputs)}")
                inputs.append(word)
                depth.append(row["depths"][seat])
            elif event in ("network_complete", "confirmed_knockout"):
                finish = row
            worlds.extend(row.get("worlds", []))
    if start is None:
        raise ValueError(f"No playable round in {path}")
    initial = start["initial"]["players"][seat][2:4]
    moved = next((i for i, w in enumerate(worlds, 1)
                  if w["players"][seat][2:4] != initial), None)
    print(f"P{seat+1}   {len(inputs)} polls   {sum(d > 0 for d in depth)} corrections"
          f"   peak rewind {max(depth, default=0)}   {len(worlds)} finalized states"
          f"   first movement {moved or 'none'}")
    if last.get("event") != "replay_end" or last.get("result") != {"Ok": None}:
        finish = None
    return start, worlds, inputs, finish


def verify(host, guest, export):
    a, left, p1, one = load(host, 0)
    b, right, p2, two = load(guest, 1)
    for field in ("rules", "delay", "ticks", "frame", "seed", "initial", "human_p1"):
        if a[field] != b[field]:
            raise ValueError(f"Different {field} at setup")
    if a.get("equipped_cards") != b.get("equipped_cards"):
        raise ValueError("Different equipped ability cards at setup")
    matched = min(len(left), len(right))
    complete = one and two and one["event"] == two["event"]
    if complete:
        if one["matched"] != two["matched"] or not 0 < one["matched"] <= matched:
            raise ValueError("Final confirmations disagree")
        matched = one["matched"]
        if one["event"] == "network_complete" and matched < a["ticks"] + a["delay"]:
            raise ValueError("Incomplete input drain")
    for i in range(matched):
        if left[i] != right[i]:
            fields = sorted(left[i].keys() | right[i].keys())
            diff = [f"{key}   host {left[i].get(key)}   guest {right[i].get(key)}"
                    for key in fields if left[i].get(key) != right[i].get(key)]
            raise ValueError(f"Desync at update {i+1} (frame {left[i]['frame']})\n"
                             + "\n".join(diff))
        if left[i]["frame"] != a["frame"] + i + 1:
            raise ValueError(f"Missing world at update {i+1}")
        j = i - a["delay"]
        if j >= min(len(p1), len(p2)):
            raise ValueError(f"Missing submission at update {i+1}")
        expected = [0, 0] if j < 0 else [p1[j], p2[j]]
        if left[i]["inputs"] != expected:
            raise ValueError(f"Incorrect confirmed controls at update {i+1}")
    print(f"{matched} shared states and delayed input pairs agree")
    if export:
        count = min(a["ticks"], max(0, matched - a["delay"]))
        with export.open("x", encoding="utf8") as file:
            json.dump(dict(frame=a["frame"], seed=a["seed"], rules=a["rules"], delay=a["delay"],
                           inputs=list(zip(p1[:count], p2[:count]))), file)
    if not complete:
        raise ValueError("Only a partial trace. At least one game did not finish successfully.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("host", type=Path)
    parser.add_argument("guest", type=Path)
    parser.add_argument("--export", type=Path, help="Write the verified input prefix to a new file")
    args = parser.parse_args()
    try:
        verify(args.host, args.guest, args.export)
    except (OSError, ValueError, KeyError, TypeError) as error:
        parser.exit(1, f"{error}\n")
