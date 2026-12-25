//! Isolate the synchronous rematch loading child. Only replay builds sample the handoff.
use super::*;
use crate::observe::word;
use std::cell::Cell;
#[cfg(feature = "trial-replay")]
pub(super) mod experiment;

thread_local! {
    static ROUTE: Cell<bool> = const { Cell::new(false) };
    #[cfg(feature = "trial-replay")]
    static DRAWS: Cell<u32> = const { Cell::new(0) };
    // Object fields read by 2540: current state, modulus for the result, mirror.
    static PRIVATE: Cell<[u32;6]> = const { Cell::new([0, 1, 0, 0, 0xffff00, 1]) };
}

pub(super) fn install_rng(sites: &mut Vec<(layout::CallSite, *const ())>) {
    for (rva, instruction) in [
        (0x4bdc, [0xe8, 0x5f, 0xd9, 0xff, 0xff]),
        (0x4c9c, [0xe8, 0x9f, 0xd8, 0xff, 0xff]),
    ] {
        sites.push((
            layout::CallSite {
                name: "loading_float_rng",
                rva,
                instruction,
                target: 0x2540,
                target_prefix: &[0x55, 0x8b, 0xec, 0x83, 0xec, 0x24],
            },
            draw as *const (),
        ));
    }
}

type Draw = unsafe extern "thiscall" fn(usize) -> u32;
const STREAM_B: usize = 0x1c6638;

fn original_draw(base: usize) -> Draw {
    // SAFETY: Both verified calls pass only ECX. 2540 synchronously reads
    // and writes fields within the six-word object and retains no pointer.
    unsafe { std::mem::transmute::<usize, Draw>(base + 0x2540) }
}

unsafe extern "thiscall" fn draw(rng: usize) -> u32 {
    let base = lab_base();
    let original = original_draw(base);
    if rng == base + STREAM_B && ROUTE.get() {
        #[cfg(feature = "trial-replay")]
        DRAWS.set(DRAWS.get() + 1);
        PRIVATE.with(|p| unsafe { original(p.as_ptr() as usize) })
    } else {
        unsafe { original(rng) }
    }
}

fn scope<T>(loading: bool, run: impl FnOnce() -> T) -> T {
    #[cfg(feature = "trial-replay")]
    let loading = loading && experiment::private();
    let prior = ROUTE.replace(loading);
    let result = run();
    ROUTE.set(prior);
    result
}

// This ANM instruction runs its child immediately inside the parent update.
pub(super) const CHILD: layout::CallSite = layout::CallSite {
    name: "trial_anm_child",
    rva: 0xbee9b,
    instruction: [0xe8, 0xd0, 0x18, 0x01, 0],
    target: 0xd0770,
    target_prefix: &[0x55, 0x8b, 0xec, 0x6a, 0xff, 0x68],
};

type Child = unsafe extern "thiscall" fn(usize, usize, u32, usize, u32) -> usize;

pub(super) unsafe extern "thiscall" fn child(
    file: usize,
    out: usize,
    script: u32,
    parent: usize,
    flags: u32,
) -> usize {
    let base = lab_base();
    // SAFETY: Verified D0770 takes the ANM file in ECX and pops four
    // arguments at D0973. Forward the output pointer and return value.
    let original = unsafe { std::mem::transmute::<usize, Child>(base + CHILD.target) };
    let snapshot = TICK.get().filter(|&tick| tick < 16).and_then(|tick| {
        Some((
            tick,
            Round::rng(&LocalMemory, base)?,
            word(&LocalMemory, parent.checked_add(0x1c)?)?,
            word(&LocalMemory, parent.checked_add(0x28)?)?,
            word(&LocalMemory, parent.checked_add(0x2c)?)?,
        ))
    });
    let loading = matches!(snapshot, Some((_, _, 2, 17, 84))) && script == 16 && flags == 4;
    let result = scope(loading, || unsafe {
        original(file, out, script, parent, flags)
    });
    #[cfg(feature = "trial-replay")]
    if let Some((tick, before, slot, caller, offset)) = snapshot
        && let Some(after) = Round::rng(&LocalMemory, base)
        && (before != after || loading)
    {
        report(
            json!({"event":"anm_child_rng","tick":tick,"slot":slot,"parent":caller,
                      "offset":offset,"child":script,"before":before,"after":after,
                      "private_draws":experiment::draws()}),
        );
    }
    result
}

#[cfg(feature = "trial-replay")]
#[derive(Clone, Copy, PartialEq)]
struct Sample {
    flags: u32,
    global: [u32; 4],
    local: [u32; 2],
}

thread_local! {
    static TICK: Cell<Option<u32>> = const { Cell::new(None) };
    #[cfg(feature = "trial-replay")]
    static LAST: Cell<Option<Sample>> = const { Cell::new(None) };
}

pub(super) fn begin() {
    #[cfg(feature = "trial-replay")]
    {
        experiment::begin();
        LAST.set(None);
    }
    #[cfg(not(feature = "trial-replay"))]
    PRIVATE.set([0, 1, 0, 0, 0xffff00, 1]);
    TICK.set(Some(0));
}

pub(in crate::native) fn before_update() {
    if let Some(tick) = TICK.get() {
        let next = tick + 1;
        TICK.set((cfg!(feature = "trial-replay") || next < 16).then_some(next));
    }
    #[cfg(feature = "trial-replay")]
    sample(lab_base(), "before_update");
}

#[cfg(feature = "trial-replay")]
pub(in crate::native) fn sample(base: usize, phase: &str) {
    let Some(tick) = TICK.get() else { return };
    let Some(root) = word(&LocalMemory, base + layout::ROUND_ROOT).filter(|p| *p != 0) else {
        return;
    };
    // Use validated reads while the worker is populating the new owner.
    let field = |offset: usize| word(&LocalMemory, (root as usize).checked_add(offset)?);
    let (Some(frame), Some(flags), Some(a), Some(b), Some(global)) = (
        field(layout::ROUND_FRAME),
        field(0x140),
        field(0x16c),
        field(0x17c),
        Round::rng(&LocalMemory, base),
    ) else {
        return;
    };
    let state = Sample {
        flags,
        global,
        local: [a, b],
    };
    experiment::observe(base, tick, phase, frame);
    if LAST.replace(Some(state)) != Some(state) || frame == 90 {
        report(
            json!({"event":"round_trace","tick":tick,"phase":phase,"frame":frame,
            "flags":flags,"global":global,"local":state.local}),
        );
    }
    if frame == 90 || tick >= 1000 {
        TICK.set(None);
    }
}

#[cfg(all(test, not(feature = "trial-replay")))]
#[test]
fn loading_scope_is_nested_and_expires_after_sixteen_ticks() {
    begin();
    for tick in 0..16 {
        assert_eq!(TICK.get(), Some(tick));
        before_update();
    }
    assert_eq!(TICK.get(), None);
    scope(true, || {
        assert!(ROUTE.get());
        scope(false, || assert!(!ROUTE.get()));
        assert!(ROUTE.get());
    });
    assert!(!ROUTE.get());
    PRIVATE.set([42; 6]);
    begin();
    assert_eq!(PRIVATE.get(), [0, 1, 0, 0, 0xffff00, 1]);
}
