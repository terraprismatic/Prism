//! Trial-only outer enemies. Native children keep their own lifetimes.
use super::{ENEMY_LEN, Result, trial::Allocations};
use std::cell::UnsafeCell;

#[repr(align(16))]
struct Slot(UnsafeCell<[u8; ENEMY_LEN]>);

#[derive(Default)]
pub(crate) struct Arena {
    slots: Box<[Slot]>,
    owners: Vec<Option<u64>>,
    ready: Vec<usize>,
    // Immediate and bulk frees can still be inside native callbacks.
    withheld: Vec<usize>,
}

impl Arena {
    pub(crate) fn configure(&mut self, capacity: usize) -> bool {
        if !(1..=512).contains(&capacity) || !self.slots.is_empty() {
            return false;
        }
        self.slots = (0..capacity)
            .map(|_| Slot(UnsafeCell::new([0; ENEMY_LEN])))
            .collect();
        self.owners = vec![None; capacity];
        self.ready = (0..capacity).rev().collect();
        true
    }

    #[cfg(feature = "trial-replay")]
    pub(crate) fn capacity(&self) -> usize {
        self.slots.len()
    }

    pub(crate) fn contains(&self, addr: usize) -> bool {
        self.slots.as_ptr_range().start.addr() <= addr
            && addr < self.slots.as_ptr_range().end.addr()
    }

    pub(crate) fn index(&self, addr: usize) -> Option<usize> {
        let offset = addr.checked_sub(self.slots.as_ptr().addr())?;
        let stride = size_of::<Slot>();
        (offset.is_multiple_of(stride) && offset / stride < self.slots.len())
            .then_some(offset / stride)
    }

    pub(super) fn rebind(&mut self, addr: usize, old: u64, new: u64) -> Option<()> {
        if self.contains(addr) {
            let index = self.index(addr)?;
            if self.owners[index] != Some(old) {
                return None;
            }
            self.owners[index] = Some(new);
        }
        Some(())
    }

    pub(crate) fn after_reset(&mut self) {
        self.ready.append(&mut self.withheld);
    }
}

impl Allocations {
    pub(crate) fn allocate_enemy(&mut self) -> Option<*mut u8> {
        let index = self.enemy.ready.pop()?;
        let ptr = self.enemy.slots[index].0.get().cast::<u8>();
        assert!(self.enemy.owners[index].is_none() && self.born(ptr.addr()).is_none());
        // SAFETY: only fresh or fully retired slots enter ready. The box never moves.
        unsafe {
            ptr.write_bytes(0, ENEMY_LEN);
            self.register(ptr, ENEMY_LEN);
        }
        self.enemy.owners[index] = Some(self.sequence());
        Some(ptr)
    }

    pub(crate) fn enemy_owner(&self, addr: usize) -> Result<Option<usize>> {
        if !self.enemy.contains(addr) {
            return Ok(None);
        }
        let index = self.enemy.index(addr).ok_or("interior enemy free")?;
        let serial = self.enemy.owners[index].ok_or("duplicate enemy arena release")?;
        if self.born(addr) != Some(serial)
            || self.size(addr) != Some(ENEMY_LEN)
            || self.is_array(addr)
        {
            return Err("stale enemy arena generation");
        }
        Ok(Some(index))
    }

    pub(crate) fn retire_enemy(&mut self, addr: usize, collected: bool, bulk: bool) -> Result<()> {
        let index = self
            .enemy_owner(addr)?
            .ok_or("foreign enemy arena release")?;
        if bulk {
            self.forget_bulk_enemy(addr);
        } else {
            self.remove(addr as *mut u8);
        }
        self.enemy.owners[index] = None;
        if collected {
            self.enemy.ready.push(index);
        } else {
            self.enemy.withheld.push(index);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enemy_slots_wait_for_reset_and_validate_generations() {
        let mut live = Allocations::default();
        assert!(!live.enemy.configure(513));
        assert!(live.enemy.configure(1));
        let ptr = live.allocate_enemy().unwrap();
        let addr = ptr.addr();
        assert_eq!(addr % 16, 0);
        assert!(live.enemy_owner(addr + 1).is_err());
        assert_eq!(live.enemy_owner(0), Ok(None));
        assert!(live.allocate_enemy().is_none());
        let serial = live.sequence();
        assert_eq!(live.reconstruct(addr, ENEMY_LEN, serial), Some(serial + 1));
        assert!(live.reconstruct(addr, ENEMY_LEN, serial).is_none());
        unsafe { ptr.write_bytes(0xab, ENEMY_LEN) };
        live.retire_enemy(addr, false, true).unwrap();
        assert_eq!(live.sequence(), serial + 1);
        assert!(live.retire_enemy(addr, false, true).is_err());
        assert!(live.allocate_enemy().is_none());
        live.enemy.after_reset();
        assert_eq!(live.allocate_enemy(), Some(ptr));
        assert!(
            unsafe { std::slice::from_raw_parts(ptr, ENEMY_LEN) }
                .iter()
                .all(|&v| v == 0)
        );
        unsafe { live.register(ptr, ENEMY_LEN) };
        assert!(live.retire_enemy(addr, true, false).is_err());
    }
}
