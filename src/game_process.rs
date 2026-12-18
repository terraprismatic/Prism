use prism_th19::versus::{MatchCheck, Rules};
use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;

use crate::compatibility::{Fingerprint, identify};
use prism_th19::layout;
use prism_th19::observe::GameMemory;

use sha2::{Digest, Sha256};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, MODULEENTRY32W, Module32FirstW, TH32CS_SNAPMODULE,
    TH32CS_SNAPMODULE32,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ, QueryFullProcessImageNameW,
};

pub struct Process(HANDLE);

impl Drop for Process {
    fn drop(&mut self) {
        // SAFETY: Each wrapper owns a live Windows handle.
        unsafe { CloseHandle(self.0) };
    }
}

impl GameMemory for Process {
    fn read(&self, address: usize, output: &mut [u8]) -> bool {
        let mut length = 0;
        // SAFETY: The handle grants read access only, and output owns the buffer.
        unsafe {
            ReadProcessMemory(
                self.0,
                address as *const _,
                output.as_mut_ptr().cast(),
                output.len(),
                &mut length,
            ) != 0
                && length == output.len()
        }
    }
}

fn image_path(process: &Process) -> io::Result<PathBuf> {
    let mut path = vec![0u16; 32768];
    let mut size = path.len() as u32;
    // SAFETY: The buffer and the length are writable for this call.
    if unsafe { QueryFullProcessImageNameW(process.0, 0, path.as_mut_ptr(), &mut size) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(PathBuf::from(OsString::from_wide(&path[..size as usize])))
}

fn image_base(pid: u32) -> io::Result<usize> {
    // SAFETY: Windows takes the numeric PID and returns an owned snapshot handle.
    let snapshot =
        unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let snapshot = Process(snapshot);
    let mut entry = MODULEENTRY32W {
        dwSize: std::mem::size_of::<MODULEENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: entry carries the required size and the snapshot is live.
    if unsafe { Module32FirstW(snapshot.0, &mut entry) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let name = String::from_utf16_lossy(&entry.szModule)
        .trim_end_matches('\0')
        .to_owned();
    if !name.eq_ignore_ascii_case("th19.exe") {
        return Err(io::Error::other(
            "expected th19.exe as the running main module",
        ));
    }
    Ok(entry.modBaseAddr as usize)
}

pub fn verified(pid: u32) -> Result<(Process, usize, Fingerprint), Box<dyn std::error::Error>> {
    // SAFETY: The access mask allows querying and reading only.
    let handle =
        unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, 0, pid) };
    if handle.is_null() {
        return Err(io::Error::last_os_error().into());
    }
    let process = Process(handle);
    let path = image_path(&process)?;
    let bytes = std::fs::read(&path)?;
    let digest = Fingerprint(Sha256::digest(bytes).into());
    identify(digest)
        .filter(|build| build.version == "v1.10c")
        .ok_or("The observer requires a recognized Touhou 19 v1.10c build")?;
    let base = image_base(pid)?;
    for site in layout::CALLS {
        let mut instruction = [0; 5];
        let mut prefix = vec![0; site.target_prefix.len()];
        if !process.read(base + site.rva, &mut instruction)
            || instruction != site.instruction
            || !process.read(base + site.target, &mut prefix)
            || prefix != site.target_prefix
        {
            return Err(format!(
                "Live v1.10c instruction check failed at {:x} ({})",
                site.rva, site.name
            )
            .into());
        }
    }

    Ok((process, base, digest))
}

pub fn check_running(folder: &std::path::Path, expected: Fingerprint, rules: Rules) -> MatchCheck {
    // Only inspect a single selected install. Multiple concurrent instances
    // are ambiguous and require the PID-specific CLI.
    let Ok(expected_path) = folder.join("th19.exe").canonicalize() else {
        return MatchCheck::Unavailable;
    };
    let Some(pid) = single_game() else {
        return MatchCheck::Unavailable;
    };
    let Ok((process, base, digest)) = verified(pid) else {
        return MatchCheck::Unavailable;
    };
    if digest != expected
        || image_path(&process)
            .and_then(|p| p.canonicalize())
            .ok()
            .as_ref()
            != Some(&expected_path)
    {
        return MatchCheck::Unavailable;
    }
    MatchCheck::inspect(&process, base, rules)
}

fn single_game() -> Option<u32> {
    let pids = running_games().ok()?;
    (pids.len() == 1).then(|| pids[0])
}

pub fn running_games() -> io::Result<Vec<u32>> {
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
    };
    // SAFETY: Process owns the snapshot handle. Windows fills the sized entry.
    unsafe {
        let handle = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let snapshot = Process(handle);
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut next = Process32FirstW(snapshot.0, &mut entry);
        if next == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut pids = Vec::new();
        while next != 0 {
            if String::from_utf16_lossy(&entry.szExeFile)
                .split('\0')
                .next()
                .unwrap_or_default()
                .eq_ignore_ascii_case("th19.exe")
            {
                pids.push(entry.th32ProcessID);
            }
            next = Process32NextW(snapshot.0, &mut entry);
        }
        Ok(pids)
    }
}
