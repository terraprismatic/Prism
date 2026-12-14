//! Reversible byte deltas over explicitly captured Touhou 19 regions.

const BLOCK: usize = 256;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Region {
    pub name: &'static str,
    pub address: usize,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Checkpoint(pub Vec<Region>);

impl Checkpoint {
    pub fn changed_from(&self, previous: &Self) -> Result<Delta, &'static str> {
        if self.0.len() != previous.0.len() {
            return Err("snapshot region count changed");
        }
        let mut changes = Vec::new();
        let mut layout = Vec::new();
        for (index, (after, before)) in self.0.iter().zip(&previous.0).enumerate() {
            if after.name != before.name
                || after.address != before.address
                || after.bytes.len() != before.bytes.len()
            {
                return Err("snapshot region changed address, name, or size");
            }
            layout.push((after.name, after.address, after.bytes.len()));
            for (block, (old, new)) in before
                .bytes
                .chunks(BLOCK)
                .zip(after.bytes.chunks(BLOCK))
                .enumerate()
            {
                if old != new {
                    changes.push(Change {
                        region: index,
                        offset: block * BLOCK,
                        before: old.to_vec(),
                        after: new.to_vec(),
                    });
                }
            }
        }
        Ok(Delta { layout, changes })
    }
}

struct Change {
    region: usize,
    offset: usize,
    before: Vec<u8>,
    after: Vec<u8>,
}

/// Keep independent endpoints so an omitted change is detected even if
/// applying the reverse and forward deltas would cancel the mistake.
#[derive(Default)]
pub(crate) struct Window {
    oldest: Option<Checkpoint>,
    latest: Option<Checkpoint>,
    deltas: std::collections::VecDeque<Delta>,
}

impl Window {
    pub fn clear(&mut self) {
        self.oldest = None;
        self.latest = None;
        self.deltas.clear();
    }

    pub fn push(&mut self, next: Checkpoint) -> Result<usize, &'static str> {
        if let Some(previous) = &self.latest {
            let delta = next.changed_from(previous)?;
            if self.deltas.len() == 8 {
                self.deltas[0].redo(self.oldest.as_mut().ok_or("missing oldest state")?)?;
                self.deltas.pop_front();
            }
            self.deltas.push_back(delta);
        } else {
            self.oldest = Some(next.clone());
        }
        self.latest = Some(next);
        Ok(self.deltas.len())
    }

    pub fn audit(&self) -> Result<bool, &'static str> {
        let Some(latest) = self.latest.as_ref().filter(|_| self.deltas.len() == 8) else {
            return Ok(false);
        };
        let mut restored = latest.clone();
        for delta in self.deltas.iter().rev() {
            delta.undo(&mut restored)?;
        }
        if self.oldest.as_ref() != Some(&restored) {
            return Err("rewound state differs from original capture");
        }
        for delta in &self.deltas {
            delta.redo(&mut restored)?;
        }
        Ok(restored == *latest)
    }
}

pub(crate) struct Delta {
    layout: Vec<(&'static str, usize, usize)>,
    changes: Vec<Change>,
}

impl Delta {
    #[cfg(any(test, all(windows, target_arch = "x86")))]
    pub fn changed_bytes(&self) -> Vec<(&'static str, usize)> {
        let mut totals: Vec<_> = self.layout.iter().map(|&(name, _, _)| (name, 0)).collect();
        for change in &self.changes {
            totals[change.region].1 += change
                .before
                .iter()
                .zip(&change.after)
                .filter(|(a, b)| a != b)
                .count();
        }
        totals
    }

    pub fn undo(&self, target: &mut Checkpoint) -> Result<(), &'static str> {
        self.apply(target, |change| (&change.after, &change.before))
    }

    pub fn redo(&self, target: &mut Checkpoint) -> Result<(), &'static str> {
        self.apply(target, |change| (&change.before, &change.after))
    }

    fn apply<'a>(
        &'a self,
        checkpoint: &mut Checkpoint,
        bytes: impl Fn(&'a Change) -> (&'a [u8], &'a [u8]),
    ) -> Result<(), &'static str> {
        if checkpoint.0.len() != self.layout.len()
            || checkpoint
                .0
                .iter()
                .zip(&self.layout)
                .any(|(region, layout)| {
                    (region.name, region.address, region.bytes.len()) != *layout
                })
        {
            return Err("snapshot region layout differs");
        }
        for change in &self.changes {
            let (source, _) = bytes(change);
            if &checkpoint.0[change.region].bytes[change.offset..change.offset + source.len()]
                != source
            {
                return Err("snapshot changed since this delta was recorded");
            }
        }
        for change in &self.changes {
            let (_, destination) = bytes(change);
            checkpoint.0[change.region].bytes[change.offset..change.offset + destination.len()]
                .copy_from_slice(destination);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audits_both_endpoints_after_eviction_and_detects_a_missing_change() {
        let mut window = Window::default();
        for frame in 0..40 {
            let mut bytes = vec![0; 257];
            bytes[0] = frame;
            bytes[256] = u8::from(frame >= 35);
            window
                .push(Checkpoint(vec![Region {
                    name: "inputs",
                    address: 1,
                    bytes,
                }]))
                .unwrap();
            assert_eq!(window.audit(), Ok(frame >= 8));
        }
        assert_eq!(window.oldest.as_ref().unwrap().0[0].bytes[0], 31);
        window.deltas[3].changes.pop();
        assert!(window.audit().is_err());
    }

    #[test]
    fn restores_and_reapplies_an_eight_frame_window_across_regions() {
        let original = Checkpoint(vec![
            Region {
                name: "player_1",
                address: 1000,
                bytes: vec![0; 777],
            },
            Region {
                name: "rng_1",
                address: 16000,
                bytes: vec![0; 4],
            },
        ]);
        let mut state = original.clone();
        let mut deltas = vec![];
        for frame in 0..8 {
            let previous = state.clone();
            state.0[0].bytes[frame * 100] = frame as u8 + 1;
            state.0[1].bytes[2] = frame as u8 + 1;
            let delta = state.changed_from(&previous).unwrap();
            assert_eq!(delta.changed_bytes(), [("player_1", 1), ("rng_1", 1)]);
            deltas.push(delta);
        }
        let latest = state.clone();
        for delta in deltas.iter().rev() {
            delta.undo(&mut state).unwrap();
        }
        assert_eq!(original, state);
        for delta in &deltas {
            delta.redo(&mut state).unwrap();
        }
        assert_eq!(latest, state);
    }

    #[test]
    fn rejects_a_replaced_region_and_leaves_other_regions_untouched() {
        let first = Checkpoint(vec![
            Region {
                name: "inputs",
                address: 200,
                bytes: vec![1; 40],
            },
            Region {
                name: "match",
                address: 500,
                bytes: vec![2; 60],
            },
        ]);
        let mut second = first.clone();
        second.0[0].bytes[0] = 3;
        second.0[1].bytes[59] = 4;
        let delta = second.changed_from(&first).unwrap();
        second.0[1].address = 501;
        assert!(second.changed_from(&first).is_err());
        assert!(delta.undo(&mut second).is_err());
        second.0[1].address = 500;
        second.0[1].bytes[59] = 5;
        assert!(delta.undo(&mut second).is_err());
        assert_eq!(second.0[0].bytes[0], 3);
    }
}
