//! v1.10c input processing for a local two-human match. Only the per-player
//! blocks are simulated. Device selection and menu inputs stay local.

use crate::layout::INPUT_BLOCK_LEN;

const FIRST_REPEAT: usize = 0x18 / 4;
const SECOND_REPEAT: usize = 0x98 / 4;
const GAME_REPEAT: usize = 0x118 / 4;
const DURATION: usize = 0x198 / 4;
const GAME_DURATION: usize = 0x218 / 4;
const GAME: usize = 0x29c / 4;
const HELD: usize = 0x2b0 / 4;
const GAME_HELD: usize = 0x2b4 / 4;
const DISABLED: usize = 0x2bc / 4;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InputBlock([u32; INPUT_BLOCK_LEN / 4]);

impl Default for InputBlock {
    fn default() -> Self {
        Self([0; INPUT_BLOCK_LEN / 4])
    }
}

impl InputBlock {
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != INPUT_BLOCK_LEN {
            return None;
        }
        let mut result = Self::default();
        for (word, chunk) in result.0.iter_mut().zip(bytes.chunks_exact(4)) {
            *word = u32::from_le_bytes(chunk.try_into().ok()?);
        }
        Some(result)
    }

    pub fn words(&self) -> &[u32] {
        &self.0
    }

    pub fn buttons(&self) -> u32 {
        self.0[0]
    }

    pub fn enabled(&self) -> bool {
        self.0[DISABLED] == 0
    }

    // Between the native device poll and priority 21, only device
    // clocks have advanced. The original task still owns gameplay edges.
    #[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
    pub(crate) fn device_poll(&self, buttons: u32) -> Self {
        let mut next = self.clone();
        next.advance(buttons);
        for range in [
            GAME_REPEAT..DURATION,
            GAME_DURATION..GAME_DURATION + 32,
            GAME..GAME + 5,
            GAME_HELD..GAME_HELD + 1,
        ] {
            next.0[range.clone()].copy_from_slice(&self.0[range]);
        }
        next
    }

    /// Rebuild the input poll's edge masks, repeat masks and timers from
    /// the previous block and a held-button word. Preserve unrelated fields.
    pub fn advance(&mut self, buttons: u32) {
        let w = &mut self.0;
        let mask = if w[DISABLED] == 0 {
            u32::MAX
        } else {
            0x03ef0300
        };
        w[1] = w[0] & mask;
        w[0] = buttons & mask;
        w[2] = 0;
        w[3] = 0;
        w[4] = w[0] & !w[1];
        w[5] = w[1] & !w[0];
        w[HELD] = 0;
        // The priority 21 task separately clocks the low 16 bits for
        // gameplay. Its timers are independent of the device poll.
        w[GAME + 1] = w[GAME];
        w[GAME] = w[0] & 0xffff;
        w[GAME + 2] = 0;
        w[GAME + 3] = w[GAME] & !w[GAME + 1];
        w[GAME + 4] = w[GAME + 1] & !w[GAME];
        w[GAME_HELD] = 0;
        for index in 0..32 {
            let bit = 1 << index;
            for (start, input) in [
                (FIRST_REPEAT, 0),
                (SECOND_REPEAT, 0),
                (DURATION, 0),
                (GAME_REPEAT, GAME),
                (GAME_DURATION, GAME),
            ] {
                let down = w[input] & bit != 0;
                let timer = &mut w[start + index];
                *timer = if !down { 0 } else { timer.wrapping_add(1) };
            }
            for (start, held, repeat) in
                [(FIRST_REPEAT, HELD, 2), (GAME_REPEAT, GAME_HELD, GAME + 2)]
            {
                if w[start + index] >= 8 {
                    w[held] |= bit;
                }
                if w[start + index] >= 26 {
                    w[repeat] |= bit;
                    w[start + index] -= 8;
                }
            }
            if w[SECOND_REPEAT + index] >= 26 {
                w[3] |= bit;
                w[SECOND_REPEAT + index] -= 12;
            }
        }
    }
}

pub type Inputs = [InputBlock; 2];

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Poll {
    pub previous: Inputs,
    pub current: Inputs,
}

impl Poll {
    pub fn advance(&mut self, buttons: [u32; 2]) {
        self.previous.clone_from(&self.current);
        for (block, word) in self.current.iter_mut().zip(buttons) {
            block.advance(word);
        }
    }

    #[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
    pub(crate) fn advance_device(&mut self, buttons: [u32; 2]) {
        self.previous.clone_from(&self.current);
        self.current = std::array::from_fn(|i| self.previous[i].device_poll(buttons[i]));
    }

    // Reconstruct the state immediately before priority 21, even when
    // the native round task exits early and never calls priority 21.
    #[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
    pub(crate) fn device_only(&self) -> Self {
        Self {
            previous: self.previous.clone(),
            current: std::array::from_fn(|i| {
                self.previous[i].device_poll(self.current[i].buttons())
            }),
        }
    }

    pub fn first_difference(&self) -> Option<(usize, usize)> {
        for (player, (old, new)) in self.previous.iter().zip(&self.current).enumerate() {
            let mut predicted = old.clone();
            predicted.advance(new.buttons());
            if let Some(index) = predicted.0.iter().zip(&new.0).position(|(a, b)| a != b) {
                return Some((player, index * 4));
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
    #[test]
    fn a_freeze_preserves_gameplay_edges_until_the_first_resumed_tick() {
        let mut poll = Poll {
            previous: Default::default(),
            current: Default::default(),
        };
        poll.advance([1, 2]);
        for _ in 0..39 {
            let mut prediction = poll.clone();
            prediction.advance([8, 0]);
            poll.advance_device([8, 0]);
            assert_eq!(prediction.device_only(), poll);
            assert_eq!(poll.current[0].0[GAME], 1);
            assert_eq!(poll.current[1].0[GAME_DURATION + 1], 1);
        }
        poll.advance([8, 0]);
        assert_eq!(poll.current[0].0[GAME + 3], 8);
        assert_eq!(poll.current[0].0[GAME + 4], 1);
        assert_eq!(poll.current[1].0[GAME + 4], 2);
        assert_eq!(poll.current[0].0[DURATION + 3], 40);
        assert_eq!(poll.current[0].0[GAME_DURATION + 3], 1);
    }

    #[cfg(all(feature = "offline-lab", windows, target_arch = "x86"))]
    #[test]
    fn device_only_step_leaves_gameplay_clocks_for_the_live_task() {
        let mut block = InputBlock::default();
        for buttons in [0x41; 34].into_iter().chain([0, 0x81, 0x49, 0]) {
            let device = block.device_poll(buttons);
            let mut full = block.clone();
            full.advance(buttons);
            for i in 0..block.0.len() {
                let previous = (GAME_REPEAT..DURATION).contains(&i)
                    || (GAME_DURATION..GAME_DURATION + 32).contains(&i)
                    || (GAME..GAME + 5).contains(&i)
                    || i == GAME_HELD;
                assert_eq!(device.0[i], if previous { block.0[i] } else { full.0[i] });
            }
            block = full;
        }
    }

    #[test]
    fn independent_repeats_hold_and_release() {
        let mut p = InputBlock::default();
        for frame in 1..=100 {
            p.advance(0x81);
            assert_eq!(p.0[4], if frame == 1 { 0x81 } else { 0 });
            assert_eq!(p.0[HELD] != 0, frame >= 8);
            assert_eq!(p.0[GAME_HELD], p.0[HELD]);
            assert_eq!(p.0[GAME + 2], p.0[2]);
            assert_eq!(p.0[2] != 0, frame >= 26 && (frame - 26) % 8 == 0);
            assert_eq!(p.0[3] != 0, frame >= 26 && (frame - 26) % 12 == 0);
        }
        p.advance(0x1);
        assert_eq!(p.0[5], 0x80);
        assert_eq!(p.0[DURATION + 7], 0);
        assert_eq!(p.0[DURATION], 101);
        p.advance(0);
        p.advance(0);
        assert_eq!(p, InputBlock::default());
    }

    #[test]
    fn disabled_controller_retains_only_system_buttons() {
        let mut p = InputBlock::default();
        p.advance(0x41);
        p.0[DISABLED] = 1;
        p.advance(0x182);
        assert_eq!(&p.0[..6], &[0x100, 0, 0, 0, 0x100, 0]);
    }
}
