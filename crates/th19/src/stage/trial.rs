//! Opt-in offline probe. Only touch allocations observed through the game's
//! allocator, on the update thread at a boundary, without calling game code
//! while an older state is installed.

use super::*;
use std::ptr;

#[derive(Default)]
pub(crate) struct Allocations {
    #[cfg(all(feature = "trial-replay", windows, target_arch = "x86"))]
    pub(crate) damage: damage_arena::Arena,
    #[cfg(all(feature = "trial-replay", windows, target_arch = "x86"))]
    pub(crate) enemy: enemy_arena::Arena,
    #[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
    pub(crate) pools: BTreeMap<usize, watch::Pool>,
    live: std::collections::HashMap<usize, (usize, usize, u64)>,
    sequence: u64,
    #[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
    arrays: std::collections::BTreeSet<usize>,
    #[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
    pub(super) last_change: Option<(&'static str, Option<usize>, u64)>,
}

impl Allocations {
    #[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
    pub(super) fn reader(&self, key: usize, len: usize) -> Result<Reader<'_>> {
        let entry = self.live.get(&key).ok_or("unregistered local reader")?;
        if entry.1 != len || key.checked_add(len).is_none() {
            return Err("local allocation changed");
        }
        Ok(Reader { key, entry })
    }

    #[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
    pub(crate) fn allocate_pool(&mut self, len: usize) -> Option<*mut u8> {
        let pool = watch::Pool::new(len)?;
        let ptr = pool.ptr();
        // SAFETY: pools owns the mapping until the matching free. Never
        // route one of these addresses to the game's heap.
        unsafe { self.register(ptr, len) };
        self.pools.insert(ptr.addr(), pool);
        Some(ptr)
    }

    #[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
    pub(crate) fn release_pool(&mut self, ptr: *mut u8) -> bool {
        if let Some(pool) = self.pools.remove(&ptr.addr()) {
            self.remove(ptr);
            drop(pool);
            return true;
        }
        false
    }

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
    pub(super) fn births_after(
        &self,
        serial: u64,
    ) -> impl Iterator<Item = (usize, usize, u64)> + '_ {
        self.live
            .iter()
            .filter_map(move |(&address, &(_, size, born))| {
                (born > serial).then_some((address, size, born))
            })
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

    // The original bulk free bypasses the gameplay allocation sequence.
    #[cfg(all(feature = "trial-replay", windows, target_arch = "x86"))]
    pub(super) fn forget_bulk_enemy(&mut self, addr: usize) {
        self.live.remove(&addr);
    }

    // No heap operation occurs. Only the first construction in a later
    // correction gets a new identity. The diagnostic repeat must see the
    // same serial, address, underlying allocation and allocator family.
    #[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
    pub(super) fn reconstruct(&mut self, addr: usize, len: usize, old: u64) -> Option<u64> {
        let entry = self.live.get_mut(&addr)?;
        if entry.1 != len || entry.2 != old {
            return None;
        }
        let next = self.sequence.checked_add(1)?;
        #[cfg(feature = "trial-replay")]
        self.enemy.rebind(addr, old, next)?;
        self.sequence = next;
        entry.2 = self.sequence;
        self.last_change = Some(("reconstruct", Some(len), self.sequence));
        Some(self.sequence)
    }

    #[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
    pub(crate) fn born(&self, address: usize) -> Option<u64> {
        self.live.get(&address).map(|v| v.2)
    }

    #[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
    pub(crate) fn size(&self, address: usize) -> Option<usize> {
        self.live.get(&address).map(|v| v.1)
    }

    // The registry lock pins live storage. Only compare bytes in an
    // exact-size registered allocation, never through a pointer from a
    // saved stage. Native comparison handles opaque object padding without
    // building a Rust slice over the game's uninitialized bytes.
    #[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
    #[cfg(test)]
    pub(super) fn same_bytes(
        &self,
        key: usize,
        len: usize,
        offset: usize,
        bytes: &[u8],
    ) -> Result<bool> {
        self.reader(key, len)?.same_bytes(offset, bytes)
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

#[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
pub(super) struct Reader<'a> {
    key: usize,
    entry: &'a (usize, usize, u64),
}

#[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
impl Reader<'_> {
    // Resolve a registered allocation once, then bounds-check each
    // comparison against that pinned entry for the lifetime of the lock.
    pub(super) fn same_bytes(&self, offset: usize, bytes: &[u8]) -> Result<bool> {
        #[link(name = "ntdll")]
        unsafe extern "system" {
            fn RtlCompareMemory(left: *const u8, right: *const u8, count: usize) -> usize;
        }
        let &(ptr, len, _) = self.entry;
        if offset.checked_add(bytes.len()).is_none_or(|end| end > len) {
            return Err("pool comparison out of bounds");
        }
        // SAFETY: register/bind guarantees the live allocation extent
        // until remove. No game tasks run during this capture.
        unsafe {
            let address = std::ptr::with_exposed_provenance::<u8>(ptr).add(offset);
            #[cfg(target_feature = "sse2")]
            if bytes.len() == PAGE {
                return Ok(equal_page(address, bytes.as_ptr()));
            }
            Ok(RtlCompareMemory(address, bytes.as_ptr(), bytes.len()) == bytes.len())
        }
    }
}

#[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
impl GameMemory for Reader<'_> {
    fn read(&self, address: usize, bytes: &mut [u8]) -> bool {
        #[link(name = "ntdll")]
        unsafe extern "system" {
            fn RtlMoveMemory(dst: *mut u8, src: *const u8, len: usize);
        }
        let &(ptr, len, _) = self.entry;
        let offset = address.wrapping_sub(self.key);
        if offset > len || bytes.len() > len - offset {
            return false;
        }
        // SAFETY: Registration guarantees a live object of this size.
        // The reader borrows the locked entry and only copies bytes from
        // this allocation. Do not form Rust references to native padding.
        unsafe {
            RtlMoveMemory(
                bytes.as_mut_ptr(),
                std::ptr::with_exposed_provenance::<u8>(ptr).add(offset),
                bytes.len(),
            );
        }
        true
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
            .zip(region.pages.iter())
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

// Compare two readable 4096-byte ranges. Keep the raw object representation
// in vector registers, exposing only an equality flag to Rust. The system
// byte comparison is used for partial pages.
#[cfg(all(
    feature = "offline-lab",
    windows,
    target_arch = "x86",
    target_feature = "sse2"
))]
unsafe fn equal_page(left: *const u8, right: *const u8) -> bool {
    let mask: u32;
    // SAFETY: The caller checked both extents. Each iteration reads
    // exactly 64 unaligned bytes at offsets 0..4032 and writes no memory.
    unsafe {
        std::arch::asm!(
            "pxor xmm0, xmm0",
            "pxor xmm1, xmm1",
            "2:",
            "movdqu xmm2, [{a}+{i}]",
            "movdqu xmm3, [{b}+{i}]",
            "movdqu xmm4, [{a}+{i}+16]",
            "movdqu xmm5, [{b}+{i}+16]",
            "pxor xmm2, xmm3",
            "pxor xmm4, xmm5",
            "por xmm0, xmm2",
            "por xmm1, xmm4",
            "movdqu xmm2, [{a}+{i}+32]",
            "movdqu xmm3, [{b}+{i}+32]",
            "movdqu xmm4, [{a}+{i}+48]",
            "movdqu xmm5, [{b}+{i}+48]",
            "pxor xmm2, xmm3",
            "pxor xmm4, xmm5",
            "por xmm0, xmm2",
            "por xmm1, xmm4",
            "add {i}, 64",
            "cmp {i}, {page}",
            "jb 2b",
            "por xmm0, xmm1",
            "pxor xmm1, xmm1",
            "pcmpeqb xmm0, xmm1",
            "pmovmskb {mask}, xmm0",
            a=in(reg) left,b=in(reg) right,
            i=inout(reg) 0usize=>_,page=const PAGE,mask=lateout(reg) mask,
            out("xmm0") _,out("xmm1") _,out("xmm2") _,out("xmm3") _,out("xmm4") _,out("xmm5") _,
            options(nostack, readonly),
        );
    }
    mask == 0xffff
}
