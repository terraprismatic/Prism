//! Dirty pages for the fixed projectile and animation managers.
//! Only the local network lab owns these allocations. Never reset a watch
//! on a shared heap page or another allocator's memory.
use super::*;
use std::cell::RefCell;
use std::sync::Arc;

const MEM_COMMIT: u32 = 0x1000;
const MEM_RESERVE: u32 = 0x2000;
const MEM_RELEASE: u32 = 0x8000;
const MEM_WRITE_WATCH: u32 = 0x200000;
const PAGE_READWRITE: u32 = 4;
const WRITE_WATCH_FLAG_RESET: u32 = 1;
pub(crate) const ANIMATION_LEN: usize = 0x8200f88;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn VirtualAlloc(at: *mut u8, len: usize, flags: u32, protection: u32) -> *mut u8;
    fn VirtualFree(at: *mut u8, len: usize, flags: u32) -> i32;
    fn ResetWriteWatch(at: *mut u8, len: usize) -> u32;
    fn GetWriteWatch(
        flags: u32,
        at: *mut u8,
        len: usize,
        addresses: *mut usize,
        capacity: *mut usize,
        granularity: *mut u32,
    ) -> u32;
}

pub(crate) struct Pool {
    address: usize,
    len: usize,
    baseline: RefCell<Option<(Arc<()>, usize)>>,
}

pub(crate) fn supported(len: usize) -> bool {
    len == ANIMATION_LEN
        || MANAGERS
            .iter()
            .any(|&(_, p, _, size, _)| matches!(p, 37 | 38) && size == len)
}

impl Pool {
    pub(super) fn new(len: usize) -> Option<Self> {
        if !supported(len) {
            return None;
        }
        // SAFETY: Request private read/write storage. Null lets Windows
        // choose a fresh page-aligned base with stronger alignment than new.
        let ptr = unsafe {
            VirtualAlloc(
                std::ptr::null_mut(),
                len,
                MEM_COMMIT | MEM_RESERVE | MEM_WRITE_WATCH,
                PAGE_READWRITE,
            )
        };
        (!ptr.is_null()).then(|| Self {
            address: ptr.expose_provenance(),
            len,
            baseline: RefCell::default(),
        })
    }

    pub(super) fn ptr(&self) -> *mut u8 {
        std::ptr::with_exposed_provenance_mut(self.address)
    }

    // Only full sprite blocks that were captured previously can reuse
    // pages. New blocks are copied in full. All other animation data
    // (list heads, serials, effects) is always read separately.
    fn extent(&self, stage: &Stage) -> Result<(usize, usize)> {
        let mut low = self.len;
        let mut high = 0;
        if self.len == ANIMATION_LEN {
            for (&addr, region) in &stage.regions {
                if region.kind == Kind::Core("sprites") {
                    let offset = addr.wrapping_sub(self.address);
                    if offset >= self.len || region.len > self.len - offset {
                        return Err("invalid sprite watch extent");
                    }
                    low = low.min(offset / PAGE * PAGE);
                    high = high.max(offset + region.len);
                }
            }
        }
        Ok(if high > low {
            (low, high - low)
        } else {
            (0, self.len)
        })
    }

    // Only after a full capture or a verified restore. A new identity
    // prevents a reset from making a stale branch appear clean.
    pub(super) fn rebase(&self, stage: &Stage, updates: usize) -> Result<()> {
        self.baseline.take();
        let (offset, len) = self.extent(stage)?;
        // SAFETY: The registry pins this dedicated allocation and no
        // simulation or rendering task can run during the boundary.
        if unsafe { ResetWriteWatch(self.ptr().add(offset), len) } != 0 {
            return Err("pool write watch reset failed");
        }
        self.baseline
            .replace(Some((stage.watch_id.clone(), updates.saturating_sub(1))));
        Ok(())
    }

    pub(super) fn changes(&self, prior: &Stage, next: &Stage) -> Result<Vec<usize>> {
        let Some((id, remaining)) = self.baseline.take() else {
            return Err("pool write watch lost its checkpoint");
        };
        if !Arc::ptr_eq(&id, &prior.watch_id) {
            return Err("pool write watch lost its checkpoint");
        }
        // During catch-up a page written on an earlier tick is still a
        // candidate. Compare the union against the immediately preceding
        // snapshot, even if the page has since reverted. Reset only on the
        // final capture so the next live preflight sees a clean watch.
        let flags = if remaining == 0 {
            WRITE_WATCH_FLAG_RESET
        } else {
            0
        };
        let pages = self.query(flags, prior)?;
        self.baseline
            .replace(Some((next.watch_id.clone(), remaining.saturating_sub(1))));
        Ok(pages)
    }

    // Between capturing the live frame and preflight no game tasks
    // should have run. Query without resetting or consuming the watch.
    pub(super) fn untouched(&self, checkpoint: &Stage) -> bool {
        self.baseline
            .borrow()
            .as_ref()
            .is_some_and(|(id, remaining)| *remaining == 0 && Arc::ptr_eq(id, &checkpoint.watch_id))
            && self
                .query(0, checkpoint)
                .is_ok_and(|pages| pages.is_empty())
    }

    fn query(&self, flags: u32, stage: &Stage) -> Result<Vec<usize>> {
        let (start, len) = self.extent(stage)?;
        let mut pages = vec![0; len.div_ceil(PAGE)];
        let mut count = pages.len();
        let mut granularity = 0;
        // SAFETY: One output slot per page, including the partial tail.
        // When requested, reset atomically with the query. On error leave
        // the baseline invalid and fail the trial.
        let status = unsafe {
            GetWriteWatch(
                flags,
                self.ptr().add(start),
                len,
                pages.as_mut_ptr(),
                &mut count,
                &mut granularity,
            )
        };
        if status != 0 || count > pages.len() || granularity as usize != PAGE {
            return Err("unsupported pool write watch");
        }
        pages.truncate(count);
        for addr in &mut pages {
            let offset = addr.wrapping_sub(self.address);
            if !(start..start + len).contains(&offset) || !offset.is_multiple_of(PAGE) {
                return Err("invalid pool write location");
            }
            *addr = offset / PAGE;
        }
        Ok(pages)
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        // SAFETY: Only the matching release removes the registry owner.
        if unsafe { VirtualFree(self.ptr(), 0, MEM_RELEASE) } == 0 {
            std::process::abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checkpoint() -> Stage {
        Stage::empty(Round {
            address: 1,
            frame: 7,
            flags: layout::ROUND_ACTIVE,
            inputs: [0; 2],
        })
    }

    #[test]
    fn checkpoints_preserve_addresses_above_two_gib() {
        let mut stage = checkpoint();
        let address = 0xf000_0100usize;
        stage
            .insert(None, address, Kind::Core("world_1"), &[17; 0x78])
            .unwrap();
        let mut bytes = [0; 4];
        assert!(stage.read(address + 0x74, &mut bytes));
        assert_eq!(bytes, [17; 4]);
        assert!(!stage.read(address + 0x75, &mut bytes));
        assert!(!stage.read(address & 0x7fff_ffff, &mut bytes));
        assert!(
            stage
                .insert(None, usize::MAX - 1, Kind::Core("world_1"), &[0; 0x78])
                .is_err()
        );
    }

    #[test]
    fn registered_reader_stays_in_its_object() {
        let mut live = trial::Allocations::default();
        let mut data = [1, 2, 3, 4u8];
        // SAFETY: The stack buffer stays live until the registry is dropped.
        unsafe { live.register(data.as_mut_ptr(), data.len()) };
        let addr = data.as_ptr().addr();
        assert!(live.reader(addr, 3).is_err());
        assert!(live.reader(addr + 1, 4).is_err());
        let reader = live.reader(addr, 4).unwrap();
        let mut out = [0; 3];
        assert!(reader.read(addr + 1, &mut out));
        assert_eq!(out, [2, 3, 4]);
        for bad in [addr - 1, addr + 2, usize::MAX] {
            assert!(!reader.read(bad, &mut out));
        }
    }

    #[test]
    fn sprite_watch_tracks_only_the_saved_span_and_rewinds_its_baseline() {
        let pool = Pool::new(ANIMATION_LEN).unwrap();
        let mut first = checkpoint();
        let start = 7 * PAGE + 0x754;
        let end = start + 2 * PAGE;
        first
            .insert(
                None,
                pool.address + start,
                Kind::Core("sprites"),
                &[0; 2 * PAGE],
            )
            .unwrap();
        let mut next = checkpoint();
        next.regions = first.regions.clone();
        pool.rebase(&first, 1).unwrap();
        for offset in [0, start, end - 1, end + PAGE] {
            // SAFETY: All locations lie in this private mapping.
            unsafe { pool.ptr().add(offset).write_volatile(1) };
        }
        assert!(!pool.untouched(&first));
        let mut dirty = pool.changes(&first, &next).unwrap();
        dirty.sort_unstable();
        assert_eq!(dirty, [7, 9]);
        assert!(pool.untouched(&next));
        // SAFETY: This models the dispatcher restoring the original byte.
        unsafe { pool.ptr().add(start).write_volatile(0) };
        pool.rebase(&first, 1).unwrap();
        assert!(pool.untouched(&first));
        assert!(!pool.untouched(&next));
        // SAFETY: Simulate a different write on the corrected branch.
        unsafe { pool.ptr().add(start + PAGE).write_volatile(2) };
        assert_eq!(pool.changes(&first, &next).unwrap(), [8]);
    }

    #[test]
    fn replay_accumulates_writes_until_the_last_checkpoint() {
        let pool = Pool::new(0xff908).unwrap();
        let frames = [checkpoint(), checkpoint(), checkpoint(), checkpoint()];
        pool.rebase(&frames[0], 3).unwrap();
        // SAFETY: Both pages belong to this dedicated mapping.
        unsafe { pool.ptr().write_volatile(1) };
        assert_eq!(pool.changes(&frames[0], &frames[1]).unwrap(), [0]);
        assert!(!pool.untouched(&frames[1]));
        // SAFETY: The second page is inside the same mapping.
        unsafe { pool.ptr().add(PAGE).write_volatile(2) };
        let mut dirty = pool.changes(&frames[1], &frames[2]).unwrap();
        dirty.sort_unstable();
        assert_eq!(dirty, [0, 1]);
        // SAFETY: Revert the earlier change before the last checkpoint.
        unsafe { pool.ptr().write_volatile(0) };
        let mut dirty = pool.changes(&frames[2], &frames[3]).unwrap();
        dirty.sort_unstable();
        assert_eq!(dirty, [0, 1]);
        assert!(pool.untouched(&frames[3]));
        assert!(!pool.untouched(&frames[2]));
        assert!(pool.changes(&frames[3], &checkpoint()).unwrap().is_empty());
    }

    #[test]
    fn tracks_writes_including_tail_and_rejects_old_branch_at_same_frame() {
        let mut live = trial::Allocations::default();
        assert!(live.allocate_pool(ENEMY_LEN).is_none());
        for len in [0x815728, 0xff908, ANIMATION_LEN] {
            let ptr = live.allocate_pool(len).unwrap();
            let pool = &live.pools[&ptr.addr()];
            let first = checkpoint();
            let next = checkpoint();
            let other = checkpoint();
            pool.rebase(&first, 1).unwrap();
            assert!(pool.untouched(&first));
            assert!(!pool.untouched(&next));
            for offset in [0, PAGE - 1, PAGE, len - 1] {
                // SAFETY: All offsets are inside the owned live mapping.
                unsafe { ptr.add(offset).write_volatile(123) };
            }
            assert!(!pool.untouched(&first));
            let mut dirty = pool.changes(&first.clone(), &next).unwrap();
            dirty.sort_unstable();
            assert_eq!(dirty, [0, 1, (len - 1) / PAGE]);
            assert!(pool.changes(&next, &other).unwrap().is_empty());
            assert!(pool.changes(&first, &next).is_err());
            assert!(pool.changes(&other, &first).is_err());
            pool.rebase(&other, 1).unwrap();
            assert!(pool.changes(&other, &first).unwrap().is_empty());
            assert!(live.release_pool(ptr));
            assert!(!live.release_pool(ptr));
            assert_eq!(live.size(ptr.addr()), None);
        }
    }
}
