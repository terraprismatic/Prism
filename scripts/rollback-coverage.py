"""Report static TH19 snapshot evidence and optional paired trial observations."""
import argparse
from collections import Counter, defaultdict
import json
from pathlib import Path
import runpy
import zipfile

scripts = Path(__file__).parent
audit = runpy.run_path(str(scripts / 'audit-rollback.py'))
verify = runpy.run_path(str(scripts / 'verify-versus.py'))
HEAP = 0x1000000
OPERATIONS = {'0xd6b50': 'object', '0xd7440': 'array', '0x633bd': 'object',
              '0x7a4d0': 'array', '0x6338c': 'delete', '0x633ed': 'free', '0x7a4db': 'free'}
WRAPPERS = {'0xd6b50': '0xd6ba2', '0xd7440': '0xd7464'}


def memory_sites(index):
    sites = {}
    for target, operation in OPERATIONS.items():
        for site, hook in index['direct_calls'][target].items():
            sites[site] = dict(target=target, operation=operation, hook=hook, tasks=[])
    for priority, task in index['tasks'].items():
        for site in sites.keys() & task['witnesses'].keys():
            sites[site]['tasks'].append(priority)
    for row in sites.values():
        row['tasks'].sort()
        inner = WRAPPERS.get(row['target'])
        if inner and sites[inner]['hook']:
            row['wrapper_hook'] = inner
    return sites


def systems(index, sites, root):
    # Stop at management boundaries: e.g. a delete forwarding to free is one edge.
    damage = index['damage_records']['sites']
    kinds = {site: 'damage_' + kind for kind in ('allocate', 'collect', 'retire', 'shot_allocate')
             for site in damage[kind]}
    kinds.update({pc: 'damage_birth' for ctor in index['damage_records']['constructors'].values()
                  for pc in ctor['callers']})
    rng = {hex(pc) for pc in audit['RNG_HELPERS']} | {'0x2540'}
    found = defaultdict(set)
    pending, seen = [root], set()
    while pending:
        entry = pending.pop()
        if entry in seen:
            continue
        seen.add(entry)
        for site, target in index['methods'][entry]['calls'].items():
            if site in sites:
                found[sites[site]['operation']].add(site)
            elif target in rng:
                found['rng'].add(site)
            elif site in kinds:
                found[kinds[site]].add(site)
            elif target in index['methods']:
                pending.append(target)
    return {kind: sorted(values) for kind, values in sorted(found.items())}


def inventory(index):
    if index['sha256'] != audit['SHA256']:
        raise ValueError('expected a stock TH19 v1.10c audit index')
    sites = memory_sites(index)
    classes = []
    for family, key in [('cards', 'id'), ('lasers', 'opcode')]:
        for row in index[family]['classes']:
            classes.append(dict(family=family, key=row[key], vtable=row['vtable'], size=row['size'],
                                layout='matched' if row['captured_layout'] else 'absent',
                                stock_opcode=row.get('stock'), delete=row['sized_delete']))
    characters = {}
    for name, slots in index['roster'].items():
        roots = dict(index['charges']['controllers'][name])
        for kind, row in slots.items():
            roots[kind] = row['entry']
            if 'release_hook' in row:
                classes.append(dict(family=kind, key=name, vtable=row['vtable'], size=row['size'],
                                    layout='declared', release_hook=row['release_hook']))
        characters[name] = {role: dict(entry=entry, sites=systems(index, sites, entry))
                            for role, entry in roots.items()}
    return dict(sha256=index['sha256'], classes=classes, characters=characters, memory_sites=sites)


class HeapLifetimes:
    """Per-peer registry generations, not an inferred timeline across branches."""
    def __init__(self):
        self.generations = {}
        self.arena = {}
        self.latest = {}
        self.capacity = None
        self.unlinked = Counter()
        self.issues = []

    def generation(self, event, key, serial):
        if serial is None:
            self.unlinked[event] += 1
            return None
        return self.generations.setdefault((key, serial), dict(
            id=key, serial=serial, births=[], captures=[], retirements=[], releases=[]))

    def record(self, row, caller=None):
        event = row['event']
        if event in ('damage_quarantine', 'damage_reconstruct', 'damage_repeat'):
            if row.get('zeroed') is False:
                self.issues.append(dict(reason='dirty arena constructor image', event=row))
            item = self.arena.get((row['arena_slot'], row['serial']))
            if item is None:
                self.issues.append(dict(reason='unknown arena generation', event=row))
            elif event == 'damage_repeat':
                item['repeat_samples'] = item.get('repeat_samples', 0) + 1
            elif event == 'damage_quarantine':
                item['quarantined'] = True
            elif not item.get('quarantined') or 'next_serial' in item:
                self.issues.append(dict(reason='unexpected arena reconstruction', event=row))
            else:
                item['next_serial'] = row['next_serial']
            return
        if event == 'damage_population':
            if 'heap_generations' not in row:
                if row.get('overflow'):
                    self.unlinked[event] += row['overflow']
                return
            pairs = row['heap_generations']
            ids = {key for key, _ in pairs}
            if (len(pairs) != row['overflow'] or len(ids) != len(pairs)
                    or ids != {r[0] for r in row['records'] if r[0] & HEAP}
                    or any((key >> 16) & 15 != row['side'] for key in ids)):
                raise ValueError('inconsistent heap generation capture')
            for key, serial in pairs:
                item = self.generation(event, key, serial)
                if item is not None:
                    if item['releases']:
                        self.issues.append(dict(reason='capture after heap release', id=key,
                                                serial=serial, frame=row['frame']))
                    item['captures'].append(dict(frame=row['frame'], update=row['update']))
            return
        item = self.generation(event, row['id'], row.get('serial'))
        if item is None:
            return
        if item['releases']:
            self.issues.append(dict(reason='event after heap release', event=row))
        if 'arena_slot' in item and row.get('arena') is not None:
            if row['arena'] != (item['arena_slot'] is not None):
                self.issues.append(dict(reason='damage release allocator mismatch', event=row))
            if event == 'damage_release' or row.get('decision') == 'immediate':
                item['release_allocator'] = 'arena' if row['arena'] else 'native'
        if event == 'damage_birth':
            item['births'].append(dict(frame=row['frame'], caller=caller, size=row.get('size')))
            if 'arena_slot' in row:
                slot = row['arena_slot']
                if item.get('arena_slot', slot) != slot:
                    self.issues.append(dict(reason='damage generation changed storage', event=row))
                item['arena_slot'] = slot
                if 'arena_capacity' in row:
                    if self.capacity is None:
                        self.capacity = row['arena_capacity']
                    if (row['arena_capacity'] != self.capacity or not 1 <= self.capacity <= 512
                            or slot is not None and not 0 <= slot < self.capacity):
                        self.issues.append(dict(reason='invalid arena capacity or slot', event=row))
                self.arena[slot, row['serial']] = item
                if slot is not None:
                    previous = self.latest.get(slot)
                    if previous is not None and previous is not item:
                        if previous['releases']:
                            item['reused_after_release'] = previous['serial']
                        elif previous.get('next_serial') != row['serial']:
                            self.issues.append(dict(reason='arena reuse without release or reconstruction',
                                                    event=row))
                    self.latest[slot] = item
        elif event == 'damage_retire':
            item['retirements'].append(dict(frame=row['frame'], site=hex(row['site']),
                                            callback=row['callback'], decision=row.get('decision')))
        elif event == 'damage_release':
            if not any(r['decision'] == 'deferred' for r in item['retirements']):
                self.issues.append(dict(reason='release without deferred retirement', event=row))
            item['releases'].append(row['frame'])


def valid_reclaim(before, after):
    if not before or before['phase'] != 'after_teardown':
        return False
    count = len(before['arena'])
    timers = len(before.get('timers', []))
    expected = dict(before, phase='after_reclaim', arena=[],
                    ready=before['ready'] + count + timers,
                    immediate=before['immediate'] - timers,
                    registered=before['registered'] - count,
                    discarded=before['discarded'] - count,
                    discarded_bytes=before['discarded_bytes'] - 200 * count)
    if 'timers' in before:
        expected['timers'] = []
    return after == expected


def rematch_evidence(trace, boundaries, *, native=False):
    """Compare logical releases across peers, but follow physical slots only locally."""
    if trace.issues or trace.unlinked or not trace.generations:
        raise ValueError('missing or inconsistent round-two overflow evidence')
    sources = {}
    if not native:
        pairs = [(a, b) for a, b in zip(boundaries, boundaries[1:])
                 if b['round'] == 1 and b['phase'] == 'after_reclaim']
        if len(pairs) != 1 or not valid_reclaim(*pairs[0]):
            raise ValueError('missing round-one reclamation')
        before, _ = pairs[0]
        if trace.capacity != before['capacity']:
            raise ValueError('arena capacity changed across rounds')
        for kind in ('arena', 'timers'):
            for slot, serial in before.get(kind, []):
                sources[slot] = (kind, serial)
    carried = []
    for (slot, serial), item in trace.arena.items():
        if 'next_serial' in item:
            new = item['next_serial']
            if new <= serial or (slot, new) not in trace.arena:
                raise ValueError('missing rematch reconstruction target')
            if item.get('carried'):
                carried.append((serial, new))
    reused = []
    effects = []
    for item in trace.generations.values():
        births = item['births']
        if (not births or not item['captures'] or any(b['caller'] != 'stress' or b['size'] != 200
                                                     for b in births)):
            raise ValueError('missing round-two stress birth or checkpoint')
        slot = item.get('arena_slot')
        if native and 'arena_slot' in item:
            raise ValueError('rematch control must use the native heap')
        if not native and ('arena_slot' not in item or
                           bool(item.get('quarantined')) == bool(item['releases'])):
            raise ValueError('unresolved round-two arena generation')
        if slot in sources:
            source, old = sources.pop(slot)
            if item['serial'] <= old:
                raise ValueError('stale damage generation across rounds')
            reused.append(dict(slot=slot, source=source, old=old, new=item['serial'],
                               released=bool(item['releases'])))
        if item['releases']:
            if not native and item.get('release_allocator') != ('arena' if slot is not None else 'native'):
                raise ValueError('missing rematch release route')
            effects.append((births[0]['frame'], item['id']))
    if not effects or not native and not any(entry['released'] for entry in reused):
        raise ValueError('no reclaimed generation captured and released in round two')
    return dict(reused=reused, effects=sorted(effects), generations=len(trace.generations),
                native_reconstructions=carried)


class EnemyStorage:
    """Count physical factory allocations separately from reconstructed identities."""
    def __init__(self):
        self.live = set()
        self.seen = set()
        self.detached = set()
        self.links = {}
        self.meshes = {}
        self.scripts = defaultdict(set)
        self.routes = Counter()
        self.peaks = Counter()
        self.busiest = None
        self.capacity = None
        self.slots = {}
        self.used = set()
        self.ownership = Counter()
        self.withheld = {}
        self.released = {}
        self.resets = []
        self.samples = 0
        self.round = 1

    def record(self, row):
        event = row['event']
        serial = row.get('serial')
        if event == 'round_seed':
            self.round = row['round']
            if self.capacity and self.round > 1:
                # prepare_next_round sends the seed only after native reset returns.
                self.resets.append(dict(round=self.round, withheld=len(self.withheld),
                                        detached=len(self.slots.keys() & self.detached),
                                        ready=self.capacity - len(self.slots)))
                self.released.update(self.withheld)
                self.withheld.clear()
        elif event == 'storage_enemy_allocate':
            if not row['factory'] or not serial or serial in self.seen:
                raise ValueError('unverified enemy factory generation')
            capacity, slot = row.get('capacity', 0), row.get('slot')
            if self.capacity is None:
                self.capacity = capacity
            if capacity != self.capacity or not 0 <= capacity <= 512:
                raise ValueError('invalid enemy capacity')
            if slot is not None:
                if not 0 <= slot < capacity or slot in self.slots.values():
                    raise ValueError('invalid or occupied enemy slot')
                if slot in self.withheld:
                    raise ValueError('enemy slot reused before reset')
                if slot in self.released:
                    source = self.released.pop(slot)
                    self.ownership[f'reset_{source}_reuse'] += 1
                self.slots[serial] = slot
                self.ownership['arena'] += 1
                self.ownership['reuse'] += slot in self.used
                self.used.add(slot)
            else:
                self.ownership['fallback' if capacity else 'native'] += 1
            self.seen.add(serial)
            self.live.add(serial)
            self.peaks['physical'] = max(self.peaks['physical'], len(self.live))
        elif event == 'storage_enemy_links':
            for link in row['links']:
                actor, side, scripts = link['serial'], link['side'], link['scripts']
                if (actor not in self.live or actor in self.detached or not link['shared']
                        or side not in (0, 1) or not scripts
                        or self.links.setdefault(actor, (side, scripts)) != (side, scripts)):
                    raise ValueError('unverified enemy side or shared scripts')
                self.scripts[side].add(scripts)
            self.peaks['linked'] = max(self.peaks['linked'], sum(row['active']))
        elif event == 'storage_enemy_mesh':
            owner, mesh, arrays = row['owner'], row['mesh'], row['arrays']
            if (owner not in self.live or owner not in self.links or owner in self.detached
                    or len(arrays) != 4 or not all([mesh, *arrays]) or len({owner, mesh, *arrays}) != 6
                    or self.meshes.setdefault(mesh, (owner, arrays)) != (owner, arrays)):
                raise ValueError('invalid enemy mesh ownership')
        elif event == 'storage_ecl':
            for _, _, owner in row['linked']:
                if owner not in self.live or owner not in self.links or owner in self.detached:
                    raise ValueError('parallel script without a live enemy')
        elif event == 'storage_detach' and row['family'] == 'enemy':
            if (serial not in self.live or serial not in self.links or serial in self.detached
                    or row['size'] != 0x68e4 or row['array']):
                raise ValueError('invalid detached enemy')
            self.detached.add(serial)
            self.peaks['detached'] = max(self.peaks['detached'], len(self.detached))
        elif event == 'storage_reconstruct' and serial in self.detached:
            new = row['next_serial']
            if new <= serial or new in self.seen:
                raise ValueError('stale reconstructed enemy')
            self.live.remove(serial)
            self.detached.remove(serial)
            if serial in self.slots:
                self.slots[new] = self.slots.pop(serial)
            self.live.add(new)
            self.seen.add(new)
        elif event == 'storage_enemy_free':
            route = row['route']
            if (serial not in self.live or serial in self.detached or row['size'] != 0x68e4
                    or route not in ('collected', 'bulk', 'immediate')
                    or route != 'collected' and (not row['between'] or row['replaying']
                                                 or row['watched'] or row['held'] or row['detached'])):
                raise ValueError(f'unsafe enemy release via {route}: {serial}')
            if row.get('slot') != self.slots.get(serial):
                raise ValueError('crossed enemy release')
            source = 'arena' if serial in self.slots else 'native'
            self.ownership[f'{source}_{route}'] += 1
            if serial in self.slots and route != 'collected':
                self.withheld[self.slots[serial]] = route
            self.slots.pop(serial, None)
            self.live.remove(serial)
            self.routes[route] += 1
        elif event == 'storage_enemy_pressure':
            active, held = sum(row['active']), row['held']
            total = active + held + len(self.detached)
            if len(self.live) != total:
                raise ValueError(f"unaccounted enemy storage at frame {row['frame']}: "
                                 f'{len(self.live)} physical vs {total} classified')
            self.samples += 1
            self.peaks['linked'] = max(self.peaks['linked'], active)
            self.peaks['held'] = max(self.peaks['held'], held)
            if self.busiest is None or total > self.busiest['total']:
                self.busiest = dict(round=self.round, frame=row['frame'], update=row['update'],
                                    active=row['active'], held=held, detached=len(self.detached), total=total)

    def summary(self):
        return dict(generations=len(self.seen), linked=len(self.links), meshes=len(self.meshes),
                    scripts={side: sorted(ids) for side, ids in self.scripts.items()},
                    capacity=self.capacity, ownership=self.ownership, resets=self.resets,
                    releases=self.routes, peaks=self.peaks, samples=self.samples,
                    busiest=self.busiest, peak_bytes=self.peaks['physical'] * 0x68e4)


class DetachedStorage:
    """Per-peer backing allocations. Constructor images are additional memory."""
    def __init__(self):
        self.held = {}
        self.seen = set()
        self.rebuilt = {}
        self.bytes = 0
        self.peak = 0
        self.families = defaultdict(Counter)
        self.contexts = {}
        self.nodes = {}
        self.active_peak = 0
        self.samples = []
        self.enemies = None

    def remove(self, serial, reason):
        item = self.held.pop(serial, None)
        if not item or not item['image']:
            raise ValueError(f'{reason} without detached constructor image: {serial}')
        self.bytes -= item['size']
        self.families[item['family']][reason] += 1
        return item

    def record(self, row):
        event = row['event']
        if event.startswith('storage_enemy_') and self.enemies is None:
            self.enemies = EnemyStorage()
        if self.enemies is not None:
            self.enemies.record(row)
        if event == 'storage_ecl':
            self.active_peak = max(self.active_peak, row['active'])
            for context, node, owner in row['linked']:
                if (not context or not node or not owner or len({context, node, owner}) != 3
                        or self.contexts.setdefault(context, (node, owner)) != (node, owner)
                        or self.nodes.setdefault(node, context) != context):
                    raise ValueError('inconsistent parallel ECL ownership')
        elif event == 'storage_detach':
            serial = row['serial']
            if not serial or serial in self.seen or row['size'] <= 0:
                raise ValueError('invalid detached generation')
            self.seen.add(serial)
            self.held[serial] = row
            self.bytes += row['size']
            self.peak = max(self.peak, self.bytes)
            self.families[row['family']]['detached'] += 1
        elif event == 'storage_reconstruct':
            old = self.remove(row['serial'], 'reconstructed')
            new = row['next_serial']
            if (new <= row['serial'] or new in self.seen or new in self.rebuilt
                    or old['size'] != row['size'] or old['array'] != row['array']):
                raise ValueError('invalid detached storage reconstruction')
            self.rebuilt[new] = row['serial']
        elif event == 'network_corrected' and self.seen:
            if self.bytes != row['reserved_bytes'] or len(self.rebuilt) != row['recycled']:
                raise ValueError('correction storage totals differ from spawn tape')

    def boundary(self, row, previous):
        if row['phase'] == 'after_reclaim':
            for _, serial in previous['arena']:
                if self.remove(serial, 'reclaimed')['family'] != 'manager_27_overflow':
                    raise ValueError('damage reclamation crossed storage families')
        if self.bytes != row['discarded_bytes'] or len(self.held) != row['discarded']:
            raise ValueError('boundary storage totals differ from spawn tape')
        groups = defaultdict(Counter)
        for item in self.held.values():
            group = groups[item['family']]
            group['count'] += 1
            group['bytes'] += item['size']
            group['image_bytes'] += item['size'] if item['image'] and not item.get('shared_zero') else 0
        self.samples.append(dict(round=row['round'], phase=row['phase'], families=dict(groups)))

    def summary(self):
        # The tape selects compatible slots independently. Never infer a
        # permanent pairing from adjacent allocation or release serials.
        origins = Counter()
        for context, (node, _) in self.contexts.items():
            old_context = self.rebuilt.get(context)
            old_node = self.rebuilt.get(node)
            if old_context is None and old_node is None:
                origins['fresh'] += 1
            elif old_context is None or old_node is None:
                origins['mixed'] += 1
            elif old_context not in self.contexts or old_node not in self.nodes:
                origins['unlinked_origin'] += 1
            elif self.nodes[old_node] == old_context:
                origins['same_pair'] += 1
            else:
                origins['different_pairs'] += 1
        return dict(peak_bytes=self.peak, families=dict(self.families), boundaries=self.samples,
                    ecl_pairs=len(self.contexts), ecl_active_peak=self.active_peak,
                    ecl_origins=origins, enemies=self.enemies.summary() if self.enemies else None)


def observe(lines, constructors, *, rematch=False, native=False):
    heap_trace = HeapLifetimes()
    storage = DetachedStorage()
    second = HeapLifetimes()
    in_second = False
    counts = defaultdict(Counter)
    distinct = defaultdict(set)
    issues = []
    pending = defaultdict(dict)
    picks = []
    probes = Counter()
    boundaries = []
    victory_births = {}
    returned = set()
    victory = False
    first_round = True
    for line in lines:
        row = json.loads(line)
        event = row['event']
        if event.startswith('storage_') or event in ('network_corrected', 'round_seed'):
            storage.record(row)
        if event in ('round_seed', 'round_reset', 'network_start') and row.get('round', 1) > 1:
            first_round = False
        if victory and event == 'damage_birth' and row.get('arena_slot') is not None:
            if row.get('return_rva') == 0x11cd79 and row.get('size') == 200:
                victory_births[row['serial']] = row
        if victory and event == 'damage_retire':
            birth = victory_births.pop(row.get('serial'), None)
            if (birth and row.get('arena') and row.get('decision') == 'immediate'
                    and row['site'] == 0x11fb94 and row['callback'] == 0
                    and row['id'] == birth['id'] and row['frame'] is not None
                    and birth['frame'] is not None and row['frame'] > birth['frame']):
                returned.add((birth['arena_slot'], birth['serial']))
        if event == 'damage_boundary':
            if row['phase'] == 'after_collect':
                victory = True
                victory_births.clear()
            elif row['phase'] == 'after_teardown':
                victory = False
            previous = boundaries[-1] if boundaries else None
            boundaries.append(row)
            immediate = row.get('timers', []) + row.get('withheld', [])
            slots = [slot for slot, _ in row['arena'] + immediate]
            serials = [serial for _, serial in row['arena']] + row['native']
            generations = serials + [serial for _, serial in immediate]
            if (row['invalid'] or row['busy'] or not 0 <= row['used'] <= row['capacity']
                    or row['used'] != row['ready'] + row['registered'] + row['immediate']
                    or ('timers' in row and len(immediate) != row['immediate'])
                    or any(tuple(pair) not in returned for pair in row.get('timers', []))
                    or len(row['arena']) > row['registered'] or len(set(slots)) != len(slots)
                    or any(not 0 <= slot < row['used'] for slot in slots)
                    or len(set(generations)) != len(generations) or len(serials) > row['discarded']
                    or len(serials) * 200 > row['discarded_bytes']
                    or (row['phase'] == 'after_reclaim' and not valid_reclaim(previous, row))):
                issues.append(row)
            elif row.get('storage_trace'):
                storage.boundary(row, previous)
            if rematch and row['round'] == 1 and row['phase'] == 'after_reclaim':
                # Native fallback images survive teardown. Import only proven
                # detached serials, never old gameplay IDs or returned slots.
                for serial in row['native']:
                    old = heap_trace.arena.get((None, serial))
                    if not old or not old.get('quarantined') or 'next_serial' in old:
                        raise ValueError('unverified native generation across rounds')
                    second.arena[None, serial] = dict(quarantined=True, carried=True)
            continue
        if rematch and not first_round:
            if event == 'network_start':
                in_second = row['round'] == 2
            elif event in ('confirmed_knockout', 'confirmed_timeout'):
                in_second = False
            elif in_second and event == 'damage_birth' and row['id'] & HEAP:
                if (not row.get('rematch_stress') or row['site'] != 0x120109
                        or row['return_rva'] != 0x11cd79 or not 320 <= row['frame'] <= 470):
                    raise ValueError('unexpected round-two heap birth')
                second.record(row, 'stress')
            elif in_second and event in ('damage_population', 'damage_retire', 'damage_release',
                                         'damage_quarantine', 'damage_reconstruct', 'damage_repeat'):
                second.record(row)
        # Gameplay IDs and frame numbers restart; use separate generation ledgers.
        if not first_round:
            continue
        if event == 'network_start':
            picks = row.get('picks', [])
        if event.startswith('unsupported_') or event == 'unaccounted':
            issues.append(row)
        if event in ('network_tick', 'network_corrected', 'damage_rewind', 'damage_birth_rewind'):
            pending.clear()
        if not event.startswith('damage_'):
            continue
        probes[event] += 1
        if event in ('damage_population', 'damage_retire', 'damage_release',
                     'damage_quarantine', 'damage_reconstruct', 'damage_repeat'):
            heap_trace.record(row)
        if event == 'damage_population':
            pending.pop(row['side'], None)
        elif event in ('damage_birth', 'damage_retire', 'damage_inline_retire', 'damage_collision'):
            key = row['id']
            side = (key >> 16) & 15
            heap = bool(key & HEAP)
            if event == 'damage_birth':
                site = hex(row['site'])
                ctor = constructors.get(site)
                caller = site if ctor and ctor['entry'] is None else hex(row['return_rva'] - 5)
                if not ctor or (ctor['entry'] is not None and caller not in ctor['callers']):
                    issues.append(row)
                    pending[side].pop(key, None)
                    continue
                if heap:
                    heap_trace.record(row, caller)
                group = side, caller, 'heap' if heap else 'inline'
                distinct[group].add((row['frame'], key))
                bucket = counts[group]
                bucket['births'] += 1
                pending[side][key] = (row['frame'], bucket, False)
                continue
            birth = pending[side].get(key)
            if not birth or birth[0] != row['frame']:
                continue
            frame, bucket, overlap = birth
            if event == 'damage_collision':
                if row['preview'] == 0 and row['hit'] is True:
                    pending[side][key] = frame, bucket, True
            else:
                if heap != (event == 'damage_retire'):
                    raise ValueError('damage storage tag disagrees with retirement probe')
                pending[side].pop(key)
                bucket['same_update_retirements'] += 1
                if overlap and row['site'] == 0x14fc47 and row['callback'] == 1:
                    bucket['overlap_then_default_hit'] += 1
    for group, pairs in distinct.items():
        counts[group]['distinct_birth_pairs'] = len(pairs)
    return dict(picks=picks, probes=probes, issues=issues + heap_trace.issues,
                arena_capacity=heap_trace.capacity, arena_boundaries=boundaries,
                storage=storage.summary() if storage.samples or storage.seen or storage.contexts or storage.enemies else None,
                rematch=rematch_evidence(second, boundaries, native=native) if rematch else None,
                heap_lifetimes=list(heap_trace.generations.values()),
                unlinked_heap_samples=heap_trace.unlinked,
                damage=[dict(side=side, caller=caller, storage=storage, **events)
                        for (side, caller, storage), events in sorted(counts.items())])


def paired(path, index, *, rematch=False):
    ids = [verify['match_id'](path, role) for role in ('host', 'guest')]
    if not ids[0] or ids[0] != ids[1]:
        raise ValueError('expected paired logs from the same match')
    peers = {}
    for role in ('host', 'guest'):
        with verify['open_log'](path, role) as lines:
            peers[role] = observe(lines, index['damage_records']['constructors'], rematch=rematch)
    return dict(match=ids[0], round=1, peers=peers)


def completed_worlds(path, seat):
    rounds = []
    for _, worlds, _, finish in verify['rounds'](path, seat):
        if not finish or not worlds:
            raise ValueError(f'incomplete baseline comparison: {path} round {len(rounds)+1}')
        rounds.append(worlds)
    if not rounds:
        raise ValueError(f'no complete rounds in {path}')
    return rounds


def check_capacity(trial, path, baseline):
    """Require complete fixture evidence; do not accept matching prefixes."""
    capacities = {p['arena_capacity'] for p in trial['peers'].values()}
    if len(capacities) != 1 or None in capacities:
        raise ValueError(f"{trial['match']}: missing or different arena capacities")
    for seat, role in enumerate(('host', 'guest')):
        peer = trial['peers'][role]
        label = f"{trial['match']} {role}"
        if peer['issues'] or peer['unlinked_heap_samples']:
            raise ValueError(f'{label}: inconsistent or unlinked damage evidence')
        for item in peer['heap_lifetimes']:
            if ('arena_slot' not in item or not item['births']
                    or bool(item.get('quarantined')) == bool(item.get('release_allocator'))):
                raise ValueError(f"{label}: unresolved damage generation {item['serial']}")
        actual = completed_worlds(path, seat)
        if len(actual) != len(baseline):
            raise ValueError(f'{label}: round count differs from baseline')
        for number, (expected, observed) in enumerate(zip(baseline, actual), 1):
            if len(expected) != len(observed):
                raise ValueError(f'{label}: round {number} finalized length differs from baseline')
            for update, (a, b) in enumerate(zip(expected, observed), 1):
                if a != b:
                    raise ValueError(f'{label}: round {number} update {update} differs from baseline')
    trial['matched_worlds_per_peer'] = list(map(len, baseline))


def summary(report):
    print('Snapshot layouts:', dict(Counter(r['layout'] for r in report['classes'])))
    for row in report['classes']:
        if row['layout'] == 'absent':
            print('  absent:', row['family'], row['key'], row['vtable'], row['size'], 'bytes',
                  '(not a stock opcode)' if row['stock_opcode'] is False else '')
    groups = Counter()
    for row in report['memory_sites'].values():
        status = 'direct' if row['hook'] else 'wrapper' if 'wrapper_hook' in row else 'review'
        groups[row['operation'], status] += 1
    print('Call sites (configured hooks, not restore verification):')
    for op in sorted(set(OPERATIONS.values())):
        print(f"  {op}: {groups[op, 'direct']} direct, {groups[op, 'wrapper']} via wrapper, "
              f"{groups[op, 'review']} review")
    print('Allocation review candidates with task witnesses:')
    for site, row in report['memory_sites'].items():
        if (row['operation'] in ('object', 'array') and row['tasks']
                and not row['hook'] and 'wrapper_hook' not in row):
            print(f"  {site} -> {row['target']} from {', '.join(row['tasks'])}")
    print('Character controller update paths (static; see JSON for other roles):')
    for name, roles in report['characters'].items():
        sites = roles['update']['sites']
        print(f"  {name}: {', '.join(sites) or '-'}")
    for trial in report['trials']:
        print(f"Match {trial['match']} round 1 (samples include resimulation)")
        if 'matched_worlds_per_peer' in trial:
            print(f"  baseline worlds matched per peer by round: {trial['matched_worlds_per_peer']}")
        for role, peer in trial['peers'].items():
            print(f"  {role}: {len(peer['issues'])} issues, {dict(peer['probes'])}")
            for b in peer['arena_boundaries']:
                print(f"    R{b['round']} {b['phase']}: {b['registered']} registered, "
                      f"{b['ready']} ready, {b['capacity'] - b['used']} unused, "
                      f"{b['immediate']} immediate ({len(b.get('timers', []))} timers), "
                      f"quarantined {len(b['arena'])} arena / "
                      f"{len(b['native'])} native, {b['discarded_bytes']} B detached total")
            if peer.get('storage'):
                profile = peer['storage']
                print(f"    peak detached {profile['peak_bytes']} B, ECL pairs {profile['ecl_pairs']}, "
                      f"peak linked {profile['ecl_active_peak']}, origins {dict(profile['ecl_origins'])}")
                if profile['enemies']:
                    enemies = profile['enemies']
                    if enemies['capacity']:
                        print(f"    enemy slots {enemies['capacity']}: {dict(enemies['ownership'])}")
                        print(f"    enemy resets {enemies['resets']}")
                    print(f"    enemy peaks {dict(enemies['peaks'])}, {enemies['peak_bytes']} B, "
                          f"releases {dict(enemies['releases'])}, {enemies['samples']} reconciled samples")
                    print(f"    busiest pre-collection sample {enemies['busiest']}")
                for sample in profile['boundaries']:
                    if sample['phase'] == 'before_collect':
                        ranked = sorted(sample['families'].items(), key=lambda pair: -pair[1]['bytes'])
                        print(f"    R{sample['round']} detached bytes: " + ', '.join(
                            f"{name}={group['bytes']}" for name, group in ranked))
            if peer.get('rematch'):
                result = peer['rematch']
                sources = Counter(item['source'] for item in result['reused'])
                print(f"    R2 first reuse by source {dict(sources)}, "
                      f"{result['generations']} generations, {len(result['effects'])} effects released, "
                      f"{len(result['native_reconstructions'])} prior native images reconstructed")
            lifetimes = peer['heap_lifetimes']
            evidence = {field: sum(bool(g[field]) for g in lifetimes)
                        for field in ('births', 'captures', 'retirements', 'releases')}
            print(f"    generations {len(lifetimes)}: {evidence}, "
                  f"unlinked samples {dict(peer['unlinked_heap_samples'])}")
            arena = [g for g in lifetimes if 'arena_slot' in g]
            if arena:
                if peer['arena_capacity'] is not None:
                    routes = Counter(g['release_allocator'] for g in arena if 'release_allocator' in g)
                    print(f"    capacity {peer['arena_capacity']}, release paths {dict(routes)}")
                print(f"    arena generations {sum(g['arena_slot'] is not None for g in arena)}, "
                      f"native fallback {sum(g['arena_slot'] is None for g in arena)}, "
                      f"reused after release {sum('reused_after_release' in g for g in arena)}, "
                      f"quarantined {sum('quarantined' in g for g in arena)}, "
                      f"reconstructed {sum('next_serial' in g for g in arena)}")
            for row in peer['damage']:
                if row['storage'] == 'heap':
                    print(f"    P{row['side']+1} {row['caller']} heap births {row['births']} "
                          f"({row['distinct_birth_pairs']} distinct frame/ID pairs), "
                          f"same-update retirements {row.get('same_update_retirements', 0)}, "
                          f"overlap then default hit {row.get('overlap_then_default_hit', 0)}")


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('index', type=Path)
    parser.add_argument('archives', nargs='*', type=Path, help='paired trial ZIPs')
    parser.add_argument('--json', type=Path, help='write a new detailed report')
    parser.add_argument('--arena-baseline', type=Path,
                        help='require complete damage lifetimes and compare both peers to this host ZIP')
    parser.add_argument('--require-rematch-reuse', action='store_true',
                        help='require reclaimed slot reuse against a native PRISM_DAMAGE_REMATCH control')
    args = parser.parse_args()
    if args.require_rematch_reuse and not args.arena_baseline:
        parser.error('--require-rematch-reuse requires --arena-baseline')
    if args.arena_baseline and not args.archives:
        parser.error('--arena-baseline requires paired trial archives')
    try:
        index = json.loads(args.index.read_text(encoding='utf8'))
        report = inventory(index)
        report['trials'] = [paired(path, index, rematch=args.require_rematch_reuse)
                            for path in args.archives]
        if args.arena_baseline:
            report['baseline_match'] = verify['match_id'](args.arena_baseline, 'host')
            baseline = completed_worlds(args.arena_baseline, 0)
            if args.require_rematch_reuse:
                with verify['open_log'](args.arena_baseline, 'host') as lines:
                    control = observe(lines, index['damage_records']['constructors'],
                                      rematch=True, native=True)['rematch']
            for trial, path in zip(report['trials'], args.archives):
                check_capacity(trial, path, baseline)
                if args.require_rematch_reuse:
                    for role, peer in trial['peers'].items():
                        if peer['rematch']['effects'] != control['effects']:
                            raise ValueError(f"{trial['match']} {role}: rematch effect births differ")
        if args.json:
            with args.json.open('x', encoding='utf8') as out:
                json.dump(report, out, indent=2)
                out.write('\n')
        summary(report)
    except (OSError, ValueError, KeyError, zipfile.BadZipFile) as error:
        parser.exit(1, f'Coverage report failed: {error}\n')
