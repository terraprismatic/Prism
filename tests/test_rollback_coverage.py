import json
from pathlib import Path
import runpy
import unittest
from unittest.mock import patch

coverage = runpy.run_path(str(Path(__file__).resolve().parents[1] / 'scripts/rollback-coverage.py'))


class CapacityComparison(unittest.TestCase):
    def test_rejects_unfinished_or_different_guest_worlds(self):
        lifetime = dict(arena_slot=None, births=[{'size': 200}], release_allocator='native', serial=1)
        peer = dict(arena_capacity=1, issues=[], unlinked_heap_samples={}, heap_lifetimes=[lifetime])
        trial = dict(match='fixture', peers=dict(host=peer, guest=peer))
        worlds = [{'frame': 1}, {'frame': 2}]
        complete = [(None, worlds, None, {'matched': 2})]
        for guest in ([(None, worlds, None, None)], [(None, worlds[:1], None, {'matched': 1})],
                      [(None, worlds[::-1], None, {'matched': 2})], complete * 2):
            with patch.dict(coverage['verify'], rounds=lambda path, seat: guest if seat else complete):
                with self.assertRaises(ValueError):
                    coverage['check_capacity'](trial, None, [worlds])
        with patch.dict(coverage['verify'], rounds=lambda path, seat: complete):
            coverage['check_capacity'](trial, None, [worlds])
            self.assertEqual(trial['matched_worlds_per_peer'], [2])


class EnemyStorage(unittest.TestCase):
    def setUp(self):
        self.trace = coverage['EnemyStorage']()
        for serial in [1, 2, 3]:
            self.trace.record(dict(event='storage_enemy_allocate', serial=serial, factory=True))
        self.link = dict(serial=1, side=0, scripts=10, shared=True)
        self.trace.record(dict(event='storage_enemy_links', links=[self.link], active=[1, 0]))
        self.sample = dict(event='storage_enemy_pressure', frame=100, update=101, active=[1, 0], held=1)
        self.bulk = dict(event='storage_enemy_free', serial=1, size=0x68e4, route='bulk',
                         between=True, watched=False, held=False, replaying=False, detached=False)

    def test_reconstruction_does_not_add_a_physical_slot(self):
        self.trace.record(dict(event='storage_detach', serial=1, size=0x68e4, family='enemy', array=False))
        self.trace.record(self.sample)
        self.trace.record(dict(event='storage_reconstruct', serial=1, next_serial=6))
        self.trace.record(dict(self.sample, active=[2, 0]))
        result = self.trace.summary()
        self.assertEqual(result['peak_bytes'], 3 * 0x68e4)
        self.assertEqual(result['generations'], 4)
        self.assertEqual(result['busiest']['detached'], 1)
        self.assertEqual(result['samples'], 2)
        with self.assertRaises(ValueError):
            self.trace.record(self.bulk)

    def test_unexplained_residency_and_unsafe_free_are_rejected(self):
        with self.assertRaises(ValueError):
            self.trace.record(self.sample)
        for change in (dict(watched=True), dict(held=True), dict(between=False),
                       dict(replaying=True), dict(detached=True), dict(size=16)):
            with self.assertRaises(ValueError):
                self.trace.record(dict(self.bulk, **change))
        self.trace.record(self.bulk)
        self.trace.record(self.sample)
        with self.assertRaises(ValueError):
            self.trace.record(self.bulk)

    def test_mixed_enemy_routes_preserve_ownership_through_reconstruction(self):
        trace = coverage['EnemyStorage']()
        birth = dict(event='storage_enemy_allocate', serial=1, factory=True, capacity=1, slot=0)
        trace.record(birth)
        trace.record(dict(birth, serial=2, slot=None))
        trace.record(dict(event='storage_enemy_links', links=[self.link], active=[1, 0]))
        trace.record(dict(event='storage_detach', serial=1, size=0x68e4, family='enemy', array=False))
        trace.record(dict(event='storage_reconstruct', serial=1, next_serial=3))
        for invalid in [dict(birth, serial=4), dict(self.bulk, serial=3), dict(self.bulk, serial=2, slot=0)]:
            with self.assertRaises(ValueError):
                trace.record(invalid)
        trace.record(dict(self.bulk, serial=3, slot=0))
        trace.record(dict(self.bulk, serial=2))
        with self.assertRaisesRegex(ValueError, 'before reset'):
            trace.record(dict(birth, serial=4))
        trace.record(dict(event='round_seed', round=2))
        trace.record(dict(birth, serial=4))
        self.assertEqual(trace.summary()['resets'], [dict(round=2, withheld=1, detached=0, ready=1)])
        self.assertEqual(trace.summary()['ownership'], dict(arena=2, fallback=1, reuse=1,
                                                            arena_bulk=1, native_bulk=1, reset_bulk_reuse=1))

    def test_script_alias_and_mesh_ownership(self):
        for change in (dict(shared=False), dict(scripts=11), dict(side=1)):
            with self.assertRaises(ValueError):
                self.trace.record(dict(event='storage_enemy_links', links=[dict(self.link, **change)],
                                       active=[1, 0]))
        mesh = dict(event='storage_enemy_mesh', owner=1, mesh=5, arrays=[6, 7, 8, 9])
        self.trace.record(mesh)
        for change in (dict(owner=2), dict(arrays=[6, 7, 8, 8]), dict(arrays=[6, 7, 8, 12])):
            with self.assertRaises(ValueError):
                self.trace.record(dict(mesh, **change))


class DetachedStorage(unittest.TestCase):
    def test_snapshot_families_and_image_bytes_reconcile_after_reclaim(self):
        profile = coverage['DetachedStorage']()
        damage = dict(event='storage_detach', serial=4, size=200, array=False,
                      family='manager_27_overflow', image=True)
        profile.record(damage)
        profile.record(dict(damage, serial=6, family='attack', image=False))
        before = dict(phase='after_teardown', round=1, discarded=2, discarded_bytes=400,
                      arena=[[0, 4]], timers=[[1, 5]])
        profile.boundary(before, None)
        profile.boundary(dict(before, phase='after_reclaim', discarded=1, discarded_bytes=200), before)
        report = profile.summary()
        self.assertEqual(report['peak_bytes'], 400)
        self.assertEqual(report['boundaries'][-1]['families'],
                         {'attack': dict(count=1, bytes=200, image_bytes=0)})
        with self.assertRaises(ValueError):
            profile.boundary(before, None)
        with self.assertRaises(ValueError):
            profile.record(dict(event='storage_reconstruct', serial=6, next_serial=8,
                                size=200, array=False))

    def test_pairs_follow_independent_generation_histories(self):
        profile = coverage['DetachedStorage']()
        initial = dict(event='storage_ecl', active=2, linked=[[2, 3, 1], [4, 5, 1]])
        profile.record(initial)
        profile.record(initial)
        for old, new, size in ((2, 7, 0x1208), (5, 8, 16)):
            profile.record(dict(event='storage_detach', serial=old, size=size, array=False,
                                family='ecl_node' if size == 16 else 'ecl_context', image=True))
            profile.record(dict(event='storage_reconstruct', serial=old, next_serial=new,
                                size=size, array=False))
        profile.record(dict(initial, active=1, linked=[[7, 8, 6]]))
        self.assertEqual(profile.summary()['ecl_origins'], {'fresh': 2, 'different_pairs': 1})
        profile.record(dict(event='network_corrected', reserved_bytes=0, recycled=2))
        with self.assertRaises(ValueError):
            profile.record(dict(event='network_corrected', reserved_bytes=16, recycled=2))
        with self.assertRaises(ValueError):
            profile.record(dict(initial, linked=[[7, 8, 1]]))

    def test_rejects_duplicate_or_wrong_allocator_generation(self):
        profile = coverage['DetachedStorage']()
        item = dict(event='storage_detach', serial=1, family='attack', size=200,
                    image=True, array=False)
        profile.record(item)
        with self.assertRaises(ValueError):
            profile.record(item)
        with self.assertRaises(ValueError):
            profile.record(dict(event='storage_reconstruct', serial=1, next_serial=2,
                                size=200, array=True))


class RematchReuse(unittest.TestCase):
    def test_requires_new_generation_capture_and_release_after_transfer(self):
        before = dict(round=1, phase='after_teardown', capacity=4, registered=1,
                      ready=0, immediate=1, timers=[[1, 5]], arena=[[0, 7]],
                      discarded=1, discarded_bytes=200)
        after = dict(before, phase='after_reclaim', registered=0, ready=2,
                     immediate=0, timers=[], arena=[], discarded=0, discarded_bytes=0)
        key = 0x1010001
        birth = dict(event='damage_birth', id=key, frame=323, serial=9, size=200,
                     arena_slot=1, arena_capacity=4)
        capture = dict(event='damage_population', side=1, overflow=1, frame=323, update=324,
                       records=[[key, 0, 0]], heap_generations=[[key, 9]])
        retire = dict(event='damage_retire', id=key, frame=343, serial=9, site=0x11fb94,
                      callback=0, decision='deferred', arena=True)
        release = dict(event='damage_release', id=key, frame=350, serial=9, arena=True)

        def evidence(rows, boundaries=(before, after)):
            trace = coverage['HeapLifetimes']()
            for row in rows:
                trace.record(row, 'stress')
            return coverage['rematch_evidence'](trace, boundaries)

        rows = [birth, capture, retire, release]
        result = evidence(rows)
        self.assertEqual(result['reused'], [dict(slot=1, source='timers', old=5, new=9, released=True)])
        self.assertEqual(result['effects'], [(323, key)])
        for bad in (rows[:-1], [birth, retire, release], [dict(birth, arena_slot=2), *rows[1:]],
                    [*rows[:-1], dict(release, arena=False)]):
            with self.assertRaises(ValueError):
                evidence(bad)
        for boundaries in ([], [dict(before, timers=[[1, 9]]), after], [before, dict(after, ready=1)]):
            with self.assertRaises(ValueError):
                evidence(rows, boundaries)

    def test_carried_fallback_requires_exact_reconstruction_target(self):
        trace = coverage['HeapLifetimes']()
        trace.arena[None, 17] = dict(quarantined=True, carried=True)
        trace.record(dict(event='damage_reconstruct', arena_slot=None, serial=16, next_serial=18))
        self.assertTrue(trace.issues)
        self.assertNotIn('next_serial', trace.arena[None, 17])
        trace.record(dict(event='damage_reconstruct', arena_slot=None, serial=17, next_serial=19))
        self.assertEqual(trace.arena[None, 17]['next_serial'], 19)


class Inventory(unittest.TestCase):
    def test_wrappers_and_named_tasks(self):
        calls = {target: {} for target in coverage['OPERATIONS']}
        calls['0xd6b50']['0x10'] = None
        calls['0x633bd'] = {'0xd6ba2': 'ALLOCATE', '0x11': None}
        tasks = {'reset': {'witnesses': {'0x10': []}}, '19': {'witnesses': {'0x11': []}}}
        sites = coverage['memory_sites'](dict(direct_calls=calls, tasks=tasks))
        self.assertEqual(sites['0x10']['tasks'], ['reset'])
        self.assertEqual(sites['0x10']['wrapper_hook'], '0xd6ba2')
        self.assertIsNone(sites['0x10']['hook'])
        self.assertNotIn('wrapper_hook', sites['0x11'])
        self.assertEqual(sites['0x11']['tasks'], ['19'])

    def test_recursive_calls_stop_at_system_boundaries(self):
        methods = {'a': {'calls': {'1': 'b', '2': '0x2540'}},
                   'b': {'calls': {'3': 'a', '4': 'c', '5': 'DWORD PTR [eax]'}},
                   'c': {'calls': {'6': '0x2540'}}}
        damage = dict(sites=dict(allocate=[], collect=[], retire=[], shot_allocate=[]),
                      constructors={'site': {'callers': ['4']}})
        result = coverage['systems'](dict(methods=methods, damage_records=damage), {}, 'a')
        self.assertEqual(result, {'rng': ['2'], 'damage_birth': ['4']})


class DamageEvidence(unittest.TestCase):
    birth = dict(event='damage_birth', frame=10172, id=0x1014298, site=0x11f339,
                 return_rva=0x14ef50)
    collision = dict(event='damage_collision', frame=10172, id=0x1014298, preview=0, hit=True)
    retire = dict(event='damage_retire', frame=10172, id=0x1014298, site=0x14fc47, callback=1)

    def trace(self, *rows):
        constructors = {'0x11f339': dict(entry='0x11f320', callers=['0x14ef4b'])}
        return coverage['observe'](map(json.dumps, rows), constructors)

    def test_overlap_and_retirement_on_one_branch(self):
        other = dict(event='damage_population', side=0)
        row, = self.trace(self.birth, other, self.collision, self.retire)['damage']
        self.assertEqual(row, dict(side=1, storage='heap', caller='0x14ef4b', births=1,
                                   distinct_birth_pairs=1, same_update_retirements=1,
                                   overlap_then_default_hit=1))

    def test_resimulation_repeats_samples_not_distinct_pairs(self):
        row, = self.trace(self.birth, self.collision, dict(event='network_corrected'),
                          self.birth, self.retire)['damage']
        self.assertEqual(row['births'], 2)
        self.assertEqual(row['distinct_birth_pairs'], 1)
        self.assertNotIn('overlap_then_default_hit', row)

    def test_cannot_join_branches_or_captures(self):
        for event in ('network_tick', 'network_corrected', 'damage_rewind', 'damage_population'):
            with self.subTest(event=event):
                row, = self.trace(self.birth, self.collision, dict(event=event, side=1), self.retire)['damage']
                self.assertNotIn('same_update_retirements', row)

    def test_only_matching_generations_link_across_corrections(self):
        first = dict(self.birth, serial=7, size=200)
        second = dict(first, serial=8)
        capture = dict(event='damage_population', frame=10172, update=13993, side=1,
                       overflow=1, records=[[first['id'], 1, 0]], heap_generations=[[first['id'], 8]])
        retire = dict(self.retire, frame=10185, serial=8, decision='deferred')
        release = dict(event='damage_release', frame=10193, id=first['id'], serial=8)
        result = self.trace(first, dict(event='network_corrected'), second, capture, retire,
                            dict(event='damage_rewind'), retire, release)
        rejected, observed = result['heap_lifetimes']
        self.assertEqual(rejected['captures'], [])
        self.assertEqual(rejected['retirements'], [])
        self.assertEqual(observed['births'], [dict(frame=10172, caller='0x14ef4b', size=200)])
        self.assertEqual(observed['captures'], [dict(frame=10172, update=13993)])
        self.assertEqual(len(observed['retirements']), 2)
        self.assertEqual(observed['releases'], [10193])
        self.assertEqual(result['issues'], [])

    def test_arena_reconstruction_follows_slot_and_serial_not_damage_id(self):
        birth = dict(self.birth, arena_slot=0, serial=7)
        quarantine = dict(event='damage_quarantine', arena_slot=0, serial=7)
        reuse = dict(quarantine, event='damage_reconstruct', next_serial=9)
        result = self.trace(birth, quarantine, reuse, dict(birth, serial=9),
                            dict(quarantine, serial=8))
        old, new = result['heap_lifetimes']
        self.assertTrue(old['quarantined'])
        self.assertEqual(old['next_serial'], new['serial'])
        self.assertNotIn('quarantined', new)
        self.assertEqual([r['reason'] for r in result['issues']], ['unknown arena generation'])

    def test_arena_reuse_requires_release_or_reconstruction(self):
        birth = dict(self.birth, arena_slot=0, serial=7)
        retire = dict(self.retire, serial=7, decision='deferred')
        release = dict(event='damage_release', frame=10193, id=birth['id'], serial=7)
        reuse = dict(birth, serial=8, frame=10292)
        result = self.trace(birth, retire, release, reuse)
        self.assertEqual(result['issues'], [])
        self.assertEqual(result['heap_lifetimes'][1]['reused_after_release'], 7)
        early = self.trace(birth, retire, reuse)
        self.assertEqual(early['issues'][0]['reason'], 'arena reuse without release or reconstruction')

    def test_native_fallback_serials_and_release_ownership(self):
        birth = dict(self.birth, arena_slot=None, arena_capacity=1, serial=7)
        retire = dict(self.retire, serial=7, decision='deferred', arena=False)
        release = dict(event='damage_release', frame=10193, id=retire['id'], serial=7, arena=False)
        trace = self.trace(birth, dict(event='damage_repeat', arena_slot=None, serial=7, zeroed=None),
                           retire, release)
        self.assertEqual(trace['issues'], [])
        self.assertEqual(trace['arena_capacity'], 1)
        self.assertEqual(trace['heap_lifetimes'][0]['release_allocator'], 'native')
        self.assertEqual(trace['heap_lifetimes'][0]['repeat_samples'], 1)
        for slot, route in [(None, True), (0, False)]:
            trace = self.trace(dict(birth, arena_slot=slot), dict(retire, arena=not route),
                               dict(release, arena=route))
            self.assertEqual(trace['issues'][0]['reason'], 'damage release allocator mismatch')
        self.assertTrue(self.trace(dict(birth, arena_slot=1))['issues'])

    def test_legacy_probes_do_not_imply_generation_identity(self):
        capture = dict(event='damage_population', side=1, overflow=1)
        result = self.trace(self.birth, capture, dict(self.retire, serial=None))
        self.assertEqual(result['heap_lifetimes'], [])
        self.assertEqual(result['unlinked_heap_samples'],
                         dict(damage_birth=1, damage_population=1, damage_retire=1))

    def test_release_requires_deferred_retirement_of_same_generation(self):
        retire = dict(self.retire, serial=7, decision='deferred')
        release = dict(event='damage_release', frame=10193, id=retire['id'], serial=7)
        capture = dict(event='damage_population', frame=10194, update=14015, side=1,
                       overflow=1, records=[[retire['id'], 1, 0]], heap_generations=[[retire['id'], 7]])
        result = self.trace(retire, dict(release, serial=8), release, release, capture)
        self.assertEqual([r['reason'] for r in result['issues']],
                         ['release without deferred retirement', 'event after heap release',
                          'capture after heap release'])

    def test_capture_must_match_heap_records(self):
        with self.assertRaisesRegex(ValueError, 'inconsistent heap generation'):
            self.trace(dict(event='damage_population', side=1, overflow=1, records=[],
                            heap_generations=[[self.birth['id'], 8]]))

    def test_preview_or_miss_is_not_a_dispatch_overlap(self):
        for test in (dict(self.collision, preview=1), dict(self.collision, hit=False)):
            row, = self.trace(self.birth, test, self.retire)['damage']
            self.assertNotIn('overlap_then_default_hit', row)
            self.assertEqual(row['same_update_retirements'], 1)

    def test_boundary_ownership_spans_rounds_without_merging_births(self):
        before = dict(event='damage_boundary', round=1, phase='after_teardown', capacity=4,
                      used=3, registered=1, ready=1, immediate=1, arena=[[0, 9]], native=[12],
                      discarded=2, discarded_bytes=400, busy=False, invalid=[])
        after = dict(before, round=2, phase='round_start')
        result = self.trace(before, dict(event='round_seed', round=2), after, self.birth)
        self.assertEqual(result['arena_boundaries'], [before, after])
        self.assertEqual(result['issues'], [])
        self.assertEqual(result['damage'], [])
        for change in (dict(busy=True), dict(invalid=[9]), dict(ready=2), dict(native=[9]),
                       dict(arena=[[3, 9]]), dict(discarded_bytes=200), dict(discarded=1)):
            bad = dict(after, **change)
            self.assertEqual(self.trace(bad)['issues'], [bad])

    def test_reclaim_requires_exact_arena_only_transfer(self):
        before = dict(event='damage_boundary', round=1, phase='after_teardown', capacity=4,
                      used=3, registered=1, ready=1, immediate=1, arena=[[0, 9]], native=[12],
                      discarded=2, discarded_bytes=400, busy=False, invalid=[])
        after = dict(before, phase='after_reclaim', arena=[], ready=2, registered=0,
                     discarded=1, discarded_bytes=200)
        self.assertEqual(self.trace(before, after)['issues'], [])
        self.assertEqual(self.trace(after)['issues'], [after])
        for change in (dict(native=[13]), dict(discarded_bytes=400), dict(round=2),
                       dict(ready=3, immediate=0), dict(discarded=2)):
            bad = dict(after, **change)
            self.assertEqual(self.trace(before, bad)['issues'], [bad])

    def test_timer_reclaim_requires_post_ko_world_effect_and_later_return(self):
        start = dict(event='damage_boundary', round=1, phase='after_collect', capacity=2,
                     used=2, registered=0, ready=1, immediate=1, arena=[], native=[],
                     discarded=0, discarded_bytes=0, busy=False, invalid=[],
                     timers=[], withheld=[[1, 7]])
        birth = dict(self.birth, return_rva=0x11cd79, arena_slot=0, serial=9, size=200)
        retire = dict(self.retire, site=0x11fb94, callback=0, decision='immediate',
                      frame=10212, arena=True, serial=9)
        before = dict(start, phase='after_teardown', ready=0, immediate=2, timers=[[0, 9]])
        after = dict(start, phase='after_reclaim')
        # Exercise cross-round evidence independently of first-round caller summaries.
        seed = dict(event='round_seed', round=2)
        self.assertEqual(self.trace(seed, start, birth, retire, before, after)['issues'], [])
        for bad in (dict(retire, frame=birth['frame']), dict(retire, serial=8),
                    dict(retire, callback=1), dict(retire, site=0x14fc47)):
            self.assertIn(before, self.trace(seed, start, birth, bad, before)['issues'])
        self.assertIn(before, self.trace(seed, birth, start, retire, before)['issues'])
        wrong = dict(after, immediate=0, ready=2, withheld=[])
        self.assertIn(wrong, self.trace(seed, start, birth, retire, before, wrong)['issues'])

    def test_unknown_caller_and_unsupported_class_are_reported(self):
        unknown = dict(self.birth, return_rva=5)
        unsupported = dict(event='unsupported_attack', class_rva=1)
        result = self.trace(unknown, unsupported, dict(event='round_reset', round=2), self.birth)
        self.assertEqual(result['issues'], [unknown, unsupported])
        self.assertEqual(result['damage'], [])


if __name__ == '__main__':
    unittest.main()
