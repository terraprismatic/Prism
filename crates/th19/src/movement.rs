//! Ordinary v1.10c movement in 1/128 pixel units. Respawns, scripted
//! displacement and time scaling need simulation outside this subsystem.

use crate::input::Poll;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Movement {
    pub position: [i32; 2],
    pub velocity: [i32; 2],
    pub direction: i32,
    pub focus: i32,
    pub speeds: [i32; 4],
    pub history: [[i32; 2]; 33],
}

impl Movement {
    pub(crate) fn decode(player: &[u8]) -> Option<Self> {
        if player.len() < 0x2234 {
            return None;
        }
        let int = |at: usize| i32::from_le_bytes(player[at..at + 4].try_into().unwrap());
        let pair = |at| [int(at), int(at + 4)];
        // Only player state 1 dispatches ordinary movement. During hits,
        // entrances and respawns the game advances a different state machine.
        if int(0x10) != 1
            || int(0x14) & 0xc0 != 0
            || int(0x211c) != 1.0f32.to_bits() as i32
            || pair(0x2120) != [0, 0]
        {
            return None;
        }
        Some(Self {
            position: pair(0x698),
            velocity: pair(0x6f0),
            direction: int(0x6f8),
            focus: int(0x2070),
            speeds: std::array::from_fn(|i| int(0x20e4 + i * 4)),
            history: std::array::from_fn(|i| pair(0x212c + i * 8)),
        })
    }

    pub fn advance(&mut self, buttons: u32) {
        // Match the order in which the game resolves conflicting directions.
        let (direction, axes) = [
            (0x50, 5, [-1, -1]),
            (0x60, 7, [-1, 1]),
            (0x90, 6, [1, -1]),
            (0xa0, 8, [1, 1]),
            (0x20, 2, [0, 1]),
            (0x10, 1, [0, -1]),
            (0x40, 3, [-1, 0]),
            (0x80, 4, [1, 0]),
        ]
        .into_iter()
        .find_map(|(mask, d, v)| (buttons & mask == mask).then_some((d, v)))
        .unwrap_or((0, [0, 0]));
        self.direction = direction;
        self.focus = i32::from(buttons & 8 != 0);
        let speed = self.speeds[usize::from(direction >= 5) * 2 + self.focus as usize];
        self.velocity = axes.map(|axis| speed.wrapping_mul(axis));
        for ((pos, delta), (low, high)) in self
            .position
            .iter_mut()
            .zip(self.velocity)
            .zip([(-140, 140), (32, 432)])
        {
            *pos = pos.wrapping_add(delta).clamp(low * 128, high * 128);
        }
        if self.velocity != [0, 0] {
            self.history.copy_within(..32, 1);
            self.history[0] = self.position;
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Sample {
    pub poll: Poll,
    pub movement: Option<[Movement; 2]>,
}

impl Sample {
    pub fn advance(&mut self, buttons: [u32; 2]) {
        self.poll.advance(buttons);
        if let Some(players) = &mut self.movement {
            for (player, input) in players.iter_mut().zip(&self.poll.current) {
                player.advance(input.buttons());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hit_and_respawn_states_are_not_free_movement() {
        let mut data = [0; crate::layout::PLAYER_PREFIX_LEN];
        data[0x211c..0x2120].copy_from_slice(&1.0f32.to_le_bytes());
        for state in 0..=6 {
            data[0x10] = state;
            assert_eq!(Movement::decode(&data).is_some(), state == 1);
        }
    }

    #[test]
    fn diagonal_focus_clamps_position_and_updates_history_only_on_motion() {
        let mut player = Movement {
            position: [-140 * 128 + 2, 32 * 128 + 4],
            velocity: [0; 2],
            direction: 0,
            focus: 0,
            speeds: [500, 256, 353, 181],
            history: [[12, 13]; 33],
        };
        player.advance(0x58);
        assert_eq!(player.velocity, [-181, -181]);
        assert_eq!(player.position, [-140 * 128, 32 * 128]);
        assert_eq!(player.history[0], player.position);
        assert_eq!(player.history[1], [12, 13]);
        let history = player.history;
        player.advance(0);
        assert_eq!(player.history, history);
        player.advance(0x80);
        assert_eq!(player.velocity, [500, 0]);
        assert_eq!(player.history[1], history[0]);
    }
}
