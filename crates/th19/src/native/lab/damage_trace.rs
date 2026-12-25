//! Opt-in local replay attribution for priority 27 damage records.
use super::*;
use crate::observe::word;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;

const CREATE: usize = 0x11eac0;
const RETIRE: usize = 0x120320;
const COLLISION: usize = 0x11e670;
const TEST_SITE: usize = 0x1205ac;
pub(crate) static ENABLED: AtomicBool = AtomicBool::new(false);
static ARENA: AtomicBool = AtomicBool::new(false);
static TIMERS: AtomicBool = AtomicBool::new(false);
thread_local! {
    pub(in crate::native) static CREATING: Cell<bool> = const { Cell::new(false) };
    static REMATCH: Cell<bool> = const { Cell::new(false) };
    // Arena address -> (allocation generation, damage ID, native frame).
    static VICTORY_BIRTHS: RefCell<HashMap<usize, (u64, u32, u32)>> = RefCell::default();
}

pub(super) fn configure_arena(registry: &Mutex<Allocations>) -> bool {
    if !ARENA.load(Ordering::Relaxed) {
        return true;
    }
    let Some(value) = std::env::var_os("PRISM_DAMAGE_CAPACITY") else {
        return true;
    };
    let capacity = value.to_str().and_then(|text| text.parse::<usize>().ok());
    if let Some(limit) = capacity
        && let Ok(mut live) = registry.lock()
        && live.damage.configure(limit)
    {
        return true;
    }
    report(json!({"event":"invalid_damage_capacity","capacity":capacity}));
    false
}

pub(super) fn install(sites: &mut Vec<(layout::CallSite, *const ())>) {
    if std::env::var_os("PRISM_TRIAL_REPLAY").is_none()
        || std::env::var_os("PRISM_DAMAGE_TRACE").is_none()
    {
        return;
    }
    ENABLED.store(true, Ordering::Relaxed);
    ARENA.store(
        std::env::var_os("PRISM_DAMAGE_ARENA").as_deref() == Some(std::ffi::OsStr::new("1")),
        Ordering::Relaxed,
    );
    TIMERS.store(
        std::env::var_os("PRISM_DAMAGE_TIMERS").as_deref() == Some(std::ffi::OsStr::new("1")),
        Ordering::Relaxed,
    );
    let mut add = |rva: usize, target: usize, hook: *const ()| {
        let mut instruction = [0xe8; 5];
        instruction[1..].copy_from_slice(&(target as i32 - rva as i32 - 5).to_le_bytes());
        let (name, target_prefix) = if target == CREATE {
            ("damage_create", &[0x55, 0x8b, 0xec, 0x6a, 0xff, 0x68])
        } else if target == COLLISION {
            ("damage_collision", &[0x55, 0x8b, 0xec, 0x8b, 0x41, 0x14])
        } else {
            ("damage_retire", &[0x55, 0x8b, 0xec, 0x83, 0xec, 0x0c])
        };
        sites.push((
            layout::CallSite {
                name,
                rva,
                instruction,
                target,
                target_prefix,
            },
            hook,
        ));
    };
    macro_rules! hooks {
        ($target:expr, $hook:ident, $($site:literal),+) => {
            $(add($site, $target, $hook::<$site> as *const ());)+
        }
    }
    add(0x2d9f5, CREATE, inline_create as *const ());
    if std::env::var_os("PRISM_DAMAGE_COLLISION").is_some() {
        add(TEST_SITE, COLLISION, collision as *const ());
    }
    hooks!(
        CREATE, create, 0x11f339, 0x11f4f9, 0x11f6b9, 0x11f879, 0x120109
    );
    hooks!(
        RETIRE, retire, 0x1434e, 0x11c86e, 0x11fb94, 0x11ff07, 0x120799, 0x140521, 0x14a8da,
        0x14c3da, 0x14c71a, 0x14cca8, 0x14d917, 0x14f068, 0x14fc47
    );
}

// 1205AC passes the record in ECX and the target angle in XMM3.
// Derive the original target from the verified call's return PC. Tail-call
// for ordinary records. For heap shots pass copies of the three stack
// arguments (callee cleanup), then observe AL before 1205B1 tests it.
#[unsafe(naked)]
unsafe extern "C" fn collision() {
    core::arch::naked_asm!(
        "mov eax, [esp]",
        "sub eax, {delta}",
        "test dword ptr [ecx + 0x90], 0x1000000",
        "jz 2f",
        "cmp dword ptr [ecx + 0xb8], 1",
        "jne 2f",
        "push dword ptr [esp + 12]",
        "push dword ptr [esp + 12]",
        "push dword ptr [esp + 12]",
        "call eax",
        "movzx eax, al",
        "push eax",
        "push ebx",
        "push esi",
        "call {observe}",
        "add esp, 12",
        "ret 12",
        "2: jmp eax",
        delta = const TEST_SITE + 5 - COLLISION,
        observe = sym observe_collision,
    );
}

extern "C" fn observe_collision(slot: usize, collector: usize, hit: u32) -> u32 {
    // ESI still points to the live record. EBX is the collector's argument
    // frame. Read only values, never write native pointers to the log.
    let read = |addr| word(&LocalMemory, addr);
    let pair = |addr: usize| {
        [
            read(addr).map(f32::from_bits),
            read(addr + 4).map(f32::from_bits),
        ]
    };
    let vector = |offset| {
        read(collector + offset)
            .filter(|v| *v != 0)
            .map(|p| pair(p as usize))
    };
    report(json!({"event":"damage_collision","frame":frame(lab_base()),
        "id":read(slot+0x90),"hit":hit != 0,"target":read(collector+0x20),
        "preview":read(collector+0x1c),"position":pair(slot+0x34),
        "size":pair(slot+0x2c),"target_position":vector(8),"extents":vector(12),
        "radius":read(collector+0x10).map(f32::from_bits)}));
    hit
}

// All five constructors establish an EBP frame before calling 11EAC0.
// Pass their caller's return PC in EDX, preserving the manager in ECX.
#[unsafe(naked)]
unsafe extern "thiscall" fn create<const SITE: usize>(manager: usize) -> usize {
    core::arch::naked_asm!("mov edx, [ebp + 4]", "jmp {}", sym birth::<SITE>);
}

unsafe extern "thiscall" fn inline_create(manager: usize) -> usize {
    unsafe { birth::<0x2d9f5>(manager, 0) }
}

fn frame(base: usize) -> Option<u32> {
    let root = word(&LocalMemory, base + layout::ROUND_ROOT).filter(|v| *v != 0)?;
    word(&LocalMemory, root as usize + layout::ROUND_FRAME)
}

unsafe extern "fastcall" fn birth<const SITE: usize>(manager: usize, pc: usize) -> usize {
    let base = lab_base();
    // SAFETY: 11EAC0 takes only ECX and returns the initialized slot in EAX.
    let original: unsafe extern "thiscall" fn(usize) -> usize =
        unsafe { std::mem::transmute(base + CREATE) };
    // The checked 11EAC0 routine has one scalar allocation, at 11EBBB.
    let previous = CREATING.replace(ARENA.load(Ordering::Relaxed) && network_lab());
    let stress = REMATCH.get()
        && SITE == 0x120109
        && pc.checked_sub(base) == Some(0x11cd79)
        && !crate::stage::replay::network::between_rounds()
        && matches!(frame(base), Some(320..=470));
    let slot = if stress {
        // 11EAE8 reads the inline free head once. The empty branch touches
        // only the active list. Restore the head before the caller resumes;
        // the same frame predicate applies to every correction and audit.
        let head = (manager + 0x6440) as *mut u32;
        // SAFETY: verified priority 27 manager, exclusively on the dispatch
        // thread. 11EAC0 makes no gameplay callbacks on its heap path.
        unsafe {
            let saved = head.replace(0);
            let result = original(manager);
            head.write(saved);
            result
        }
    } else {
        unsafe { original(manager) }
    };
    CREATING.set(previous);
    if slot != 0 {
        let id = word(&LocalMemory, slot + 0x90);
        let born_frame = frame(base);
        let mut event = json!({"event":"damage_birth","frame":born_frame,"site":SITE,
            "return_rva":pc.checked_sub(base),"id":id});
        if stress {
            event["rematch_stress"] = json!(true);
        }
        // A replay may reconstruct the same logical ID in different storage.
        if id.is_some_and(|id| id & 0x1000000 != 0)
            && let Some(registry) = TRACKED.get()
            && let Ok(live) = registry.try_lock()
        {
            event["serial"] = json!(live.born(slot));
            event["size"] = json!(live.size(slot));
            if ARENA.load(Ordering::Relaxed) {
                event["arena_slot"] = json!(live.damage.index(slot));
                event["arena_capacity"] = json!(live.damage.capacity());
                if TIMERS.load(Ordering::Relaxed)
                    && pc.checked_sub(base) == Some(0x11cd79)
                    && crate::stage::replay::network::between_rounds()
                    && live.damage.index(slot).is_some()
                    && let (Some(serial), Some(id), Some(frame)) = (live.born(slot), id, born_frame)
                {
                    VICTORY_BIRTHS
                        .with_borrow_mut(|births| births.insert(slot, (serial, id, frame)));
                }
            }
        }
        report(event);
    }
    slot
}

#[derive(Clone, Copy)]
struct Pending {
    slot: usize,
    id: u32,
    serial: Option<u64>,
    arena: Option<bool>,
    decision: &'static str,
}

thread_local! {
    static CURRENT: Cell<Option<Pending>> = const { Cell::new(None) };
    static HELD: RefCell<HashMap<usize, Pending>> = RefCell::default();
}

// 120320 clears +90 before calling prism_free. Match only that record,
// without trying to recover its ID from the cleared or released bytes.
pub(in crate::native) fn decision(slot: usize, live: &Allocations, deferred: bool) {
    let Some(mut item) = CURRENT.get().filter(|p| p.slot == slot) else {
        // A correction can undo a retirement and recycle its slot for
        // another kind of object. Never attribute that object's free
        // to a damage retirement on the rejected branch.
        HELD.with_borrow_mut(|held| held.remove(&slot));
        return;
    };
    item.serial = live.born(slot);
    item.arena = Some(live.damage.index(slot).is_some());
    item.decision = if deferred { "deferred" } else { "immediate" };
    CURRENT.set(Some(item));
    HELD.with_borrow_mut(|held| {
        if deferred {
            held.insert(slot, item);
        } else {
            held.remove(&slot);
        }
    });
}

pub(in crate::native) fn end_victory(round: u8) {
    VICTORY_BIRTHS.with_borrow_mut(HashMap::clear);
    REMATCH.set(
        round == 1
            && ENABLED.load(Ordering::Relaxed)
            && network_lab()
            && std::env::var_os("PRISM_DAMAGE_REMATCH").as_deref()
                == Some(std::ffi::OsStr::new("1")),
    );
}

// A rejected branch can leave diagnostic attribution, not a pending native free.
pub(in crate::native) fn forget_rejected(slot: usize) {
    HELD.with_borrow_mut(|held| held.remove(&slot));
}

pub(in crate::native) fn releasing(slot: usize, arena: bool) {
    if let Some(item) = HELD.with_borrow_mut(|held| held.remove(&slot)) {
        report(json!({"event":"damage_release","frame":frame(lab_base()),
            "id":item.id,"serial":item.serial,"arena":arena}));
    }
}

#[test]
fn later_unrelated_free_cancels_rejected_damage_attribution() {
    let mut live = Allocations::default();
    let mut data = [0u8; 0xc8];
    let ptr = data.as_mut_ptr();
    let slot = ptr.addr();
    // SAFETY: The buffer remains live through both simulated releases.
    unsafe { live.register(ptr, data.len()) };
    CURRENT.set(Some(Pending {
        arena: None,
        slot,
        id: 0x1014298,
        serial: None,
        decision: "unobserved",
    }));
    decision(slot, &live, true);
    let item = CURRENT.take().unwrap();
    assert_eq!(item.decision, "deferred");
    assert_eq!(item.serial, live.born(slot));
    assert!(HELD.with_borrow(|held| held.contains_key(&slot)));
    decision(slot, &live, true);
    assert!(HELD.with_borrow(|held| held.is_empty()));
    live.remove(ptr);
}

unsafe extern "thiscall" fn retire<const SITE: usize>(slot: usize) {
    let base = lab_base();
    // SAFETY: 120320 takes the record in ECX and may free it before returning.
    let original: unsafe extern "thiscall" fn(usize) =
        unsafe { std::mem::transmute(base + RETIRE) };
    let Some(id) = word(&LocalMemory, slot + 0x90).filter(|v| *v != 0) else {
        return unsafe { original(slot) };
    };
    let callback = word(&LocalMemory, slot + 0xb8);
    if id & 0x1000000 == 0 {
        // Inline records never enter the allocator. Preserve the path so
        // births missing from the next capture can be distinguished from hits.
        report(json!({"event":"damage_inline_retire","frame":frame(base),
            "site":SITE,"id":id,"callback":callback}));
        return unsafe { original(slot) };
    }
    let previous = CURRENT.replace(Some(Pending {
        arena: None,
        slot,
        id,
        serial: None,
        decision: "unobserved",
    }));
    unsafe { original(slot) };
    if let Some(item) = CURRENT.replace(previous) {
        let retired_frame = frame(base);
        if item.arena == Some(true)
            && TIMERS.load(Ordering::Relaxed)
            && let Some((serial, born_id, born_frame)) =
                VICTORY_BIRTHS.with_borrow_mut(|births| births.remove(&slot))
            && SITE == 0x11fb94
            && callback == Some(0)
            && item.decision == "immediate"
            && item.serial == Some(serial)
            && id == born_id
            && retired_frame.is_some_and(|now| now > born_frame)
            && crate::stage::replay::network::between_rounds()
            && let Some(registry) = TRACKED.get()
            && let Ok(mut live) = registry.lock()
        {
            live.damage.timer_returned(slot, serial);
        }
        report(
            json!({"event":"damage_retire","frame":retired_frame,"site":SITE,
            "id":id,"callback":callback,"decision":item.decision,"serial":item.serial,"arena":item.arena}),
        );
    }
}
