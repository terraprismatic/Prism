//! Reuse enemy storage only when every intervening allocator event is
//! accounted for by a newly linked, still-live enemy. Never repurpose a
//! released address. This is exclusive to a terminal offline replay.
use super::*;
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
}

thread_local! {static TAPE:RefCell<Tape>=RefCell::default();}

/// # Safety
/// This must be a fresh allocation with exactly len bytes of storage.
pub(crate) unsafe fn record(ptr: *mut u8, len: usize, serial: u64) {
    if len != ENEMY_LEN {
        return;
    }
    TAPE.with_borrow_mut(|t| {
        if t.pending.is_some() {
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
    if TAPE.with_borrow_mut(|t| t.pending.take().is_some_and(|v| v.is_empty())) {
        Ok(())
    } else {
        Err("replay skipped a spawn")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
