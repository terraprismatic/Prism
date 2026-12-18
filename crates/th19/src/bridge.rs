//! Local launcher protocol. Only button histories and checksums cross
//! this boundary. Native memory and task ownership stay on the game thread.
use crate::simulation::Timeline;
use prism_rollback::MAX_PREDICTION;
use serde::{Deserialize, Serialize};

pub const VERSION: u32 = 1;
pub const LIMIT: usize = 16 * 1024;
pub type Digest = [u8; 32];

#[derive(Serialize, Deserialize, Debug)]
pub enum Request {
    Seed([u32; 4]),
    Ready(Digest),
    Frame {
        frame: usize,
        input: u8,
        hashes: Vec<Digest>,
    },
    End {
        knockout: bool,
        hashes: Vec<Digest>,
    },
}

#[derive(Serialize, Deserialize, Debug)]
pub struct Decision {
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
    fn launcher_cannot_revise_confirmed_or_local_commands() {
        let mut d = Decision {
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
