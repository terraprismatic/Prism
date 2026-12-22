//! Cache exact scope edges, never the collision answer. The stock polygon
//! routine emits edges in order and stops on a hit. Only a complete walk
//! can supply the geometry for a different laser segment.
use super::*;
use core::arch::{asm, naked_asm};
use std::cell::RefCell;

const POLYGON: usize = 0xd1e00;
const SEGMENT: usize = 0xd3ae0;
const MAX_EDGES: usize = 32;
type Line = [u32; 4];
type Shape = [u32; 5]; // center x/y, two alternating radii, initial angle

#[derive(Clone, Copy, PartialEq, Eq)]
struct Key {
    count: u32,
    shape: Shape,
    mxcsr: u32,
    control: u16,
}

impl Key {
    fn new(count: u32, shape: Shape) -> Self {
        let mut mxcsr = 0u32;
        let mut control = 0u16;
        // SAFETY: SSE2 is required by TH19. Only read FP control settings.
        unsafe {
            asm!("stmxcsr [{0}]", "fnstcw [{1}]", in(reg) &mut mxcsr, in(reg) &mut control,
                options(nostack, preserves_flags));
        }
        Self {
            count,
            shape,
            mxcsr: mxcsr & !0x3f,
            control,
        }
    }

    fn edges(self) -> Option<usize> {
        let n = self.count as usize;
        (1..=MAX_EDGES / 2).contains(&n).then(|| n * 2)
    }
}

#[derive(Default)]
struct Cache {
    key: Option<Key>,
    edges: [Line; MAX_EDGES],
    len: usize,
    recording: bool,
}

impl Cache {
    fn record(&mut self, edge: Line) {
        if self.recording {
            if let Some(slot) = self.edges.get_mut(self.len) {
                *slot = edge;
            }
            self.len += 1;
        }
    }

    fn lookup(&self, key: Key) -> Option<&[Line]> {
        if self.key != Some(key) || self.recording || self.len != key.edges()? {
            return None;
        }
        Some(&self.edges[..self.len])
    }
}

thread_local! {
    static CACHE: RefCell<Cache> = RefCell::new(Cache::default());
}

// Both v1.10c routines take the first line in XMM0..3, return AL,
// and expect caller cleanup. SEGMENT uses only four stack words but
// overwrites them, so pass a fresh copy each time. POLYGON also uses ECX.
#[unsafe(naked)]
unsafe extern "C" fn invoke(target: usize, count: u32, line: &Line, args: &Shape) -> u8 {
    naked_asm!(
        "mov eax, [esp + 4]",
        "mov ecx, [esp + 8]",
        "mov edx, [esp + 12]",
        "movss xmm0, [edx]",
        "movss xmm1, [edx + 4]",
        "movss xmm2, [edx + 8]",
        "movss xmm3, [edx + 12]",
        "mov edx, [esp + 16]",
        "push [edx + 16]",
        "push [edx + 12]",
        "push [edx + 8]",
        "push [edx + 4]",
        "push [edx]",
        "call eax",
        "add esp, 20",
        "ret",
    )
}

// 0xd203a is the only segment test in the stock polygon loop. Observe
// the exact rounded edge, restore the argument registers and tail-call
// the original routine with the original stack.
#[unsafe(naked)]
unsafe extern "C" fn observe_edge() {
    naked_asm!(
        "sub esp, 16",
        "movss [esp], xmm0", "movss [esp + 4], xmm1",
        "movss [esp + 8], xmm2", "movss [esp + 12], xmm3",
        "push esp", "call {}", "add esp, 4", "movss xmm0, [esp]", "movss xmm1, [esp + 4]",
        "movss xmm2, [esp + 8]", "movss xmm3, [esp + 12]",
        "add esp, 16", "jmp eax", sym remember,
    )
}

extern "C" fn remember(edge: &Line) -> usize {
    CACHE.with_borrow_mut(|cache| cache.record(*edge));
    lab_base() + SEGMENT
}

#[unsafe(naked)]
unsafe extern "C" fn query() {
    naked_asm!(
        "lea eax, [esp + 4]", "push eax", "sub esp, 16",
        "movss [esp], xmm0", "movss [esp + 4], xmm1",
        "movss [esp + 8], xmm2", "movss [esp + 12], xmm3",
        "push ecx", "call {}", "add esp, 24", "ret", sym check,
    )
}

extern "C" fn check(count: u32, x: u32, y: u32, u: u32, v: u32, shape: &Shape) -> u8 {
    let key = Key::new(count, *shape);
    let line = [x, y, u, v];
    let base = lab_base();
    let cached = CACHE.with_borrow(|cache| {
        let edges = cache.lookup(key)?;
        let args = [x, y, u, v, 0];
        // SAFETY: Verified segment call, same ordered arguments as 0xd203a.
        Some(
            edges
                .iter()
                .any(|edge| unsafe { invoke(base + SEGMENT, 0, edge, &args) != 0 })
                as u8,
        )
    });
    #[cfg(feature = "scope-audit")]
    if audit::ACTIVE.load(Ordering::Relaxed) {
        audit::observe(key, cached, &line);
    }
    if let Some(result) = cached {
        return result;
    }
    CACHE.with_borrow_mut(|cache| {
        cache.key = Some(key);
        cache.len = 0;
        cache.recording = key.edges().is_some();
    });
    // SAFETY: Original argument bits from one of the four verified calls.
    let result = unsafe { invoke(base + POLYGON, count, &line, shape) };
    CACHE.with_borrow_mut(|cache| cache.recording = false);
    result
}

pub(super) fn register(sites: &mut Vec<(layout::CallSite, *const ())>) {
    for rva in [0xd1b67usize, 0xd1bc6, 0xd1c25, 0xd1c80, 0xd203a] {
        let (target, handler, prefix) = if rva == 0xd203a {
            (
                SEGMENT,
                observe_edge as *const (),
                &[0x55, 0x8b, 0xec, 0x83, 0xec, 8],
            )
        } else {
            (
                POLYGON,
                query as *const (),
                &[0x55, 0x8b, 0xec, 0x83, 0xec, 0x50],
            )
        };
        let mut instruction = [0xe8, 0, 0, 0, 0];
        instruction[1..].copy_from_slice(&((target - rva - 5) as u32).to_le_bytes());
        sites.push((
            layout::CallSite {
                name: "scope_edge",
                rva,
                target,
                instruction,
                target_prefix: prefix,
            },
            handler,
        ));
    }
}

#[cfg(feature = "scope-audit")]
pub(super) mod audit;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_walk_and_overflow_never_supply_an_edge_list() {
        let key = Key::new(3, [0; 5]);
        let mut cache = Cache {
            key: Some(key),
            recording: true,
            ..Default::default()
        };
        for i in 0..5 {
            cache.record([i; 4]);
        }
        cache.recording = false;
        assert!(cache.lookup(key).is_none());
        cache.recording = true;
        cache.record([5; 4]);
        assert!(cache.lookup(key).is_none());
        cache.recording = false;
        assert_eq!(cache.lookup(key).unwrap()[5], [5; 4]);
        cache.recording = true;
        cache.record([6; 4]);
        cache.recording = false;
        assert!(cache.lookup(key).is_none());
        for count in [0, 17, u32::MAX] {
            assert!(Key::new(count, [0; 5]).edges().is_none());
        }
    }

    #[test]
    fn every_parameter_and_float_mode_is_part_of_the_key() {
        let key = Key::new(6, [0; 5]);
        let cache = Cache {
            key: Some(key),
            len: 12,
            ..Default::default()
        };
        assert!(cache.lookup(key).is_some());
        for i in 0..5 {
            let mut different = key;
            different.shape[i] = (-0.0f32).to_bits();
            assert!(cache.lookup(different).is_none());
        }
        assert!(
            cache
                .lookup(Key {
                    mxcsr: key.mxcsr ^ 0x2000,
                    ..key
                })
                .is_none()
        );
        assert!(
            cache
                .lookup(Key {
                    control: key.control ^ 0x400,
                    ..key
                })
                .is_none()
        );
        assert!(cache.lookup(Key { count: 5, ..key }).is_none());
    }
}
