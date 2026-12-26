from contextlib import redirect_stdout
import gzip
from io import StringIO
import json
import os
from pathlib import Path
import runpy
import subprocess
import tempfile
import unittest
from unittest.mock import Mock, patch
import zipfile

batch = runpy.run_path(str(Path(__file__).resolve().parents[1] / 'scripts/replay-batch.py'))
trial = batch['trial']
KEY = '384e6f4c86f094bc'


def paired(path, *, rng=1, extra=False, desync=False, uncapped=False):
    players = [[0] * 4] * 2
    with zipfile.ZipFile(path, 'w') as z:
        for seat, role in enumerate(('host', 'guest')):
            rows = [dict(event='trial_log', role=role, match_id=KEY),
                    dict(event='network_start', bridge=True, seat=seat, frame=90, rules={},
                         human_p1=True, delay=0, ticks=2, seed=[1], score=[0, 0],
                         picks=[dict(character=0, card=0)] * 2, initial=dict(players=players)),
                    dict(event='network_corrected', applied=[[], []], stage_us=10)]
            if uncapped:
                rows.append(dict(event='replay_uncapped', loop='b5fe0'))
            for i in range(2 + extra):
                world = dict(frame=91+i, inputs=[1, 2], players=players, hash='same',
                             rng=0 if not i else rng + seat * desync)
                rows.append(dict(event='network_tick', index=i, submitted=seat+1,
                                 depths=[1, 1], interval_us=16000, worlds=[world]))
            rows.extend([dict(event='network_complete', matched=2+extra, worlds=[]),
                         dict(event='replay_end', result={'Ok': None})])
            z.writestr(f'{KEY}-match-{role}.jsonl.gz', gzip.compress(
                ''.join(json.dumps(row) + '\n' for row in rows).encode()))
    return path


class Batch(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.source = paired(self.root / 'source.zip')
        self.report = self.root / 'report.json'
        self.build = Mock(return_value=self.root)
        self.launch = Mock(side_effect=self.fake_launch)
        mocks = patch.dict(trial, build=self.build, launch=self.launch)
        mocks.start()
        self.addCleanup(mocks.stop)
        self.options = {}
        self.output = StringIO()

    def fake_launch(self, target, out, game, picks, tape, env, *, log):
        options = self.options.get(out.name, {}).copy()
        code = options.pop('code', 0)
        options.setdefault('uncapped', env.get('PRISM_REPLAY_UNCAPPED') == '1')
        if not options.pop('missing', False):
            (out / 'logs').mkdir()
            paired(out / 'logs' / 'local-logs-host.zip', **options)
        return subprocess.CompletedProcess([], code)

    def invoke(self, *args, status=0):
        argv = [str(self.source)] * 2 + ['--json', str(self.report), *args]
        if '--dry-run' not in args:
            argv.extend(['--game', str(self.root)])
        with redirect_stdout(self.output):
            result = batch['main'](argv)
        self.assertEqual(result, status, self.output.getvalue())
        return json.loads(self.report.read_text(encoding='utf8'))['runs']

    def test_dry_run_adds_matching_controls_without_build_or_launch(self):
        runs = self.invoke('--dry-run', '--profiles', 'pressure128', 'arena', 'native')
        self.assertEqual([r['id'] for r in runs],
                         ['pressure-native-1', 'pressure128-1', 'native-1', 'arena-1'])
        self.assertEqual(runs[1]['control'], runs[0]['id'])
        self.assertEqual(runs[0]['flags']['PRISM_DAMAGE_REMATCH'], '1')
        self.assertNotIn('PRISM_DAMAGE_REWIND', runs[0]['flags'])
        self.assertEqual(runs[1]['flags']['PRISM_ENEMY_CAPACITY'], '128')
        self.build.assert_not_called()
        self.launch.assert_not_called()

    def test_repeated_defaults_build_once_and_isolate(self):
        with patch.dict(os.environ, PRISM_DAMAGE_TRACE='1', PRISM_REPLAY_UNCAPPED='1', KEEP='ok'):
            runs = self.invoke('--repeat', '2')
        self.build.assert_called_once()
        self.assertNotIn('PRISM_DAMAGE_TRACE', self.build.call_args.kwargs['env'])
        self.assertEqual(len({r['archive'] for r in runs}), 4)
        for call, run in zip(self.launch.call_args_list, runs):
            env = call.args[5]
            self.assertEqual(env['KEEP'], 'ok')
            self.assertEqual({k: v for k, v in env.items() if k.startswith('PRISM_')}, run['flags'])
            self.assertTrue(Path(run['archive']).is_file())
            self.assertEqual(run['control'], 'native-1')
            self.assertEqual(run['performance'], dict(min_hz=62.5, max_p95_us=16000,
                                                      corrections=4, max_stage_us=10))

    def test_uncapped_omits_performance_but_catches_shared_divergence(self):
        self.options['arena-1'] = dict(rng=2)
        runs = self.invoke('--uncapped', status=1)
        for call in self.launch.call_args_list:
            self.assertEqual(call.args[5]['PRISM_REPLAY_UNCAPPED'], '1')
        self.assertIn('correctness-only', self.output.getvalue())
        for key in ('performance', 'p95_us', 'stage_us', 'hz'):
            self.assertNotIn(key, json.dumps(runs))
        self.assertEqual(runs[1]['triage']['category'], 'success')
        self.assertEqual(runs[1]['difference'], dict(round=1, update=2, frame=92,
                                                    reason='different world', fields=['rng']))

    def test_uncapped_requires_native_evidence(self):
        self.options['native-1'] = dict(uncapped=False)
        run, = self.invoke('--profiles', 'native', '--uncapped', status=1)
        self.assertIn('uncapped loop not active', run['failure'])

    def test_repeated_control_and_extra_or_missing_world(self):
        self.options['native-2'] = dict(extra=True)
        runs = self.invoke('--profiles', 'native', '--repeat', '2', status=1)
        self.assertEqual(runs[1]['difference']['reason'], 'extra world')
        diff = batch['compare'](Path(runs[1]['archive']), self.source)
        self.assertEqual(diff, dict(round=1, update=3, reason='missing world'))

    def test_failed_launcher_still_triages_and_does_not_replace_control(self):
        self.options = {'native-1': dict(code=1, desync=True), 'arena-1': dict(missing=True),
                        'arena-2': dict(code=2)}
        runs = self.invoke('--repeat', '2', status=1)
        self.assertEqual(runs[0]['failure'], 'gameplay_divergence')
        self.assertIn('R1 update 2', self.output.getvalue())
        self.assertIsNone(runs[1]['archive'])
        self.assertEqual(runs[2]['failure'], 'control unavailable')
        self.assertEqual(runs[3]['failure'], 'launcher exited 2')

    def test_single_run_preserves_experiments_but_uncapped_is_opt_in(self):
        with patch.dict(os.environ, PRISM_REPLAY_UNCAPPED='1', PRISM_DAMAGE_TRACE='1'):
            env = trial['replay_env']()
            self.assertNotIn('PRISM_REPLAY_UNCAPPED', env)
            self.assertEqual(env['PRISM_DAMAGE_TRACE'], '1')
            self.assertEqual(trial['replay_env'](uncapped=True)['PRISM_REPLAY_UNCAPPED'], '1')


if __name__ == '__main__':
    unittest.main()
