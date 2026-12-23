//! Local launcher protocol. Only button histories and checksums cross
//! this boundary. Native memory and task ownership stay on the game thread.
use crate::simulation::Timeline;
use prism_rollback::MAX_PREDICTION;
use serde::{Deserialize, Serialize};

pub const VERSION: u32 = 11;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pick {
    pub character: u8,
    pub card: u8,
}

impl Pick {
    pub const DEFAULTS: [Self; 2] = [
        Self {
            character: 0,
            card: 0,
        },
        Self {
            character: 1,
            card: 0,
        },
    ];
    pub const CHARACTERS: [&str; crate::versus::FULL_ROSTER.count_ones() as usize] = [
        "Reimu", "Marisa", "Sanae", "Ran", "Aunn", "Nazrin", "Seiran", "Orin", "Tsukasa",
        "Mamizou", "Yachie", "Saki", "Yuuma", "Suika", "Biten", "Enoko", "Chiyari", "Hisami",
        "Zanmu",
    ];
    pub const CARD_COUNT: u8 = 39;

    pub fn valid(self) -> bool {
        usize::from(self.character) < Self::CHARACTERS.len() && self.card < Self::CARD_COUNT
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Selection {
    pub picks: [Pick; 2],
    pub ready: [bool; 2],
}

// Allow charges to build and expire. A 300-update run can miss both C1s.
pub const TEST_TICKS: usize = 900;
pub const VICTORY_TICKS: u8 = 60;
pub const MOVEMENT: u8 = 0xf8;
// TH19's countdown stops for cut-ins. This is a watchdog, not the timer.
pub const ROUND_LIMIT: usize = 36_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Score(pub [u8; 2]);

impl Score {
    pub fn round(self) -> u8 {
        1 + self.0[0] + self.0[1]
    }

    pub fn complete(self) -> bool {
        self.0.contains(&crate::versus::Rules::default().wins)
    }

    pub fn award(&mut self, winner: u8) -> Result<(), &'static str> {
        if winner > 1 || self.complete() {
            return Err("invalid match result");
        }
        self.0[winner as usize] += 1;
        Ok(())
    }
}
pub const LIMIT: usize = 16 * 1024;
pub type Digest = [u8; 32];

/// The full digest remains authoritative. Short tags only help identify
/// the first differing component when we have just one player's logs.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorldCheck {
    pub digest: Digest,
    pub inputs: [u32; 2],
    pub rng: [u32; 4],
    pub tags: [u32; 10],
}

impl WorldCheck {
    pub fn differences(&self, peer: &Self) -> String {
        let mut fields = Vec::new();
        if self.inputs != peer.inputs {
            fields.push(format!("inputs {:?} vs {:?}", self.inputs, peer.inputs));
        }
        if self.rng != peer.rng {
            fields.push(format!("RNG {:?} vs {:?}", self.rng, peer.rng));
        }
        for (i, label) in [
            "clock",
            "P1",
            "P2",
            "combat",
            "waves",
            "enemies",
            "bullets",
            "attacks",
            "lasers",
            "enemy scripts",
        ]
        .into_iter()
        .enumerate()
        {
            if self.tags[i] != peer.tags[i] {
                fields.push(label.into());
            }
        }
        if fields.is_empty() {
            return "world digest".into();
        }
        fields.join(", ")
    }
}

#[derive(Serialize, Deserialize, Debug)]
pub enum Request {
    Select(Selection, u8),
    Selected([Pick; 2]),
    Victory(u8, u8),
    Seed([u32; 4]),
    Ready(WorldCheck),
    Frame {
        frame: usize,
        input: u8,
        hashes: Vec<WorldCheck>,
    },
    End {
        winner: Option<u8>,
        hashes: Vec<WorldCheck>,
    },
}

#[derive(Serialize, Deserialize, Debug)]
pub struct Decision {
    pub warning: Option<(usize, String)>,
    pub frame: usize,
    pub confirmed: usize,
    pub matched: usize,
    pub redo: Vec<[u32; 2]>,
    pub next: [u32; 2],
    pub wait_us: u64,
}

impl Timeline {
    /// A GGRS wait may itself have corrected prior inputs. Return the
    /// whole changed suffix since the last successful native advance.
    pub fn decision(
        &self,
        frame: usize,
        depth: usize,
        matched: usize,
        wait_us: u64,
    ) -> Result<Decision, &'static str> {
        if depth > MAX_PREDICTION || depth > frame || self.words.len() != frame + 1 {
            return Err("invalid native correction width");
        }
        Ok(Decision {
            warning: None,
            frame,
            confirmed: self.confirmed,
            matched,
            redo: self.words[frame - depth..frame].to_vec(),
            next: self.words[frame],
            wait_us,
        })
    }
}

impl Decision {
    pub fn validate(
        &self,
        submitted: &[u32],
        delay: usize,
        seat: usize,
        previous: usize,
        matched: usize,
    ) -> Result<(), &'static str> {
        let n = submitted
            .len()
            .checked_sub(1)
            .ok_or("missing local submission")?;
        let start = n.checked_sub(self.redo.len()).ok_or("invalid rewind")?;
        if seat > 1
            || self.frame != n
            || self.redo.len() > MAX_PREDICTION
            || self.confirmed < previous
            || self.confirmed > n + 1
            || start < previous
            || self.matched < matched
            || self.matched > previous
            || n + 1 - self.confirmed > MAX_PREDICTION
        {
            return Err("invalid launcher timeline");
        }
        for (i, words) in (start..=n).zip(self.redo.iter().chain([&self.next])) {
            if words[seat] != i.checked_sub(delay).map_or(0, |t| submitted[t])
                || words[1 - seat] > 255
            {
                return Err("invalid launcher controls");
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_decisive_results_advance_the_match() {
        for winners in [&[0, 0][..], &[1, 1], &[0, 1, 0], &[1, 0, 1]] {
            let mut score = Score::default();
            assert!(score.award(2).is_err());
            for (round, &side) in winners.iter().enumerate() {
                assert_eq!(usize::from(score.round()), round + 1);
                assert!(!score.complete());
                score.award(side).unwrap();
            }
            assert!(score.complete());
            let result = score;
            assert!(score.award(0).is_err());
            assert_eq!(score, result);
        }
    }

    #[test]
    fn launcher_cannot_revise_confirmed_or_local_commands() {
        let mut d = Decision {
            warning: None,
            frame: 2,
            confirmed: 2,
            matched: 1,
            redo: vec![[1, 5]],
            next: [4, 6],
            wait_us: 0,
        };
        let check = |d: &Decision| d.validate(&[5, 6, 7], 1, 1, 1, 0);
        check(&d).unwrap();
        d.next[1] = 0;
        assert!(check(&d).is_err());
        d.next[1] = 6;
        d.redo[0][0] = 256;
        assert!(check(&d).is_err());
        d.redo = vec![[0, 0], [1, 5]];
        assert!(check(&d).is_err());
    }
}
