//! Reuse enemy storage only when every intervening allocator event is
//! accounted for by a newly linked, still-live enemy. Never repurpose a
//! released address. This is exclusive to offline replay tests.
use super::*;
use std::collections::BTreeSet;
use std::mem::MaybeUninit;

const MAX_PENDING: usize = 64;
struct Birth {
    serial: u64,
    ptr: *mut u8,
    // Only ever copied back into the same allocation before construction.
    // Padding and freshly allocated storage need not be initialized.
    bytes: Box<[MaybeUninit<u8>]>,
}
#[derive(Default)]
struct Tape {
    entries: VecDeque<Birth>,
    pending: Option<VecDeque<u64>>,
    predicting: bool,
    speculative: BTreeSet<usize>,
    skipped: BTreeSet<usize>,
    // Keep discarded game storage reserved until this bounded lab exits.
    // Never return a speculative object to a later constructor, or invoke
    // a destructor against restored animation and enemy lists.
    discarded: BTreeSet<usize>,
}

thread_local! {static TAPE:RefCell<Tape>=RefCell::default();}

impl Tape {
    fn extra(&mut self, address: usize, len: usize) -> bool {
        if !self.predicting
            || len != ENEMY_LEN
            || !self.pending.as_ref().is_some_and(VecDeque::is_empty)
            || self.speculative.len() + self.discarded.len() >= MAX_PENDING
            || self.discarded.contains(&address)
        {
            return false;
        }
        self.speculative.insert(address)
    }
}

pub(super) fn predict() -> Result<()> {
    TAPE.with_borrow_mut(|t| {
        if t.predicting || t.pending.is_some() || !t.speculative.is_empty() || !t.skipped.is_empty()
        {
            return Err("nested spawn prediction");
        }
        t.predicting = true;
        Ok(())
    })
}

// Called only for a fresh allocation from the game after the recorded
// allocations have been consumed. A free still changes the main generation
// and aborts the test, as does an allocation outside the prediction.
pub(crate) fn extra(address: usize, len: usize) -> bool {
    TAPE.with_borrow_mut(|t| t.extra(address, len))
}

#[derive(Default)]
pub(super) struct Branch {
    pub extra: BTreeSet<usize>,
    pub skipped: BTreeSet<usize>,
}

pub(super) fn end_prediction() -> Result<Branch> {
    TAPE.with_borrow_mut(|t| {
        if !t.predicting || t.pending.is_some() {
            return Err("incomplete spawn prediction");
        }
        t.predicting = false;
        let extra = std::mem::take(&mut t.speculative);
        t.discarded.extend(&extra);
        Ok(Branch {
            extra,
            skipped: std::mem::take(&mut t.skipped),
        })
    })
}

// The constructor at 0x10d5cc inserts new enemies at the front. Verify
// both prefixes and their exact join with the common list. Never accept
// removal or substitution of an enemy present at the rewind point.
pub(super) fn extra_links(
    memory: &impl GameMemory,
    base: usize,
    expected: &Stage,
    branch: &Branch,
) -> Result<BTreeSet<usize>> {
    let mut validated = BTreeSet::new();
    if branch.extra.is_empty() && branch.skipped.is_empty() {
        return Ok(validated);
    }
    let mut extra = branch.extra.clone();
    let mut skipped = branch.skipped.clone();
    for (&manager, region) in &expected.regions {
        let Kind::Manager(side, 35) = region.kind else {
            continue;
        };
        let head = manager + 0x4b50;
        let mut original = word(expected, head).ok_or("missing enemy head")? as usize;
        let mut node = word(memory, head).ok_or("unreadable enemy head")? as usize;
        if node == original {
            continue;
        }
        let mut old_prev = head - 4;
        while let Some(addr) = original.checked_sub(ENEMY_NODE) {
            if !skipped.remove(&addr) {
                break;
            }
            if !expected
                .regions
                .get(&addr)
                .is_some_and(|region| matches!(region.kind, Kind::Enemy(owner, _) if owner == side))
                || word(expected, original + 8) != Some(old_prev as u32)
            {
                return Err("invalid omitted enemy");
            }
            old_prev = original;
            original = word(expected, original + 4).ok_or("missing recorded link")? as usize;
        }
        let mut prev = head - 4;
        while node != original {
            let addr = node
                .checked_sub(ENEMY_NODE)
                .ok_or("missing original enemy list")?;
            if !extra.remove(&addr)
                || expected.regions.contains_key(&addr)
                || word(memory, node) != Some(addr as u32)
                || word(memory, node + 8) != Some(prev as u32)
                || word(memory, addr + 0x68dc) != Some(side as u32)
                || word(memory, addr + 0x68e0) != Some((base + ROOT + side * STRIDE) as u32)
            {
                return Err("invalid predicted enemy");
            }
            prev = node;
            node = word(memory, node + 4).ok_or("missing predicted link")? as usize;
        }
        validated.insert(head);
        if original != 0 {
            if word(expected, original + 8) != Some(old_prev as u32)
                || word(memory, original + 8) != Some(prev as u32)
            {
                return Err("invalid predicted list join");
            }
            validated.insert(original + 8);
        }
    }
    if !extra.is_empty() || !skipped.is_empty() {
        return Err("unlinked speculative allocation");
    }
    Ok(validated)
}

/// # Safety
/// This must be a fresh allocation with exactly len bytes of storage.
pub(crate) unsafe fn record(ptr: *mut u8, len: usize, serial: u64) {
    if len != ENEMY_LEN {
        return;
    }
    TAPE.with_borrow_mut(|t| {
        if t.pending.is_some() {
            report(
                json!({"event":"unexpected_enemy_spawn","predicting":t.predicting,
                "callers":crate::native::spawn_trace()}),
            );
            return;
        }
        let mut bytes = Box::<[u8]>::new_uninit_slice(len);
        // SAFETY: The allocator owns the full source. Preserve the original
        // representation without ever interpreting uninitialized bytes.
        unsafe {
            std::ptr::copy_nonoverlapping(ptr.cast(), bytes.as_mut_ptr(), len);
        }
        if t.entries.len() >= MAX_PENDING {
            t.entries.pop_front();
        }
        t.entries.push_back(Birth { serial, ptr, bytes });
    });
}

// Only the game thread running the replay can see the pending requests.
// An unexpected allocation falls through to the regular allocator, advances
// its sequence and cancels the trial before another task can run.
pub(crate) fn take(len: usize, registry: &Mutex<Allocations>) -> Option<*mut u8> {
    if len != ENEMY_LEN {
        return None;
    }
    TAPE.with_borrow_mut(|t| {
        let serial = *t.pending.as_ref()?.front()?;
        let b = t.entries.iter().find(|b| b.serial == serial)?;
        let live = registry.lock().ok()?;
        if live.born(b.ptr.addr()) != Some(serial) || live.size(b.ptr.addr()) != Some(len) {
            return None;
        }
        t.pending.as_mut()?.pop_front()?;
        // SAFETY: begin() is armed only with verified live, detached
        // enemy slots from this thread. Each serial is consumed just once.
        unsafe {
            std::ptr::copy_nonoverlapping(b.bytes.as_ptr(), b.ptr.cast(), len);
        }
        Some(b.ptr)
    })
}

pub(super) fn transition(
    before: &Stage,
    after: &Stage,
    prior: u64,
    live: &Allocations,
    deferred_releases: bool,
) -> Result<Vec<u64>> {
    if !before.same_roots(after)
        || before.regions.iter().any(|(addr, r)| {
            after.regions.get(addr).map_or(!deferred_releases, |now| {
                r.kind != now.kind || r.len != now.len
            })
        })
    {
        return Err("removed or replaced stage object");
    }
    let mut serials = Vec::new();
    for (&address, r) in &after.regions {
        if before.regions.contains_key(&address) {
            continue;
        }
        let serial = live.born(address).ok_or("missing birth")?;
        if !matches!(r.kind, Kind::Enemy(..))
            || r.len != ENEMY_LEN
            || live.size(address) != Some(ENEMY_LEN)
            || !TAPE.with_borrow(|t| {
                t.entries
                    .iter()
                    .any(|b| b.serial == serial && b.ptr.addr() == address)
            })
        {
            return Err("unknown spawn allocation");
        }
        serials.push(serial);
    }
    serials.sort_unstable();
    if live.sequence() != prior + serials.len() as u64
        || serials
            .iter()
            .enumerate()
            .any(|(i, &s)| s != prior + i as u64 + 1)
    {
        return Err("unaccounted allocator event");
    }
    Ok(serials)
}

pub(super) fn begin(serials: &[u64]) -> Result<()> {
    TAPE.with_borrow_mut(|t| {
        if t.pending.is_some()
            || serials.windows(2).any(|pair| pair[0] >= pair[1])
            || serials
                .iter()
                .any(|s| !t.entries.iter().any(|b| b.serial == *s))
        {
            return Err("spawn history unavailable");
        }
        t.pending = Some(serials.iter().copied().collect());
        Ok(())
    })
}
pub(super) fn finish() -> Result<()> {
    TAPE.with_borrow_mut(|t| {
        let remaining = t.pending.take().ok_or("no spawn tape")?;
        for serial in remaining {
            if !t.predicting {
                return Err("replay skipped a spawn");
            }
            let birth = t
                .entries
                .iter()
                .find(|b| b.serial == serial)
                .ok_or("lost predicted spawn")?;
            if !t.skipped.insert(birth.ptr.addr()) {
                return Err("duplicate skipped enemy");
            }
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn prediction_only_consumes_extra_storage_after_recorded_births() {
        let mut t = Tape::default();
        assert!(!t.extra(1, ENEMY_LEN));
        t.predicting = true;
        assert!(!t.extra(1, ENEMY_LEN));
        t.pending = Some(VecDeque::from([1]));
        assert!(!t.extra(1, ENEMY_LEN));
        t.pending = Some(VecDeque::new());
        assert!(!t.extra(1, 64));
        t.discarded.insert(1);
        assert!(!t.extra(1, ENEMY_LEN));
        for i in 2..=MAX_PENDING {
            assert!(t.extra(i, ENEMY_LEN));
        }
        assert!(!t.extra(MAX_PENDING + 1, ENEMY_LEN));
        assert!(!t.extra(2, ENEMY_LEN));
    }

    #[test]
    fn speculative_nodes_must_precede_the_intact_recorded_list() {
        let manager = 0x10000usize;
        let old = 0x20000usize;
        let new = 0x30000usize;
        let head = manager + 0x4b50;
        let stage = |extra: bool, next: usize, back: usize, owner: usize| {
            let mut s = Stage::empty(Round {
                address: 1,
                frame: 1,
                flags: layout::ROUND_ACTIVE,
                inputs: [0; 2],
            });
            let mut m = vec![0u8; 0x4c88];
            let set = |bytes: &mut [u8], offset: usize, value: usize| {
                bytes[offset..offset + 4].copy_from_slice(&(value as u32).to_le_bytes());
            };
            set(&mut m, 0x4b50, if extra { new } else { old } + ENEMY_NODE);
            s.insert(None, manager, Kind::Manager(1, 35), &m).unwrap();
            let mut data = vec![0u8; ENEMY_LEN];
            set(&mut data, ENEMY_NODE + 8, back);
            s.insert(None, old, Kind::Enemy(1, 1), &data).unwrap();
            if extra {
                set(&mut data, ENEMY_NODE, new);
                set(&mut data, ENEMY_NODE + 4, next);
                set(&mut data, ENEMY_NODE + 8, head - 4);
                set(&mut data, 0x68dc, 1);
                set(&mut data, 0x68e0, owner);
                s.insert(None, new, Kind::Enemy(1, 2), &data).unwrap();
            }
            s
        };
        let expected = stage(false, 0, head - 4, 0);
        let check = |current: &Stage| {
            extra_links(
                current,
                0,
                &expected,
                &Branch {
                    extra: BTreeSet::from([new]),
                    ..Default::default()
                },
            )
        };
        let next = old + ENEMY_NODE;
        let back = new + ENEMY_NODE;
        let root = ROOT + STRIDE;
        let missing = Branch {
            skipped: BTreeSet::from([new]),
            ..Default::default()
        };
        assert_eq!(
            extra_links(&expected, 0, &stage(true, next, back, root), &missing),
            Ok(BTreeSet::from([head, next + 8]))
        );
        assert!(extra_links(&expected, 0, &expected, &missing).is_err());
        assert_eq!(
            check(&stage(true, next, back, root)),
            Ok(BTreeSet::from([head, next + 8]))
        );
        assert!(check(&expected).is_err());
        assert!(check(&stage(true, next, back, ROOT)).is_err());
        assert!(check(&stage(true, next, head - 4, root)).is_err());
        assert!(check(&stage(true, 0, back, root)).is_err());
        assert!(check(&stage(true, back, back, root)).is_err());
    }
    #[test]
    fn replay_allocations_once_in_original_order_and_reject_reuse() {
        let mut live = Allocations::default();
        let before = Stage::empty(Round {
            address: 1,
            frame: 1,
            flags: layout::ROUND_ACTIVE,
            inputs: [0, 0],
        });
        let mut after = before.clone();
        let mut bytes = vec![vec![0x41u8; ENEMY_LEN], vec![0x42u8; ENEMY_LEN]];
        bytes.sort_by_key(|b| std::cmp::Reverse(b.as_ptr().addr()));
        for (i, data) in bytes.iter_mut().enumerate() {
            let ptr = data.as_mut_ptr();
            // SAFETY: These private allocations remain live through both passes.
            unsafe {
                live.register(ptr, ENEMY_LEN);
                record(ptr, ENEMY_LEN, live.sequence());
            }
            data[20] = 0;
            after
                .insert(None, ptr.addr(), Kind::Enemy(0, i), data)
                .unwrap();
        }
        let serials = transition(&before, &after, 0, &live, false).unwrap();
        assert_eq!(serials, vec![1, 2]);
        assert!(transition(&after, &before, 2, &live, false).is_err());
        assert!(begin(&[1, 1]).is_err());
        let registry = Mutex::new(live);
        predict().unwrap();
        begin(&serials).unwrap();
        finish().unwrap();
        let branch = end_prediction().unwrap();
        assert_eq!(branch.skipped.len(), 2);
        begin(&serials).unwrap();
        assert!(finish().is_err());
        begin(&serials).unwrap();
        assert!(take(1, &registry).is_none());
        for data in &mut bytes {
            assert_eq!(take(ENEMY_LEN, &registry), Some(data.as_mut_ptr()));
            assert_eq!(data[20], data[0]);
        }
        assert_eq!(take(ENEMY_LEN, &registry), None);
        finish().unwrap();
        begin(&serials).unwrap();
        let ptr = bytes[0].as_mut_ptr();
        {
            let mut live = registry.lock().unwrap();
            live.remove(ptr);
            // SAFETY: Simulate an unrelated new allocation at this address.
            unsafe {
                live.register(ptr, ENEMY_LEN);
            }
            assert!(transition(&before, &after, 0, &live, false).is_err());
        }
        bytes[0][20] = 0x99;
        assert_eq!(take(ENEMY_LEN, &registry), None);
        assert_eq!(bytes[0][20], 0x99);
        assert!(finish().is_err());
    }
}
