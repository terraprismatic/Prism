//! Reuse storage only when every intervening allocator event is
//! accounted for by a newly linked, still-live object. Never repurpose a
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
    // Only the first pass of offline-late may record new allocations
    // during resimulation. Repeating that pass must consume them exactly.
    fresh: Option<u64>,
    predicting: bool,
    created: BTreeSet<usize>,
    speculative: BTreeSet<usize>,
    skipped: BTreeSet<usize>,
    // Keep discarded game storage reserved until this bounded lab exits.
    // Never return a speculative object to a later constructor, or invoke
    // a destructor against restored animation and enemy lists.
    discarded: BTreeSet<usize>,
    discarded_bytes: usize,
}

thread_local! {static TAPE:RefCell<Tape>=RefCell::default();}

pub(super) fn start_fresh(serial: u64) -> Result<()> {
    TAPE.with_borrow_mut(|t| {
        if t.predicting || t.fresh.is_some() || t.pending.is_some() {
            return Err("nested allocation recording");
        }
        t.fresh = Some(serial);
        Ok(())
    })
}

pub(super) fn expected(fixed: u64) -> u64 {
    TAPE.with_borrow(|t| t.fresh.unwrap_or(fixed))
}

pub(super) fn finish_fresh(serial: u64) -> Result<()> {
    TAPE.with_borrow_mut(|t| {
        if t.pending.is_some() || t.fresh.take() != Some(serial) {
            return Err("lost correction allocation");
        }
        Ok(())
    })
}

// A predicted object which never existed on the corrected branch did
// not run its destructor. Never free or reuse its storage in this lab.
pub(super) fn quarantine(addresses: BTreeSet<usize>, live: &Allocations) -> Result<()> {
    TAPE.with_borrow_mut(|t| {
        let mut bytes = t.discarded_bytes;
        for &addr in &addresses {
            let len = live.size(addr).ok_or("lost rejected allocation")?;
            bytes = bytes.checked_add(len).ok_or("discarded byte overflow")?;
        }
        // Keep the same memory budget as pressure mode even when the
        // branch allocates many small world objects or effect arrays.
        if bytes > MAX_PENDING * ENEMY_LEN || !t.discarded.is_disjoint(&addresses) {
            return Err("discarded allocation limit or reuse");
        }
        t.discarded_bytes = bytes;
        t.discarded.extend(addresses);
        Ok(())
    })
}

pub(super) fn discarded(address: usize) -> bool {
    TAPE.with_borrow(|t| t.discarded.contains(&address))
}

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
        self.speculative.insert(address) && self.created.insert(address)
    }
}

pub(super) fn predict() -> Result<()> {
    TAPE.with_borrow_mut(|t| {
        if t.predicting
            || t.fresh.is_some()
            || t.pending.is_some()
            || !t.speculative.is_empty()
            || !t.skipped.is_empty()
            || !t.created.is_empty()
        {
            return Err("nested spawn prediction");
        }
        t.predicting = true;
        Ok(())
    })
}

// Called only for a fresh allocation from the game after the recorded
// allocations have been consumed. Only verified, linked extras can have
// their releases deferred on subsequent prediction ticks.
pub(crate) fn extra(address: usize, len: usize) -> bool {
    TAPE.with_borrow_mut(|t| t.extra(address, len))
}

pub(super) fn speculative(address: usize) -> bool {
    TAPE.with_borrow(|t| t.predicting && t.speculative.contains(&address))
}

#[derive(Default)]
pub(super) struct Branch {
    pub extra: BTreeSet<usize>,
    pub skipped: BTreeSet<usize>,
}

// The predicted lists must account for precisely these constructor calls,
// including extra allocations and excluding recorded births never requested.
pub(super) fn created() -> Result<BTreeSet<usize>> {
    TAPE.with_borrow_mut(|t| {
        if !t.predicting || t.pending.is_some() {
            return Err("incomplete predicted tick");
        }
        Ok(std::mem::take(&mut t.created))
    })
}

pub(super) fn end_prediction() -> Result<Branch> {
    TAPE.with_borrow_mut(|t| {
        if !t.predicting || t.pending.is_some() || !t.created.is_empty() {
            return Err("incomplete spawn prediction");
        }
        t.predicting = false;
        let extra = std::mem::take(&mut t.speculative);
        t.discarded_bytes += extra.len() * ENEMY_LEN;
        t.discarded.extend(&extra);
        Ok(Branch {
            extra,
            skipped: std::mem::take(&mut t.skipped),
        })
    })
}

/// # Safety
/// This must be a fresh allocation with exactly len bytes of storage.
pub(crate) unsafe fn record(ptr: *mut u8, len: usize, serial: u64) {
    if !matches!(len, ENEMY_LEN | 0x78 | 0x6ec | 0xa0 | 0x1208 | 0x10 | 0x108) {
        return;
    }
    TAPE.with_borrow_mut(|t| {
        if t.pending.as_ref().is_some_and(VecDeque::is_empty)
            && t.fresh.and_then(|s| s.checked_add(1)) == Some(serial)
        {
            t.fresh = Some(serial);
        } else if t.pending.is_some() {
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
    if !matches!(len, ENEMY_LEN | 0x78 | 0x6ec | 0xa0 | 0x1208 | 0x10 | 0x108) {
        return None;
    }
    TAPE.with_borrow_mut(|t| {
        let serial = *t.pending.as_ref()?.front()?;
        let b = t.entries.iter().find(|b| b.serial == serial)?;
        let live = registry.lock().ok()?;
        if b.bytes.len() != len
            || live.is_array(b.ptr.addr()) != (len == 0x108)
            || live.born(b.ptr.addr()) != Some(serial)
            || live.size(b.ptr.addr()) != Some(len)
        {
            return None;
        }
        t.pending.as_mut()?.pop_front()?;
        if t.predicting {
            t.created.insert(b.ptr.addr());
        }
        // SAFETY: begin() is armed only with verified live, detached
        // object slots from this thread. Each serial is consumed just once.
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
    mode: Mode,
) -> Result<Vec<u64>> {
    let allowed = |kind: Kind| {
        matches!(kind, Kind::Enemy(..)) || mode.is_late() && kind.retained_len().is_some()
    };
    if !before.same_roots(after)
        || before.regions.iter().any(|(addr, r)| {
            after
                .regions
                .get(addr)
                .map_or(!mode.holds_enemies() || !allowed(r.kind), |now| {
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
        if !allowed(r.kind)
            || r.kind.retained_len() != Some(r.len)
            || live.is_array(address) != (r.kind == Kind::Core("sprite_effect_5"))
            || live.size(address) != Some(r.len)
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
    fn corrected_birth_must_be_linked_and_repeat_in_its_own_slot() {
        let before = Stage::empty(Round {
            address: 1,
            frame: 452,
            flags: layout::ROUND_ACTIVE,
            inputs: [1, 65],
        });
        let mut after = before.clone();
        let mut live = Allocations::default();
        let mut bytes = vec![0x9au8; 0x78];
        let ptr = bytes.as_mut_ptr();
        start_fresh(0).unwrap();
        assert!(start_fresh(0).is_err());
        assert!(predict().is_err());
        begin(&[]).unwrap();
        // SAFETY: The fresh allocation remains live through both passes.
        unsafe {
            live.register(ptr, bytes.len());
            record(ptr, bytes.len(), live.sequence());
        }
        finish().unwrap();
        assert_eq!(expected(0), 1);
        assert!(transition(&before, &after, 0, &live, Mode::Late).is_err());
        after
            .insert(None, ptr.addr(), Kind::Core("world_1"), &bytes)
            .unwrap();
        assert!(transition(&before, &after, 0, &live, Mode::Pressure).is_err());
        let serials = transition(&before, &after, 0, &live, Mode::Late).unwrap();
        finish_fresh(live.sequence()).unwrap();
        let registry = Mutex::new(live);
        bytes.fill(0);
        begin(&serials).unwrap();
        assert!(take(0x10, &registry).is_none());
        assert_eq!(take(0x78, &registry), Some(ptr));
        assert!(bytes.iter().all(|&b| b == 0x9a));
        finish().unwrap();
        assert_eq!(registry.lock().unwrap().sequence(), 1);
    }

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
        let serials = transition(&before, &after, 0, &live, Mode::Spawn).unwrap();
        assert_eq!(serials, vec![1, 2]);
        assert!(transition(&after, &before, 2, &live, Mode::Spawn).is_err());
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
            assert!(transition(&before, &after, 0, &live, Mode::Spawn).is_err());
        }
        bytes[0][20] = 0x99;
        assert_eq!(take(ENEMY_LEN, &registry), None);
        assert_eq!(bytes[0][20], 0x99);
        assert!(finish().is_err());
    }
}
