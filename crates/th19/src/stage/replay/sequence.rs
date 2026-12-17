//! v1.10c chooses a wave from shared tables at 0xf110, but the cursor
//! advanced at 0x1048d1 belongs to an individual enemy manager.
use super::*;

const CURSOR: usize = 0x42ac;
const CHOICES: usize = 0x1b4;
const ORDER: usize = 0x5b4;
const COUNT: usize = 0x9b4;

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize)]
pub(super) struct Sequence {
    cursor: [u8; 2],
    next: [u32; 2],
    active: [u32; 2],
    selected: u32,
}

impl Sequence {
    pub(super) fn read(memory: &impl GameMemory, base: usize) -> Result<Self> {
        let shared = base + layout::VERSUS_GLOBALS;
        let count = word(memory, shared + COUNT).ok_or("missing wave table")?;
        if !(1..=256).contains(&count) {
            return Err("invalid wave table size");
        }
        let mut state = Self {
            cursor: [0; 2],
            next: [0; 2],
            active: [0; 2],
            selected: word(memory, shared + 0x9d8).ok_or("missing selected wave")?,
        };
        for side in 0..2 {
            let root = base + ROOT + side * STRIDE;
            let owner = word(memory, root + 8).ok_or("missing wave manager")? as usize;
            if owner == 0
                || owner.checked_add(0x4c88).is_none()
                || word(memory, owner + 0x4c80) != Some(side as u32)
                || word(memory, owner + 0x4c84) != Some(root as u32)
            {
                return Err("incorrect wave owner");
            }
            state.active[side] = word(memory, owner + 0x4b78).ok_or("missing enemy count")?;
            let cursor = word(memory, owner + CURSOR).ok_or("missing wave cursor")?;
            state.cursor[side] = cursor.try_into().map_err(|_| "invalid wave cursor")?;
            let pick =
                word(memory, shared + ORDER + 4 * cursor as usize).ok_or("missing wave index")?;
            // The original code uses cdq/idiv. Never index before the table.
            let slot = (pick as i32) % count as i32;
            if slot < 0 {
                return Err("negative wave index");
            }
            state.next[side] =
                word(memory, shared + CHOICES + 4 * slot as usize).ok_or("missing wave type")?;
        }
        Ok(state)
    }

    // This test needs a single step by one player. Simultaneous waves are
    // valid in gameplay, but cannot demonstrate independent progress.
    pub(super) fn advancing_side(self, after: Self) -> Option<usize> {
        (0..2).find(|&side| {
            let other = 1 - side;
            after.cursor[side] == self.cursor[side].wrapping_add(1)
                && after.cursor[other] == self.cursor[other]
                && after.next[other] == self.next[other]
                && after.selected == self.next[side]
        })
    }
}

#[derive(Default)]
pub(super) struct Observer {
    previous: Option<(Round, Sequence)>,
    shots: [u32; 2],
    ticks: u32,
}

impl Observer {
    pub(super) fn sample(
        &mut self,
        memory: &impl GameMemory,
        base: usize,
        round: Round,
    ) -> Result<()> {
        // The round enters active state before the ECL program populates
        // its choice table. Never take a remainder during that interval.
        if self.previous.is_none()
            && round.frame < 420
            && word(memory, base + layout::VERSUS_GLOBALS + COUNT) == Some(0)
        {
            return Ok(());
        }
        let current = Sequence::read(memory, base)?;
        if let Some((old, _)) = self.previous
            && (old.address != round.address || old.frame.checked_add(1) != Some(round.frame))
        {
            return Err("interrupted wave observation");
        }
        for (shots, input) in self.shots.iter_mut().zip(round.inputs) {
            *shots += input & 1;
        }
        if self
            .previous
            .is_none_or(|(_, prev)| prev.cursor != current.cursor)
        {
            report(
                json!({"event":"wave_observed","frame":round.frame,"wave":current,"fire_ticks":self.shots}),
            );
        }
        self.previous = Some((round, current));
        self.ticks += 1;
        if self.ticks == 1200 {
            report(
                json!({"event":"order_end","frame":round.frame,"fire_ticks":self.shots,"ticks":self.ticks}),
            );
            std::process::exit(0);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(cursor: [u32; 2], count: u32, pick: u32, owner: u32) -> Result<Sequence> {
        let mut stage = Stage::empty(Round {
            address: 1,
            frame: 60,
            flags: layout::ROUND_ACTIVE,
            inputs: [0; 2],
        });
        let put = |data: &mut [u8], offset: usize, value: u32| {
            data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        };
        let mut shared = vec![0; layout::GLOBALS_LEN];
        put(&mut shared, COUNT, count);
        put(&mut shared, CHOICES, 17);
        put(&mut shared, CHOICES + 4, 5);
        put(&mut shared, ORDER + 255 * 4, pick);
        put(&mut shared, 0x9d8, 5);
        stage.insert(
            None,
            layout::VERSUS_GLOBALS,
            Kind::Core("match_globals"),
            &shared,
        )?;
        let mut roots = [0; 2 * STRIDE];
        for (side, position) in cursor.into_iter().enumerate() {
            let manager = (side + 1) * 0x10000;
            put(&mut roots, side * STRIDE + 8, manager as u32);
            let mut data = vec![0; 0x4c88];
            put(&mut data, CURSOR, position);
            put(&mut data, 0x4b78, 1 + side as u32);
            put(&mut data, 0x4c80, side as u32);
            put(&mut data, 0x4c84, owner + (side * STRIDE) as u32);
            stage.insert(None, manager, Kind::Manager(side, 35), &data)?;
        }
        stage.insert(None, ROOT, Kind::Core("roots"), &roots)?;
        Sequence::read(&stage, 0)
    }

    #[test]
    fn independent_cursors_wrap_and_allow_repeated_choices() {
        let read = |c| sample(c, 2, 7, ROOT as u32).unwrap();
        let both = read([255, 255]);
        let left = read([0, 255]);
        let right = read([255, 0]);
        assert_eq!(left.next, [17, 5]);
        assert_eq!(left.active, [1, 2]);
        assert_eq!(both.advancing_side(left), Some(0));
        assert_eq!(both.advancing_side(right), Some(1));
        assert_eq!(both.advancing_side(read([0, 0])), None);
        assert_eq!(both.advancing_side(read([1, 255])), None);
        assert_eq!(
            both.advancing_side(Sequence {
                selected: 3,
                ..left
            }),
            None
        );
        assert_eq!(
            both.advancing_side(Sequence {
                next: [17, 9],
                ..left
            }),
            None
        );
        assert_eq!(
            left.advancing_side(Sequence {
                selected: 17,
                ..read([1, 255])
            }),
            Some(0)
        );
    }

    #[test]
    fn reject_invalid_table_indices_and_manager_identity() {
        let root = ROOT as u32;
        for count in [0, 257] {
            assert!(sample([0, 0], count, 0, root).is_err());
        }
        assert!(sample([0, 256], 2, 0, root).is_err());
        assert!(sample([0, 255], 2, u32::MAX, root).is_err());
        assert!(sample([0, 0], 2, 0, root + 4).is_err());
    }
}
