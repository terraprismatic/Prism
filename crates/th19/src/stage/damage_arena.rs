//! Trial-only storage for priority 27 overflow. Slots stay at fixed addresses
//! across corrections. Only the spawn tape can reconstruct a rejected birth.
use std::cell::UnsafeCell;
use std::collections::BTreeMap;

pub(crate) const LEN: usize = 0xc8;
const CAPACITY: usize = 512;

#[repr(align(16))]
struct Slot(UnsafeCell<[u8; LEN]>);

#[derive(Default)]
pub(crate) struct Immediate {
    pub(crate) serial: u64,
    pub(crate) timer_returned: bool,
}

#[derive(Default)]
pub(crate) struct Arena {
    slots: Box<[Slot]>,
    next: usize,
    ready: Vec<usize>,
    pub(crate) immediate: BTreeMap<usize, Immediate>,
}

impl Arena {
    pub(crate) fn configure(&mut self, capacity: usize) -> bool {
        if !(1..=CAPACITY).contains(&capacity) || !self.slots.is_empty() {
            return false;
        }
        self.slots = (0..capacity)
            .map(|_| Slot(UnsafeCell::new([0; LEN])))
            .collect();
        true
    }

    pub(crate) fn capacity(&self) -> usize {
        self.slots.len()
    }

    pub(super) fn occupancy(&self) -> (usize, usize) {
        (self.next, self.ready.len())
    }

    pub(crate) fn allocate(&mut self) -> Option<*mut u8> {
        if self.slots.is_empty() {
            self.configure(CAPACITY);
        }
        let index = if let Some(index) = self.ready.pop() {
            index
        } else {
            self.slots.get(self.next)?;
            self.next += 1;
            self.next - 1
        };
        let ptr = self.slots[index].0.get();
        // SAFETY: fresh slot or released after the last reference left history.
        unsafe { ptr.write([0; LEN]) };
        Some(ptr.cast())
    }

    pub(crate) fn index(&self, addr: usize) -> Option<usize> {
        let offset = addr.checked_sub(self.slots.as_ptr().addr())?;
        let stride = size_of::<Slot>();
        (offset.is_multiple_of(stride) && offset / stride < self.next).then_some(offset / stride)
    }

    pub(super) fn is_ready(&self, index: usize) -> bool {
        self.ready.contains(&index)
    }

    // A free can occur inside the native retirement callback. Only the later
    // teardown pass may make a positively identified timer slot available.
    pub(crate) fn withhold(&mut self, addr: usize, serial: u64) {
        self.immediate.insert(
            addr,
            Immediate {
                serial,
                timer_returned: false,
            },
        );
    }

    pub(crate) fn timer_returned(&mut self, addr: usize, serial: u64) {
        if let Some(item) = self.immediate.get_mut(&addr)
            && item.serial == serial
        {
            item.timer_returned = true;
        }
    }
    pub(super) fn collected(&mut self, index: usize) {
        self.ready.push(index);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trial_limits_are_fixed_and_exhaustion_does_not_move_slots() {
        for capacity in [1, 4, 8, 10, 16, 32, CAPACITY] {
            let mut arena = Arena::default();
            assert!(!arena.configure(0));
            assert!(!arena.configure(CAPACITY + 1));
            assert!(arena.configure(capacity));
            let first = arena.allocate().unwrap();
            assert!(!arena.configure(CAPACITY));
            for _ in 1..capacity {
                assert!(arena.allocate().is_some());
            }
            assert!(arena.allocate().is_none());
            assert_eq!(arena.capacity(), capacity);
            arena.collected(0);
            assert_eq!(arena.allocate(), Some(first));
            assert!(arena.allocate().is_none());
        }
    }

    #[test]
    fn slots_are_aligned_bounded_and_cleared_only_on_reuse() {
        let mut arena = Arena::default();
        let first = arena.allocate().unwrap();
        assert_eq!(first.addr() % 16, 0);
        assert_eq!(arena.index(first.addr() + 1), None);
        // SAFETY: the test owns every live slot and keeps the arena alive.
        unsafe { first.write_bytes(0xab, LEN) };
        for i in 1..CAPACITY {
            let next = arena.allocate().unwrap();
            assert_eq!(arena.index(next.addr()), Some(i));
        }
        assert!(arena.allocate().is_none());
        assert_eq!(unsafe { first.read() }, 0xab);
        arena.collected(0);
        assert_eq!(arena.allocate(), Some(first));
        assert_eq!(unsafe { first.cast::<[u8; LEN]>().read() }, [0; LEN]);
        assert!(arena.allocate().is_none());
    }
}
