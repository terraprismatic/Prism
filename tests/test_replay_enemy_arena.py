import json
from pathlib import Path
import runpy
import unittest

module = runpy.run_path(str(Path(__file__).parents[1] / 'scripts/replay-enemy-arena.py'))
simulate = module['simulate']
read_tape = module['read_tape']


class ArenaReplay(unittest.TestCase):
    def test_withhold_until_reset(self):
        tape = [('birth', 1, 0), ('bulk', 1, 0), ('birth', 2, None),
                ('reset', 2, None), ('birth', 3, 0), ('collected', 3, 0), ('birth', 4, 0)]
        self.assertEqual(simulate(tape, 1, check=True)['fallback'], 1)
        self.assertEqual(simulate(tape, 2)['fallback'], 0)
        self.assertEqual(simulate(tape, 0)['fallback'], 4)

    def test_reconstruction_preserves_slot(self):
        tape = [('birth', 1, 0), ('detach', 1, None), ('reset', 2, None),
                ('birth', 2, None), ('rebind', 1, 3), ('collected', 3, 0)]
        result = simulate(tape, 1, check=True)
        self.assertEqual((result['arena'], result['fallback'], result['rebindings']), (1, 1, 1))
        with self.assertRaisesRegex(ValueError, 'unsafe release'):
            simulate(tape[:2]+[('collected', 1, 0)], 1)

    def test_wrong_recorded_slot(self):
        with self.assertRaisesRegex(ValueError, 'predicted slot'):
            simulate([('birth', 1, 1)], 2, check=True)

    def test_poll_window(self):
        rows = [dict(event='storage_enemy_allocate', factory=True, capacity=1, slot=0, serial=1),
                dict(event='storage_enemy_pressure', active=[1, 0], held=0, frame=91, update=1),
                dict(event='network_tick', index=0, submitted=24),
                dict(event='network_tick', index=1, submitted=0),
                dict(event='replay_end', result={'Ok': None})]
        capacity, tape = read_tape([json.dumps(r)+'\n' for r in rows], (1, 0, 0))
        poll, = simulate(tape, capacity, check=True)['polls']
        self.assertEqual((poll['submitted'], poll['occupied'], poll['ready']), (24, 1, 0))

    def test_missing_trace(self):
        with self.assertRaisesRegex(ValueError, 'instrumented'):
            read_tape([])
