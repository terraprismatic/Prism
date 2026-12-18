//! Steam v1.10c bomb shake. Native task insertion and deletion cannot
//! be rewound by restoring a pointer into the dispatcher. Keep the two
//! effect records in the checkpoint instead. Forward reference runs
//! still use the original allocator and priority 24 scheduler.
use super::*;
use std::cell::UnsafeCell;

type Slot = [u32; 0x48 / 4];
type Slots = [Slot; 2];
thread_local! {
    static ACTIVE: UnsafeCell<Slots> = const { UnsafeCell::new([[0;18];2]) };
}

pub(crate) fn enabled() -> bool {
    crate::native::network_lab() && !crate::native::duel_recording()
}

pub(super) fn capture(
    stage: &mut Stage,
    prior: Option<&Stage>,
    memory: &impl GameMemory,
) -> Result<()> {
    let address = ACTIVE.with(|s| s.get().addr());
    let mut data = [0; size_of::<Slots>()];
    if !memory.read(address, &mut data) {
        return Err("missing bomb shake storage");
    }
    stage.insert(prior, address, Kind::Core("bomb_shake"), &data)
}

// Only the verified background constructor at 0xed2fc calls this shim.
pub(crate) unsafe extern "stdcall" fn register(original: usize) -> usize {
    let base = crate::native::lab_base();
    if original != base + 0xec1d0 {
        end(Err("unexpected background callback"));
    }
    // SAFETY: The constructor pops its single stack argument at 0xd5afa.
    unsafe {
        let create = std::mem::transmute::<usize, unsafe extern "stdcall" fn(usize) -> usize>(
            base + 0xd5a60,
        );
        create(background as *const () as usize)
    }
}

// Both verified sites request type 1 for 15 ticks, ignore the return
// value and pop five stack arguments. The third argument is unused.
pub(crate) extern "C" fn start(from: u32, to: u32, _unused: u32, layer: u32, side: u32) {
    if (from, to, layer) != (6, 6, 0x67) || side > 1 {
        end(Err("unsupported bomb shake"));
    }
    ACTIVE.with(|data| {
        // SAFETY: Only the dispatcher thread owns these records. Neither
        // a capture nor a restore can run during this callback.
        let slots = unsafe { &mut *data.get() };
        let Some(s) = slots.iter_mut().find(|s| s[7] == 0) else {
            end(Err("too many overlapping bomb shakes"))
        };
        // 0xb9e77 initializes the timer at +0x30. The original callback
        // reads only that timer, duration, amplitudes and side.
        s[7] = 15;
        s[8] = from;
        s[9] = to;
        s[12] = u32::MAX;
        s[16] = 1;
        s[17] = side;
    });
}

pub(crate) unsafe extern "C" fn background(owner: usize) -> i32 {
    let base = crate::native::lab_base();
    type Callback = unsafe extern "C" fn(usize) -> i32;
    // SAFETY: Both targets are fixed original update callbacks in the
    // checked Steam image. The first gets its original task owner.
    let result = unsafe { std::mem::transmute::<usize, Callback>(base + 0xec1d0)(owner) };
    if result != 1 {
        return result;
    }
    ACTIVE.with(|data| {
        // SAFETY: The native shake update consumes a synchronous 0x48-byte
        // record and never retains it. It draws twice from the secondary
        // stream on active ticks. Code 7 normally removes the task.
        unsafe {
            let update = std::mem::transmute::<usize, Callback>(base + 0xba250);
            let slots = &mut *data.get();
            for s in slots.iter_mut() {
                if s[7] == 0 {
                    continue;
                }
                match update(s.as_mut_ptr() as usize) {
                    1 => (),
                    7 => s.fill(0),
                    _ => end(Err("unexpected bomb shake result")),
                }
            }
            if slots[0][7] == 0 {
                slots.swap(0, 1);
            }
        }
    });
    result
}
