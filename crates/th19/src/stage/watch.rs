//! Dirty pages for the two large, fixed-size projectile managers per side.
//! Only the local network lab owns these allocations. Never reset a watch
//! on a shared heap page, a sprite subrange or another allocator's memory.
use super::*;
use std::cell::RefCell;
use std::sync::Arc;

const MEM_COMMIT: u32 = 0x1000;
const MEM_RESERVE: u32 = 0x2000;
const MEM_RELEASE: u32 = 0x8000;
const MEM_WRITE_WATCH: u32 = 0x200000;
const PAGE_READWRITE: u32 = 4;
const WRITE_WATCH_FLAG_RESET: u32 = 1;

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
    baseline: RefCell<Option<Arc<()>>>,
}

pub(crate) fn supported(len: usize) -> bool {
    MANAGERS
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

    // Only after a full capture or a verified restore. A new identity
    // prevents a reset from making a stale branch appear clean.
    pub(super) fn rebase(&self, stage: &Stage) -> Result<()> {
        self.baseline.take();
        // SAFETY: The registry pins this dedicated allocation and no
        // simulation or rendering task can run during the boundary.
        if unsafe { ResetWriteWatch(self.ptr(), self.len) } != 0 {
            return Err("pool write watch reset failed");
        }
        self.baseline.replace(Some(stage.watch_id.clone()));
        Ok(())
    }

    pub(super) fn changes(&self, prior: &Stage, next: &Stage) -> Result<Vec<usize>> {
        if !self
            .baseline
            .take()
            .is_some_and(|id| Arc::ptr_eq(&id, &prior.watch_id))
        {
            return Err("pool write watch lost its checkpoint");
        }
        let pages = self.query(WRITE_WATCH_FLAG_RESET)?;
        self.baseline.replace(Some(next.watch_id.clone()));
        Ok(pages)
    }

    // Between capturing the live frame and preflight no game tasks
    // should have run. Query without resetting or consuming the watch.
    pub(super) fn untouched(&self, checkpoint: &Stage) -> bool {
        self.baseline
            .borrow()
            .as_ref()
            .is_some_and(|id| Arc::ptr_eq(id, &checkpoint.watch_id))
            && self.query(0).is_ok_and(|pages| pages.is_empty())
    }

    fn query(&self, flags: u32) -> Result<Vec<usize>> {
        let mut pages = vec![0; self.len.div_ceil(PAGE)];
        let mut count = pages.len();
        let mut granularity = 0;
        // SAFETY: One output slot per page, including the partial tail.
        // Reset in the same operation as the query. On any error leave
        // the baseline invalid and fail the trial.
        let status = unsafe {
            GetWriteWatch(
                flags,
                self.ptr(),
                self.len,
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
            if offset >= self.len || !offset.is_multiple_of(PAGE) {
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
    fn tracks_writes_including_tail_and_rejects_old_branch_at_same_frame() {
        let mut live = trial::Allocations::default();
        assert!(live.allocate_pool(ENEMY_LEN).is_none());
        for len in [0x815728, 0xff908] {
            let ptr = live.allocate_pool(len).unwrap();
            let pool = &live.pools[&ptr.addr()];
            let first = checkpoint();
            let next = checkpoint();
            let other = checkpoint();
            pool.rebase(&first).unwrap();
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
            pool.rebase(&other).unwrap();
            assert!(pool.changes(&other, &first).unwrap().is_empty());
            assert!(live.release_pool(ptr));
            assert!(!live.release_pool(ptr));
            assert_eq!(live.size(ptr.addr()), None);
        }
    }
}
