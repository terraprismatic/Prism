//! v1.10c Versus rules and session-only character selection overrides.
use crate::observe::{GameMemory, word};
use serde::{Deserialize, Serialize};

pub const DIFFICULTY: usize = 0x22b250;
pub const ACTIVE_RULES: usize = 0x22bb10;
pub const DIFFICULTIES: [&str; 4] = ["Easy", "Normal", "Hard", "Lunatic"];
pub const MINUTES: [u8; 7] = [0, 3, 5, 7, 10, 15, 20];
pub const CARDS: [&str; 4] = ["Off", "Random", "Own", "All"];
pub const BARRIERS: [&str; 4] = ["Off", "Manual", "Long", "Short"];
pub const FULL_ROSTER: u32 = (1 << 19) - 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rules {
    pub difficulty: u8,
    pub minutes: u8,
    pub wins: u8,
    pub cards: u8,
    pub lives: [u8; 2],
    pub barriers: [u8; 2],
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            difficulty: 3,
            minutes: 0,
            wins: 1,
            cards: 2,
            lives: [3; 2],
            barriers: [2; 2],
        }
    }
}

impl Rules {
    pub fn encode(self) -> Option<[u32; 4]> {
        let timer = MINUTES.iter().position(|&m| m == self.minutes)? as u32;
        if self.difficulty > 3
            || self.cards > 3
            || !(1..=3).contains(&self.wins)
            || self.lives.iter().any(|l| !(1..=5).contains(l))
            || self.barriers.iter().any(|&b| b > 3)
        {
            return None;
        }
        let side = |i: usize| u32::from((self.lives[i] - 1) | (self.barriers[i] << 3));
        Some([
            self.difficulty.into(),
            timer | u32::from((self.wins - 1) << 4 | self.cards << 6),
            side(0),
            side(1),
        ])
    }

    pub fn decode(words: [u32; 4]) -> Option<Self> {
        let [difficulty, common, a, b] = words;
        let rules = Self {
            difficulty: difficulty.try_into().ok()?,
            minutes: *MINUTES.get((common & 15) as usize)?,
            wins: ((common >> 4) & 3) as u8 + 1,
            cards: ((common >> 6) & 3) as u8,
            lives: [a, b].map(|v| (v & 7) as u8 + 1),
            barriers: [a, b].map(|v| ((v >> 3) & 7) as u8),
        };
        (rules.encode()? == words).then_some(rules)
    }

    pub fn read(memory: &impl GameMemory, base: usize) -> Option<Self> {
        let [d, c, a, b] = RULE_WORDS.map(|offset| word(memory, base + offset));
        Self::decode([d?, c?, a?, b?])
    }

    pub fn label(self) -> String {
        if self.encode().is_none() {
            return "Unsupported rules".into();
        }
        let limit = if self.minutes == 0 {
            "No timer".to_owned()
        } else {
            format!("{} min", self.minutes)
        };
        format!(
            "{} / FT{} / {} / Cards {} / P1 {} {} / P2 {} {}",
            DIFFICULTIES[self.difficulty as usize],
            self.wins,
            limit,
            CARDS[self.cards as usize],
            self.lives[0],
            BARRIERS[self.barriers[0] as usize],
            self.lives[1],
            BARRIERS[self.barriers[1] as usize]
        )
    }
}

pub const RULE_WORDS: [usize; 4] = [DIFFICULTY, ACTIVE_RULES, ACTIVE_RULES + 4, ACTIVE_RULES + 8];
pub const SETUP: usize = 0x156853;
pub const SETUP_BYTES: [u8; 6] = [0x8b, 0x45, 0xec, 0x8d, 0x55, 0xec];

/// Only the Versus selection reads. Keep story, achievement counting, score
/// updates and random-slot bookkeeping intact. No saved flags are changed.
pub struct RosterSite {
    pub rva: usize,
    pub original: &'static [u8],
    pub enabled: &'static [u8],
}

// Each inline comparison is immediately followed by JE/JNE. TEST ESP,ESP
// clears ZF on this non-null game stack without modifying any register.
const AVAILABLE: &[u8] = &[0x85, 0xe4, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90];
const fn inline(rva: usize, original: &'static [u8]) -> RosterSite {
    RosterSite {
        rva,
        original,
        enabled: AVAILABLE,
    }
}
pub const ROSTER: [RosterSite; 7] = [
    RosterSite {
        rva: 0xa52c,
        original: &[0x8a, 0x84, 0x38, 0xf6, 0xea, 2, 0],
        enabled: &[0xb0, 1, 0x90, 0x90, 0x90, 0x90, 0x90],
    },
    inline(0xdf9db, &[0x80, 0xbc, 0x18, 0xf6, 0xea, 2, 0, 0]),
    inline(0xdfd5d, &[0x80, 0xbc, 0x18, 0xf6, 0xea, 2, 0, 0]),
    inline(0x156bbd, &[0x80, 0xbc, 0x37, 0xf6, 0xea, 2, 0, 0]),
    inline(0x157538, &[0x80, 0xbc, 0x06, 0xf6, 0xea, 2, 0, 0]),
    inline(0x157bf3, &[0x80, 0xbc, 0x02, 0xf6, 0xea, 2, 0, 0]),
    inline(0x157f0b, &[0x80, 0xbc, 0x01, 0xf6, 0xea, 2, 0, 0]),
];

pub fn roster_enabled(memory: &impl GameMemory, base: usize) -> bool {
    ROSTER.iter().all(|site| {
        let mut bytes = [0; 8];
        let read = &mut bytes[..site.enabled.len()];
        memory.read(base + site.rva, read) && read == site.enabled
    })
}

pub fn saved_roster(memory: &impl GameMemory, base: usize) -> Option<u32> {
    let root = word(memory, base + 0x1d1c00)? as usize;
    let mut flags = [0; 19];
    if root == 0 || !memory.read(root.checked_add(0x2eaf6)?, &mut flags) {
        return None;
    }
    Some(
        flags
            .iter()
            .enumerate()
            .fold(0, |bits, (i, &flag)| bits | (u32::from(flag != 0) << i)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn asymmetric_rules_round_trip_and_reject_reserved_values() {
        let rules = Rules {
            difficulty: 3,
            minutes: 7,
            wins: 2,
            cards: 3,
            lives: [1, 5],
            barriers: [1, 3],
        };
        assert_eq!(rules.encode(), Some([3, 0xd3, 8, 28]));
        assert_eq!(Rules::decode([3, 0xd3, 8, 28]), Some(rules));
        for bad in [
            [4, 0, 0, 0],
            [1, 7, 0, 0],
            [1, 0x30, 0, 0],
            [1, 0, 5, 0],
            [1, 0, 0, 32],
            [1, 0x100, 0, 0],
        ] {
            assert_eq!(Rules::decode(bad), None);
        }
    }
    #[test]
    fn all_selection_sites_required() {
        struct Mock(usize);
        impl GameMemory for Mock {
            fn read(&self, address: usize, out: &mut [u8]) -> bool {
                let site = ROSTER.iter().find(|s| s.rva == address).unwrap();
                out.copy_from_slice(if address == self.0 {
                    site.original
                } else {
                    site.enabled
                });
                true
            }
        }
        assert!(roster_enabled(&Mock(0), 0));
        for site in ROSTER {
            assert!(!roster_enabled(&Mock(site.rva), 0));
        }
    }
}
