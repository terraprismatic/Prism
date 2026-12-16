//! Native shot simulation resolves sprite IDs via the animation pool. Keep
//! the active lists, free list head, serial number, and bounded pool slots.
//! Do not roll back graphics devices, resources or the draw command buffer.
use super::*;
pub(super) const LEN: usize = 0x8200f88;
const STRIDE: usize = 0x64c;
const POOL: usize = 0x754;
const FREE: usize = 0x64c076c;
const COUNT: usize = 65536;
const EDGE: usize = 1024;

pub(super) fn capture(
    stage: &mut Stage,
    prior: Option<&Stage>,
    memory: &impl GameMemory,
    manager: usize,
    buffer: &mut [u8],
) -> Result<()> {
    for (offset, len, name) in [
        (0x714, 0x40, "sprite_lists"),
        (POOL, EDGE * STRIDE, "sprite_low"),
        (POOL + (COUNT - EDGE) * STRIDE, EDGE * STRIDE, "sprite_high"),
        (FREE, 0x14, "sprite_free"),
        (0x8200f7c, 4, "sprite_serial"),
    ] {
        let data = &mut buffer[..len];
        if !memory.read(manager + offset, data) {
            return Err("animation allocation unreadable");
        }
        stage.insert(prior, manager + offset, Kind::Core(name), data)?;
    }
    validate(stage, manager)
}

pub(super) fn validate(stage: &impl GameMemory, manager: usize) -> Result<()> {
    for list in [0x714, 0x71c, 0x734, 0x73c, FREE + 4] {
        let mut node = word(stage, manager + list).ok_or("missing animation list")? as usize;
        let mut remaining = if list == FREE + 4 { 128 } else { 2 * EDGE };
        while node != 0 && remaining > 0 {
            let relative = node
                .checked_sub(manager + POOL)
                .ok_or("animation address underflow")?;
            let index = relative / STRIDE;
            if index >= COUNT || (EDGE..COUNT - EDGE).contains(&index) {
                return Err("animation outside captured pool");
            }
            let slot = word(stage, node).ok_or("animation outside captured pool")? as usize;
            let offset = slot
                .checked_sub(manager + POOL)
                .ok_or("bad animation address")?;
            if !offset.is_multiple_of(STRIDE)
                || offset / STRIDE >= COUNT
                || node != slot + if list == FREE + 4 { 0x634 } else { 0x50c }
            {
                return Err("inconsistent animation link");
            }
            node = word(stage, node + 4).ok_or("missing animation link")? as usize;
            remaining -= 1;
        }
        if (list == FREE + 4 && remaining > 0) || (list != FREE + 4 && node != 0) {
            return Err("invalid animation population");
        }
    }
    Ok(())
}

// 0xec10d allocates one embedded animation per stage quad. The
// background controller at 0xec920 advances them and consumes RNG.
pub(super) fn background(
    stage: &mut Stage,
    prior: Option<&Stage>,
    memory: &impl GameMemory,
    owner: usize,
    live: &Allocations,
    scratch: &mut [u8],
) -> Result<()> {
    let address = word(stage, owner + 0x35e8).ok_or("missing background array")? as usize;
    let header = word(stage, owner + 0x35ec).ok_or("missing stage header")? as usize;
    // The stage loader makes a private mutable copy of the STD data.
    // Object enable flags in that copy gate animation advancement.
    let size = word(stage, owner + 0x3630).ok_or("missing stage data length")? as usize;
    if size < 0x90
        || size > scratch.len()
        || live.size(header) != Some(size)
        || !memory.read(header, &mut scratch[..size])
    {
        return Err("unsupported background data");
    }
    let count = u32_at(scratch, 0) >> 16;
    let len = count * 0x634;
    if count == 0 || len > scratch.len() || live.size(address) != Some(len) {
        return Err("unsupported background array");
    }
    stage.insert(
        prior,
        header,
        Kind::Core("background_data"),
        &scratch[..size],
    )?;
    let bytes = &mut scratch[..len];
    if !memory.read(address, bytes) {
        return Err("unreadable background array");
    }
    stage.insert(prior, address, Kind::Core("background_sprites"), bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn background_animation_capture_requires_exact_array_extent() {
        let count = 2;
        let size = count * 0x634;
        let mut live = Allocations::default();
        let mut data = vec![0x52u8; size];
        let addr = data.as_mut_ptr();
        let mut scratch = vec![0; size];
        let mut header = vec![0u8; 0x100];
        header[2] = count as u8;
        // SAFETY: Private backing is kept alive below.
        unsafe {
            live.register(header.as_mut_ptr(), header.len());
        }
        let header_addr = header.as_ptr().addr();
        let round = Round {
            frame: 1,
            address: 1,
            inputs: [0; 2],
            flags: layout::ROUND_ACTIVE,
        };
        let mut stage = Stage::empty(round);
        let mut memory = Stage::empty(round);
        let mut controller = vec![0; 0x3638];
        controller[0x35e8..0x35ec].copy_from_slice(&(addr.addr() as u32).to_le_bytes());
        controller[0x35ec..0x35f0].copy_from_slice(&(header_addr as u32).to_le_bytes());
        controller[0x3630..0x3634].copy_from_slice(&(header.len() as u32).to_le_bytes());
        stage
            .insert(None, 0x1000, Kind::Manager(0, 22), &controller)
            .unwrap();
        memory
            .insert(None, header_addr, Kind::Core("header"), &header)
            .unwrap();
        memory
            .insert(None, addr.addr(), Kind::Core("actual"), &data)
            .unwrap();
        // SAFETY: Private vector backing stays alive throughout this test.
        unsafe {
            live.register(addr, size - 1);
        }
        assert!(background(&mut stage, None, &memory, 0x1000, &live, &mut scratch).is_err());
        live.remove(addr);
        unsafe {
            live.register(addr, size);
        }
        background(&mut stage, None, &memory, 0x1000, &live, &mut scratch).unwrap();
        assert_eq!(word(&stage, addr.addr() + size - 4), Some(0x52525252));
    }
    struct Pool {
        manager: usize,
        corrupt: bool,
    }
    impl GameMemory for Pool {
        fn read(&self, addr: usize, out: &mut [u8]) -> bool {
            out.fill(0);
            let pool = self.manager + POOL;
            let mut put =
                |at: usize, x: usize| out[at..at + 4].copy_from_slice(&(x as u32).to_le_bytes());
            match addr - self.manager {
                0x714 => put(0, pool + 0x50c),
                POOL => {
                    put(0x50c, pool);
                    if self.corrupt {
                        put(0x510, pool + STRIDE * EDGE + 0x50c);
                    }
                    for i in 1..=128 {
                        let node = STRIDE * i + 0x634;
                        put(node, pool + STRIDE * i);
                        put(node + 4, pool + node + STRIDE);
                    }
                }
                FREE => put(4, pool + STRIDE + 0x634),
                _ => {}
            }
            true
        }
    }
    #[test]
    fn reject_links_that_leave_the_captured_slots() {
        let mut scratch = vec![0; EDGE * STRIDE];
        for corrupt in [false, true] {
            let mem = Pool {
                manager: 0x10000,
                corrupt,
            };
            let mut stage = Stage::empty(Round {
                frame: 1,
                address: 1,
                inputs: [0; 2],
                flags: layout::ROUND_ACTIVE,
            });
            let result = capture(&mut stage, None, &mem, mem.manager, &mut scratch);
            assert_eq!(result.is_err(), corrupt);
        }
    }
}
