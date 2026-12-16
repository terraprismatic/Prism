//! Hold the game's backing storage for verified linked enemies until the
//! oldest checkpoint expires. The destructor still runs. We intercept only
//! the final release on the gameplay thread, never an arbitrary heap free.
use super::*;
use std::collections::BTreeSet;

#[derive(Default)]
struct Retirements {
    // Address -> original allocation serial, derived from the last capture.
    watched: BTreeMap<usize, u64>,
    // A free is a notification from the game, not an instruction to replay.
    observed: BTreeSet<usize>,
    held: BTreeMap<usize, u64>,
    replaying: bool,
}

thread_local! {static STATE: RefCell<Retirements> = RefCell::default();}

impl Retirements {
    fn watch(&mut self, stage: &Stage, live: &Allocations) -> Result<()> {
        self.watched.clear();
        for (&address, region) in &stage.regions {
            if matches!(region.kind, Kind::Enemy(..)) {
                if region.len != ENEMY_LEN || live.size(address) != Some(ENEMY_LEN) {
                    return Err("enemy storage changed");
                }
                let serial = live.born(address).ok_or("missing enemy allocation")?;
                self.watched.insert(address, serial);
            }
        }
        Ok(())
    }

    fn defer(&mut self, address: usize, live: &Allocations) -> Result<bool> {
        if self.observed.contains(&address) || (!self.replaying && self.held.contains_key(&address))
        {
            return Err("duplicate enemy release");
        }
        let Some(&serial) = self.watched.get(&address) else {
            if self.held.contains_key(&address) {
                return Err("release of detached enemy");
            }
            return Ok(false);
        };
        if live.size(address) != Some(ENEMY_LEN) || live.born(address) != Some(serial) {
            return Err("stale enemy release");
        }
        if !self.replaying {
            if self.held.len() >= 2 * MAX_ENEMIES {
                return Err("enemy retention limit");
            }
            self.held.insert(address, serial);
        }
        self.observed.insert(address);
        Ok(true)
    }

    fn compare(&mut self, before: &Stage, after: &Stage, live: &Allocations) -> Result<usize> {
        let removed = removed(before, after)?;
        if self.observed != removed {
            return Err("enemy unlink and release disagree");
        }
        for &address in &removed {
            if live.born(address) != self.watched.get(&address).copied()
                || live.size(address) != Some(ENEMY_LEN)
            {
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
                self.held.get(addr).is_none_or(|&serial| {
                    live.born(*addr) != Some(serial) || live.size(*addr) != Some(ENEMY_LEN)
                })
            })
        {
            return Err("rewind has unowned enemy storage");
        }
        Ok(())
    }
}

// The spawn tape independently verifies new addresses and allocation
// serials. Every surviving region must have the same identity.
pub(super) fn removed(before: &Stage, after: &Stage) -> Result<BTreeSet<usize>> {
    if !before.same_roots(after)
        || after.regions.iter().any(|(addr, now)| {
            before
                .regions
                .get(addr)
                .is_some_and(|r| r.kind != now.kind || r.len != now.len)
        })
    {
        return Err("removal trial requires stable owners");
    }
    Ok(before
        .regions
        .keys()
        .filter(|addr| !after.regions.contains_key(*addr))
        .copied()
        .collect())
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

// Only the original forward timeline can return retained storage.
// Keep every enemy referenced by any checkpoint, including those born
// after the oldest frame and already gone from the newest one.
pub(crate) fn collect(
    live: &mut Allocations,
    history: Option<&VecDeque<Stage>>,
) -> Result<Vec<usize>> {
    STATE.with_borrow_mut(|s| {
        if s.replaying
            || s.held.iter().any(|(&addr, &serial)| {
                live.born(addr) != Some(serial) || live.size(addr) != Some(ENEMY_LEN)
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
                addresses.push(addr);
            }
        }
        for &addr in &addresses {
            s.held.remove(&addr);
            live.remove(addr as *mut u8);
        }
        if history.is_none() {
            *s = Retirements::default();
        }
        Ok(addresses)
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
        assert_eq!(collect(&mut live, None), Ok(vec![ptr.addr()]));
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
            spawns::record(ptr, ENEMY_LEN, live.sequence());
        }
        bytes.fill(19);
        history[1]
            .insert(None, ptr.addr(), Kind::Enemy(0, 1), &bytes)
            .unwrap();
        let births = spawns::transition(&history[0], &history[1], 0, &live, true).unwrap();
        capture(Some(&history[0]), &history[1], &live).unwrap();
        assert!(defer(ptr.addr(), &live).unwrap());
        assert!(
            spawns::transition(&history[1], &history[2], 1, &live, true)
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
            assert_eq!(spawns::take(ENEMY_LEN, &registry), Some(ptr));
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
        assert_eq!(collect(&mut live, Some(&history)), Ok(vec![ptr.addr()]));
        assert_eq!(live.size(ptr.addr()), None);
        assert_eq!(collect(&mut live, None), Ok(Vec::new()));
    }
}
