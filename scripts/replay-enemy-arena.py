"""Replay traced enemy lifetimes at different capacities, without running TH19."""
import argparse
import json
from pathlib import Path
import runpy
import zipfile

coverage = runpy.run_path(str(Path(__file__).with_name('rollback-coverage.py')))
verify = coverage['verify']


def read_tape(lines, window=None):
    observed = coverage['EnemyStorage']()
    tape = []
    last = None
    other_detached = set()
    samples = 0
    if window and not (window[0] > 0 and 0 <= window[1] <= window[2]):
        raise ValueError('expected positive round and ordered nonnegative poll indices')
    for line in lines:
        if not line.endswith('\n'):
            raise ValueError('truncated record')
        row = json.loads(line)
        last = row
        event = row['event']
        if (window and event == 'network_tick' and observed.round == window[0]
                and window[1] <= row['index'] <= window[2]):
            tape.append(('poll', row['index'], {k: row[k] for k in
                         ('frame', 'native_frame', 'submitted', 'depths') if k in row}))
            samples += 1
        if not event.startswith('storage_') and event != 'round_seed':
            continue
        serial = row.get('serial')
        if event == 'storage_reconstruct' and serial not in observed.detached:
            if serial not in other_detached:
                raise ValueError(f'unverified reconstruction {serial}')
            other_detached.remove(serial)
            continue
        observed.record(row)
        if event == 'storage_enemy_allocate':
            tape.append(('birth', serial, row.get('slot')))
        elif event == 'storage_enemy_free':
            tape.append((row['route'], serial, row.get('slot')))
        elif event == 'storage_detach':
            if row['family'] == 'enemy':
                tape.append(('detach', serial, None))
            else:
                other_detached.add(serial)
        elif event == 'storage_reconstruct':
            if row['size'] != 0x68e4 or row['array']:
                raise ValueError('incompatible enemy reconstruction')
            tape.append(('rebind', serial, row['next_serial']))
        elif event == 'round_seed' and row['round'] > 1:
            tape.append(('reset', row['round'], None))
    if not observed.samples or not observed.seen:
        raise ValueError('need an instrumented enemy storage trace, not just inputs')
    if last['event'] != 'replay_end' or last['result'] != {'Ok': None}:
        raise ValueError('incomplete storage recording')
    if window and not samples:
        raise ValueError('no polls in requested window')
    return observed.capacity, tape


def simulate(tape, capacity, *, check=False):
    if not 0 <= capacity <= 512:
        raise ValueError('capacity must be 0..512')
    ready = list(reversed(range(capacity)))
    withheld = []
    owners = {}
    detached = set()
    arena = fallback = rebound = peak = peak_native = peak_withheld = 0
    polls = []
    native = 0
    first_fallback = None
    for action, serial, value in tape:
        if action == 'poll':
            polls.append(dict(index=serial, **value, occupied=len(owners)-native, native=native,
                              detached=len(detached), ready=len(ready), withheld=len(withheld),
                              births=arena+fallback, rebindings=rebound, releases=arena+fallback-len(owners)))
            continue
        if action == 'reset':
            ready.extend(withheld)
            withheld.clear()
            continue
        if action == 'birth':
            slot = ready.pop() if ready else None
            owners[serial] = slot
            if slot is None:
                fallback += 1
                native += 1
                peak_native = max(peak_native, native)
                if first_fallback is None:
                    first_fallback = serial
            else:
                arena += 1
            peak = max(peak, capacity - len(ready))
        elif action == 'detach':
            detached.add(serial)
            continue
        elif action == 'rebind':
            detached.remove(serial)
            owners[value] = owners.pop(serial)
            rebound += 1
            continue
        else:
            if serial in detached or action not in ('collected', 'immediate', 'bulk'):
                raise ValueError(f'unsafe release {serial}')
            slot = owners.pop(serial)
            if slot is None:
                native -= 1
            elif action == 'collected':
                ready.append(slot)
            else:
                withheld.append(slot)
                peak_withheld = max(peak_withheld, len(withheld))
        if check and slot != value:
            raise ValueError(f'{action} {serial}: predicted slot {slot}, recorded {value}')
    if len(owners) - native + len(ready) + len(withheld) != capacity:
        raise ValueError('slot accounting mismatch')
    return dict(capacity=capacity, arena=arena, fallback=fallback, rebindings=rebound, polls=polls,
                peak_unavailable=peak, peak_native=peak_native, peak_withheld=peak_withheld,
                first_fallback_serial=first_fallback, end_detached=len(detached))


def replay(path, role, capacities, window=None):
    key = verify['match_id'](path, role)
    with verify['open_log'](path, role) as lines:
        recorded, tape = read_tape(lines, window)
    baseline = simulate(tape, recorded, check=True)
    return dict(match=key, role=role, recorded=baseline,
                modeled=[simulate(tape, c) for c in capacities if c != recorded])


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('log', type=Path)
    parser.add_argument('--role', choices=('host', 'guest'), default='host')
    parser.add_argument('--capacities', nargs='+', type=int, default=[128, 256, 384, 512])
    parser.add_argument('--window', nargs=3, type=int, metavar=('ROUND', 'FIRST', 'LAST'),
                        help='include occupancy at these inclusive zero-based local poll indices')
    args = parser.parse_args()
    try:
        print(json.dumps(replay(args.log, args.role, args.capacities, args.window), indent=2))
    except (OSError, EOFError, KeyError, TypeError, ValueError, zipfile.BadZipFile) as error:
        parser.exit(1, f'{error}\n')
