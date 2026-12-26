"""Diagnose original trial logs offline; exit zero only for a verified match."""
import argparse
from collections import Counter, deque
from contextlib import redirect_stdout
from io import StringIO
import json
from pathlib import Path
import re
import runpy
import zipfile

verify = runpy.run_path(str(Path(__file__).with_name('verify-versus.py')))
ERRORS = (OSError, EOFError, ValueError, KeyError, IndexError, TypeError, zipfile.BadZipFile)


def session(path, key):
    if path.suffix != '.zip' or not key:
        return {}
    with zipfile.ZipFile(path) as archive:
        name = f'{key}-session.txt'
        if name not in archive.namelist():
            return {}
        text = archive.read(name).decode('utf8', errors='replace')
    result = {}
    for field, pattern in [('build', r'Prism build (\S+)'), ('adapter', r'Adapter ([0-9a-fA-F]{64})\b')]:
        match = re.search(pattern, text)
        if match:
            result[field] = match[1]
    return result


def subset(row, fields):
    return {k: row[k] for k in fields.split() if k in row}


class Peer:
    def __init__(self, seat):
        self.seat = seat
        self.data = {'rounds': []}
        self.current = None
        self.recent = deque(maxlen=3)
        self.intervals = []
        self.depths = Counter()
        self.cost = Counter()
        self.samples = Counter()

    def observe(self, row):
        event = row['event']
        if event == 'trial_log':
            self.data['launcher_error'] = row.get('launcher_error')
        elif event == 'network_start':
            self.finish()
            self.current = subset(row, 'round seed picks equipped_cards delay frame')
            self.current.setdefault('round', 1)
            self.data['rounds'].append(self.current)
            self.recent.clear()
        elif event == 'replay_uncapped' and self.current:
            self.current['uncapped_loop'] = row['loop']
        elif event == 'network_tick' and self.current:
            interval = row.get('interval_us')
            if row['index'] and type(interval) is int and interval > 0:
                self.intervals.append(interval)
            self.depths[row['depths'][self.seat]] += 1
            self.recent.append(subset(row, 'index frame native_frame depths submitted'))
        elif event == 'network_corrected' and self.current:
            depth = len(row['applied'])
            for key in ('stage_us', 'restore_us', 'update_us', 'validated_us'):
                if depth and type(row.get(key)) is int:
                    self.cost[key] += row[key]
                    self.samples[key] += depth
            if row.get('stage_us', -1) > self.current.get('worst_stage', {}).get('stage_us', -1):
                self.current['worst_stage'] = dict(depth=depth, **subset(row,
                    'frame native_frame stage_us restore_us update_us discarded recycled reserved_bytes'))
        elif event in ('unknown_animation_effect', 'unaccounted'):
            detail = subset(row, 'event callback size registered frame before after last missing')
            if event == 'unaccounted':
                detail['non_live_birth_sizes'] = dict(Counter(
                    size for _, size, live, _ in row.get('births', []) if live is None))
            self.data.setdefault('checkpoint_diagnostic', dict(round=len(self.data['rounds']), **detail))
        elif event.endswith('_error'):
            self.data.setdefault('first_error', dict(round=len(self.data['rounds']),
                recent=list(self.recent), **subset(row, 'event frame native_frame reason message')))
            if event == 'network_error':
                self.data['stop'] = subset(row, 'frame reason')
        elif event == 'replay_end':
            self.data['end'] = row['result']

    def finish(self):
        if self.current is None:
            return
        self.current.update(depths=dict(self.depths), polls=sum(self.depths.values()),
                            corrections=sum(n for d, n in self.depths.items() if d > 0),
                            per_corrected_tick={k: round(v / self.samples[k], 2) for k, v in self.cost.items()})
        if self.intervals:
            times = sorted(self.intervals)
            n = len(times)
            self.current.update(hz=round(n * 1e6 / sum(times), 2), p95_us=times[(95*n-1)//100],
                                worst_us=times[-1])
        self.current = None
        self.depths.clear()
        self.intervals.clear()
        self.cost.clear()
        self.samples.clear()


def compare(report, host, guest, score):
    a, left, _, _ = host
    b, right, _, _ = guest
    info = dict(round=a.get('round', 1), matching_prefix=0, finalized=[len(left), len(right)])
    report['rounds'].append(info)
    x, y = a['initial'], b['initial']
    info['initial_differences'] = {k: [x.get(k), y.get(k)] for k in sorted(x.keys() | y.keys())
                                   if x.get(k) != y.get(k) or (k in x) != (k in y)}
    try:
        trace, complete, differences = verify['verify_round'](host, guest, score, evidence=info)
        info.update(complete=bool(complete), differences=differences)
        return trace, complete, differences
    except ValueError as error:
        info['error'] = str(error)
        raise
    finally:
        if 'first_difference' in info:
            i = info['first_difference'] - 1
            info['fields'] = {k: [left[i].get(k), right[i].get(k)]
                              for k in sorted(left[i].keys() | right[i].keys())
                              if left[i].get(k) != right[i].get(k) or (k in left[i]) != (k in right[i])}
            info['nearby'] = [[subset(w, 'frame native_frame inputs rng enemies bullets hash')
                               for w in worlds[max(0, i-1):i+3]] for worlds in (left, right)]


def classify(report):
    if report.get('incompatible'):
        return 'build_mismatch'
    for info in report['rounds']:
        error = info.get('error', '')
        if error == 'Different initial at setup' and 'rng' in info['initial_differences']:
            return 'setup_rng_mismatch'
        if 'setup' in error or error.startswith(('Different ', 'Round number', 'Game loaded')):
            return 'setup_state_mismatch'
        if 'input_error' in info and info['input_error']['update'] <= info.get('first_difference', float('inf')):
            return 'input_disagreement'
        if 'first_difference' in info:
            return 'gameplay_divergence'
    peers = report['peers'].values()
    if not any(p['rounds'] for p in peers) and any(p.get('launcher_error') or p.get('first_error') for p in peers):
        return 'startup_failure'
    reasons = ' '.join(str(value) for p in peers for value in
                       (p.get('first_error'), p.get('end'), p.get('launcher_error'))).lower()
    for category, pattern in [('allocation_or_ownership_failure', r'allocat|ownership|double free'),
                              ('unsupported_checkpoint_object', r'unsupported .*object|unsupported .*checkpoint|unverified animation effect'),
                              ('rollback_validation_failure', r'restore failed|rollback validation|checkpoint mismatch'),
                              ('transport_or_disconnect', r'disconnect|connection reset|peer stopped|os error 10054')]:
        if re.search(pattern, reasons):
            return category
    if any(p.get('first_error') or p.get('launcher_error') for p in peers):
        return 'unknown'
    return 'incomplete_recording' if report.get('error') else 'success'


def triage(host, guest=None):
    peers = [Peer(0), Peer(1)]
    report = dict(peers=dict(zip(('host', 'guest'), [p.data for p in peers])), rounds=[])
    streams = []
    with redirect_stdout(StringIO()):
        for role, path, peer in zip(('host', 'guest'), (host, guest or host), peers):
            try:
                key = verify['match_id'](path, role)
                peer.data.update(session(path, key), match_id=key)
                streams.append(verify['rounds'](path, peer.seat, observe=peer.observe))
            except ERRORS as error:
                peer.data['read_error'] = str(error)
                report.setdefault('error', str(error))
        a, b = [p.data for p in peers]
        if len(streams) == 2:
            if a['match_id'] != b['match_id']:
                return dict(report, category='match_mismatch', error='Different match IDs')
            report['incompatible'] = [k for k in ('build', 'adapter') if k in a and k in b and a[k] != b[k]]
            try:
                verify['verify_match'](*streams, compare=lambda *args: compare(report, *args))
            except ERRORS as error:
                report['error'] = str(error)
        # The verifier can stop at setup or an incomplete round. Capture later stop
        # evidence on both seats without treating any later rounds as verified.
        for stream in streams:
            try:
                for _ in stream:
                    pass
            except ERRORS as error:
                report.setdefault('error', str(error))
    for peer in peers:
        peer.finish()
    report['category'] = classify(report)
    return report


def display(report):
    print(report['category'], report.get('error', ''))
    for role, peer in report['peers'].items():
        print(role, peer.get('match_id'), peer.get('build'), peer.get('adapter'))
        for info in peer['rounds']:
            print(f"  R{info['round']} {info.get('hz', '-')} Hz  p95 {info.get('p95_us', '-')} us"
                  f"  corrections {info['corrections']}/{info['polls']}"
                  f"  stage {info['per_corrected_tick'].get('stage_us', '-')} us/tick")
        for field in ('read_error', 'checkpoint_diagnostic', 'first_error', 'stop', 'launcher_error'):
            if peer.get(field):
                print(f'  {field}: {peer[field]}')
    for info in report['rounds']:
        print(f"R{info['round']} matching prefix: {info['matching_prefix']}")
        for field in ('initial_differences', 'first_difference', 'fields', 'input_error'):
            if info.get(field):
                print(f'  {field}: {info[field]}')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('host', type=Path)
    parser.add_argument('guest', type=Path, nargs='?', help='omit for a combined ZIP')
    parser.add_argument('--json', action='store_true', help='include detailed evidence as JSON' )
    args = parser.parse_args()
    result = triage(args.host, args.guest)
    if args.json:
        print(json.dumps(result, sort_keys=True))
    else:
        display(result)
    raise SystemExit(int(result['category'] != 'success'))
