//! Opt-in offline probe. Only touch allocations observed through the game's
//! allocator, on the update thread at a boundary, without calling game code
//! while an older state is installed.

use super::*;
use std::ptr;

#[derive(Default)]
pub(crate) struct Allocations {
    live: BTreeMap<usize, (usize, usize, u64)>,
    sequence: u64,
    #[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
    arrays: std::collections::BTreeSet<usize>,
    #[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
    pub(super) last_change: Option<(&'static str, Option<usize>, u64)>,
}

impl Allocations {
    /// # Safety
    /// The caller must register only a live game allocation and remove it
    /// before its storage can be freed or repurposed.
    #[cfg(any(test, all(windows, target_arch = "x86")))]
    pub(crate) unsafe fn register(&mut self, address: *mut u8, len: usize) {
        // SAFETY: The caller guarantees ownership of this allocation.
        unsafe { self.bind(address.addr(), address, len) };
    }

    #[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
    pub(crate) unsafe fn register_array(&mut self, address: *mut u8, len: usize) {
        // SAFETY: The caller provides fresh storage from the game's array allocator.
        unsafe { self.register(address, len) };
        self.arrays.insert(address.addr());
    }

    #[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
    pub(crate) fn is_array(&self, addr: usize) -> bool {
        self.arrays.contains(&addr)
    }

    pub(super) unsafe fn bind(&mut self, key: usize, address: *mut u8, len: usize) {
        self.sequence += 1;
        self.live
            .insert(key, (address.expose_provenance(), len, self.sequence));
        #[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
        {
            self.arrays.remove(&key);
            self.last_change = Some(("allocate", Some(len), self.sequence));
        }
    }

    #[cfg(any(test, all(windows, target_arch = "x86")))]
    pub(crate) fn remove(&mut self, address: *mut u8) {
        #[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
        {
            self.arrays.remove(&address.addr());
            self.last_change = Some((
                "free",
                self.size(address.addr()),
                self.born(address.addr()).unwrap_or(0),
            ));
        }
        self.live.remove(&address.addr());
        self.sequence += 1;
    }

    #[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
    pub(crate) fn born(&self, address: usize) -> Option<u64> {
        self.live.get(&address).map(|v| v.2)
    }

    #[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
    pub(crate) fn size(&self, address: usize) -> Option<usize> {
        self.live.get(&address).map(|v| v.1)
    }

    #[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
    pub(crate) fn summary(&self) -> (usize, usize, u64) {
        (
            self.live.len(),
            self.live.values().map(|v| v.1).sum(),
            self.sequence,
        )
    }

    pub(crate) fn sequence(&self) -> u64 {
        self.sequence
    }
}

struct Page<'a> {
    address: *mut u8,
    earlier: &'a [u8],
    current: &'a [u8],
}

struct Installed<'a>(&'a [Page<'a>]);

impl Drop for Installed<'_> {
    fn drop(&mut self) {
        for page in self.0 {
            // SAFETY: The registry stays locked for the entire trial. Each
            // destination is inside a live allocation checked before install.
            unsafe {
                ptr::copy_nonoverlapping(page.current.as_ptr(), page.address, page.current.len())
            };
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct Outcome {
    pub allocations: usize,
    pub pages: usize,
    pub bytes: usize,
}

/// # Safety
/// The calling game thread must have exclusive access to the registered
/// players and enemy simulation data. All frees must use the same registry.
pub(crate) unsafe fn round_trip(
    frames: &[&Stage],
    allocations: &Allocations,
    oldest_sequence: u64,
) -> Result<Outcome> {
    if frames.len() != MAX_REWIND + 1
        || frames
            .windows(2)
            .any(|s| s[0].frame().checked_add(1) != Some(s[1].frame()) || !s[0].same_roots(s[1]))
    {
        return Err("nonconsecutive stage trial");
    }
    let old = frames[0];
    let current = frames[MAX_REWIND];
    let relevant = |kind| matches!(kind, Kind::Manager(_, 28 | 35) | Kind::Enemy(..));
    let mut pages = Vec::new();
    let mut player_sides = [false; 2];
    let mut managers = [false; 2];
    let mut count = 0;
    for (&address, region) in &current.regions {
        if !relevant(region.kind) {
            continue;
        }
        if frames.iter().any(|stage| {
            !stage
                .regions
                .get(&address)
                .is_some_and(|r| r.kind == region.kind && r.len == region.len)
        }) {
            return Err("object changed identity");
        }
        let Some(&(destination, size, born)) = allocations.live.get(&address) else {
            return Err("allocation not tracked");
        };
        if size != region.len || born > oldest_sequence || destination.checked_add(size).is_none() {
            return Err("allocation changed during window");
        }
        match region.kind {
            Kind::Manager(side, 28) => player_sides[side] = true,
            Kind::Manager(side, 35) => managers[side] = true,
            _ => {}
        }
        count += 1;
        for (i, (earlier, now)) in old.regions[&address]
            .pages
            .iter()
            .zip(&region.pages)
            .enumerate()
        {
            if earlier != now {
                pages.push(Page {
                    address: ptr::with_exposed_provenance_mut(destination + i * PAGE),
                    earlier,
                    current: now,
                });
            }
        }
    }
    if player_sides != [true, true]
        || managers != [true, true]
        || pages.is_empty()
        || frames
            .iter()
            .any(|s| s.regions.values().filter(|r| relevant(r.kind)).count() != count)
    {
        return Err("incomplete or changing population");
    }
    let matches = |previous: bool| {
        let mut scratch = [0u8; PAGE];
        pages.iter().all(|page| {
            let expected = if previous { page.earlier } else { page.current };
            // SAFETY: Same live, disjoint allocation bounds as the write below.
            unsafe { ptr::copy_nonoverlapping(page.address, scratch.as_mut_ptr(), expected.len()) };
            scratch[..expected.len()] == *expected
        })
    };
    if !matches(false) {
        return Err("stage changed before restore");
    }
    let verified = {
        let _guard = Installed(&pages);
        for page in &pages {
            // SAFETY: Only exact registered extents with unchanged ownership
            // are used. Snapshots own separate backing storage.
            unsafe {
                ptr::copy_nonoverlapping(page.earlier.as_ptr(), page.address, page.earlier.len())
            };
        }
        matches(true)
    };
    if !matches(false) {
        // Continuing with an unknown mix of two frames could corrupt a match.
        std::process::abort();
    }
    if !verified {
        return Err("rewound bytes failed verification");
    }
    Ok(Outcome {
        allocations: count,
        pages: pages.len(),
        bytes: pages.iter().map(|p| p.current.len()).sum(),
    })
}
