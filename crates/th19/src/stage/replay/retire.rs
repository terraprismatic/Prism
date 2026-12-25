//! Hold the game's backing storage for verified linked enemies and stage objects until the
//! oldest checkpoint expires. The destructor still runs. We intercept only
//! the final release on the gameplay thread, never an arbitrary heap free.
use super::*;
use std::collections::BTreeSet;

#[derive(Default)]
struct Retirements {
    // Address -> original allocation serial, derived from the last capture.
    watched: std::collections::HashMap<usize, (u64, usize)>,
    speculative: BTreeSet<usize>,
    // A free is a notification from the game, not an instruction to replay.
    observed: BTreeSet<usize>,
    held_bytes: usize,
    held: BTreeMap<usize, (u64, usize)>,
    replaying: bool,
}

thread_local! {static STATE: RefCell<Retirements> = RefCell::default();}

// This includes every deferred stage allocation, not just enemy actors.
// A laser clear can retire hundreds of small segments in one tick.
fn check_budget(count: usize, bytes: usize) -> Result<()> {
    if count > 8192 || bytes > 32 * 1024 * 1024 {
        report(json!({"event":"retention_limit","objects":count,"bytes":bytes}));
        return Err("rollback storage retention limit");
    }
    Ok(())
}

impl Retirements {
    fn watch(&mut self, stage: &Stage, live: &Allocations) -> Result<()> {
        self.watched.clear();
        self.speculative.clear();
        for (&address, region) in &stage.regions {
            if let Some(len) = region.kind.retained_len() {
                if region.len != len
                    || live.size(address) != Some(len)
                    || live.is_array(address) != region.kind.uses_array()
                {
                    return Err("enemy storage changed");
                }
                let serial = live.born(address).ok_or("missing enemy allocation")?;
                self.watched.insert(address, (serial, len));
            }
        }
        Ok(())
    }

    fn defer(&mut self, address: usize, live: &Allocations) -> Result<bool> {
        if spawns::discarded(address) {
            return Err("release of discarded prediction");
        }
        if self.observed.contains(&address) || (!self.replaying && self.held.contains_key(&address))
        {
            return Err("duplicate enemy release");
        }
        if self.replaying && spawns::speculative(address) {
            if !self.speculative.contains(&address) || live.size(address).is_some() {
                return Err("unverified speculative release");
            }
            self.observed.insert(address);
            return Ok(true);
        }
        let Some(&(serial, len)) = self.watched.get(&address) else {
            if self.held.contains_key(&address) {
                return Err("release of detached enemy");
            }
            return Ok(false);
        };
        if live.size(address) != Some(len) || live.born(address) != Some(serial) {
            return Err("stale enemy release");
        }
        if !self.replaying {
            let bytes = self.held_bytes.saturating_add(len);
            check_budget(self.held.len() + 1, bytes)?;
            self.held_bytes = bytes;
            self.held.insert(address, (serial, len));
        }
        self.observed.insert(address);
        Ok(true)
    }

    fn compare(&mut self, before: &Stage, after: &Stage, live: &Allocations) -> Result<usize> {
        let removed = removed(before, after)?;
        if self.observed != removed {
            let describe = |address: &usize| {
                before.regions.get(address).map(|r| format!("{:?}", r.kind))
            };
            report(json!({"event":"release_mismatch","frame":after.frame(),
                "replaying":self.replaying,
                "missing_release":removed.difference(&self.observed).map(describe).collect::<Vec<_>>(),
                "still_linked":self.observed.difference(&removed).map(describe).collect::<Vec<_>>()}));
            return Err("stage unlink and release disagree");
        }
        for &address in &removed {
            if self.watched.get(&address).is_none_or(|&identity| {
                live.born(address).zip(live.size(address)) != Some(identity)
            }) {
                return Err("enemy identity changed at release");
            }
        }
        self.observed.clear();
        Ok(removed.len())
    }

    fn verify(&self, frames: &VecDeque<Stage>, live: &Allocations) -> Result<()> {
        // A short-lived enemy may be absent from both endpoints.
        let mut missing = BTreeSet::new();
        for (before, after) in frames.iter().zip(frames.iter().skip(1)) {
            for address in removed(before, after)? {
                if !missing.insert(address) {
                    return Err("repeated release in history");
                }
            }
        }
        if missing.len() != self.held.len()
            || !self.observed.is_empty()
            || missing.iter().any(|addr| {
                self.held.get(addr).is_none_or(|&(serial, len)| {
                    live.born(*addr) != Some(serial) || live.size(*addr) != Some(len)
                })
            })
        {
            return Err("rewind has unowned enemy storage");
        }
        Ok(())
    }
}

// Check the ordered address maps in one pass. Surviving objects must
// retain their identity. Only retained objects may appear or disappear.
pub(super) fn changes(
    before: &Stage,
    after: &Stage,
    mut added: impl FnMut(usize, &Region),
    mut removed: impl FnMut(usize, &Region),
) -> Result<()> {
    let mut old = before.regions.iter().peekable();
    let mut new = after.regions.iter().peekable();
    let invalid = "removal trial requires stable owners";
    if before.round.address != after.round.address {
        return Err(invalid);
    }
    while old.peek().is_some() || new.peek().is_some() {
        match (old.peek().copied(), new.peek().copied()) {
            (Some((&a, r)), Some((&b, s))) if a == b => {
                if r.kind != s.kind || r.len != s.len {
                    return Err(invalid);
                }
                old.next();
                new.next();
            }
            (Some((&a, r)), next) if next.is_none_or(|(&b, _)| a < b) => {
                if r.kind.retained_len().is_none() {
                    return Err(invalid);
                }
                removed(a, r);
                old.next();
            }
            (_, Some((&b, s))) => {
                if s.kind.retained_len().is_none() {
                    return Err(invalid);
                }
                added(b, s);
                new.next();
            }
            _ => unreachable!(),
        }
    }
    Ok(())
}

pub(super) fn removed(before: &Stage, after: &Stage) -> Result<BTreeSet<usize>> {
    let mut lost = BTreeSet::new();
    changes(before, after, |_, _| {}, |addr, _| {
        lost.insert(addr);
    })?;
    Ok(lost)
}

#[cfg(feature = "trial-replay")]
pub(crate) fn release_enemy_now(addr: usize, live: &mut Allocations, bulk: bool) -> Result<bool> {
    if live.enemy_owner(addr)?.is_none() {
        return Ok(false);
    }
    if !network::between_rounds() || !idle() || !spawns::enemy_release_safe(addr) {
        return Err("unsafe immediate enemy arena release");
    }
    live.retire_enemy(addr, false, bulk)?;
    Ok(true)
}

#[cfg(feature = "trial-replay")]
pub(crate) fn trace_enemy_free(addr: usize, live: &Allocations, route: &str) {
    STATE.with_borrow(|s| {
        report(
            json!({"event":"storage_enemy_free","serial":live.born(addr),"route":route,
            "slot":live.enemy.index(addr),"size":live.size(addr),"between":network::between_rounds(),"replaying":s.replaying,
            "watched":s.watched.contains_key(&addr),"held":s.held.contains_key(&addr),
            "detached":spawns::discarded(addr)}),
        );
    });
}

pub(crate) fn defer(address: usize, live: &Allocations) -> Result<bool> {
    STATE.with_borrow_mut(|s| s.defer(address, live))
}

pub(super) fn capture(prior: Option<&Stage>, current: &Stage, live: &Allocations) -> Result<()> {
    STATE.with_borrow_mut(|s| {
        if let Some(old) = prior {
            s.compare(old, current, live)?;
        } else if !s.held.is_empty() || !s.observed.is_empty() {
            return Err("discarding old enemy storage");
        }
        s.watch(current, live)
    })
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Release {
    #[cfg(feature = "trial-replay")]
    Damage(usize),
    #[cfg(feature = "trial-replay")]
    Enemy,
    Object(usize),
    Array(usize),
}

#[cfg(feature = "trial-replay")]
pub(super) fn idle() -> bool {
    STATE.with_borrow(|s| {
        !s.replaying
            && s.watched.is_empty()
            && s.speculative.is_empty()
            && s.observed.is_empty()
            && s.held.is_empty()
            && s.held_bytes == 0
    })
}

// Only the committed timeline can return retained storage.
// Keep every object referenced by any checkpoint, including those born
// after the oldest frame and already gone from the newest one.
pub(crate) fn collect(
    live: &mut Allocations,
    history: Option<&VecDeque<Stage>>,
) -> Result<Vec<Release>> {
    STATE.with_borrow_mut(|s| {
        if s.replaying
            || s.held.iter().any(|(&addr, &(serial, len))| {
                live.born(addr) != Some(serial) || live.size(addr) != Some(len)
            })
        {
            return Err("unsafe deferred release");
        }
        let mut addresses = Vec::new();
        for &addr in s.held.keys() {
            if history.is_none_or(|frames| !frames.iter().any(|f| f.regions.contains_key(&addr))) {
                if history.is_some()
                    && (s.observed.contains(&addr) || s.watched.contains_key(&addr))
                {
                    return Err("retained enemy is still active");
                }
                #[cfg(feature = "trial-replay")]
                live.enemy_owner(addr)?;
                addresses.push(addr);
            }
        }
        #[cfg(feature = "trial-replay")]
        if crate::native::tracing_storage()
            && let Some(stage) = history.and_then(VecDeque::back)
        {
            // Before collection, both the newly expired and still-pinned
            // generations occupy storage. Adoption has already detached rejects.
            let held = s.held.values().filter(|(_, len)| *len == ENEMY_LEN).count();
            report(
                json!({"event":"storage_enemy_pressure","frame":stage.frame(),
                "update":stage.update,"active":stage.enemies,"held":held}),
            );
        }
        let mut releases = Vec::with_capacity(addresses.len());
        for addr in addresses {
            let (_, len) = s.held.remove(&addr).ok_or("missing retained allocation")?;
            s.held_bytes -= len;
            let array = live.is_array(addr);
            #[cfg(feature = "trial-replay")]
            if len == ENEMY_LEN && crate::native::tracing_storage() {
                report(
                    json!({"event":"storage_enemy_free","serial":live.born(addr),
                    "route":"collected","size":len,"slot":live.enemy.index(addr)}),
                );
            }
            #[cfg(feature = "trial-replay")]
            if live.enemy.contains(addr) {
                live.retire_enemy(addr, true, false)?;
                releases.push(Release::Enemy);
                continue;
            }
            live.remove(addr as *mut u8);
            #[cfg(feature = "trial-replay")]
            if let Some(index) = live.damage.index(addr) {
                live.damage.collected(index);
                releases.push(Release::Damage(addr));
                continue;
            }
            releases.push(if array {
                Release::Array(addr)
            } else {
                Release::Object(addr)
            });
        }
        if history.is_none() {
            *s = Retirements::default();
        }
        Ok(releases)
    })
}

pub(super) fn start(frames: &VecDeque<Stage>, live: &Allocations) -> Result<()> {
    STATE.with_borrow_mut(|s| {
        if s.replaying {
            return Err("nested retirement replay");
        }
        s.verify(frames, live)?;
        s.replaying = true;
        Ok(())
    })
}

// Re-arm the *current* set instead of the one before the last simulated
// tick. An enemy born on that tick must be watched on the next live one.
pub(super) fn resume(frames: &VecDeque<Stage>, live: &Allocations) -> Result<()> {
    STATE.with_borrow_mut(|s| {
        if !s.replaying {
            return Err("no replay to resume");
        }
        s.verify(frames, live)?;
        let present = frames.back().ok_or("missing live checkpoint")?;
        if s.held.keys().any(|addr| present.regions.contains_key(addr)) {
            return Err("retired enemy still linked at resume");
        }
        s.watch(present, live)?;
        s.replaying = false;
        Ok(())
    })
}

// Both paths share a checkpoint, then allocate independently. A death
// on the rejected path must never free a surviving corrected object.
// Conversely a newly corrected death must be released even when it was
// still alive in the last displayed frame.
pub(super) fn adopt(
    predicted: &VecDeque<Stage>,
    corrected: &VecDeque<Stage>,
    live: &Allocations,
) -> Result<usize> {
    STATE.with_borrow_mut(|s| {
        if !s.replaying || corrected.len() != predicted.len() {
            return Err("invalid correction history");
        }
        s.verify(predicted, live)?;
        let start = predicted.front().ok_or("missing prediction")?;
        let last = predicted.back().ok_or("missing prediction")?;
        let now = corrected.back().ok_or("missing correction")?;
        if last.update != now.update || last.round.address != now.round.address {
            return Err("different correction boundary");
        }
        let mut held = s.held.clone();
        held.retain(|addr, _| !now.regions.contains_key(addr));
        for (a, b) in corrected.iter().zip(corrected.iter().skip(1)) {
            for addr in removed(a, b)? {
                let len = a.regions[&addr].kind.retained_len().ok_or("lost owner")?;
                let serial = live.born(addr).ok_or("lost corrected storage")?;
                if live.size(addr) != Some(len) || now.regions.contains_key(&addr) {
                    return Err("corrected release still linked or resized");
                }
                held.insert(addr, (serial, len));
            }
        }
        let bytes = held.values().fold(0usize, |n, &(_, len)| n.saturating_add(len));
        check_budget(held.len(), bytes)?;
        let mut discarded = BTreeSet::new();
        for (&addr, r) in &last.regions {
            if start.regions.contains_key(&addr) {
                continue;
            }
            if corrected
                .iter()
                .any(|frame| frame.regions.contains_key(&addr))
                || held.contains_key(&addr)
                || r.kind.retained_len() != Some(r.len)
                || live.size(addr) != Some(r.len)
            {
                return Err("prediction storage escaped into correction");
            }
            discarded.insert(addr);
        }
        let count = discarded.len();
        s.watch(now, live)?;
        spawns::quarantine_from(discarded, live, Some(last))?;
        s.held_bytes = bytes;
        s.held = held;
        s.replaying = false;
        Ok(count)
    })
}

pub(super) fn begin(before: &Stage, live: &Allocations) -> Result<()> {
    STATE.with_borrow_mut(|s| {
        if !s.replaying || !s.observed.is_empty() {
            return Err("unexpected retirement state");
        }
        s.watch(before, live)
    })
}

pub(super) fn finish(before: &Stage, after: &Stage, live: &Allocations) -> Result<usize> {
    STATE.with_borrow_mut(|s| s.compare(before, after, live))
}

// Predictions can kill a different enemy or leave one alive. Keep the
// prediction's ordered lists separate from both the original checkpoints
// and the set of storage held on behalf of the live timeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Actor {
    address: usize,
    generation: u32,
}

pub(super) struct Prediction {
    heads: [usize; 2],
    actors: [Vec<Actor>; 2],
}

impl Prediction {
    pub(super) fn new(first: &Stage, base: usize) -> Result<Self> {
        let mut prediction = Self {
            heads: [0; 2],
            actors: Default::default(),
        };
        let mut initial = BTreeSet::new();
        for (&addr, region) in &first.regions {
            match region.kind {
                Kind::Manager(side, 35) => prediction.heads[side] = addr + 0x4b50,
                Kind::Enemy(..) => {
                    initial.insert(addr);
                }
                _ => {}
            }
        }
        prediction.actors = prediction.transition(first, base, initial, &BTreeSet::new())?;
        Ok(prediction)
    }

    // Constructor 0x10d5cc prepends actors. After that prefix, every
    // surviving node must remain in order. Check the address against the
    // allowed set before following any intrusive link.
    fn transition(
        &self,
        memory: &impl GameMemory,
        base: usize,
        mut created: BTreeSet<usize>,
        released: &BTreeSet<usize>,
    ) -> Result<[Vec<Actor>; 2]> {
        let mut result: [Vec<Actor>; 2] = Default::default();
        let mut unlinked = 0;
        for (side, list) in result.iter_mut().enumerate() {
            let head = self.heads[side];
            let root = base + ROOT + side * STRIDE;
            if head < 0x4b50 || word(memory, root + 8) != Some((head - 0x4b50) as u32) {
                return Err("predicted enemy manager changed");
            }
            let mut prev = head - 4;
            let mut node = word(memory, head).ok_or("missing enemy head")? as usize;
            let mut survivors = self.actors[side].iter().filter(|actor| {
                let removed = released.contains(&actor.address);
                unlinked += usize::from(removed);
                !removed
            });
            let mut prefix = true;
            while node != 0 {
                let address = node
                    .checked_sub(ENEMY_NODE)
                    .ok_or("invalid predicted node")?;
                let expected = if prefix && created.remove(&address) {
                    None
                } else {
                    prefix = false;
                    let actor = survivors.next().ok_or("unexpected predicted enemy")?;
                    if address != actor.address {
                        return Err("predicted enemy order changed");
                    }
                    Some(actor.generation)
                };
                if list.len() >= MAX_ENEMIES
                    || address.checked_add(ENEMY_LEN).is_none()
                    || word(memory, node) != Some(address as u32)
                    || word(memory, node + 8) != Some(prev as u32)
                    || word(memory, address + 0x68dc) != Some(side as u32)
                    || word(memory, address + 0x68e0) != Some(root as u32)
                {
                    return Err("invalid predicted enemy links");
                }
                let generation =
                    word(memory, address + 0x6858).ok_or("missing predicted generation")?;
                if expected.is_some_and(|old| old != generation) {
                    return Err("predicted enemy replaced");
                }
                list.push(Actor {
                    address,
                    generation,
                });
                prev = node;
                node = word(memory, node + 4).ok_or("missing predicted link")? as usize;
            }
            if survivors.next().is_some() {
                return Err("missing predicted survivor");
            }
        }
        if !created.is_empty() || unlinked != released.len() {
            return Err("predicted links disagree with allocation events");
        }
        Ok(result)
    }

    pub(super) fn validate(&self, memory: &impl GameMemory, base: usize) -> Result<()> {
        self.transition(memory, base, BTreeSet::new(), &BTreeSet::new())
            .map(|_| ())
    }

    pub(super) fn advance(
        &mut self,
        memory: &impl GameMemory,
        base: usize,
        live: &Allocations,
    ) -> Result<BTreeSet<usize>> {
        let created = spawns::created()?;
        STATE.with_borrow_mut(|s| {
            if !s.replaying {
                return Err("prediction outside retirement replay");
            }
            let actors = self.transition(memory, base, created.clone(), &s.observed)?;
            for &address in &s.observed {
                if s.speculative.remove(&address) {
                    if !spawns::speculative(address) || live.size(address).is_some() {
                        return Err("lost speculative enemy storage");
                    }
                    continue;
                }
                let (serial, len) = s
                    .watched
                    .remove(&address)
                    .ok_or("unknown predicted release")?;
                if len != ENEMY_LEN
                    || live.born(address) != Some(serial)
                    || live.size(address) != Some(ENEMY_LEN)
                {
                    return Err("predicted release lost storage");
                }
            }
            for address in created {
                if let Some(serial) = live.born(address) {
                    if live.size(address) != Some(ENEMY_LEN)
                        || s.watched.insert(address, (serial, ENEMY_LEN)).is_some()
                    {
                        return Err("invalid predicted birth");
                    }
                } else if !spawns::speculative(address) || !s.speculative.insert(address) {
                    return Err("invalid predicted birth");
                }
            }
            self.actors = actors;
            Ok(std::mem::take(&mut s.observed))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stage() -> Stage {
        Stage::empty(Round {
            address: 1,
            frame: 1,
            flags: layout::ROUND_ACTIVE,
            inputs: [0; 2],
        })
    }

    #[test]
    fn merged_rosters_check_both_tails_and_survivor_identity() {
        let make = |addresses: &[usize]| {
            let mut s = stage();
            for &addr in addresses {
                s.insert(None, addr, Kind::Core("world_1"), &[0; 0x78]).unwrap();
            }
            s
        };
        let a = make(&[256, 768, 1024]);
        let mut b = make(&[512, 768, 1280]);
        assert_eq!(removed(&a, &b).unwrap(), BTreeSet::from([256, 1024]));
        assert_eq!(removed(&b, &a).unwrap(), BTreeSet::from([512, 1280]));
        b.regions.get_mut(&768).unwrap().kind = Kind::Core("world_2");
        assert!(removed(&a, &b).is_err());
        b.regions.get_mut(&768).unwrap().kind = Kind::Core("world_1");
        b.regions.get_mut(&1280).unwrap().kind = Kind::Core("sprites");
        assert!(removed(&a, &b).is_err());
        assert!(removed(&b, &a).is_err());
    }

    fn linked(lists: [&[usize]; 2]) -> Stage {
        let mut snapshot = stage();
        let mut roots = [0; 2 * STRIDE];
        let put = |data: &mut [u8], offset: usize, value: usize| {
            data[offset..offset + 4].copy_from_slice(&(value as u32).to_le_bytes())
        };
        for (side, list) in lists.into_iter().enumerate() {
            let manager = (side + 1) * 0x10000;
            put(&mut roots, side * STRIDE + 8, manager);
            let mut data = vec![0; 0x4c88];
            if let Some(first) = list.first() {
                put(&mut data, 0x4b50, first + ENEMY_NODE);
            }
            snapshot
                .insert(None, manager, Kind::Manager(side, 35), &data)
                .unwrap();
            let mut previous = manager + 0x4b4c;
            for (i, &addr) in list.iter().enumerate() {
                let mut data = vec![0; ENEMY_LEN];
                put(&mut data, ENEMY_NODE, addr);
                if let Some(next) = list.get(i + 1) {
                    put(&mut data, ENEMY_NODE + 4, next + ENEMY_NODE);
                }
                put(&mut data, ENEMY_NODE + 8, previous);
                put(&mut data, 0x6858, addr);
                put(&mut data, 0x68dc, side);
                put(&mut data, 0x68e0, ROOT + side * STRIDE);
                snapshot
                    .insert(None, addr, Kind::Enemy(side, addr), &data)
                    .unwrap();
                previous = addr + ENEMY_NODE;
            }
        }
        snapshot
            .insert(None, ROOT, Kind::Core("roots"), &roots)
            .unwrap();
        snapshot
    }

    #[test]
    fn predicted_births_and_interior_removals_require_exact_notifications_and_order() {
        let [a, b, c, d, e] = [0x30000, 0x40000, 0x50000, 0x60000, 0x70000];
        let old = linked([&[a, b, c], &[d]]);
        let mut predicted = Prediction::new(&old, 0).unwrap();
        let step =
            |next: &Stage| predicted.transition(next, 0, BTreeSet::from([e]), &BTreeSet::from([b]));
        for bad in [
            linked([&[e, a, b, c], &[d]]),
            linked([&[e, a], &[d]]),
            linked([&[e, c, a], &[d]]),
            linked([&[e, a, d], &[c]]),
            linked([&[a, e, c], &[d]]),
            linked([&[a, c], &[d]]),
        ] {
            assert!(step(&bad).is_err());
        }
        let valid = linked([&[e, a, c], &[d]]);
        for (actor, offset) in [(e, ENEMY_NODE + 8), (a, 0x6858), (e, 0x68dc), (c, 0x68e0)] {
            let mut bad = valid.clone();
            let pages = &mut bad.regions.get_mut(&actor).unwrap().pages;
            SharedPage::make_mut(&mut pages[offset / PAGE])[offset % PAGE] ^= 1;
            assert!(step(&bad).is_err());
        }
        predicted.actors = step(&valid).unwrap();
        predicted.validate(&valid, 0).unwrap();
        assert!(predicted.validate(&old, 0).is_err());
    }

    #[test]
    fn release_prediction_only_storage_without_changing_the_live_registry() {
        let mut live = Allocations::default();
        let first = linked([&[], &[]]);
        let history = VecDeque::from([first.clone(), first.clone()]);
        capture(None, &first, &live).unwrap();
        start(&history, &live).unwrap();
        begin(&first, &live).unwrap();
        spawns::predict().unwrap();
        let mut prediction = Prediction::new(&first, 0).unwrap();
        let extra = 0x40000;
        spawns::begin(&[]).unwrap();
        assert!(spawns::extra(extra, ENEMY_LEN));
        assert!(defer(extra, &live).is_err());
        spawns::finish().unwrap();
        let born = linked([&[], &[extra]]);
        assert!(prediction.advance(&born, 0, &live).unwrap().is_empty());
        spawns::begin(&[]).unwrap();
        assert!(defer(extra, &live).unwrap());
        assert!(defer(extra, &live).is_err());
        spawns::finish().unwrap();
        assert_eq!(
            prediction.advance(&first, 0, &live).unwrap(),
            BTreeSet::from([extra])
        );
        assert_eq!(
            spawns::end_prediction().unwrap().extra,
            BTreeSet::from([extra])
        );
        resume(&history, &live).unwrap();
        assert!(collect(&mut live, None).unwrap().is_empty());
        assert_eq!(live.sequence(), 0);
    }

    #[test]
    fn prediction_can_release_a_different_actor_then_replay_original_release() {
        let mut live = Allocations::default();
        let mut storage = [vec![0u8; ENEMY_LEN], vec![0u8; ENEMY_LEN]];
        let [a, b] = storage.each_mut().map(|bytes| {
            let ptr = bytes.as_mut_ptr();
            // SAFETY: The two distinct buffers outlive both timelines.
            unsafe { live.register(ptr, ENEMY_LEN) };
            ptr.addr()
        });
        let history = VecDeque::from([linked([&[a], &[b]]), linked([&[], &[b]])]);
        capture(None, &history[0], &live).unwrap();
        assert!(defer(a, &live).unwrap());
        capture(Some(&history[0]), &history[1], &live).unwrap();
        start(&history, &live).unwrap();
        begin(&history[0], &live).unwrap();
        let mut prediction = Prediction::new(&history[0], 0).unwrap();
        spawns::predict().unwrap();
        assert!(defer(b, &live).unwrap());
        assert_eq!(
            prediction.advance(&linked([&[a], &[]]), 0, &live).unwrap(),
            BTreeSet::from([b])
        );
        assert!(defer(a, &live).unwrap());
        assert_eq!(
            prediction.advance(&linked([&[], &[]]), 0, &live).unwrap(),
            BTreeSet::from([a])
        );
        spawns::end_prediction().unwrap();
        begin(&history[0], &live).unwrap();
        assert!(defer(a, &live).unwrap());
        assert_eq!(finish(&history[0], &history[1], &live), Ok(1));
        resume(&history, &live).unwrap();
        assert_eq!(collect(&mut live, None).unwrap(), vec![Release::Object(a)]);
        assert_eq!(live.size(b), Some(ENEMY_LEN));
    }
    #[test]
    fn commit_reverses_a_predicted_death_and_releases_the_corrected_victim() {
        let mut live = Allocations::default();
        let mut storage = std::array::from_fn::<_, 4, _>(|_| vec![0u8; ENEMY_LEN]);
        let [a, b, predicted, actual] = storage.each_mut().map(|bytes| {
            let ptr = bytes.as_mut_ptr();
            // SAFETY: All four allocations are distinct and outlive both paths.
            unsafe { live.register(ptr, ENEMY_LEN) };
            ptr.addr()
        });
        let first = linked([&[a], &[b]]);
        let old = VecDeque::from([first.clone(), linked([&[predicted], &[b]])]);
        let new = VecDeque::from([first, linked([&[a], &[actual]])]);
        capture(None, &old[0], &live).unwrap();
        assert!(defer(a, &live).unwrap());
        capture(Some(&old[0]), &old[1], &live).unwrap();
        start(&old, &live).unwrap();
        for _ in 0..2 {
            begin(&new[0], &live).unwrap();
            assert!(defer(b, &live).unwrap());
            assert_eq!(finish(&new[0], &new[1], &live), Ok(1));
        }
        assert!(adopt(&old, &old, &live).is_err());
        assert_eq!(adopt(&old, &new, &live), Ok(1));
        assert_eq!(collect(&mut live, None).unwrap(), vec![Release::Object(b)]);
        assert!(defer(predicted, &live).is_err());
        for addr in [a, predicted, actual] {
            assert_eq!(live.size(addr), Some(ENEMY_LEN));
        }
    }

    #[cfg(feature = "trial-replay")]
    #[test]
    fn arena_enemy_stays_pinned_until_its_last_checkpoint_expires() {
        let mut live = Allocations::default();
        assert!(live.enemy.configure(1));
        let ptr = live.allocate_enemy().unwrap();
        let mut first = stage();
        first.insert(None, ptr.addr(), Kind::Enemy(0, 1), &[0; ENEMY_LEN]).unwrap();
        let last = stage();
        capture(None, &first, &live).unwrap();
        assert!(release_enemy_now(ptr.addr(), &mut live, true).is_err());
        assert!(defer(ptr.addr(), &live).unwrap());
        capture(Some(&first), &last, &live).unwrap();
        let mut history = VecDeque::from([first, last]);
        assert!(collect(&mut live, Some(&history)).unwrap().is_empty());
        assert!(live.allocate_enemy().is_none());
        history.pop_front();
        assert_eq!(collect(&mut live, Some(&history)), Ok(vec![Release::Enemy]));
        assert_eq!(live.allocate_enemy(), Some(ptr));
    }

    #[test]
    fn deferred_enemy_release_rewinds_without_reusing_or_freeing_storage() {
        let mut live = Allocations::default();
        let mut bytes = vec![42u8; ENEMY_LEN];
        let ptr = bytes.as_mut_ptr();
        // SAFETY: The vector uniquely owns the backing storage throughout.
        unsafe {
            live.register(ptr, ENEMY_LEN);
        }
        let mut first = stage();
        first
            .insert(None, ptr.addr(), Kind::Enemy(0, 1), &bytes)
            .unwrap();
        let last = stage();
        capture(None, &first, &live).unwrap();
        assert!(!defer(0x2000, &live).unwrap());
        assert!(defer(ptr.addr(), &live).unwrap());
        assert!(defer(ptr.addr(), &live).is_err());
        capture(Some(&first), &last, &live).unwrap();
        start(&VecDeque::from([first.clone(), last.clone()]), &live).unwrap();
        for _ in 0..5 {
            begin(&first, &live).unwrap();
            bytes.fill(16);
            assert!(defer(ptr.addr(), &live).unwrap());
            assert_eq!(finish(&first, &last, &live), Ok(1));
            let mut changed = stage();
            changed
                .insert(None, ptr.addr(), Kind::Enemy(0, 1), &bytes)
                .unwrap();
            // SAFETY: The vector is alive and the private memory reader is exact.
            unsafe {
                restore_current(&changed, &first, &mut Vec::new()).unwrap();
            }
            assert!(bytes.iter().all(|&v| v == 42));
        }
        assert!(collect(&mut live, None).is_err());
        let frames = VecDeque::from([first, last]);
        resume(&frames, &live).unwrap();
        assert!(resume(&frames, &live).is_err());
        assert_eq!(
            collect(&mut live, None),
            Ok(vec![Release::Object(ptr.addr())])
        );
    }

    #[test]
    fn dense_segment_clear_retains_every_slot_until_history_expires() {
        let mut live = Allocations::default();
        let mut buffers = vec![[0u8; 0x3c]; 600];
        let mut before = stage();
        for data in &mut buffers {
            let ptr = data.as_mut_ptr();
            // SAFETY: The backing vector remains allocated through collection.
            unsafe { live.register(ptr, data.len()) };
            before.insert(None, ptr.addr(), Kind::Core("laser_segment"), data).unwrap();
        }
        capture(None, &before, &live).unwrap();
        for data in &buffers {
            assert!(defer(data.as_ptr().addr(), &live).unwrap());
        }
        let after = stage();
        capture(Some(&before), &after, &live).unwrap();
        let history = VecDeque::from([before, after]);
        assert!(collect(&mut live, Some(&history)).unwrap().is_empty());
        assert_eq!(collect(&mut live, None).unwrap().len(), buffers.len());
        STATE.with_borrow(|s| assert_eq!(s.held_bytes, 0));
        assert!(check_budget(1, 33 * 1024 * 1024).is_err());
        assert!(check_budget(8193, 8193).is_err());
    }

    #[cfg(feature = "trial-replay")]
    #[test]
    fn damage_arena_reuses_only_after_the_last_retaining_checkpoint() {
        let mut live = Allocations::default();
        let empty = stage();
        capture(None, &empty, &live).unwrap();
        let immediate = live.damage.allocate().unwrap();
        // SAFETY: the arena owns both slots until the registry drops.
        unsafe { live.register(immediate, 0xc8) };
        assert!(!defer(immediate.addr(), &live).unwrap());
        live.remove(immediate);
        let ptr = live.damage.allocate().unwrap();
        assert_ne!(ptr, immediate);
        unsafe { live.register(ptr, 0xc8) };
        let mut linked = stage();
        linked
            .insert(
                None,
                ptr.addr(),
                Kind::Core("manager_27_overflow"),
                &[0; 0xc8],
            )
            .unwrap();
        capture(Some(&empty), &linked, &live).unwrap();
        assert!(defer(ptr.addr(), &live).unwrap());
        capture(Some(&linked), &empty, &live).unwrap();
        let mut history = VecDeque::from([linked, empty]);
        assert!(collect(&mut live, Some(&history)).unwrap().is_empty());
        assert_ne!(live.damage.allocate(), Some(ptr));
        history.pop_front();
        assert_eq!(
            collect(&mut live, Some(&history)).unwrap(),
            vec![Release::Damage(ptr.addr())]
        );
        assert!(live.born(ptr.addr()).is_none());
        assert_eq!(live.damage.allocate(), Some(ptr));
        assert!(collect(&mut live, None).unwrap().is_empty());
    }

    #[test]
    fn damage_storage_requires_a_capture_before_retirement_is_deferred() {
        let mut live = Allocations::default();
        let mut slot = [0u8; 0xc8];
        let ptr = slot.as_mut_ptr();
        let empty = stage();
        capture(None, &empty, &live).unwrap();
        // Simulate a priority 28 birth and priority 35 hit before the
        // next checkpoint. No native free or post-release read in this test.
        let prior = live.sequence();
        // SAFETY: The test buffer outlives both registry generations.
        unsafe {
            live.register(ptr, slot.len());
            spawns::record(ptr, slot.len(), live.sequence(), false);
        }
        assert!(!defer(ptr.addr(), &live).unwrap());
        spawns::releasing(ptr.addr(), &live);
        live.remove(ptr);
        assert!(matches!(
            spawns::transition(&empty, &empty, prior, &live, Mode::Late),
            Err("unaccounted allocator event")
        ));

        // The same address in a later generation survives one snapshot.
        let mut linked = stage();
        unsafe { live.register(ptr, slot.len()) };
        let serial = live.sequence();
        linked
            .insert(None, ptr.addr(), Kind::Core("manager_27_overflow"), &slot)
            .unwrap();
        capture(Some(&empty), &linked, &live).unwrap();
        assert!(defer(ptr.addr(), &live).unwrap());
        capture(Some(&linked), &empty, &live).unwrap();
        let mut history = VecDeque::from([linked, empty]);
        assert!(collect(&mut live, Some(&history)).unwrap().is_empty());
        assert_eq!(live.born(ptr.addr()), Some(serial));
        history.pop_front();
        assert_eq!(
            collect(&mut live, Some(&history)).unwrap(),
            vec![Release::Object(ptr.addr())]
        );
        assert_eq!(live.born(ptr.addr()), None);
        assert!(collect(&mut live, None).unwrap().is_empty());
    }

    #[test]
    fn stage_objects_replay_only_at_their_recorded_sizes_and_release_once() {
        let mut live = Allocations::default();
        for (kind, len) in [
            (Kind::Core("world_1"), 0x78),
            (Kind::Core("enemy_mesh"), 0x24),
            (Kind::Core("mesh_links"), 67),
            (Kind::Core("mesh_vertices"), 8092),
            (Kind::Core("mesh_positions"), 3468),
            (Kind::Core("world_2"), 0x6ec),
            (Kind::Core("world_3"), 0xa0),
            (Kind::Core("manager_27_overflow"), 0xc8),
            (Kind::Core("ecl_context"), 0x1208),
            (Kind::Core("ecl_node"), 0x10),
        ]
        .into_iter()
        .chain(attacks::BOMBS.map(|(_, len)| (Kind::Bomb(len), len)))
        .chain(
            EFFECT_LAYOUTS
                .iter()
                .map(|&(callback, len)| (Kind::SpriteEffect(callback, len), len)),
        ) {
            let prior = live.sequence();
            let mut data = vec![7u8; len];
            let ptr = data.as_mut_ptr();
            let mut history = VecDeque::from([stage(), stage(), stage()]);
            capture(None, &history[0], &live).unwrap();
            // SAFETY: The private vector remains live through every pass.
            unsafe {
                if kind.uses_array() {
                    live.register_array(ptr, len);
                } else {
                    live.register(ptr, len);
                }
                spawns::record(ptr, len, live.sequence(), kind.uses_array());
            }
            data.fill(23);
            history[1].insert(None, ptr.addr(), kind, &data).unwrap();
            let births =
                spawns::transition(&history[0], &history[1], prior, &live, Mode::Late).unwrap();
            assert!(
                spawns::transition(&history[0], &history[1], prior, &live, Mode::Loop).is_err()
            );
            capture(Some(&history[0]), &history[1], &live).unwrap();
            assert!(defer(ptr.addr(), &live).unwrap());
            capture(Some(&history[1]), &history[2], &live).unwrap();
            start(&history, &live).unwrap();
            let registry = Mutex::new(live);
            for _ in 0..2 {
                begin(&history[0], &registry.lock().unwrap()).unwrap();
                spawns::begin(&births).unwrap();
                assert!(spawns::take(ENEMY_LEN, &registry, false).is_none());
                assert_eq!(spawns::take(len, &registry, kind.uses_array()), Some(ptr));
                assert_eq!(data, vec![7; len]);
                data.fill(23);
                spawns::finish().unwrap();
                let live = registry.lock().unwrap();
                assert_eq!(finish(&history[0], &history[1], &live), Ok(0));
                begin(&history[1], &live).unwrap();
                assert!(defer(ptr.addr(), &live).unwrap());
                assert_eq!(finish(&history[1], &history[2], &live), Ok(1));
            }
            live = registry.into_inner().unwrap();
            resume(&history, &live).unwrap();
            assert_eq!(
                collect(&mut live, None).unwrap(),
                vec![if kind.uses_array() {
                    Release::Array(ptr.addr())
                } else {
                    Release::Object(ptr.addr())
                }]
            );
            assert!(collect(&mut live, None).unwrap().is_empty());
        }
    }

    #[test]
    fn reconstruct_enemy_born_and_released_between_both_endpoints() {
        let mut live = Allocations::default();
        let mut bytes = vec![7u8; ENEMY_LEN];
        let ptr = bytes.as_mut_ptr();
        let mut history = VecDeque::from([stage(), stage(), stage()]);
        capture(None, &history[0], &live).unwrap();
        // SAFETY: This vector owns the same allocation through all replays.
        unsafe {
            live.register(ptr, ENEMY_LEN);
            spawns::record(ptr, ENEMY_LEN, live.sequence(), false);
        }
        bytes.fill(19);
        history[1]
            .insert(None, ptr.addr(), Kind::Enemy(0, 1), &bytes)
            .unwrap();
        let births = spawns::transition(&history[0], &history[1], 0, &live, Mode::Mixed).unwrap();
        capture(Some(&history[0]), &history[1], &live).unwrap();
        assert!(defer(ptr.addr(), &live).unwrap());
        assert!(
            spawns::transition(&history[1], &history[2], 1, &live, Mode::Mixed)
                .unwrap()
                .is_empty()
        );
        capture(Some(&history[1]), &history[2], &live).unwrap();
        assert!(collect(&mut live, Some(&history)).unwrap().is_empty());
        start(&history, &live).unwrap();
        let registry = Mutex::new(live);
        for _ in 0..5 {
            begin(&history[0], &registry.lock().unwrap()).unwrap();
            spawns::begin(&births).unwrap();
            assert_eq!(spawns::take(ENEMY_LEN, &registry, false), Some(ptr));
            assert!(bytes.iter().all(|&v| v == 7));
            bytes.fill(19);
            spawns::finish().unwrap();
            let live = registry.lock().unwrap();
            assert_eq!(finish(&history[0], &history[1], &live), Ok(0));
            begin(&history[1], &live).unwrap();
            assert!(defer(ptr.addr(), &live).unwrap());
            assert_eq!(finish(&history[1], &history[2], &live), Ok(1));
        }
    }

    #[test]
    fn reject_unobserved_removal_or_rebound_address_and_release_abandoned_window_once() {
        let mut bytes = vec![1u8; ENEMY_LEN];
        let mut first = stage();
        let mut replacement = stage();
        let mut live = Allocations::default();
        let ptr = bytes.as_mut_ptr();
        first
            .insert(None, ptr.addr(), Kind::Enemy(0, 1), &bytes)
            .unwrap();
        replacement
            .insert(None, ptr.addr(), Kind::Enemy(0, 2), &bytes)
            .unwrap();
        assert!(removed(&first, &replacement).is_err());
        assert!(removed(&stage(), &first).unwrap().is_empty());
        // SAFETY: This simulates the same vector being reused by another enemy.
        unsafe {
            live.register(ptr, ENEMY_LEN);
        }
        let mut state = Retirements::default();
        state.watch(&first, &live).unwrap();
        assert!(state.compare(&first, &stage(), &live).is_err());
        live.remove(ptr);
        unsafe {
            live.register(ptr, ENEMY_LEN);
        }
        assert!(state.defer(ptr.addr(), &live).is_err());
        capture(None, &first, &live).unwrap();
        assert!(defer(ptr.addr(), &live).unwrap());
        capture(Some(&first), &stage(), &live).unwrap();
        let mut history = VecDeque::from([stage(), first, stage()]);
        assert!(collect(&mut live, Some(&history)).unwrap().is_empty());
        history.drain(..2);
        assert_eq!(
            collect(&mut live, Some(&history)),
            Ok(vec![Release::Object(ptr.addr())])
        );
        assert_eq!(live.size(ptr.addr()), None);
        assert_eq!(collect(&mut live, None), Ok(Vec::new()));
    }
}
