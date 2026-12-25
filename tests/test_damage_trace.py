"""Small replay fixtures for the opt-in priority 27 probe."""
import io
import json
import runpy
import unittest
from contextlib import redirect_stdout
from pathlib import Path

trace = runpy.run_path(str(Path(__file__).resolve().parents[1] / "scripts/damage-trace.py"))


class DamageTrace(unittest.TestCase):
    def setUp(self):
        self.marker = {"event": "damage_rewind", "index": 10, "frame": 100,
                       "native_frame": 95, "from": 94, "depth": 1}
        self.correction = dict(event="network_corrected", frame=100, native_frame=95,
                               applied=[[1, 2]], predicted=[[1, 2]],
                               matched_bytes=40, checkpoint_bytes=40)
        self.hit = dict(event="damage_retire", frame=95, id=0x1010001, site=0x14fc47,
                        serial=17, callback=1, decision="deferred")
        self.pop = [dict(event="damage_population", frame=95, update=100, side=s,
                         active=0, overflow=0, shot_callbacks=0) for s in (1, 0)]
        self.original = [self.hit, *self.pop]
        self.replay = [*self.original, self.hit]

    def check_window(self):
        return trace["check_rewind"](self.marker, self.correction, self.original, self.replay)

    def test_identical_passes(self):
        self.assertEqual(self.check_window(), {(0x1010001, 17)})

    def test_repeat_must_follow_first_pass_and_keep_generation(self):
        for rows in ([self.hit, self.hit, *self.pop],
                     [*self.original, dict(self.hit, serial=18)],
                     [*self.original, dict(self.hit, event="damage_birth"), self.hit]):
            with self.subTest(rows=rows), self.assertRaises(ValueError):
                self.replay = rows
                self.check_window()

    def test_incomplete_audit(self):
        self.correction["matched_bytes"] = 0
        with self.assertRaisesRegex(ValueError, "audited correction"):
            self.check_window()

    def test_both_sides_required_even_if_repeat_matches(self):
        self.pop[0]["side"] = 0
        with self.assertRaisesRegex(ValueError, "populations"):
            self.check_window()

    def test_handoff_and_inline_cleanup(self):
        audit = {"constructors": {"0x2d9f5": {"entry": None}},
                 "sites": {"retire": ["0x14fc47", "0x14f068"]},
                 "retire_paths": {"0x14f068": "shot cleanup"}}
        birth = dict(event="damage_birth", frame=94, id=self.hit["id"], site=0x2d9f5)
        capture = dict(self.pop[0], frame=94, update=99, active=1, overflow=1,
                       shot_callbacks=1, records=[[birth["id"], 1, 1]])
        cleanup = dict(event="damage_inline_retire", frame=94, id=0x10002,
                       callback=1, site=0x14f068)
        rows = [birth, dict(birth, id=cleanup["id"]), cleanup, capture, *self.original,
                self.marker, *self.replay, self.correction]
        release = dict(event="damage_release", frame=103, id=birth["id"], serial=17)

        def summarize(events):
            with redirect_stdout(io.StringIO()) as output:
                trace["summarize"](map(json.dumps, events), audit, {94}, 10)
            return output.getvalue()

        self.assertIn("absent at detailed capture caller 0x2d9f5 retirement 0x14f068 (shot cleanup)",
                      summarize([*rows, release]))
        with self.assertRaisesRegex(ValueError, "handoff"):
            summarize(rows)
        with self.assertRaisesRegex(ValueError, "before rewind adoption"):
            summarize([*rows[:-1], release, rows[-1]])
        with self.assertRaisesRegex(ValueError, "duplicate release"):
            summarize([*rows, release, release])


if __name__ == "__main__":
    unittest.main()
