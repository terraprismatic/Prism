use super::*;

#[derive(Debug)]
pub struct Audit {
    pub start_frame: u32,
    pub end_frame: u32,
    pub restored_bytes: usize,
    pub restore_us: u128,
    pub created: usize,
    pub removed: usize,
    pub replayed: usize,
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
        for page in &self.pages {
            data.extend_from_slice(page);
        }
        data
    }
}

impl StageImage {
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
                    .zip(&previous.pages)
                    .zip(&region.pages)
                {
                    if !Arc::ptr_eq(old, new) {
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
