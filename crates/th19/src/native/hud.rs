//! Draw in the game's own text pass, including in exclusive fullscreen.
//! Only live trial ticks update the counters. Replays never run this pass.
use super::{LocalMemory, lab_base};
use crate::{layout::CallSite, observe::GameMemory, probe::report};
use serde_json::json;
use std::cell::RefCell;
use std::{cell::Cell, ffi::c_void, io::Write};

// v1.10c text ABI identified with the help of Junowen's th19 bindings.
pub(super) const TEXT_PASS: CallSite = CallSite {
    name: "text_pass",
    rva: 0xe6ef8,
    instruction: [0xe8, 0x63, 0xfc, 0xff, 0xff],
    target: 0xe6b60,
    target_prefix: &[0x55, 0x8b, 0xec, 0x83, 0xe4, 0xf8],
};
pub(super) const TEXT_LINE: CallSite = CallSite {
    name: "text_line",
    rva: 0xe6b99,
    instruction: [0xe8, 0xb2, 0xec, 0xff, 0xff],
    target: 0xe5850,
    target_prefix: &[0x53, 0x8b, 0xdc, 0x83, 0xec, 0x08],
};

#[repr(C)]
struct Line {
    message: [u8; 256],
    position: [f32; 3],
    argb: u32,
    scale: [f32; 2],
    reserved: [u32; 3],
    font: u32,
    shadow: u32,
    layer: u32,
    hidden: u32,
    align: [u32; 2],
}
const _: () = assert!(size_of::<Line>() == 0x13c);

#[derive(Clone, Copy, Default)]
struct Status {
    selection: Option<(crate::bridge::Selection, bool)>,
    player: usize,
    delay: u8,
    inputs: [u32; 2],
    ticks: usize,
    peak: usize,
    previous: usize,
}

impl Status {
    fn advance(&mut self, depth: usize, inputs: [u32; 2]) {
        self.inputs = inputs;
        self.ticks += 1;
        self.peak = self.peak.max(depth);
        if self.ticks.is_multiple_of(60) {
            self.previous = self.peak;
            self.peak = 0;
        }
    }

    fn line(self, width: u32, height: u32) -> Line {
        let (cue, argb) = match self.ticks {
            0 => ("WAIT   ", 0xffffd080),
            1..=90 => ("GO!   ", 0xff88ffbb),
            _ => ("", 0xfff0f6ff),
        };
        let mut line = Line {
            message: [0; 256],
            position: [(width / 80) as f32, (height * 47 / 48) as f32, 0.],
            argb,
            scale: [1.; 2],
            reserved: [0; 3],
            font: 1,
            shadow: 1,
            layer: 0,
            hidden: 0,
            align: [1; 2],
        };
        let rollback = if self.ticks < 60 {
            self.peak
        } else {
            self.previous
        };
        let mut text = &mut line.message[..255];
        if let Some((state, enabled)) = self.selection {
            let i = self.player - 1;
            let pick = state.picks[i];
            let name = crate::bridge::Pick::CHARACTERS[pick.character as usize];
            let hint = if !enabled {
                "WAIT"
            } else if state.ready[i] {
                "READY   Bomb to undo"
            } else {
                "L/R Reimu/Marisa   Focus cards 1-3   Shot ready"
            };
            let _ = write!(
                text,
                "P{}   {name}   Card {}   {hint}",
                self.player,
                pick.card + 1
            );
            return line;
        }
        let _ = write!(
            text,
            "{cue}P{}   DELAY {}   ROLLBACK {rollback}",
            self.player, self.delay
        );
        if WARNING.with_borrow(|w| {
            if let Some(msg) = w {
                let _ = write!(text, "   {msg}");
                true
            } else {
                false
            }
        }) {
            line.argb = 0xffff8866;
            return line;
        }
        if self.ticks > 0 {
            // These are the masks adopted for gameplay (including prediction).
            // Show both even when the local seat is P2 or the round is frozen.
            for (side, input) in self.inputs.into_iter().enumerate() {
                let _ = write!(text, "   {}:", side + 1);
                if input == 0 {
                    let _ = text.write_all(b"-");
                }
                for (bit, name) in b"SCBFUDLR".iter().enumerate() {
                    if input & (1 << bit) != 0 {
                        let _ = text.write_all(&[*name]);
                    }
                }
            }
        }
        line
    }
}

thread_local! {
    static WARNING: RefCell<Option<String>> = const {RefCell::new(None)};
    static STATUS: Cell<Option<Status>> = const { Cell::new(None) };
}

pub(super) fn select(seat: usize, state: crate::bridge::Selection, enabled: bool) {
    STATUS.set(Some(Status {
        player: seat + 1,
        selection: Some((state, enabled)),
        ..Status::default()
    }));
}

pub(crate) fn warn(index: usize, reason: &str) {
    WARNING.with_borrow_mut(|warning| {
        if warning.is_none() {
            report(json!({"event":"desync","update":index,"reason":reason}));
            *warning = Some(format!(
                "DESYNC @{index}  {}",
                reason.split_whitespace().next().unwrap_or("world")
            ));
        }
    })
}

pub(crate) fn start(seat: usize, delay: u8) {
    WARNING.set(None);
    STATUS.set(Some(Status {
        player: seat + 1,
        delay,
        ..Status::default()
    }));
}

pub(crate) fn advance(depth: usize, inputs: [u32; 2]) {
    if let Some(mut status) = STATUS.get() {
        status.advance(depth, inputs);
        STATUS.set(Some(status));
    }
}

type TextPass = unsafe extern "thiscall" fn(*mut c_void, u32) -> u32;
type TextLine = unsafe extern "thiscall" fn(*mut c_void, *mut Line) -> u32;

pub(super) unsafe extern "thiscall" fn draw(renderer: *mut c_void, layer: u32) -> u32 {
    let base = lab_base();
    // SAFETY: Both calls and function entries were verified at startup.
    // Forward the renderer, layer and original return value unchanged.
    let result =
        unsafe { std::mem::transmute::<usize, TextPass>(base + TEXT_PASS.target)(renderer, layer) };
    if let Some(status) = STATUS.get() {
        // Inner render size excludes the letterbox bars. TH19 handles the
        // viewport offset when drawing its own text.
        let mut size = [0; 8];
        if !LocalMemory.read(base + 0x22ee90, &mut size) {
            return result;
        }
        let width = u32::from_le_bytes(size[..4].try_into().unwrap());
        let height = u32::from_le_bytes(size[4..].try_into().unwrap());
        if !(1..=16384).contains(&width) || !(1..=16384).contains(&height) {
            return result;
        }
        let mut line = status.line(width, height);
        // SAFETY: The stock renderer consumes one NUL-terminated 0x13c
        // record synchronously, with the same this pointer as the pass.
        unsafe {
            std::mem::transmute::<usize, TextLine>(base + TEXT_LINE.target)(renderer, &mut line);
        }
        if status.ticks == 1 {
            report(json!({"event":"trial_display","width":width,"height":height}));
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_cue_and_peak_follow_live_ticks_only() {
        let mut status = Status {
            player: 2,
            delay: 3,
            ..Status::default()
        };
        let line = |s: Status| s.line(640, 480).message;
        assert!(line(status).starts_with(b"WAIT   P2"));
        status.advance(7, [144, 9]);
        assert!(line(status).starts_with(b"GO!   P2   DELAY 3   ROLLBACK 7   1:UR   2:SF\0"));
        for _ in 1..91 {
            status.advance(0, [0; 2]);
        }
        assert!(line(status).starts_with(b"P2   DELAY 3   ROLLBACK 7   1:-   2:-\0"));
        for _ in 91..120 {
            status.advance(0, [0; 2]);
        }
        assert!(line(status).starts_with(b"P2   DELAY 3   ROLLBACK 0   1:-   2:-\0"));
    }
}
