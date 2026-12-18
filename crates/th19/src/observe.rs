use crate::checkpoint::{Checkpoint, Region, Window};
use crate::input::{InputBlock, Poll};
use crate::layout;
use crate::movement::{Movement, Sample};

/// Reads named state from the version-checked Touhou 19 image.
pub trait GameMemory {
    fn read(&self, address: usize, output: &mut [u8]) -> bool;
}

pub fn word(memory: &impl GameMemory, address: usize) -> Option<u32> {
    let mut bytes = [0; 4];
    memory
        .read(address, &mut bytes)
        .then(|| u32::from_le_bytes(bytes))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Round {
    pub frame: u32,
    pub flags: u32,
    pub inputs: [u32; 2],
    pub address: usize,
}

impl Round {
    pub fn human_versus(memory: &impl GameMemory, base: usize) -> Option<Self> {
        if word(memory, base + layout::MODE)? != 2 || word(memory, base + layout::MATCHUP)? != 0 {
            return None;
        }
        let address = word(memory, base + layout::ROUND_ROOT)? as usize;
        if address == 0 {
            return None;
        }
        let frame = word(memory, address + layout::ROUND_FRAME)?;
        let flags = word(memory, address + layout::ROUND_FLAGS)?;
        if flags & layout::ROUND_ACTIVE == 0 || flags & layout::ROUND_PAUSED_OR_TRANSITION != 0 {
            return None;
        }
        let inputs = [
            word(memory, base + layout::P1_INPUT)?,
            word(memory, base + layout::P2_INPUT)?,
        ];
        Some(Self {
            frame,
            flags,
            inputs,
            address,
        })
    }

    pub fn rng(memory: &impl GameMemory, base: usize) -> Option<[u32; 4]> {
        let [a, b, c, d] = layout::RNG_WORDS;
        Some([
            word(memory, base + a)?,
            word(memory, base + b)?,
            word(memory, base + c)?,
            word(memory, base + d)?,
        ])
    }
}

pub fn update_tasks(memory: &impl GameMemory, app: usize) -> Option<Vec<(u32, usize, usize)>> {
    let mut node = word(memory, app + layout::UPDATE_LIST)? as usize;
    let mut result = Vec::new();
    while node != 0 && result.len() < 96 {
        let mut link = [0; 8];
        let read = |bytes: &[u8], at| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        if !memory.read(node, &mut link) {
            return None;
        }
        let entry = read(&link, 0) as usize;
        node = read(&link, 4) as usize;
        if entry == 0 {
            break;
        }
        let mut fields = [0; 0x28];
        if !memory.read(entry, &mut fields) {
            return None;
        }
        let priority = read(&fields, 0);
        let callback = read(&fields, 8) as usize;
        let argument = read(&fields, 0x24) as usize;
        result.push((priority, callback, argument));
    }
    Some(result)
}

pub(crate) fn match_task(tasks: &[(u32, usize, usize)], base: usize) -> Option<usize> {
    tasks.iter().find_map(|&(priority, callback, argument)| {
        (priority == layout::GAME_TASK_PRIORITY
            && callback == base + layout::GAME_TASK_CALLBACK
            && argument != 0)
            .then_some(argument)
    })
}

pub(crate) fn capture(
    memory: &impl GameMemory,
    base: usize,
    round: Round,
    task: usize,
) -> Option<Checkpoint> {
    let p1 = word(memory, base + layout::P1_ROOT)? as usize;
    let p2 = word(memory, base + layout::P2_ROOT)? as usize;
    let [seed1, seed2, seed3, seed4] = layout::RNG_WORDS.map(|rva| base + rva);
    let mut regions = Vec::with_capacity(14);
    for (name, address, length) in [
        (
            "match_globals",
            base + layout::VERSUS_GLOBALS,
            layout::GLOBALS_LEN,
        ),
        ("round_controller", round.address, layout::ROUND_LEN),
        ("match_task", task, layout::GAME_TASK_LEN),
        ("p1_input", base + layout::P1_INPUT, layout::INPUT_BLOCK_LEN),
        ("p2_input", base + layout::P2_INPUT, layout::INPUT_BLOCK_LEN),
        (
            "p1_previous",
            base + layout::P1_PREVIOUS,
            layout::INPUT_BLOCK_LEN,
        ),
        (
            "p2_previous",
            base + layout::P2_PREVIOUS,
            layout::INPUT_BLOCK_LEN,
        ),
        ("p1_player_prefix", p1, layout::PLAYER_PREFIX_LEN),
        ("p2_player_prefix", p2, layout::PLAYER_PREFIX_LEN),
        ("rng_1", seed1, 4),
        ("rng_2", seed2, 4),
        ("rng_3", seed3, 4),
        ("rng_4", seed4, 4),
        ("game_speed", base + layout::GAME_SPEED, 4),
    ] {
        let mut bytes = vec![0; length];
        if address == 0 || !memory.read(address, &mut bytes) {
            return None;
        }
        regions.push(Region {
            name,
            address,
            bytes,
        });
    }
    Some(Checkpoint(regions))
}

impl Checkpoint {
    fn movement(&self) -> Option<[Movement; 2]> {
        let bytes = |name| self.0.iter().find(|r| r.name == name).map(|r| &r.bytes[..]);
        if bytes("game_speed")? != 1.0f32.to_le_bytes() {
            return None;
        }
        Some([
            Movement::decode(bytes("p1_player_prefix")?)?,
            Movement::decode(bytes("p2_player_prefix")?)?,
        ])
    }

    pub(crate) fn poll(&self) -> Option<Poll> {
        let block = |name| InputBlock::decode(&self.0.iter().find(|r| r.name == name)?.bytes);
        Some(Poll {
            previous: [block("p1_previous")?, block("p2_previous")?],
            current: [block("p1_input")?, block("p2_input")?],
        })
    }
}

/// Exercises the rollback storage against data read from an actual match.
/// Results describe the captured regions only. The game keeps running while
/// this reader samples it, so an observation spanning two frames is discarded.
#[derive(Default)]
pub struct VersusJournal {
    previous: Option<(usize, u32)>,
    window: Window,
    pub captured: u64,
    pub audit_failures: u64,
    pub layout_changes: u64,
    pub verified_eight_frame_windows: u64,
    pub max_rewind_frames: usize,
}

impl VersusJournal {
    pub fn interrupt(&mut self) {
        self.previous = None;
        self.window.clear();
    }

    pub fn sample(
        &mut self,
        memory: &impl GameMemory,
        base: usize,
        round: Round,
    ) -> Option<Sample> {
        if self.previous == Some((round.address, round.frame)) {
            return None;
        }
        let app = word(memory, base + layout::APP_ROOT)? as usize;
        if app == 0 {
            return None;
        }
        let task = match_task(&update_tasks(memory, app)?, base)?;
        let snapshot = capture(memory, base, round, task)?;
        let sample = Sample {
            poll: snapshot.poll()?,
            movement: snapshot.movement(),
        };
        if Round::human_versus(memory, base) != Some(round) {
            return None;
        }
        if self.previous != Some((round.address, round.frame.wrapping_sub(1))) {
            self.window.clear();
        }
        self.previous = Some((round.address, round.frame));
        let count = match self.window.push(snapshot) {
            Ok(count) => count,
            Err(_) => {
                self.layout_changes += 1;
                self.interrupt();
                return None;
            }
        };
        self.captured += 1;
        self.max_rewind_frames = self.max_rewind_frames.max(count);
        // Exercise full windows periodically to keep the sampling cost low.
        if count == 8
            && (self.verified_eight_frame_windows == 0 || self.captured.is_multiple_of(60))
        {
            match self.window.audit() {
                Ok(true) => self.verified_eight_frame_windows += 1,
                _ => {
                    self.audit_failures += 1;
                    self.interrupt();
                }
            }
        }
        Some(sample)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    impl GameMemory for HashMap<usize, u32> {
        fn read(&self, address: usize, output: &mut [u8]) -> bool {
            let Some(value) = self.get(&address) else {
                return false;
            };
            output.copy_from_slice(&value.to_le_bytes());
            true
        }
    }

    #[test]
    fn accepts_only_active_local_two_human_frames() {
        let mut memory = HashMap::from([
            (layout::MODE, 2),
            (layout::MATCHUP, 0),
            (layout::ROUND_ROOT, 0x10000),
            (0x10000 + layout::ROUND_FLAGS, layout::ROUND_ACTIVE),
            (0x10000 + layout::ROUND_FRAME, 48),
            (layout::P1_INPUT, 4),
            (layout::P2_INPUT, 16),
        ]);
        assert_eq!(Round::human_versus(&memory, 0).unwrap().inputs, [4, 16]);
        memory.insert(0x10000 + layout::ROUND_FLAGS, 0x07000010);
        assert!(Round::human_versus(&memory, 0).is_none());
        memory.insert(0x10000 + layout::ROUND_FLAGS, 0x07000000);
        assert!(Round::human_versus(&memory, 0).is_some());
        memory.insert(layout::MATCHUP, 3);
        assert!(Round::human_versus(&memory, 0).is_none());
        memory.insert(layout::MATCHUP, 0);
        memory.insert(
            0x10000 + layout::ROUND_FLAGS,
            layout::ROUND_ACTIVE | 0x10000,
        );
        assert!(Round::human_versus(&memory, 0).is_none());
        memory.insert(layout::ROUND_ROOT, 0);
        assert!(Round::human_versus(&memory, 0).is_none());
    }
}
