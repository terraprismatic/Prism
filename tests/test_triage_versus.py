import gzip
import json
from pathlib import Path
import runpy
import tempfile
import unittest
import zipfile

triage = runpy.run_path(str(Path(__file__).parents[1] / 'scripts/triage-versus.py'))['triage']
KEY = '123456789abcdef0'


def rows(seat):
    return [dict(event='trial_log', role=('host', 'guest')[seat], match_id=KEY),
            dict(event='network_start', bridge=True, seat=seat, frame=90, rules={}, human_p1=True,
                 delay=1, ticks=1, seed=[1], initial=dict(players=[[0]*4]*2, rng=[5])),
            dict(event='network_tick', index=0, submitted=seat+1, depths=[0, 0],
                 worlds=[dict(frame=91, inputs=[0, 0], players=[[0]*4]*2)]),
            dict(event='network_complete', matched=2,
                 worlds=[dict(frame=92, inputs=[1, 2], players=[[0]*4]*2)]),
            dict(event='replay_end', result={'Ok': None})]


class Timeout(unittest.TestCase):
    verifier = runpy.run_path(str(Path(__file__).parents[1] / 'scripts/verify-versus.py'))

    def peer(self, seat, winner):
        _, start, tick, end, _ = rows(seat)
        start.update(round=2, score=[0, 1], rules={'wins': 2})
        score = [1, 1] if winner == 0 else [0, 2]
        end.update(event='confirmed_timeout', round=2, winner=winner, score=score)
        world = end['worlds'][0]
        world.update(native_frame=18000, combat=dict(lives=[1, 2], state=[1, 5]),
                     timeout=dict(flags=0x4280000 | (winner << 22), limit=18000,
                                  remaining=0, wins=score.copy()))
        return start, tick['worlds'] + [world], [seat + 1], end

    def test_native_award(self):
        for winner in (0, 1):
            peers = [self.peer(s, winner) for s in (0, 1)]
            if winner == 0:
                for peer in peers:
                    peer[1][-1]['hash'] = 'a' * 32
            trace, complete, differences = self.verifier['verify_round'](*peers, [0, 1])
            self.assertTrue(complete)
            self.assertEqual(differences, 0)
            self.assertEqual(trace['winner'], winner)
            peers[1][-1]['winner'] = 1 - winner
            with self.assertRaisesRegex(ValueError, 'Incorrect round result'):
                self.verifier['verify_round'](*peers, [0, 1])

    def test_invalid_evidence(self):
        for key, value in [('wins', [0, 1]), ('remaining', 1), ('remaining', False),
                           ('flags', 0x4400000), ('flags', 0x4780000), ('limit', 0),
                           ('native_frame', 17999), ('combat', {'lives': [0, 2]}),
                           ('combat', {'lives': [True, 2]}), ('combat', None), ('timeout', [])]:
            with self.subTest(key=key, value=value), self.assertRaises(ValueError):
                world = self.peer(0, 1)[1][-1]
                target = world if key in world else world['timeout']
                target[key] = value
                self.verifier['timeout_winner'](world, [0, 1])


class Triage(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.path = Path(folder.name) / 'paired.zip'
        self.host, self.guest = rows(0), rows(1)

    def archive(self, path, peers, build='test'):
        with zipfile.ZipFile(path, 'w') as z:
            z.writestr(KEY+'-session.txt', f'Prism build {build}\nAdapter '+ 'a'*64)
            for peer in peers:
                name = KEY+'-match-'+peer[0]['role']+'.jsonl.gz'
                z.writestr(name, gzip.compress(''.join(json.dumps(r)+'\n' for r in peer).encode()))
        return path

    def report(self):
        return triage(self.archive(self.path, [self.host, self.guest]))

    def test_complete(self):
        self.host.insert(2, dict(event='network_corrected', applied=[[], []], stage_us=9))
        r = self.report()
        self.assertEqual(r['category'], 'success')
        self.assertEqual(r['rounds'][0]['matching_prefix'], 2)
        host = r['peers']['host']
        self.assertEqual(host['adapter'], 'a'*64)
        self.assertEqual(host['rounds'][0]['per_corrected_tick']['stage_us'], 4.5)

    def test_separate_builds(self):
        a = self.archive(self.path, [self.host])
        b = self.archive(self.path.with_name('guest.zip'), [self.guest], 'other')
        self.assertEqual(triage(a, b)['category'], 'build_mismatch')

    def test_wrong_match(self):
        self.guest[0]['match_id'] = 'a'*16
        self.assertEqual(self.report()['category'], 'match_mismatch')

    def test_incomplete(self):
        self.host.pop()
        self.assertEqual(self.report()['category'], 'incomplete_recording')

    def test_startup(self):
        self.host[0]['launcher_error'] = 'unexpected startup record'
        r = triage(self.archive(self.path, [self.host[:1]]))
        self.assertEqual(r['category'], 'startup_failure')

    def test_rng(self):
        self.guest[1]['initial']['rng'] = [6]
        self.assertEqual(self.report()['category'], 'setup_rng_mismatch')

    def test_delayed_input(self):
        self.guest[3]['worlds'][0]['inputs'] = [1, 1]
        r = self.report()
        self.assertEqual(r['category'], 'input_disagreement')
        self.assertEqual(r['rounds'][0]['input_error']['expected'], [1, 2])
        self.assertEqual(r['rounds'][0]['matching_prefix'], 1)

    def test_earliest_divergence(self):
        self.guest[2]['worlds'][0]['rng'] = [7]
        self.guest[3]['worlds'][0]['inputs'] = [1, 1]
        self.guest.append(dict(event='network_error', frame=93, reason='peer stopped'))
        r = self.report()
        self.assertEqual(r['category'], 'gameplay_divergence')
        self.assertEqual(r['rounds'][0]['first_difference'], 1)
        self.assertEqual(r['peers']['guest']['stop']['frame'], 93)

    def test_animation_rejection_precedes_disconnect(self):
        self.host[0]['launcher_error'] = 'os error 10054'
        self.host[3:] = [dict(event='unknown_animation_effect', callback=0, size=2688, registered=2688),
                         dict(event='network_error', frame=92, reason='unverified animation effect')]
        r = self.report()
        self.assertEqual(r['category'], 'unsupported_checkpoint_object')
        self.assertEqual(r['peers']['host']['checkpoint_diagnostic']['registered'], 2688)

    def test_interrupted_allocator(self):
        for peer, reason in zip((self.host, self.guest), ('peer stopped', 'unaccounted allocator event')):
            peer[3:] = [dict(event='network_error', frame=92, reason=reason)]
        self.guest.insert(3, dict(event='unaccounted', births=[[1, 120, 1, 'world_1'],
                                                             [2, 1772, None, None]]))
        r = self.report()
        self.assertEqual(r['peers']['guest']['checkpoint_diagnostic']['non_live_birth_sizes'], {1772: 1})
        self.assertEqual(r['category'], 'allocation_or_ownership_failure')
        self.assertEqual(r['rounds'][0]['matching_prefix'], 1)
