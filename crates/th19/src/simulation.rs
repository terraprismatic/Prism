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

// A GGRS save identifies the prefix of the input stream. The native
// dispatcher owns a separate, strictly local ring of corresponding stages.
#[derive(Default)]
pub struct Timeline {
    pub(crate) words: Vec<[u32; 2]>,
    hash: u128,
    pub(crate) confirmed: usize,
}

impl Simulation for Timeline {
    type Snapshot = (usize, u128);
    fn capture(&mut self) -> std::result::Result<(Self::Snapshot, u128), String> {
        Ok(((self.words.len(), self.hash), self.hash))
    }
    fn restore(&mut self, &(len, hash): &Self::Snapshot) -> std::result::Result<(), String> {
        if len < self.confirmed || len > self.words.len() {
            return Err("invalid input rewind".into());
        }
        self.words.truncate(len);
        self.hash = hash;
        Ok(())
    }
    fn step(&mut self, frame: Frame, inputs: [Buttons; 2]) -> std::result::Result<(), String> {
        if self.words.len() != frame as usize {
            return Err("nonconsecutive input stream".into());
        }
        let words = inputs.map(to_native);
        let mut digest = Sha256::new();
        digest.update(self.hash.to_le_bytes());
        for word in words {
            digest.update(word.to_le_bytes());
        }
        self.hash = u128::from_le_bytes(digest.finalize()[..16].try_into().unwrap());
        self.words.push(words);
        Ok(())
    }
    fn confirm_through(&mut self, frame: Frame) -> std::result::Result<(), String> {
        self.confirmed = frame as usize + 1;
        Ok(())
    }
}
