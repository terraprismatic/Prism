//! Reuse storage only when every intervening allocator event is
//! accounted for. Only newly linked, still-live objects can supply slots.
//! Same-update releases are evidence only, never replay storage.
use super::*;
use std::collections::BTreeSet;
use std::mem::MaybeUninit;

const MAX_PENDING: usize = 64;
// A correction can discard more than 64 objects before either branch
// is adopted. Keep constructor images for both branches, bounded
// independently of the offline speculative allocation count.
const MAX_BIRTHS: usize = 1024;
const MAX_RESERVED_BYTES: usize = 8 * 1024 * 1024;
fn timeout_factory(len: usize, array: bool) -> bool {
    !array && len == 0x6ec && crate::native::WORLD_2_FACTORY.get()
}

struct Birth {
    serial: u64,
    timeout_effect: bool,
    released: Option<u64>,
    ptr: *mut u8,
    array: bool,
    #[cfg(feature = "trial-replay")]
    damage: bool,
    #[cfg(feature = "enemy-arena")]
    enemy: bool,
    // Only ever copied back into the same allocation before construction.
    // Padding and freshly allocated storage need not be initialized.
    bytes: std::borrow::Cow<'static, [MaybeUninit<u8>]>,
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
    // Discarded objects must not run destructors against restored lists.
    // Only slots with a verified pre-constructor image can be rewound.
    rewindable: Vec<Birth>,
    recycle: bool,
    recycled: usize,
    discarded: BTreeSet<usize>,
    discarded_bytes: usize,
}

thread_local! {static TAPE:RefCell<Tape>=RefCell::default();}

pub(super) fn start_fresh(serial: u64, recycle: bool) -> Result<()> {
    TAPE.with_borrow_mut(|t| {
        if t.predicting || t.fresh.is_some() || t.pending.is_some() {
            return Err("nested allocation recording");
        }
        t.fresh = Some(serial);
        t.recycle = recycle;
        Ok(())
    })
}

#[cfg(feature = "trial-replay")]
impl Birth {
    fn detached_damage(&self, live: &Allocations, discarded: &BTreeSet<usize>) -> bool {
        let addr = self.ptr.addr();
        self.damage
            && discarded.contains(&addr)
            && live.born(addr) == Some(self.serial)
            && live.size(addr) == Some(crate::stage::damage_arena::LEN)
            && self.bytes.len() == crate::stage::damage_arena::LEN
            && !self.array
            && !live.is_array(addr)
            && self.released.is_none()
    }
}

// Only after native teardown and dropping Run. Rejected objects must never
// run destructors against the corrected lists or reach the native allocator.
#[cfg(feature = "trial-replay")]
pub(crate) fn reclaim_damage(live: &mut Allocations) -> Result<Vec<usize>> {
    TAPE.with_borrow_mut(|t| {
        if !retire::idle()
            || t.predicting
            || t.fresh.is_some()
            || t.pending.is_some()
            || t.recycle
            || !t.created.is_empty()
            || !t.speculative.is_empty()
            || !t.skipped.is_empty()
        {
            return Err("active rollback during damage reclamation");
        }
        let mut slots = BTreeMap::new();
        for b in &t.rewindable {
            let addr = b.ptr.addr();
            let Some(index) = live.damage.index(addr) else {
                continue;
            };
            if !b.detached_damage(live, &t.discarded)
                || live.damage.is_ready(index)
                || slots.insert(addr, index).is_some()
                || t.entries
                    .iter()
                    .any(|old| old.ptr == b.ptr && old.serial >= b.serial)
            {
                return Err("invalid quarantined damage generation");
            }
        }
        let bytes = t.discarded.iter().try_fold(0usize, |total, &addr| {
            if live.damage.index(addr).is_some() && !slots.contains_key(&addr) {
                return None;
            }
            total.checked_add(live.size(addr)?)
        });
        if bytes != Some(t.discarded_bytes) {
            return Err("inconsistent detached storage at teardown");
        }
        for (&addr, item) in &live.damage.immediate {
            let index = live
                .damage
                .index(addr)
                .ok_or("invalid immediate damage address")?;
            if live.born(addr).is_some()
                || live.damage.is_ready(index)
                || t.discarded.contains(&addr)
                || slots.contains_key(&addr)
                || t.entries.iter().any(|b| {
                    b.ptr.addr() == addr
                        && (b.serial > item.serial
                            || (b.serial == item.serial
                                && (!b.damage
                                    || b.array
                                    || b.bytes.len() != crate::stage::damage_arena::LEN)))
                })
            {
                return Err("invalid immediate damage generation");
            }
            if item.timer_returned {
                slots.insert(addr, index);
            }
        }
        // Validate the entire batch before dropping even one constructor image.
        t.entries.retain(|b| !slots.contains_key(&b.ptr.addr()));
        t.rewindable.retain(|b| !slots.contains_key(&b.ptr.addr()));
        for (&addr, &index) in &slots {
            // Immediate frees already left the registry and never consumed
            // detached bytes. Do not advance the allocator sequence twice.
            if live.damage.immediate.remove(&addr).is_none() {
                t.discarded.remove(&addr);
                t.discarded_bytes -= crate::stage::damage_arena::LEN;
                live.remove(addr as *mut u8);
            }
            live.damage.collected(index);
        }
        Ok(slots.into_keys().collect())
    })
}

#[cfg(feature = "trial-replay")]
pub(crate) fn damage_boundary(live: &Allocations, phase: &str, round: u8) {
    TAPE.with_borrow(|t| {
        let (used, ready) = live.damage.occupancy();
        let registered = live
            .births_after(0)
            .filter(|(addr, _, _)| live.damage.index(*addr).is_some())
            .count();
        let mut arena = Vec::new();
        let mut native = Vec::new();
        let mut invalid = Vec::new();
        for b in t.rewindable.iter().filter(|b| b.damage) {
            let addr = b.ptr.addr();
            if !b.detached_damage(live, &t.discarded) {
                invalid.push(b.serial);
            } else if let Some(slot) = live.damage.index(addr) {
                arena.push((slot, b.serial));
            } else {
                native.push(b.serial);
            }
        }
        let mut withheld = Vec::new();
        let mut timers = Vec::new();
        for (&addr, item) in &live.damage.immediate {
            if let Some(index) = live.damage.index(addr) {
                if item.timer_returned {
                    timers.push((index, item.serial));
                } else {
                    withheld.push((index, item.serial));
                }
            } else {
                invalid.push(item.serial);
            }
        }
        report(
            json!({"event":"damage_boundary","phase":phase,"round":round,
            "capacity":live.damage.capacity(),"used":used,"ready":ready,
            "registered":registered,"immediate":live.damage.immediate.len(),
                        "withheld":withheld,"timers":timers,
            "arena":arena,"native":native,"invalid":invalid,
            "discarded":t.discarded.len(),"discarded_bytes":t.discarded_bytes,
            "storage_trace":crate::native::tracing_storage(),
            "busy":t.predicting || t.fresh.is_some() || t.pending.is_some()}),
        );
    });
}

pub(super) fn storage_stats() -> (usize, usize) {
    TAPE.with_borrow(|t| (t.recycled, t.discarded_bytes))
}

pub(super) fn expected(fixed: u64) -> u64 {
    TAPE.with_borrow(|t| t.fresh.unwrap_or(fixed))
}

pub(super) fn finish_fresh(serial: u64) -> Result<()> {
    TAPE.with_borrow_mut(|t| {
        t.recycle = false;
        if t.pending.is_some() || t.fresh.take() != Some(serial) {
            return Err("lost correction allocation");
        }
        Ok(())
    })
}

#[cfg(feature = "trial-replay")]
fn storage_family(kind: Kind) -> &'static str {
    match kind {
        Kind::Core(name) => name,
        Kind::Enemy(..) => "enemy",
        Kind::Attack(_) => "attack",
        Kind::Bomb(_) => "bomb",
        Kind::CurveArray(_) => "curve_array",
        Kind::SpriteEffect(..) => "sprite_effect",
        Kind::Manager(..) => "manager",
    }
}

#[cfg(test)]
fn quarantine(addresses: BTreeSet<usize>, live: &Allocations) -> Result<()> {
    quarantine_from(addresses, live, None)
}

// A predicted object which never existed on the corrected branch did
// not run its destructor. Keep its backing storage allocated. Only adopt()
// can transfer slots after excluding every retained frame and release.
pub(super) fn quarantine_from(
    addresses: BTreeSet<usize>,
    live: &Allocations,
    _stage: Option<&Stage>,
) -> Result<()> {
    TAPE.with_borrow_mut(|t| {
        let mut bytes = t.discarded_bytes;
        for &addr in &addresses {
            let len = live.size(addr).ok_or("lost rejected allocation")?;
            bytes = bytes.checked_add(len).ok_or("discarded byte overflow")?;
        }
        // Bound total detached storage even when the
        // branch allocates many small world objects or effect arrays.
        if bytes > MAX_RESERVED_BYTES {
            report(
                json!({"event":"discard_limit","bytes":bytes,"added":addresses.len(),
                "held":t.discarded.len(),"reusable":t.rewindable.len()}),
            );
            return Err("discarded allocation limit");
        }
        if !t.discarded.is_disjoint(&addresses) {
            return Err("duplicate discarded allocation");
        }
        for &addr in &addresses {
            let image = t
                .entries
                .iter()
                .rposition(|b| b.ptr.addr() == addr && Some(b.serial) == live.born(addr));
            #[cfg(feature = "trial-replay")]
            if crate::native::tracing_storage()
                && let Some(stage) = _stage
            {
                // The rejected snapshot still knows the owner type. The allocator
                // alone cannot distinguish same-sized controllers or arrays.
                let region = &stage.regions[&addr];
                report(json!({"event":"storage_detach","serial":live.born(addr),
                    "family":storage_family(region.kind),"size":region.len,
                    "array":live.is_array(addr),"image":image.is_some(),
                    "shared_zero":image.is_some_and(|i| matches!(t.entries[i].bytes, std::borrow::Cow::Borrowed(_)))}));
            }
            if let Some(index) = image {
                let b = t.entries.remove(index).unwrap();
                if live.size(addr) != Some(b.bytes.len()) || live.is_array(addr) != b.array {
                    return Err("wrong discarded allocation kind");
                }
                #[cfg(feature = "trial-replay")]
                if b.damage {
                    report(
                        json!({"event":"damage_quarantine","arena_slot":live.damage.index(addr),
                        "serial":b.serial}),
                    );
                }
                t.rewindable.push(b);
            }
        }
        t.discarded_bytes = bytes;
        t.discarded.extend(addresses);
        Ok(())
    })
}

#[cfg(feature = "enemy-arena")]
pub(super) fn enemy_release_safe(addr: usize) -> bool {
    TAPE.with_borrow(|t| {
        !t.predicting
            && t.fresh.is_none()
            && t.pending.is_none()
            && !t.recycle
            && !t.discarded.contains(&addr)
            && !t.speculative.contains(&addr)
            && !t.created.contains(&addr)
            && !t.skipped.contains(&addr)
    })
}

pub(super) fn discarded(address: usize) -> bool {
    TAPE.with_borrow(|t| t.discarded.contains(&address))
}

impl Tape {
    fn remember(&mut self, birth: Birth) {
        if self.entries.len() >= MAX_BIRTHS {
            self.entries.pop_front();
        }
        self.entries.push_back(birth);
    }

    // The previous correction has completed, dropped the rejected suffix
    // and restored all lists. Re-create only an exact-size game allocation
    // in its original slot. Do not touch live play or a diagnostic repeat.
    fn reconstruct(&mut self, len: usize, array: bool, live: &mut Allocations) -> Option<*mut u8> {
        if !self.recycle
            || self.fresh != Some(live.sequence())
            || !self.pending.as_ref()?.is_empty()
        {
            return None;
        }
        let index = self.rewindable.iter().rposition(|b| {
            #[cfg(feature = "enemy-arena")]
            if b.enemy != (len == ENEMY_LEN && !array && crate::native::creating_enemy())
                || (!b.enemy && live.enemy.contains(b.ptr.addr()))
            {
                return false;
            }
            #[cfg(feature = "trial-replay")]
            if b.damage != crate::native::creating_damage()
                || (!b.damage && live.damage.index(b.ptr.addr()).is_some())
            {
                return false;
            }
            b.bytes.len() == len && b.array == array
        })?;
        let slot = &self.rewindable[index];
        let addr = slot.ptr.addr();
        if !self.discarded.contains(&addr) || live.is_array(addr) != array {
            return None;
        }
        let serial = live.reconstruct(addr, len, slot.serial)?;
        #[cfg(feature = "trial-replay")]
        let previous = slot.serial;
        #[cfg(feature = "trial-replay")]
        if crate::native::tracing_storage() {
            report(json!({"event":"storage_reconstruct","serial":previous,
                "next_serial":serial,"size":len,"array":array}));
        }
        let mut birth = self.rewindable.swap_remove(index);
        birth.serial = serial;
        birth.timeout_effect = timeout_factory(len, array);
        self.discarded.remove(&addr);
        self.discarded_bytes -= len;
        self.recycled += 1;
        self.fresh = Some(serial);
        let ptr = birth.ptr;
        // SAFETY: The original storage is still registered at the same
        // serial and never released. Copy the exact pre-constructor
        // representation, including padding, before TH19 constructs it.
        unsafe {
            std::ptr::copy_nonoverlapping(birth.bytes.as_ptr(), ptr.cast(), len);
        }
        #[cfg(feature = "trial-replay")]
        if birth.damage {
            let slot = live.damage.index(addr);
            report(json!({"event":"damage_reconstruct","arena_slot":slot,
                "serial":previous,"next_serial":serial,"zeroed":slot.map(|_| zeroed_damage(live, addr))}));
        }
        self.remember(birth);
        Some(ptr)
    }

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

pub(crate) fn effect_size(len: usize) -> bool {
    matches!(len, 67 | 8092 | 3468) || EFFECT_LAYOUTS.iter().any(|&(_, size)| len == size)
}

pub(super) fn laser_array_size(len: usize) -> bool {
    [32, 56, 0x3c]
        .into_iter()
        .any(|stride| (stride..=stride * MAX_ATTACKS).contains(&len) && len.is_multiple_of(stride))
}

fn tracked_size(len: usize) -> bool {
    matches!(
        len,
        ENEMY_LEN
            | 0xc8
            | 0x24
            | 0x19b0
            | 0x1978
            | 0x1f88
            | 0x3c
            | 0x78
            | 0x6ec
            | 0xa0
            | 0x1208
            | 0x10
    ) || effect_size(len)
        || attacks::attack_size(len)
        || attacks::BOMBS.iter().any(|&(_, size)| len == size)
}

/// # Safety
/// This must be a fresh allocation with exactly len bytes of storage.
pub(crate) unsafe fn record(ptr: *mut u8, len: usize, serial: u64, array: bool) {
    // SAFETY: the caller owns this fresh allocation until registration completes.
    unsafe { record_birth(ptr, len, serial, array, false) };
}

/// # Safety
/// Only immediately after allocate_enemy, before the native wrapper resumes.
#[cfg(feature = "enemy-arena")]
pub(crate) unsafe fn record_zeroed_enemy(ptr: *mut u8, serial: u64) {
    unsafe { record_birth(ptr, ENEMY_LEN, serial, false, true) };
}

unsafe fn record_birth(ptr: *mut u8, len: usize, serial: u64, array: bool, zeroed: bool) {
    if !(tracked_size(len) || array && laser_array_size(len)) {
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
        let bytes = if zeroed {
            // Arena slots start byte-identical, including padding. Native fallback
            // storage always needs its own exact, potentially uninitialized image.
            static ZERO: [MaybeUninit<u8>; ENEMY_LEN] = [MaybeUninit::new(0); ENEMY_LEN];
            std::borrow::Cow::Borrowed(&ZERO[..])
        } else {
            let mut bytes = Box::<[u8]>::new_uninit_slice(len);
            // SAFETY: copy without interpreting the fresh allocation's padding.
            unsafe { std::ptr::copy_nonoverlapping(ptr.cast(), bytes.as_mut_ptr(), len) };
            std::borrow::Cow::Owned(bytes.into_vec())
        };
        t.remember(Birth {
            timeout_effect: timeout_factory(len, array),
            #[cfg(feature = "enemy-arena")]
            enemy: !array && len == ENEMY_LEN && crate::native::creating_enemy(),
            #[cfg(feature = "trial-replay")]
            damage: !array
                && len == crate::stage::damage_arena::LEN
                && crate::native::creating_damage(),
            serial,
            released: None,
            ptr,
            array,
            bytes,
        });
    });
}

// Called just before the object or array allocator removes an unwatched
// allocation. A laser or parallel script may disappear before the first
// checkpoint that would have armed retirement for them.
pub(crate) fn releasing(addr: usize, live: &Allocations) {
    let Some(len) = live.size(addr) else {
        return;
    };
    let array = live.is_array(addr);
    let candidate = if array {
        laser_array_size(len)
    } else {
        matches!(len, 0x19b0 | 0x1f88 | 0x3c | ecl::CONTEXT | ecl::NODE)
            || (len == 0x6ec && crate::native::WORLD_2_FREE.get() == addr)
    };
    if !candidate {
        return;
    }
    TAPE.with_borrow_mut(|t| {
        let Some(index) = t.entries.iter().rposition(|b| b.ptr.addr() == addr) else {
            return;
        };
        let b = &t.entries[index];
        if b.array != array
            || (!array && len == 0x6ec && !b.timeout_effect)
            || b.bytes.len() != len
            || b.released.is_some()
            || live.born(addr) != Some(b.serial)
        {
            return;
        }
        // A 16-byte object alone is ambiguous. Both ECL destruction
        // paths leave node[0] pointing to the just-freed context. Read
        // only the still-live node, never dereference the freed pointer.
        if !array && len == ecl::NODE {
            let Some(("free", Some(ecl::CONTEXT), serial)) = live.last_change else {
                return;
            };
            if serial + 1 != b.serial {
                return;
            }
            let Ok(reader) = live.reader(addr, len) else {
                return;
            };
            let Some(context) = word(&reader, addr) else {
                return;
            };
            if !t.entries.iter().any(|entry| {
                entry.serial == serial
                    && entry.ptr.addr() == context as usize
                    && entry.released == Some(live.sequence())
            }) {
                return;
            }
        }
        if array && !curve_child(&t.entries, index, live) {
            return;
        }
        let next = live.sequence() + 1;
        t.entries[index].released = Some(next);
        // As with record(), the per-task check is provisional. transition()
        // must still prove the complete constructor/destructor sequence.
        if t.recycle
            && t.fresh == Some(live.sequence())
            && t.pending.as_ref().is_some_and(VecDeque::is_empty)
        {
            t.fresh = Some(next);
        }
    });
}

// v1.10c constructs vertices, points, then collisions (0x1288f6,
// 0x128914, 0x128f2b). Check each owner link before the destructor
// clears it. Never dereference a previously released child.
fn curve_child(entries: &VecDeque<Birth>, index: usize, live: &Allocations) -> bool {
    let child = &entries[index];
    [0x196c, 0x1968, 0x868]
        .into_iter()
        .enumerate()
        .any(|(i, offset)| {
            let Some(start) = index.checked_sub(i + 1) else {
                return false;
            };
            let owner = &entries[start];
            if owner.array
                || owner.bytes.len() != 0x19b0
                || owner.serial + i as u64 + 1 != child.serial
                || live.born(owner.ptr.addr()) != Some(owner.serial)
            {
                return false;
            }
            let base = owner.ptr.addr();
            let Ok(reader) = live.reader(base, 0x19b0) else {
                return false;
            };
            let Some(cap) = word(&reader, base + 0x86c).map(|n| n as usize) else {
                return false;
            };
            (1..MAX_ATTACKS).contains(&cap)
                && child.bytes.len() == [(cap + 1) * 56, (cap + 1) * 32, cap * 60][i]
                && word(&reader, base + offset) == Some(child.ptr.addr() as u32)
        })
}

// At timeout the world task creates an uninterrupted suffix of world_2
// effects and destroys the entire list newest first, before capture.
fn timeout_suffix(prior: u64, live: &Allocations, serials: &[u64]) -> Option<usize> {
    let start = prior.checked_add(serials.len() as u64)?;
    let extra = live.sequence().checked_sub(start)?;
    if extra == 0 || extra % 2 != 0 || !serials.iter().copied().eq(prior + 1..=start) {
        return None;
    }
    let count = usize::try_from(extra / 2).ok()?;
    TAPE.with_borrow(|t| {
        let batch = t.entries.iter().skip(t.entries.len().checked_sub(count)?);
        batch
            .enumerate()
            .all(|(i, b)| {
                b.timeout_effect
                    && !b.array
                    && b.bytes.len() == 0x6ec
                    && b.serial == start + 1 + i as u64
                    && b.released == Some(live.sequence() - i as u64)
                    && live.born(b.ptr.addr()).is_none()
            })
            .then_some(count)
    })
}

fn transient_groups(prior: u64, live: &Allocations, serials: &[u64]) -> Option<(usize, usize)> {
    let extra = live.sequence().checked_sub(prior + serials.len() as u64)?;
    if extra == 0 || !extra.is_multiple_of(4) {
        return None;
    }
    TAPE.with_borrow(|t| {
        let mut events = serials.to_vec();
        for (first, second) in t.entries.iter().zip(t.entries.iter().skip(1)) {
            let (Some(a), Some(b)) = (first.released, second.released) else {
                continue;
            };
            // Laser destructor releases its segment first. ECL releases
            // context then list node (0x16b571/0x16b5e7 or 0xf327/0xf357).
            if first.array || second.array {
                continue;
            }
            let ordered = match (first.bytes.len(), second.bytes.len()) {
                (0x1f88, 0x3c) => a == b + 1,
                (ecl::CONTEXT, ecl::NODE) => b == a + 1,
                _ => false,
            };
            if ordered
                && first.serial > prior
                && second.serial == first.serial + 1
                && a.min(b) > second.serial
                && live.born(first.ptr.addr()).is_none()
                && live.born(second.ptr.addr()).is_none()
            {
                events.extend([first.serial, second.serial, a, b]);
            }
        }
        let pairs = (events.len() - serials.len()) / 4;
        let mut curves = 0;
        // 0x1284f6 / 0x12853a followed by the base destructor at 0x162b4.
        for (i, owner) in t.entries.iter().enumerate() {
            if owner.serial <= prior || owner.array || owner.bytes.len() != 0x19b0 {
                continue;
            }
            let Some(end) = owner.released else { continue };
            if end >= owner.serial + 7
                && (0..4).all(|j| {
                    t.entries.get(i + j).is_some_and(|b| {
                        b.array == (j != 0)
                            && b.serial == owner.serial + j as u64
                            && b.released == Some(end - [0, 3, 2, 1][j])
                            && live.born(b.ptr.addr()).is_none()
                    })
                })
            {
                curves += 1;
                events.extend(owner.serial..owner.serial + 4);
                events.extend(end - 3..=end);
            }
        }
        events.sort_unstable();
        events
            .into_iter()
            .eq(prior + 1..=live.sequence())
            .then_some((pairs, curves))
    })
}

// Only the game thread running the replay can see the pending requests.
// Arena slots start fully zeroed, including padding. Verify the copied image
// before returning to the constructor, not just its post-update fields.
#[cfg(feature = "trial-replay")]
fn zeroed_damage(live: &Allocations, addr: usize) -> bool {
    use crate::stage::damage_arena::LEN;
    live.reader(addr, LEN)
        .and_then(|reader| reader.same_bytes(0, &[0; LEN]))
        .unwrap_or(false)
}

// An unexpected allocation falls through to the regular allocator, advances
// its sequence and cancels the trial before another task can run.
pub(crate) fn take(len: usize, registry: &Mutex<Allocations>, array: bool) -> Option<*mut u8> {
    if !(tracked_size(len) || array && laser_array_size(len)) {
        return None;
    }
    TAPE.with_borrow_mut(|t| {
        if t.recycle && t.pending.as_ref()?.is_empty() {
            let mut live = registry.lock().ok()?;
            return t.reconstruct(len, array, &mut live);
        }
        let serial = *t.pending.as_ref()?.front()?;
        let b = t.entries.iter().find(|b| b.serial == serial)?;
        let live = registry.lock().ok()?;
        #[cfg(feature = "enemy-arena")]
        if b.enemy != (len == ENEMY_LEN && !array && crate::native::creating_enemy())
            || (!b.enemy && live.enemy.contains(b.ptr.addr()))
            || live.enemy_owner(b.ptr.addr()).is_err()
        {
            return None;
        }
        #[cfg(feature = "trial-replay")]
        if b.damage != crate::native::creating_damage()
            || (!b.damage && live.damage.index(b.ptr.addr()).is_some())
        {
            return None;
        }
        if b.released.is_some()
            || b.bytes.len() != len
            || b.array != array
            || live.is_array(b.ptr.addr()) != array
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
        #[cfg(feature = "trial-replay")]
        if b.damage {
            let slot = live.damage.index(b.ptr.addr());
            report(json!({"event":"damage_repeat","arena_slot":slot,
                "serial":serial,"zeroed":slot.map(|_| zeroed_damage(&live, b.ptr.addr()))}));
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
    let mut births = Vec::new();
    let mut invalid_release = false;
    if retire::changes(
        before,
        after,
        |address, r| births.push((address, r.kind, r.len)),
        |_, r| invalid_release |= !mode.holds_enemies() || !allowed(r.kind),
    )
    .is_err()
        || invalid_release
    {
        if animations::block_count(after) > animations::block_count(before) {
            return Err("animation pool grew beyond the rollback reserve");
        }
        return Err("removed or replaced stage object");
    }
    let mut serials = Vec::with_capacity(births.len());
    for (address, kind, len) in births {
        let serial = live.born(address).ok_or("missing birth")?;
        if !allowed(kind)
            || kind.retained_len() != Some(len)
            || live.is_array(address) != kind.uses_array()
            || live.size(address) != Some(len)
            || !TAPE.with_borrow(|t| {
                t.entries
                    .iter()
                    .rev()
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
        if mode.is_late()
            && after.frame() == 18000
            && let Some(count) = timeout_suffix(prior, live, &serials)
        {
            report(json!({"event":"transient_timeout","frame":after.frame(),"count":count}));
            return Ok(serials);
        }
        if mode.is_late()
            && let Some((pairs, curves)) = transient_groups(prior, live, &serials)
        {
            report(json!({"event":"transient_pairs","frame":after.frame(),
                "pairs":pairs,"curves":curves}));
            return Ok(serials);
        }
        if after.frame() == 18000 {
            TAPE.with_borrow(|t| {
                let effects = t
                    .entries
                    .iter()
                    .filter(|b| b.serial > prior && b.bytes.len() == 0x6ec)
                    .map(|b| (b.serial, b.timeout_effect, b.released))
                    .collect::<Vec<_>>();
                report(json!({"event":"timeout_rejected","effects":effects}));
            });
        }
        let events = TAPE.with_borrow(|t| {
            t.entries
                .iter()
                .filter(|b| b.serial > prior)
                .map(|b| {
                    (
                        b.serial,
                        b.bytes.len(),
                        live.born(b.ptr.addr()),
                        after
                            .regions
                            .get(&b.ptr.addr())
                            .map(|r| format!("{:?}", r.kind)),
                    )
                })
                .collect::<Vec<_>>()
        });
        // Diagnose uncaptured children by their location in the snapshot.
        // Never persist process addresses or raw memory in the log.
        let mut missing = Vec::new();
        for (address, size, born) in live
            .births_after(prior)
            .filter(|(_, _, born)| !serials.contains(born))
            .take(8)
        {
            let mut links = Vec::new();
            for region in after.regions.values() {
                for (page, data) in region.pages.iter().enumerate() {
                    for (index, bytes) in data.chunks_exact(4).enumerate() {
                        let value = u32_at(bytes, 0);
                        if value >= address && value - address < size && links.len() < 12 {
                            links.push((
                                format!("{:?}", region.kind),
                                page * PAGE + index * 4,
                                value - address,
                            ));
                        }
                    }
                }
            }
            missing.push((born, size, live.is_array(address), links));
        }
        report(
            json!({"event":"unaccounted","missing":missing,"frame":after.frame(),"before":prior,"after":live.sequence(),"last":live.last_change,"births":events,"expected":serials}),
        );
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
    fn timeout_requires_exact_reverse_releases_after_retained_births() {
        let mut live = Allocations::default();
        let mut slots = vec![[0u8; 0x6ec]; 29];
        for (i, slot) in slots.iter_mut().enumerate() {
            crate::native::WORLD_2_FACTORY.set(i != 0);
            let ptr = slot.as_mut_ptr();
            // SAFETY: all buffers outlive the synthetic update.
            unsafe {
                live.register(ptr, slot.len());
                record(ptr, slot.len(), live.sequence(), false);
            }
        }
        crate::native::WORLD_2_FACTORY.set(false);
        for slot in slots[1..].iter_mut().rev() {
            let ptr = slot.as_mut_ptr();
            releasing(ptr.addr(), &live);
            TAPE.with_borrow(|t| {
                let birth = t.entries.iter().find(|b| b.ptr == ptr).unwrap();
                assert!(birth.released.is_none());
            });
            crate::native::WORLD_2_FREE.set(ptr.addr());
            releasing(ptr.addr(), &live);
            crate::native::WORLD_2_FREE.set(0);
            live.remove(ptr);
        }
        assert_eq!(timeout_suffix(0, &live, &[1]), Some(28));
        assert_eq!(timeout_suffix(0, &live, &[2]), None);
        assert_eq!(timeout_suffix(0, &live, &[]), None);
        TAPE.with_borrow_mut(|t| t.entries.back_mut().unwrap().timeout_effect = false);
        assert_eq!(timeout_suffix(0, &live, &[1]), None);
        TAPE.with_borrow_mut(|t| {
            let last = t.entries.back_mut().unwrap();
            last.timeout_effect = true;
            last.released = Some(live.sequence());
        });
        assert_eq!(timeout_suffix(0, &live, &[1]), None);
    }

    #[test]
    fn transient_curve_requires_all_three_owned_arrays_in_order() {
        let mut live = Allocations::default();
        for case in 0..5 {
            let prior = live.sequence();
            let mut slots = [0x19b0, 5376, 3072, 5700].map(|size| vec![0u8; size]);
            for (i, data) in slots.iter_mut().enumerate() {
                let ptr = data.as_mut_ptr();
                // SAFETY: The private buffers outlive registration and removal.
                unsafe {
                    if i == 0 || (case == 4 && i == 2) {
                        live.register(ptr, data.len());
                    } else {
                        live.register_array(ptr, data.len());
                    }
                    record(ptr, data.len(), live.sequence(), live.is_array(ptr.addr()));
                }
            }
            for (i, offset) in [0x196c, 0x1968, 0x868].into_iter().enumerate() {
                let link = slots[i + 1].as_ptr().addr() + usize::from(case == 1 && i == 0);
                slots[0][offset..offset + 4].copy_from_slice(&link.to_le_bytes());
            }
            slots[0][0x86c..0x870].copy_from_slice(&(95u32 + u32::from(case == 2)).to_le_bytes());
            let order = if case == 3 {
                [2, 1, 3, 0]
            } else {
                [1, 2, 3, 0]
            };
            for i in order {
                let ptr = slots[i].as_mut_ptr();
                releasing(ptr.addr(), &live);
                live.remove(ptr);
            }
            assert_eq!(
                transient_groups(prior, &live, &[]),
                (case == 0).then_some((0, 1))
            );
        }
    }

    #[test]
    fn transient_parallel_script_requires_the_matching_node() {
        let mut live = Allocations::default();
        let mut context = vec![0u8; ecl::CONTEXT];
        let mut node = [0u8; ecl::NODE];
        for valid in [true, false] {
            let prior = live.sequence();
            let link = context.as_ptr().addr() + usize::from(!valid);
            node[..4].copy_from_slice(&link.to_le_bytes());
            for data in [&mut context[..], &mut node[..]] {
                let ptr = data.as_mut_ptr();
                // SAFETY: Both buffers outlive registration and removal.
                unsafe {
                    live.register(ptr, data.len());
                    record(ptr, data.len(), live.sequence(), false);
                }
            }
            for ptr in [context.as_mut_ptr(), node.as_mut_ptr()] {
                releasing(ptr.addr(), &live);
                live.remove(ptr);
            }
            assert_eq!(transient_groups(prior, &live, &[]), valid.then_some((1, 0)));
        }
    }

    #[test]
    fn same_tick_laser_release_only_keeps_surviving_slots() {
        // Match 37b6de873affe350, round 2 frame 5087. Two pairs created,
        // only the second linked, first segment and owner freed in order.
        let before = Stage::empty(Round {
            address: 1,
            frame: 5086,
            flags: layout::ROUND_ACTIVE,
            inputs: [0; 2],
        });
        let mut after = before.clone();
        let mut live = Allocations::default();
        let mut slots = [0x1f88, 0x3c, 0x1f88, 0x3c].map(|len| vec![7u8; len]);
        start_fresh(0, true).unwrap();
        begin(&[]).unwrap();
        for bytes in &mut slots {
            let ptr = bytes.as_mut_ptr();
            // SAFETY: All four vectors outlive the synthetic transition.
            unsafe {
                live.register(ptr, bytes.len());
                record(ptr, bytes.len(), live.sequence(), false);
            }
        }
        for (i, name) in [(2, "laser_1f88"), (3, "laser_segment")] {
            after
                .insert(None, slots[i].as_ptr().addr(), Kind::Core(name), &slots[i])
                .unwrap();
        }
        for i in [1, 0] {
            let ptr = slots[i].as_mut_ptr();
            releasing(ptr.addr(), &live);
            live.remove(ptr);
            assert_eq!(expected(0), live.sequence());
            if i == 1 {
                assert!(transient_groups(0, &live, &[3, 4]).is_none());
            }
        }
        finish().unwrap();
        assert_eq!(
            transition(&before, &after, 0, &live, Mode::Late),
            Ok(vec![3, 4])
        );
        assert!(transient_groups(0, &live, &[3]).is_none());
        assert!(transient_groups(1, &live, &[3, 4]).is_none());
        finish_fresh(6).unwrap();
        // Any additional unexplained event must still fail the whole check.
        live.remove(slots[3].as_mut_ptr());
        assert!(transient_groups(0, &live, &[3, 4]).is_none());
    }
    #[cfg(feature = "trial-replay")]
    fn reject_damage(live: &mut Allocations, ptr: *mut u8) {
        use crate::stage::damage_arena::LEN;
        // SAFETY: callers keep each slot alive until it leaves the registry.
        unsafe { live.register(ptr, LEN) };
        TAPE.with_borrow_mut(|t| {
            t.remember(Birth {
                serial: live.sequence(),
                timeout_effect: false,
                released: None,
                ptr,
                array: false,
                damage: true,
                enemy: false,
                bytes: std::borrow::Cow::Owned(Box::<[u8]>::new_uninit_slice(LEN).into_vec()),
            })
        });
        quarantine(BTreeSet::from([ptr.addr()]), live).unwrap();
    }

    #[cfg(feature = "trial-replay")]
    #[test]
    fn teardown_reuses_only_quarantined_arena_storage_across_bursts() {
        use crate::stage::damage_arena::LEN;
        let mut native = [0u8; LEN];
        let mut live = Allocations::default();
        assert!(live.damage.configure(4));
        reject_damage(&mut live, native.as_mut_ptr());
        let fallback = live.sequence();
        let immediate = live.damage.allocate().unwrap();
        unsafe { live.register(immediate, LEN) };
        live.damage.withhold(immediate.addr(), live.sequence());
        live.remove(immediate);
        for _ in 0..100 {
            let mut burst = BTreeSet::new();
            for _ in 0..3 {
                let ptr = live.damage.allocate().unwrap();
                assert_ne!(ptr, immediate);
                assert!(burst.insert(ptr.addr()));
                reject_damage(&mut live, ptr);
            }
            assert!(live.damage.allocate().is_none());
            assert_eq!(
                reclaim_damage(&mut live).unwrap(),
                burst.into_iter().collect::<Vec<_>>()
            );
            assert!(reclaim_damage(&mut live).unwrap().is_empty());
            assert_eq!(live.damage.occupancy(), (4, 3));
            assert_eq!(live.born(native.as_ptr().addr()), Some(fallback));
            assert_eq!(storage_stats().1, LEN);
            TAPE.with_borrow(|t| {
                assert_eq!(t.rewindable.len(), 1);
                assert_eq!(t.discarded.len(), 1);
            });
        }
    }

    #[cfg(feature = "trial-replay")]
    #[test]
    fn teardown_requires_matching_timer_return_and_never_frees_twice() {
        use crate::stage::damage_arena::LEN;
        let mut live = Allocations::default();
        assert!(live.damage.configure(1));
        for _ in 0..100 {
            let ptr = live.damage.allocate().unwrap();
            // SAFETY: this slot is exclusively owned until the simulated free.
            unsafe { live.register(ptr, LEN) };
            let serial = live.sequence();
            live.damage.withhold(ptr.addr(), serial);
            live.remove(ptr);
            live.damage.timer_returned(ptr.addr(), serial - 1);
            assert!(reclaim_damage(&mut live).unwrap().is_empty());
            assert!(live.damage.allocate().is_none());
            live.damage.timer_returned(ptr.addr(), serial);
            assert!(live.damage.allocate().is_none());
            assert_eq!(reclaim_damage(&mut live).unwrap(), [ptr.addr()]);
            assert!(reclaim_damage(&mut live).unwrap().is_empty());
            assert_eq!(live.sequence(), serial + 1);
            assert_eq!(live.damage.occupancy(), (1, 1));
        }
    }

    #[cfg(feature = "trial-replay")]
    #[test]
    fn rebound_timer_blocks_the_entire_teardown_batch() {
        let mut live = Allocations::default();
        let ptr = live.damage.allocate().unwrap();
        let other = live.damage.allocate().unwrap();
        reject_damage(&mut live, other);
        // SAFETY: the registry owns both slots throughout this test.
        unsafe { live.register(ptr, 0xc8) };
        let serial = live.sequence();
        live.damage.withhold(ptr.addr(), serial);
        live.remove(ptr);
        live.damage.timer_returned(ptr.addr(), serial);
        unsafe { live.register(ptr, 0xc8) };
        assert!(reclaim_damage(&mut live).is_err());
        assert!(discarded(other.addr()));
        assert_eq!(live.damage.occupancy(), (2, 0));
    }

    #[cfg(feature = "trial-replay")]
    #[test]
    fn teardown_rejects_active_or_stale_batches_without_partial_collection() {
        let mut live = Allocations::default();
        let first = live.damage.allocate().unwrap();
        let second = live.damage.allocate().unwrap();
        reject_damage(&mut live, first);
        reject_damage(&mut live, second);
        let serial = live.sequence();
        begin(&[]).unwrap();
        assert!(reclaim_damage(&mut live).is_err());
        finish().unwrap();
        TAPE.with_borrow_mut(|t| t.discarded_bytes += 1);
        assert!(reclaim_damage(&mut live).is_err());
        TAPE.with_borrow_mut(|t| t.discarded_bytes -= 1);
        TAPE.with_borrow_mut(|t| t.rewindable[1].serial -= 1);
        assert!(reclaim_damage(&mut live).is_err());
        assert_eq!(live.sequence(), serial);
        assert_eq!(live.damage.occupancy(), (2, 0));
        assert!(discarded(first.addr()) && discarded(second.addr()));
        TAPE.with_borrow_mut(|t| t.rewindable[1].serial = serial);
        assert_eq!(reclaim_damage(&mut live).unwrap().len(), 2);
    }

    #[cfg(feature = "enemy-arena")]
    #[test]
    fn arena_births_share_only_the_zero_image() {
        let mut live = Allocations::default();
        assert!(live.enemy.configure(2));
        let first = live.allocate_enemy().unwrap();
        // SAFETY: both slots are freshly zeroed and the native buffer stays live.
        unsafe { record_zeroed_enemy(first, live.sequence()) };
        let second = live.allocate_enemy().unwrap();
        unsafe { record_zeroed_enemy(second, live.sequence()) };
        let mut native = vec![0xabu8; ENEMY_LEN];
        unsafe {
            live.register(native.as_mut_ptr(), ENEMY_LEN);
            record(native.as_mut_ptr(), ENEMY_LEN, live.sequence(), false);
            first.write_bytes(0xff, ENEMY_LEN);
        }
        native.fill(0);
        TAPE.with_borrow(|t| {
            let (a, b, c) = (&t.entries[0], &t.entries[1], &t.entries[2]);
            assert_eq!(a.bytes.as_ptr(), b.bytes.as_ptr());
            assert_ne!(a.bytes.as_ptr(), c.bytes.as_ptr());
            // SAFETY: the shared image and this synthetic native image are fully initialized.
            assert!(a.bytes.iter().all(|v| unsafe { v.assume_init() } == 0));
            assert!(c.bytes.iter().all(|v| unsafe { v.assume_init() } == 0xab));
        });
    }

    #[cfg(feature = "enemy-arena")]
    #[test]
    fn enemy_slot_rejects_unrelated_repeat_and_reconstruction() {
        let mut live = Allocations::default();
        assert!(live.enemy.configure(1));
        let ptr = live.allocate_enemy().unwrap();
        let serial = live.sequence();
        // Simulate an enemy birth, then request the same size outside the factory.
        unsafe { record(ptr, ENEMY_LEN, serial, false) };
        TAPE.with_borrow_mut(|t| t.entries.back_mut().unwrap().enemy = true);
        let registry = Mutex::new(live);
        begin(&[serial]).unwrap();
        assert!(!enemy_release_safe(ptr.addr()));
        assert!(take(ENEMY_LEN, &registry, false).is_none());
        assert!(finish().is_err());
        quarantine(BTreeSet::from([ptr.addr()]), &registry.lock().unwrap()).unwrap();
        start_fresh(serial, true).unwrap();
        begin(&[]).unwrap();
        assert!(take(ENEMY_LEN, &registry, false).is_none());
        finish().unwrap();
        finish_fresh(serial).unwrap();
        assert!(!enemy_release_safe(ptr.addr()));
        assert_eq!(registry.lock().unwrap().born(ptr.addr()), Some(serial));
    }

    #[cfg(feature = "trial-replay")]
    #[test]
    fn damage_arena_rejects_unrelated_same_size_constructors() {
        let mut live = Allocations::default();
        let ptr = live.damage.allocate().unwrap();
        // SAFETY: the registry retains this arena throughout both passes.
        unsafe {
            live.register(ptr, 0xc8);
            record(ptr, 0xc8, live.sequence(), false);
        }
        let serial = live.sequence();
        let registry = Mutex::new(live);
        begin(&[serial]).unwrap();
        assert!(take(0xc8, &registry, false).is_none());
        assert!(finish().is_err());
        quarantine(BTreeSet::from([ptr.addr()]), &registry.lock().unwrap()).unwrap();
        start_fresh(serial, true).unwrap();
        begin(&[]).unwrap();
        assert!(take(0xc8, &registry, false).is_none());
        finish().unwrap();
        finish_fresh(serial).unwrap();
        assert!(discarded(ptr.addr()));
        let mut live = registry.lock().unwrap();
        assert!(reclaim_damage(&mut live).is_err());
        assert_eq!(live.born(ptr.addr()), Some(serial));
    }

    #[test]
    fn a_dense_correction_can_reuse_more_than_64_discarded_slots() {
        let mut live = Allocations::default();
        let mut objects = vec![[0u8; 0x6ec]; 128];
        let mut slots = BTreeSet::new();
        for object in &mut objects {
            let ptr = object.as_mut_ptr();
            slots.insert(ptr.addr());
            // SAFETY: The backing vector stays allocated and never resizes.
            unsafe {
                live.register(ptr, object.len());
                record(ptr, object.len(), live.sequence(), false);
            }
        }
        quarantine(slots.clone(), &live).unwrap();
        start_fresh(live.sequence(), true).unwrap();
        let registry = Mutex::new(live);
        begin(&[]).unwrap();
        for _ in &objects {
            let ptr = take(0x6ec, &registry, false).unwrap();
            assert!(slots.remove(&ptr.addr()));
        }
        finish().unwrap();
        finish_fresh(registry.lock().unwrap().sequence()).unwrap();
        assert_eq!(storage_stats(), (objects.len(), 0));
    }

    #[test]
    fn detached_slots_rewind_only_in_later_corrections_and_keep_allocator_kind() {
        let mut bytes = vec![0x5a; 0x108];
        let ptr = bytes.as_mut_ptr();
        let mut live = Allocations::default();
        // SAFETY: private storage remains valid throughout the test.
        unsafe {
            live.register_array(ptr, bytes.len());
            record(ptr, bytes.len(), live.sequence(), live.is_array(ptr.addr()));
        }
        let registry = Mutex::new(live);
        for serial in 1..=100 {
            let slots = BTreeSet::from([ptr.addr()]);
            quarantine(slots.clone(), &registry.lock().unwrap()).unwrap();
            assert!(quarantine(slots, &registry.lock().unwrap()).is_err());
            assert_eq!(storage_stats(), (serial as usize - 1, 0x108));
            assert!(discarded(ptr.addr()));
            bytes.fill(42);
            assert!(take(0x108, &registry, true).is_none());
            assert!(begin(&[serial]).is_err());
            start_fresh(serial, true).unwrap();
            begin(&[]).unwrap();
            assert!(take(0x78, &registry, false).is_none());
            assert!(take(0x108, &registry, false).is_none());
            assert_eq!(take(0x108, &registry, true), Some(ptr));
            assert_eq!(take(0x108, &registry, true), None);
            assert!(!discarded(ptr.addr()));
            assert_eq!(storage_stats(), (serial as usize, 0));
            finish().unwrap();
            finish_fresh(serial + 1).unwrap();
            assert!(bytes.iter().all(|b| *b == 0x5a));
            bytes.fill(99);
            begin(&[serial + 1]).unwrap();
            assert_eq!(take(0x108, &registry, true), Some(ptr));
            finish().unwrap();
            assert!(bytes.iter().all(|b| *b == 0x5a));
            let live = registry.lock().unwrap();
            assert!(live.is_array(ptr.addr()));
            assert_eq!(live.born(ptr.addr()), Some(serial + 1));
        }
    }

    #[test]
    fn detached_constructor_refuses_a_replaced_identity() {
        let mut live = Allocations::default();
        let mut bytes = vec![7; ENEMY_LEN];
        let ptr = bytes.as_mut_ptr();
        // SAFETY: This private allocation outlives the registry.
        unsafe {
            live.register(ptr, bytes.len());
            record(ptr, bytes.len(), live.sequence(), live.is_array(ptr.addr()));
        }
        quarantine(BTreeSet::from([ptr.addr()]), &live).unwrap();
        live.remove(ptr);
        bytes.fill(9);
        // SAFETY: Simulate an unrelated object at the old address.
        unsafe {
            live.register(ptr, bytes.len());
        }
        let registry = Mutex::new(live);
        start_fresh(3, true).unwrap();
        begin(&[]).unwrap();
        assert_eq!(take(ENEMY_LEN, &registry, false), None);
        finish().unwrap();
        finish_fresh(3).unwrap();
        assert!(bytes.iter().all(|b| *b == 9));
    }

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
        start_fresh(0, false).unwrap();
        assert!(start_fresh(0, false).is_err());
        assert!(predict().is_err());
        begin(&[]).unwrap();
        // SAFETY: The fresh allocation remains live through both passes.
        unsafe {
            live.register(ptr, bytes.len());
            record(ptr, bytes.len(), live.sequence(), live.is_array(ptr.addr()));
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
        assert!(take(0x10, &registry, false).is_none());
        assert_eq!(take(0x78, &registry, false), Some(ptr));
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
                record(ptr, ENEMY_LEN, live.sequence(), false);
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
        assert!(take(1, &registry, false).is_none());
        for data in &mut bytes {
            assert_eq!(take(ENEMY_LEN, &registry, false), Some(data.as_mut_ptr()));
            assert_eq!(data[20], data[0]);
        }
        assert_eq!(take(ENEMY_LEN, &registry, false), None);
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
        assert_eq!(take(ENEMY_LEN, &registry, false), None);
        assert_eq!(bytes[0][20], 0x99);
        assert!(finish().is_err());
    }
}
