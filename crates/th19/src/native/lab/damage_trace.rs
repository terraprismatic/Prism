//! Opt-in local replay attribution for priority 27 damage records.
use super::*;
use crate::observe::word;

const CREATE: usize = 0x11eac0;
const RETIRE: usize = 0x120320;
pub(crate) static ENABLED: AtomicBool = AtomicBool::new(false);

pub(super) fn install(sites: &mut Vec<(layout::CallSite, *const ())>) {
    if std::env::var_os("PRISM_TRIAL_REPLAY").is_none()
        || std::env::var_os("PRISM_DAMAGE_TRACE").is_none()
    {
        return;
    }
    ENABLED.store(true, std::sync::atomic::Ordering::Relaxed);
    let mut add = |rva: usize, target: usize, hook: *const ()| {
        let mut instruction = [0xe8; 5];
        instruction[1..].copy_from_slice(&(target as i32 - rva as i32 - 5).to_le_bytes());
        let (name, target_prefix) = if target == CREATE {
            ("damage_create", &[0x55, 0x8b, 0xec, 0x6a, 0xff, 0x68])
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
    hooks!(
        CREATE, create, 0x11f339, 0x11f4f9, 0x11f6b9, 0x11f879, 0x120109
    );
    hooks!(
        RETIRE, retire, 0x1434e, 0x11c86e, 0x11fb94, 0x11ff07, 0x120799, 0x140521, 0x14a8da,
        0x14c3da, 0x14c71a, 0x14cca8, 0x14d917, 0x14f068, 0x14fc47
    );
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
    let slot = unsafe { original(manager) };
    if slot != 0 {
        report(
            json!({"event":"damage_birth","frame":frame(base),"site":SITE,
            "return_rva":pc.checked_sub(base),"id":word(&LocalMemory,slot+0x90)}),
        );
    }
    slot
}

unsafe extern "thiscall" fn retire<const SITE: usize>(slot: usize) {
    let base = lab_base();
    if let Some(id) = word(&LocalMemory, slot + 0x90).filter(|v| v & 0x1000000 != 0) {
        report(
            json!({"event":"damage_retire","frame":frame(base),"site":SITE,
            "id":id,"callback":word(&LocalMemory,slot+0xb8)}),
        );
    }
    // SAFETY: 120320 takes the record in ECX and may free it before returning.
    let original: unsafe extern "thiscall" fn(usize) =
        unsafe { std::mem::transmute(base + RETIRE) };
    unsafe { original(slot) }
}
