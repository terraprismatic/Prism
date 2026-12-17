//! A correction counts only after the original dispatcher has advanced
//! three more frames and returned from a draw in the same round.
use super::*;

const GOAL: usize = 12;
const LIVE_TICKS: u32 = 3;
const SPACING: u32 = 10;

#[derive(Default)]
pub(super) struct Progress {
    completed: usize,
    last: Option<(Round, u32)>,
    pending: bool,
    stream: bool,
}

impl Progress {
    pub(super) fn stream() -> Self {
        Self {
            stream: true,
            ..Self::default()
        }
    }

    fn goal(&self) -> usize {
        if self.stream { 36 } else { GOAL }
    }

    pub(super) fn depth(&self) -> usize {
        4 + self.completed % 4
    }

    pub(super) fn ready(&self, frame: u32) -> bool {
        let spacing = if self.stream { LIVE_TICKS } else { SPACING };
        !self.pending
            && self
                .last
                .is_none_or(|(prev, _)| frame.saturating_sub(prev.frame) >= spacing)
    }

    pub(super) fn arm(&mut self, round: Round, draws: u32) -> Result<()> {
        if !self.ready(round.frame) || self.completed >= self.goal() {
            return Err("invalid correction order");
        }
        self.last = Some((round, draws));
        self.pending = true;
        Ok(())
    }

    pub(super) fn advance(&mut self, now: Option<Round>, draws: u32) -> Result<Option<Value>> {
        let Some((prev, before)) = self.last else {
            return Ok(None);
        };
        let now = now.ok_or("left active round during loop")?;
        if now.address != prev.address || now.frame <= prev.frame {
            return Err("discontinuous live round");
        }
        if !self.pending {
            return Ok(None);
        }
        let ticks = now.frame - prev.frame;
        if ticks < LIVE_TICKS {
            return Ok(None);
        }
        if ticks != LIVE_TICKS || draws == before {
            return Err("no verified live update and draw after correction");
        }
        self.pending = false;
        self.completed += 1;
        Ok(Some(json!({
            "event":"live_resumed", "index":self.completed, "frame":now.frame,
            "corrected_frame":prev.frame, "draws":draws.wrapping_sub(before)
        })))
    }

    pub(super) fn done(&self) -> bool {
        self.completed == self.goal()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn round(frame: u32) -> Round {
        Round {
            frame,
            address: 1,
            inputs: [0; 2],
            flags: layout::ROUND_ACTIVE,
        }
    }

    #[test]
    fn stream_queues_at_first_verified_handoff() {
        let mut progress = Progress::stream();
        let mut frame = 420;
        for i in 0..36 {
            assert!(progress.ready(frame));
            frame += progress.depth() as u32;
            progress.arm(round(frame), i).unwrap();
            frame += LIVE_TICKS;
            assert!(
                progress
                    .advance(Some(round(frame)), i + 1)
                    .unwrap()
                    .is_some()
            );
            assert_eq!(progress.done(), i == 35);
        }
        assert_eq!(frame, 726);
        assert!(progress.arm(round(frame + 4), 38).is_err());
    }

    #[test]
    fn require_a_draw_and_the_same_round_after_each_correction() {
        let mut progress = Progress::default();
        for i in 0..12 {
            let start = 420 + i * SPACING;
            assert_eq!(progress.depth(), (4 + i % 4) as usize);
            progress.arm(round(start), i).unwrap();
            assert!(progress.arm(round(start + SPACING), i).is_err());
            assert!(
                progress
                    .advance(Some(round(start + 1)), i + 1)
                    .unwrap()
                    .is_none()
            );
            assert!(
                progress
                    .advance(Some(round(start + 2)), i + 1)
                    .unwrap()
                    .is_none()
            );
            assert!(
                progress
                    .advance(Some(round(start + 3)), i + 1)
                    .unwrap()
                    .is_some()
            );
            assert!(!progress.ready(start + 4));
            assert_eq!(progress.done(), i == 11);
        }
    }

    #[test]
    fn missing_draw_and_round_changes_cannot_count_as_success() {
        let mut progress = Progress::default();
        progress.arm(round(500), 40).unwrap();
        assert!(progress.advance(None, 41).is_err());
        assert!(progress.advance(Some(round(503)), 40).is_err());
        assert!(
            progress
                .advance(
                    Some(Round {
                        address: 2,
                        ..round(503)
                    }),
                    41
                )
                .is_err()
        );
        assert!(progress.advance(Some(round(504)), 41).is_err());
        assert_eq!(progress.completed, 0);
    }
}
