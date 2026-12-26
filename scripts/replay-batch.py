"""Build once and run paired native trials against fresh, workload-matched controls."""
import argparse
from contextlib import redirect_stdout
from io import StringIO
from itertools import zip_longest
import json
from pathlib import Path
import runpy
import subprocess
import tempfile
import time

trial = runpy.run_path(str(Path(__file__).with_name('replay-trial.py')))
diagnostics = runpy.run_path(str(Path(__file__).with_name('triage-versus.py')))

ARENA = dict(PRISM_ENEMY_ARENA='1', PRISM_ENEMY_CAPACITY='512')
PRESSURE = dict(PRISM_DAMAGE_TRACE='1', PRISM_DAMAGE_REMATCH='1',
                PRISM_STORAGE_TRACE='1', PRISM_DAMAGE_COLLISION='1')
STRESS = dict(PRESSURE, PRISM_DAMAGE_ARENA='1', PRISM_DAMAGE_CAPACITY='32',
              PRISM_DAMAGE_RECLAIM='1', PRISM_DAMAGE_TIMERS='1',
              PRISM_DAMAGE_RECONSTRUCT='13910', PRISM_DAMAGE_REWIND='13922')
PROFILES = {
    'native': ('native', {}),
    'arena': ('native', ARENA),
    'arena128': ('native', dict(ARENA, PRISM_ENEMY_CAPACITY='128')),
    'pressure-native': ('pressure-native', PRESSURE),
    'pressure-damage': ('pressure-native', STRESS),
    'pressure': ('pressure-native', {**STRESS, **ARENA}),
    'pressure128': ('pressure-native', {**STRESS, **ARENA, 'PRISM_ENEMY_CAPACITY': '128'}),
}


def plan(profiles, repeat):
    selected = dict.fromkeys(name for profile in profiles for name in (PROFILES[profile][0], profile))
    for i in range(1, repeat + 1):
        for name in selected:
            control, flags = PROFILES[name]
            yield dict(profile=name, repeat=i, control=control + '-1', id=f'{name}-{i}', flags=flags)


def compare(control, candidate):
    # Triage already checked both seats. Compare the full host records, not just
    # their digests or the common prefix accepted for interrupted source tapes.
    rounds = trial['verify']['rounds']
    with redirect_stdout(StringIO()):
        for n, (a, b) in enumerate(zip_longest(rounds(control, 0), rounds(candidate, 0)), 1):
            if not a or not b:
                return dict(round=n, reason='extra round' if b else 'missing round')
            for key in ('seed', 'rules', 'picks', 'score', 'initial', 'enemy_ids', 'equipped_cards'):
                if a[0].get(key) != b[0].get(key):
                    return dict(round=n, reason=f'different setup: {key}')
            for i, (left, right) in enumerate(zip_longest(a[1], b[1]), 1):
                if left != right:
                    if left is None or right is None:
                        return dict(round=n, update=i, reason='extra world' if left is None else 'missing world')
                    fields = sorted(k for k in left.keys() | right.keys()
                                    if k not in left or k not in right or left[k] != right[k])
                    return dict(round=n, update=i, frame=left['frame'], reason='different world', fields=fields)
            for key in ('event', 'matched', 'winner', 'score', 'motion'):
                if a[3].get(key) != b[3].get(key):
                    return dict(round=n, reason=f'different finish: {key}')


def performance(peers):
    rows = [r for peer in peers.values() for r in peer['rounds']]
    return dict(min_hz=min((r['hz'] for r in rows if 'hz' in r), default=None),
                max_p95_us=max((r['p95_us'] for r in rows if 'p95_us' in r), default=None),
                corrections=sum(r['corrections'] for r in rows),
                max_stage_us=max((r['worst_stage']['stage_us'] for r in rows if 'worst_stage' in r), default=None))


def evaluate(run, archive, controls, uncapped, recorded_rounds):
    info = diagnostics['triage'](archive)
    run['triage'] = info
    if uncapped:
        for peer in info['peers'].values():
            for row in peer['rounds']:
                for key in ('hz', 'p95_us', 'worst_us', 'worst_stage', 'per_corrected_tick'):
                    row.pop(key, None)
    if info['category'] != 'success':
        run['failure'] = info['category']
        return
    if run['exit_code']:
        run['failure'] = f"launcher exited {run['exit_code']}"
        return
    if uncapped:
        trial['require_uncapped'](info, recorded_rounds)
    if run['id'] == run['control']:
        controls[run['id']] = archive
    elif run['control'] not in controls:
        run['failure'] = 'control unavailable'
        return
    else:
        difference = compare(controls[run['control']], archive)
        if difference:
            run['difference'] = difference
            run['failure'] = 'control mismatch'
            return
    if not uncapped:
        run['performance'] = performance(info['peers'])


def summary(run):
    text = run['id'] + ': ' + run.get('failure', 'PASS')
    if 'difference' in run:
        d = run['difference']
        text += f" R{d['round']} update {d.get('update', '-')} {d['reason']} " + ','.join(d.get('fields', []))
    elif 'failure' in run:
        info = run.get('triage', {})
        for row in info.get('rounds', []):
            if 'first_difference' in row or 'input_error' in row or 'error' in row:
                update = row.get('first_difference', row.get('input_error', {}).get('update', '-'))
                text += f" R{row['round']} update {update} {','.join(row.get('fields', {}))}"
                break
        for role, peer in info.get('peers', {}).items():
            error = peer.get('first_error') or {}
            reason = error.get('reason') or error.get('message') or peer.get('launcher_error')
            if reason:
                text += f" {role} R{error.get('round', '-')} frame {error.get('frame', '-')}: {reason}"
        if info.get('error'):
            text += ' ' + info['error']
    elif 'performance' in run:
        p = run['performance']
        text += (f" min Hz {p['min_hz']} max p95 {p['max_p95_us']} us"
                 f" corrections {p['corrections']} worst stage {p['max_stage_us']} us")
    if 'elapsed_s' in run:
        text += f" ({run['elapsed_s']} s)"
    if 'triage' in run:
        text += f" match {run['triage']['peers']['host'].get('match_id', '-')}"
        text += ' prefixes ' + '/'.join(str(r['matching_prefix']) for r in run['triage']['rounds'])
    return text


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('host', type=Path)
    parser.add_argument('guest', type=Path)
    parser.add_argument('--game', type=Path, help='standalone v1.10c folder')
    parser.add_argument('--profiles', nargs='+', choices=PROFILES, default=['native', 'arena'],
                        help='controls added automatically; pressure uses source 384e6f4c86f094bc')
    parser.add_argument('--repeat', type=int, default=1, help='repeat the whole selection')
    parser.add_argument('--dry-run', action='store_true', help='prepare and print plan without building or launching')
    parser.add_argument('--uncapped', action='store_true', help='correctness-only; omit performance')
    parser.add_argument('--json', type=Path, help='report path (default: report.json in fresh batch directory)')
    args = parser.parse_args(argv)
    if args.repeat < 1:
        parser.error('--repeat must be positive')
    if not args.dry_run and not args.game:
        parser.error('--game required unless --dry-run')
    if args.json and args.json.exists():
        parser.error('choose a new report path')
    picks, tape = trial['prepare'](args.host, args.guest)
    source = trial['verify']['match_id'](args.host, 'host')
    if any(p.startswith('pressure') for p in args.profiles) and source != '384e6f4c86f094bc':
        parser.error('pressure profiles require source 384e6f4c86f094bc')
    runs = list(plan(args.profiles, args.repeat))
    mode = 'uncapped correctness-only' if args.uncapped else 'paced'
    print(mode, flush=True)
    report = dict(source=source, host=str(args.host.resolve()), guest=str(args.guest.resolve()),
                  mode=mode, dry_run=args.dry_run, runs=runs)
    if args.dry_run:
        for run in runs:
            print(run['id'], 'vs', run['control'], json.dumps(run['flags']))
        if args.json:
            args.json.write_text(json.dumps(report, indent=2), encoding='utf8')
        return 0

    target = trial['build'](args.game, env=trial['replay_env'](isolated=True))
    root = Path(tempfile.mkdtemp(dir=target, prefix='replay-batch-'))
    path = args.json or root / 'report.json'
    print(f'Report: {path}', flush=True)
    controls = {}
    report['passed'] = False
    path.write_text(json.dumps(report, indent=2), encoding='utf8')
    for run in runs:
        out = root / run['id']
        run.update(directory=str(out), archive=None)
        print(f"Running {run['id']} in {out}", flush=True)
        try:
            out.mkdir()
            env = trial['replay_env'](isolated=True, uncapped=args.uncapped)
            env.update(run['flags'])
            start = time.monotonic()
            with (out / 'launcher.log').open('w') as log:
                result = trial['launch'](target, out, args.game, picks, tape, env, log=log)
            run['elapsed_s'] = round(time.monotonic() - start, 2)
            run['exit_code'] = result.returncode
            archive = trial['archive_path'](out)
            run['archive'] = str(archive)
            evaluate(run, archive, controls, args.uncapped, len(tape))
        except diagnostics['ERRORS'] as error:
            run['failure'] = str(error)
        run['passed'] = 'failure' not in run
        print(summary(run), flush=True)
        path.write_text(json.dumps(report, indent=2), encoding='utf8')
    failed = sum(not run['passed'] for run in runs)
    report['passed'] = not failed
    path.write_text(json.dumps(report, indent=2), encoding='utf8')
    print(f'{failed}/{len(runs)} failed. Report: {path}')
    return int(bool(failed))


if __name__ == '__main__':
    try:
        raise SystemExit(main())
    except (*diagnostics['ERRORS'], subprocess.CalledProcessError) as error:
        raise SystemExit(str(error))
