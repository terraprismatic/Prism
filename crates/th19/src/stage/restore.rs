use super::*;
use crate::input::{InputBlock, Poll};
use crate::movement::{Movement, Sample};

#[derive(Debug)]
pub struct Audit {
    pub trial_bytes: Option<usize>,
    pub start_frame: u32,
    pub end_frame: u32,
    pub restored_bytes: usize,
    pub restore_us: u128,
    pub created: usize,
    pub removed: usize,
    pub replayed: usize,
    pub input_steps: usize,
    pub movement_steps: usize,
    pub first_input_mismatch: Option<u32>,
    pub first_movement_mismatch: Option<u32>,
}

#[derive(Default)]
pub struct Changes {
    pub created: usize,
    pub removed: usize,
    pub bytes: usize,
}

/// Writable, contiguous copies of each allocation in a local address space.
/// Pointer values are resolved through GameMemory, never dereferenced.
pub struct StageImage {
    source: Stage,
    data: BTreeMap<usize, Vec<u8>>,
}

impl GameMemory for StageImage {
    fn read(&self, address: usize, output: &mut [u8]) -> bool {
        let Some((&base, bytes)) = self.data.range(..=address).next_back() else {
            return false;
        };
        let offset = address - base;
        let Some(input) = bytes.get(offset..offset.saturating_add(output.len())) else {
            return false;
        };
        output.copy_from_slice(input);
        true
    }
}

impl Region {
    fn same_allocation(&self, other: &Self) -> bool {
        self.len == other.len && self.kind == other.kind
    }
    fn materialize(&self) -> Vec<u8> {
        let mut data = Vec::with_capacity(self.len);
        for page in self.pages.iter() {
            data.extend_from_slice(page);
        }
        data
    }
}

impl StageImage {
    /// Seed the input/movement simulation directly from restored bytes.
    pub fn simulation(&self) -> Option<Sample> {
        let bytes = |kind| {
            let (&address, _) = self.source.regions.iter().find(|(_, r)| r.kind == kind)?;
            self.data.get(&address).map(Vec::as_slice)
        };
        let input = |name| InputBlock::decode(bytes(Kind::Core(name))?);
        let poll = Poll {
            current: [input("p1_input")?, input("p2_input")?],
            previous: [input("p1_previous")?, input("p2_previous")?],
        };
        let movement = if bytes(Kind::Core("game_speed"))? == 1.0f32.to_le_bytes() {
            Movement::decode(bytes(Kind::Manager(0, 28))?)
                .zip(Movement::decode(bytes(Kind::Manager(1, 28))?))
                .map(|(p1, p2)| [p1, p2])
        } else {
            None
        };
        Some(Sample { poll, movement })
    }

    pub(super) fn trial(&mut self, frames: &[Stage]) -> Result<Option<usize>> {
        let mut registry = trial::Allocations::default();
        for (&address, bytes) in &mut self.data {
            // SAFETY: No image buffers can be moved, freed or accessed through
            // other handles while this function holds exclusive access.
            unsafe { registry.bind(address, bytes.as_mut_ptr(), bytes.len()) };
        }
        let refs: Vec<_> = frames.iter().collect();
        // SAFETY: The registry points only into this private copy. The
        // captured game's addresses serve exclusively as lookup keys.
        let outcome = unsafe { trial::round_trip(&refs, &registry, registry.sequence()) };
        match outcome {
            Ok(stats) => Ok(Some(stats.bytes)),
            Err("object changed identity" | "incomplete or changing population") => Ok(None),
            Err(e) => Err(e),
        }
    }
    pub fn new(stage: &Stage) -> Self {
        let data = stage
            .regions
            .iter()
            .map(|(&start, r)| (start, r.materialize()))
            .collect();
        Self {
            source: stage.clone(),
            data,
        }
    }

    pub fn verify(&self, stage: &Stage) -> Result<()> {
        if self.data.len() != stage.regions.len() || self.source.frame() != stage.frame() {
            return Err("wrong stage frame or allocation count");
        }
        for (&start, region) in &stage.regions {
            let data = self.data.get(&start).ok_or("missing restored region")?;
            if data.len() != region.len
                || !self.source.regions[&start].same_allocation(region)
                || !data.chunks(PAGE).eq(region.pages.iter().map(AsRef::as_ref))
            {
                return Err("restored stage differs from original capture");
            }
        }
        Ok(())
    }

    /// Restore changed pages and reconcile enemy lifetimes. The backing data is
    /// private, so pages shared by the two snapshots need no copy or comparison.
    pub fn restore(&mut self, target: &Stage) -> Result<Changes> {
        if !self.source.same_roots(target) {
            return Err("cannot restore across stage layouts");
        }
        let mut changes = Changes::default();
        self.data.retain(|address, _| {
            let keep = target
                .regions
                .get(address)
                .is_some_and(|r| r.same_allocation(&self.source.regions[address]));
            changes.removed += usize::from(!keep);
            keep
        });
        for (&address, region) in &target.regions {
            if let Some(data) = self.data.get_mut(&address) {
                let previous = &self.source.regions[&address];
                for ((bytes, old), new) in data
                    .chunks_mut(PAGE)
                    .zip(previous.pages.iter())
                    .zip(region.pages.iter())
                {
                    if !SharedPage::ptr_eq(old, new) {
                        bytes.copy_from_slice(new);
                        changes.bytes += new.len();
                    }
                }
            } else {
                self.data.insert(address, region.materialize());
                changes.created += 1;
                changes.bytes += region.len;
            }
        }
        self.source = target.clone();
        Ok(changes)
    }
}
