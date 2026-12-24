//! Sample the rematch handoff on the dispatcher thread in local replays.
use super::*;
use crate::observe::word;
use std::cell::Cell;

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
