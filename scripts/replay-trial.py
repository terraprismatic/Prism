"""Reproduce a private trial on two local standalone games, including interrupted rounds."""
import argparse
import json
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import tempfile

verify = runpy.run_path(str(Path(__file__).with_name("verify-versus.py")))


def prepare(host, guest):
    print("Reading source archives (stop messages below describe the recording)", flush=True)
    match = verify["match_id"](host, "host")
    if not match or match != verify["match_id"](guest, "guest"):
        raise ValueError("Choose host and guest archives from the same match")
    print(f"Source match {match}", flush=True)
    sides = [list(verify["rounds"](p, i, allow_interrupted=True))
             for i, p in enumerate((host, guest))]
    if not sides[0] or len(sides[0]) != len(sides[1]):
        raise ValueError("Missing round setup")
    picks = sides[0][0][0]["picks"]
    tape = []
    for number, (left, right) in enumerate(zip(*sides), 1):
        a, first, p1, end = left
        b, second, p2, other = right
        for key in ("seed", "picks", "rules", "score", "delay", "frame"):
            if a[key] != b[key]:
                raise ValueError(f"Round {number} differs in {key}")
        if a["picks"] != picks or a["frame"] != 90:
            raise ValueError("Unexpected starting frame or picks")
        if a["initial"] != b["initial"]:
            print(f"Round {number} had a startup mismatch in the source")
        x, y = ([w["inputs"] for w in worlds] for worlds in (first, second))
        n = min(len(x), len(y))
        if x[:n] != y[:n]:
            raise ValueError("Conflicting confirmed inputs")
        inputs = max(x, y, key=len)
        victory = (end or {}).get("motion", [])
        if victory != (other or {}).get("motion", []):
            raise ValueError("Conflicting victory movement")
        # Recover the final unconfirmed inputs only when BOTH players
        # logged submissions. Never infer a button from a prediction.
        extra = 0
        if not end and not other and p1 and p2:
            submitted = [[0, 0]] * a["delay"] + [list(pair) for pair in zip(p1, p2)]
            shared = min(len(inputs), len(submitted))
            if inputs[:shared] != submitted[:shared]:
                raise ValueError("Submissions differ from the confirmed timeline")
            extra = max(0, len(submitted) - len(inputs))
            inputs.extend(submitted[len(inputs):])
        print(f"Round {number}   {len(inputs)-extra} recorded updates   {extra} recovered submissions")
        tape.append(dict(seed=a["seed"], inputs=inputs, victory=victory))
    return picks, tape


def hold_p2_direction(tape, start, stop, direction, *, unfocus=False):
    """Vary the first round's delayed native inputs, including recovered submissions."""
    inputs = tape[0]["inputs"]
    if not 0 <= start < stop <= len(inputs):
        raise ValueError(f"P2 movement must be within the first {len(inputs)} updates")
    # Native button bytes. Replace whole pairs since delay padding can alias.
    held, opposite = {"right": (0x80, 0x40), "down": (0x20, 0x10)}[direction]
    clear = opposite | (0x08 if unfocus else 0)
    for i in range(start, stop):
        p1, p2 = inputs[i]
        inputs[i] = [p1, (p2 & ~clear) | held]
    focus = "focus released" if unfocus else "original focus"
    print(f"Modified round 1 P2 movement: {direction} on indices [{start}, {stop}), {focus}")


def replay_env(*, isolated=False, uncapped=False):
    env = {k: v for k, v in os.environ.items()
           if not (isolated and k.upper().startswith("PRISM_"))
           and k.upper() not in ("PRISM_LOADING_TEST", "PRISM_REPLAY_UNCAPPED")}
    if uncapped:
        env["PRISM_REPLAY_UNCAPPED"] = "1"
    return env


def build(game, *, env=None):
    if not (game / "th19.exe").is_file():
        raise ValueError("Select a standalone v1.10c folder")
    root = Path(__file__).resolve().parents[1]
    target = root / "target"
    for options in (["--target", "x86_64-pc-windows-msvc", "--bin", "prism-versus"],
                    ["--target", "i686-pc-windows-msvc", "-p", "prism-th19",
                     "--features", "trial-replay"]):
        subprocess.run(["cargo", "build", "--locked", "--release", "--target-dir", target,
                        *options], cwd=root, env=env, check=True)
    return target


def launch(target, out, game, picks, tape, env, *, log=None):
    exe = out / "prism-versus.exe"
    shutil.copyfile(target / "x86_64-pc-windows-msvc/release/prism-versus.exe", exe)
    shutil.copyfile(target / "i686-pc-windows-msvc/release/prism_th19.dll", out / "th19_prism.dll")
    shutil.copyfile(target / "juno-ref/target/i686-pc-windows-msvc/release/d3d9.dll", out / "th19loader.dll")
    recording = out / "rounds.json"
    recording.write_text(json.dumps(tape))
    env = dict(env, PRISM_TH19=str(game.resolve()), PRISM_TRIAL_REPLAY=str(recording),
               PRISM_TEST_PICKS=json.dumps(picks), PRISM_FULL_LOG="1")
    return subprocess.run([exe, "--match-test"], cwd=out, env=env, stdout=log,
                          stderr=subprocess.STDOUT if log else None)


def archive_path(out):
    archives = list((out / "logs").glob("*-logs-host.zip"))
    if len(archives) != 1:
        raise ValueError(f"Expected one paired archive in {out / 'logs'}, found {len(archives)}")
    return archives[0]


def require_uncapped(info, recorded_rounds):
    for role, peer in info['peers'].items():
        for row in peer['rounds'][:recorded_rounds]:
            if not row.get('uncapped_loop'):
                raise ValueError(f"{role} round {row['round']}: uncapped loop not active; check display mode")


def run(game, picks, tape, loading_test=None, *, uncapped=False):
    target = build(game, env=replay_env())
    out = Path(tempfile.mkdtemp(dir=target, prefix="trial-replay-"))
    print(f"Local replay directory {out}", flush=True)
    env = replay_env(uncapped=uncapped)
    if uncapped:
        print("Uncapped: correctness-only; ignore pacing and timing data", flush=True)
    if loading_test:
        env["PRISM_LOADING_TEST"] = loading_test
    launch(target, out, game, picks, tape, env).check_returncode()
    archive = archive_path(out)
    if uncapped:
        diagnostics = runpy.run_path(str(Path(__file__).with_name('triage-versus.py')))
        info = diagnostics['triage'](archive)
        if info['category'] != 'success':
            diagnostics['display'](info)
            raise ValueError(info['category'])
        require_uncapped(info, len(tape))
        print('Verified uncapped replay:', [r['matching_prefix'] for r in info['rounds']])
    else:
        verify["verify"](archive, archive, None, True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("host", type=Path)
    parser.add_argument("guest", type=Path)
    parser.add_argument("--game", type=Path, help="build and launch against this standalone folder")
    parser.add_argument("--uncapped", action="store_true", help="uncapped replay (correctness-only)")
    experiment = parser.add_mutually_exclusive_group()
    experiment.add_argument("--p2-right", nargs=2, type=int, metavar=("START", "STOP"),
                            help="force P2 right on first-round input indices [START, STOP)")
    parser.add_argument("--p2-down", nargs=2, type=int, metavar=("START", "STOP"),
                        help="force P2 down on first-round input indices [START, STOP)")
    parser.add_argument("--p2-unfocus", action="store_true",
                        help="release focus during --p2-right (can change the shot pattern)")
    experiment.add_argument("--loading-test", choices=("control", "private", "recorded-prefix", "playable"),
                            help="playable uses private loading RNG without skew; other modes skew rematch loading")
    args = parser.parse_args()
    if args.uncapped and not args.game:
        parser.error("--uncapped requires --game")
    if args.loading_test and not args.game:
        parser.error("--loading-test requires --game")
    if (args.p2_right or args.p2_down) and not args.game:
        parser.error("P2 movement requires --game")
    if args.p2_down and args.loading_test:
        parser.error("--p2-down cannot be combined with --loading-test")
    if args.p2_unfocus and not args.p2_right:
        parser.error("--p2-unfocus requires --p2-right")
    try:
        picks, tape = prepare(args.host, args.guest)
        if args.p2_right:
            hold_p2_direction(tape, *args.p2_right, "right", unfocus=args.p2_unfocus)
        if args.p2_down:
            hold_p2_direction(tape, *args.p2_down, "down")
        if (args.loading_test == "recorded-prefix"
                and verify["match_id"](args.host, "host") != "760df5aa8f328cea"):
            parser.error("recorded-prefix uses the draw counts from match 760df5aa8f328cea")
        if args.game:
            if args.loading_test and len(tape) < 2:
                parser.error("--loading-test needs a recording with a rematch")
            run(args.game, picks, tape, args.loading_test, uncapped=args.uncapped)
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"{error}\n")
