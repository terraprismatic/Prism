//! Sample the rematch handoff on the dispatcher thread in local replays.
use super::*;
use crate::observe::word;
use std::cell::Cell;
pub(super) mod experiment;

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
    let result = experiment::scope(loading, || unsafe {
        original(file, out, script, parent, flags)
    });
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

#[derive(Clone, Copy, PartialEq)]
struct Sample {
    flags: u32,
    global: [u32; 4],
    local: [u32; 2],
}

thread_local! {
    static TICK: Cell<Option<u32>> = const { Cell::new(None) };
    static LAST: Cell<Option<Sample>> = const { Cell::new(None) };
}

pub(super) fn begin() {
    experiment::begin();
    LAST.set(None);
    TICK.set(Some(0));
}

pub(in crate::native) fn sample(base: usize, phase: &str) {
    let Some(mut tick) = TICK.get() else { return };
    if phase == "before_update" {
        tick += 1;
        TICK.set(Some(tick));
    }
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
