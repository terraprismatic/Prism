//! Trial-only storage for priority 27 overflow. Slots stay at fixed addresses
//! across corrections. Only the spawn tape can reconstruct a rejected birth.
use std::cell::UnsafeCell;

pub(crate) const LEN: usize = 0xc8;
const CAPACITY: usize = 512;

#[repr(align(16))]
struct Slot(UnsafeCell<[u8; LEN]>);

#[derive(Default)]
pub(crate) struct Arena {
    slots: Box<[Slot]>,
    next: usize,
    ready: Vec<usize>,
}

impl Arena {
    pub(crate) fn allocate(&mut self) -> Option<*mut u8> {
        if self.slots.is_empty() {
            self.slots = (0..CAPACITY)
                .map(|_| Slot(UnsafeCell::new([0; LEN])))
                .collect();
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

    // Never recycle immediate frees: a caller can still be unwinding from
    // the retirement callback. Bounded exhaustion falls back to native storage.
    pub(super) fn collected(&mut self, index: usize) {
        self.ready.push(index);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
