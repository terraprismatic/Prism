//! Locations checked against the standalone Touhou 19 v1.10c executable.

#[derive(Clone, Copy)]
pub struct CallSite {
    pub name: &'static str,
    pub rva: usize,
    pub instruction: [u8; 5],
    pub target: usize,
    pub target_prefix: &'static [u8],
}

pub const UPDATE: CallSite = CallSite {
    name: "prism_run_update",
    rva: 0x0b7672,
    instruction: [0xe8, 0x89, 0xf9, 0x01, 0x00],
    target: 0x0d7000,
    target_prefix: &[0x55, 0x8b, 0xec, 0x51, 0x80, 0x3d],
};

pub const DRAW: CallSite = CallSite {
    name: "prism_run_draw",
    rva: 0x0b76eb,
    instruction: [0xe8, 0xb0, 0xfa, 0x01, 0x00],
    target: 0x0d71a0,
    target_prefix: &[0x55, 0x8b, 0xec, 0x51, 0x80, 0x3d],
};

pub const ALLOCATE: CallSite = CallSite {
    name: "prism_allocate",
    rva: 0x0d6ba2,
    instruction: [0xe8, 0x16, 0xc8, 0xf8, 0xff],
    target: 0x0633bd,
    target_prefix: &[0x55, 0x8b, 0xec],
};

pub const FREE: CallSite = CallSite {
    name: "prism_free",
    rva: 0x0d6b13,
    instruction: [0xe8, 0xd5, 0xc8, 0xf8, 0xff],
    target: 0x0633ed,
    target_prefix: &[0xe9, 0xe9, 0x70, 0x01, 0x00],
};

pub const CALLS: [CallSite; 4] = [UPDATE, DRAW, ALLOCATE, FREE];

pub const INPUT_POLL: usize = 0x0b888a;
pub const INPUT_POLL_BYTES: [u8; 10] = [0x69, 0x86, 0x24, 0x2e, 0, 0, 0xd4, 0x03, 0, 0];

pub const RNG_WORDS: [usize; 4] = [0x1c6624, 0x1c6634, 0x1c663c, 0x1c664c];
pub const P1_INPUT: usize = 0x223e40;
pub const P2_INPUT: usize = 0x224100;
pub const INPUT_BLOCK_LEN: usize = 0x2c0;
pub const P1_PREVIOUS: usize = P1_INPUT + 4 * INPUT_BLOCK_LEN;
pub const P2_PREVIOUS: usize = P1_PREVIOUS + INPUT_BLOCK_LEN;
pub const ROUND_ROOT: usize = 0x1d1a54;
pub const ROUND_LEN: usize = 0x180;
pub const ROUND_FLAGS: usize = 0x140;
pub const ROUND_ACTIVE: u32 = 0x04000000;
// 0x03000000 stays set after resuming. Only 0x10 tracks the open pause menu.
pub const ROUND_PAUSED_OR_TRANSITION: u32 = 0x00010094;
pub const ROUND_FRAME: usize = 0x14;
pub const VERSUS_GLOBALS: usize = 0x22b0c0;
pub const GLOBALS_LEN: usize = 0xa68;
pub const MODE: usize = VERSUS_GLOBALS + 0x194;
pub const MATCHUP: usize = VERSUS_GLOBALS + 0x198;
pub const P1_ROOT: usize = 0x1d1a64;
pub const P2_ROOT: usize = 0x1d1aa0;
pub const PLAYER_PREFIX_LEN: usize = 0x2234;
pub const GAME_SPEED: usize = 0x1c6418;

pub const APP_ROOT: usize = 0x1d1a24;
pub const UPDATE_LIST: usize = 0x18;
pub const GAME_TASK_PRIORITY: u32 = 15;
pub const GAME_TASK_CALLBACK: usize = 0x13a1c0;
pub const GAME_TASK_LEN: usize = 0x408;

pub fn verify_image(image: &[u8]) -> Result<(), String> {
    let fail = || "expected a 32-bit Windows PE file".to_owned();
    if !image.starts_with(b"MZ") {
        return Err(fail());
    }
    let pe = read32(image, 0x3c).ok_or_else(fail)? as usize;
    if pe > image.len().saturating_sub(24)
        || image.get(pe..pe + 4) != Some(b"PE\0\0")
        || read16(image, pe + 4) != Some(0x14c)
        || read16(image, pe + 24) != Some(0x10b)
    {
        return Err(fail());
    }
    let count = usize::from(read16(image, pe + 6).ok_or_else(fail)?);
    let optional_len = usize::from(read16(image, pe + 20).ok_or_else(fail)?);
    let sections = (pe + 24).checked_add(optional_len).ok_or_else(fail)?;
    let table_len = count * 40;
    let table = image
        .get(sections..sections.checked_add(table_len).ok_or_else(fail)?)
        .ok_or_else(fail)?;
    let code_at = |rva: usize, length: usize| {
        for header in table.chunks_exact(40) {
            let size = read32(header, 16)? as usize;
            let address = read32(header, 12)? as usize;
            let flags = read32(header, 36)?;
            let Some(offset) = rva.checked_sub(address) else {
                continue;
            };
            if flags & 0x2000_0000 != 0 && offset.checked_add(length)? <= size {
                let at = (read32(header, 20)? as usize).checked_add(offset)?;
                return image.get(at..at.checked_add(length)?);
            }
        }
        None
    };
    for site in CALLS {
        if code_at(site.rva, site.instruction.len()) != Some(&site.instruction) {
            return Err(format!(
                "{}: unexpected instruction at RVA {:x}",
                site.name, site.rva
            ));
        }
        let relative = i32::from_le_bytes(site.instruction[1..].try_into().unwrap());
        if (site.rva + 5).checked_add_signed(relative as isize) != Some(site.target)
            || code_at(site.target, site.target_prefix.len()) != Some(site.target_prefix)
        {
            return Err(format!(
                "{}: unexpected callee at RVA {:x}",
                site.name, site.target
            ));
        }
    }
    if code_at(INPUT_POLL, INPUT_POLL_BYTES.len()) != Some(&INPUT_POLL_BYTES) {
        return Err("Unexpected input-poll instructions".to_owned());
    }
    for site in crate::versus::ROSTER {
        if code_at(site.rva, site.original.len()) != Some(site.original) {
            return Err(format!(
                "Unexpected Versus roster instruction at {:x}",
                site.rva
            ));
        }
    }
    if code_at(crate::versus::SETUP, 6) != Some(&crate::versus::SETUP_BYTES) {
        return Err("Unexpected Versus setup instructions".into());
    }
    Ok(())
}

fn read16(bytes: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        bytes.get(offset..offset.checked_add(2)?)?.try_into().ok()?,
    ))
}

fn read32(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(offset..offset.checked_add(4)?)?.try_into().ok()?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_calls_and_rejects_a_different_target_or_call() {
        let mut image = vec![0; 0x160000];
        image[..2].copy_from_slice(b"MZ");
        image[0x3c..0x40].copy_from_slice(&0x40u32.to_le_bytes());
        image[0x40..0x44].copy_from_slice(b"PE\0\0");
        image[0x44..0x46].copy_from_slice(&0x14cu16.to_le_bytes());
        image[0x46..0x48].copy_from_slice(&1u16.to_le_bytes());
        image[0x54..0x56].copy_from_slice(&0x20u16.to_le_bytes());
        image[0x58..0x5a].copy_from_slice(&0x10bu16.to_le_bytes());
        image[0x88..0x8c].copy_from_slice(&0x160000u32.to_le_bytes());
        image[0x9c..0xa0].copy_from_slice(&0x20000000u32.to_le_bytes());
        for call in CALLS {
            image[call.rva..call.rva + 5].copy_from_slice(&call.instruction);
            image[call.target..call.target + call.target_prefix.len()]
                .copy_from_slice(call.target_prefix);
        }
        image[INPUT_POLL..INPUT_POLL + INPUT_POLL_BYTES.len()].copy_from_slice(&INPUT_POLL_BYTES);
        use crate::versus::{ROSTER, SETUP, SETUP_BYTES};
        for site in ROSTER {
            image[site.rva..site.rva + site.original.len()].copy_from_slice(site.original);
        }
        image[SETUP..SETUP + 6].copy_from_slice(&SETUP_BYTES);
        verify_image(&image).unwrap();
        image[ROSTER[0].rva] ^= 1;
        assert!(verify_image(&image).is_err());
        image[ROSTER[0].rva] ^= 1;
        image[UPDATE.target] ^= 1;
        assert!(verify_image(&image).unwrap_err().contains("callee"));
        image[UPDATE.target] ^= 1;
        image[UPDATE.rva] ^= 1;
        assert!(verify_image(&image).unwrap_err().contains("instruction"));
        assert!(verify_image(&image[..0x50]).is_err());
    }
}
