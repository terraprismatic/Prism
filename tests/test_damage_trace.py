"""Small replay fixtures for the opt-in priority 27 probe."""
import io
import json
import runpy
import unittest
from contextlib import redirect_stdout
from pathlib import Path

trace = runpy.run_path(str(Path(__file__).resolve().parents[1] / "scripts/damage-trace.py"))


class BirthPressure(unittest.TestCase):
    def test_low_pressure_variants_keep_birth_and_hit_together(self):
        audit = {"constructors": {"0x11f339": {"entry": "0x11f320", "callers": ["0x14ef4b"]}},
                 "sites": {"retire": ["0x14fc47"]}}
        birth = dict(event="damage_birth", frame=15, id=0x10002,
                     site=0x11f339, return_rva=0x14ef50)
        hit = dict(event="damage_inline_retire", frame=15, id=0x10002,
                   callback=1, site=0x14fc47)
        pop = dict(event="damage_population", frame=15, side=1, active=90, overflow=0)
        rows = [birth, pop, dict(event="network_corrected"), birth, hit, pop]
        with redirect_stdout(io.StringIO()) as output:
            trace["summarize"](map(json.dumps, rows), audit, {15}, pressure=True)
        self.assertIn("shot 0x10002 inline before birth 89/128 retirement -", output.getvalue())
        self.assertIn("shot 0x10002 inline before birth 90/128 retirement 0x14fc47", output.getvalue())

    def test_heap_hit_followed_by_inline_reuse(self):
        # The first shot spills and hits, then an older inline slot opens.
        # The identical final count alone cannot distinguish the two births.
        heap = dict(frame=15, id=0x1010001)
        old = dict(frame=15, id=0x10002, site=0x14f068)
        new = dict(frame=15, id=0x10003)
        changes = [(heap, "shot"), (dict(heap, site=0x14fc47), None),
                   (old, None), (new, "shot")]
        peak, births = trace["birth_pressure"](dict(frame=15, active=128, overflow=0), changes)
        self.assertEqual(peak, 128)
        self.assertEqual(list(births), [("shot", heap["id"], 128, 0x14fc47),
                                        ("shot", new["id"], 127, None)])

    def test_tag_requires_exhaustion_even_with_other_heap_records(self):
        with self.assertRaisesRegex(ValueError, "tag disagrees"):
            trace["birth_pressure"](dict(frame=15, active=129, overflow=2),
                                    [(dict(frame=15, id=0x1010001), "shot")])

    def test_reject_missing_retirement_or_wrong_frame(self):
        pop = dict(frame=15, active=1, overflow=0, records=[[1, 1, 1]])
        for frame in (14, 15):
            with self.subTest(frame=frame), self.assertRaises(ValueError):
                trace["birth_pressure"](pop, [(dict(frame=frame, id=2), "shot")])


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

    def birth_windows(self):
        windows = []
        for number, slot, serial in [(1, 1, 17), (2, 0, 18)]:
            marker = dict(self.marker, event='damage_birth_rewind', **{'pass': number})
            birth = dict(event='damage_birth', id=self.hit['id'], frame=95, arena_slot=slot,
                         serial=serial, size=200, site=0x11f339, return_rva=0x14ef50)
            capture = dict(self.pop[0], heap_generations=[[birth['id'], serial]])
            repeat = dict(event='damage_repeat', arena_slot=slot, serial=serial, zeroed=True)
            discard = dict(event='damage_quarantine', arena_slot=1-slot, serial=serial-1)
            rows = [birth, capture, self.pop[1], repeat, birth, discard]
            if number == 2:
                rows.insert(0, dict(event='damage_reconstruct', arena_slot=slot, serial=16,
                                    next_serial=serial, zeroed=True))
            windows.append((marker, rows, self.correction.copy()))
        return windows

    def test_reconstruction_requires_both_adoptions_and_clean_repeats(self):
        check = trace['check_reconstruction']
        self.assertEqual(check(self.birth_windows()), [(95, self.hit['id'], 0x11f339, 0x14ef50)])
        for index, change in [(0, dict(serial=15)), (0, dict(zeroed=False)),
                              (2, dict(heap_generations=[])), (4, dict(zeroed=False)),
                              (4, dict(serial=19)), (6, dict(serial=16))]:
            windows = self.birth_windows()
            windows[1][1][index].update(change)
            with self.subTest(index=index, change=change), self.assertRaises(ValueError):
                check(windows)
        windows = self.birth_windows()
        windows[1][2]['matched_bytes'] = 0
        with self.assertRaisesRegex(ValueError, 'audited correction'):
            check(windows)
        with self.assertRaisesRegex(ValueError, 'two birth corrections'):
            check(windows[:1])

    def test_fallback_reconstruction_tracks_serial_without_assuming_zeroes(self):
        windows = self.birth_windows()
        for _, rows, _ in windows:
            for row in rows:
                if 'arena_slot' in row:
                    row['arena_slot'] = None
                    row['arena_capacity'] = 1
                if 'zeroed' in row:
                    row['zeroed'] = None
        self.assertEqual(len(trace['check_reconstruction'](windows)), 1)
        windows[1][1][0]['arena_slot'] = 0
        with self.assertRaises(ValueError):
            trace['check_reconstruction'](windows)

    def test_identical_passes(self):
        self.assertEqual(self.check_window(), {(0x1010001, 17)})

    def test_collision_result_and_order_must_repeat(self):
        query = dict(event="damage_collision", frame=95, id=self.hit["id"], hit=True)
        self.original.insert(0, query)
        self.replay = [*self.original, query, self.hit]
        self.check_window()
        for repeat in ([dict(query, hit=False), self.hit], [self.hit, query]):
            self.replay = [*self.original, *repeat]
            with self.assertRaisesRegex(ValueError, "collisions"):
                self.check_window()

    def test_birth_miss_is_distinct_from_preview_and_later_hit(self):
        miss = dict(frame=94, preview=0, target=7, hit=False, position=[1, 2],
                    target_position=[4, 6], radius=1, extents=None, size=[2, 2])
        rows = [(True, miss), (True, dict(miss, preview=1, hit=True)),
                (False, dict(miss, frame=95, hit=True))]
        text = trace["collision_summary"](self.hit["id"], rows)
        self.assertIn("distinct birth tests 1 overlaps 0 preview tests 1", text)
        self.assertIn("overlap frames [95] nearest center 5.00", text)
        self.assertIn("no observed tests", trace["collision_summary"](self.hit["id"], []))
        group = {(fresh, json.dumps(r, sort_keys=True)): r for fresh, r in rows}
        tests, report = trace["birth_report"]({self.hit["id"]: group})
        self.assertEqual(tests, {json.dumps(r, sort_keys=True) for fresh, r in rows if fresh})
        self.assertIn("dispatch-enabled 1 overlaps 0 preview 1 overlaps 1", report)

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
