//! TH19 button mapping and input/movement simulation shared with the lab.
use crate::movement::Sample;
use ggrs::Frame;
use prism_rollback::{Buttons, Simulation};
use sha2::{Digest, Sha256};

const NATIVE_BUTTONS: [u16; 8] = [
    Buttons::SHOT,
    Buttons::CHARGE,
    Buttons::BOMB,
    Buttons::FOCUS,
    Buttons::UP,
    Buttons::DOWN,
    Buttons::LEFT,
    Buttons::RIGHT,
];

pub fn from_native(word: u32) -> Buttons {
    let mut value = 0;
    for (i, flag) in NATIVE_BUTTONS.iter().enumerate() {
        if word & (1 << i) != 0 {
            value |= flag;
        }
    }
    Buttons::new(value)
}

pub fn to_native(buttons: Buttons) -> u32 {
    let mut word = 0;
    for (i, flag) in NATIVE_BUTTONS.iter().enumerate() {
        if buttons.bits() & flag != 0 {
            word |= 1 << i;
        }
    }
    word
}

fn checksum(state: &Sample) -> u128 {
    let mut hash = Sha256::new();
    for block in state.poll.previous.iter().chain(&state.poll.current) {
        for word in block.words() {
            hash.update(word.to_le_bytes());
        }
    }
    if let Some(players) = &state.movement {
        for p in players {
            for word in p
                .position
                .into_iter()
                .chain(p.velocity)
                .chain([p.direction, p.focus])
                .chain(p.speeds)
                .chain(p.history.into_iter().flatten())
            {
                hash.update(word.to_le_bytes());
            }
        }
    }
    u128::from_le_bytes(hash.finalize()[..16].try_into().unwrap())
}

/// Input and ordinary movement only. This can be driven by the room socket
/// without requiring access to a reference recording.
impl Simulation for Sample {
    type Snapshot = Sample;

    fn capture(&mut self) -> Result<(Sample, u128), String> {
        Ok((self.clone(), checksum(self)))
    }

    fn restore(&mut self, snapshot: &Sample) -> Result<(), String> {
        self.clone_from(snapshot);
        Ok(())
    }

    fn step(&mut self, _frame: Frame, inputs: [Buttons; 2]) -> Result<(), String> {
        self.advance(inputs.map(to_native));
        Ok(())
    }

    fn confirm_through(&mut self, _frame: Frame) -> Result<(), String> {
        Ok(())
    }
}
