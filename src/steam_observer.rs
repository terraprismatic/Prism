use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use prism_netplay::compatibility::{Fingerprint, identify};
use prism_th19::layout;
use prism_th19::observe::{GameMemory, Round, VersusJournal, update_tasks, word};
use serde_json::json;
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

struct Process(HANDLE);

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

pub fn observe(pid: u32, seconds: u64, delay: usize) -> Result<(), Box<dyn std::error::Error>> {
    if !(1..=prism_netplay::rollback::MAX_PREDICTION).contains(&delay) {
        return Err("Packet delay must be 1 through 8 ticks".into());
    }
    if !(1..=120).contains(&seconds) {
        return Err("Observe duration must be 1–120 seconds".into());
    }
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
    let build = identify(digest)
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

    println!(
        "{}",
        json!({ "event": "layout_verified", "build": build.edition, "version": build.version, "pid": pid })
    );
    let until = Instant::now() + Duration::from_secs(seconds);
    let mut last_mode = None;
    let mut last_flags = None;
    let mut last_round = None;
    let mut frames = 0u64;
    let mut missed = 0u64;
    let mut callbacks_reported = false;
    let mut journal = VersusJournal::default();
    let mut last_inputs = None;
    let mut input_matches = 0u64;
    let mut input_mismatches = 0u64;
    let mut last_movement = None;
    let mut trace = prism_netplay::th19_replay::Trace::default();
    while Instant::now() < until {
        if let Some(address) = word(&process, base + layout::ROUND_ROOT)
            && address != 0
            && let Some(flags) = word(&process, address as usize + layout::ROUND_FLAGS)
            && last_flags != Some(flags)
        {
            last_flags = Some(flags);
            println!(
                "{}",
                json!({"event":"round_flags","flags":format!("{flags:08x}"),"frame":word(&process,address as usize+layout::ROUND_FRAME)})
            );
        }
        let mode = word(&process, base + layout::MODE).zip(word(&process, base + layout::MATCHUP));
        if mode != last_mode {
            println!("{}", json!({ "event": "game_mode", "mode": mode }));
            last_mode = mode;
        }
        if let Some(round) = Round::human_versus(&process, base) {
            if let Some(sample) = journal.sample(&process, base, round) {
                let movement = sample.movement.is_some();
                if last_movement != Some(movement) {
                    println!(
                        "{}",
                        json!({"event":"movement_coverage","frame":round.frame,"ordinary_movement":movement})
                    );
                    last_movement = Some(movement);
                }
                if let Some((player, offset)) = sample.poll.first_difference() {
                    input_mismatches += 1;
                    if input_mismatches <= 5 {
                        println!(
                            "{}",
                            json!({"event":"input_mismatch","player":player+1,"offset":offset,"frame":round.frame,"inputs":round.inputs})
                        );
                    }
                } else {
                    input_matches += 1;
                }
                if last_round.is_some_and(|(address, _)| address != round.address) {
                    trace.interrupt();
                }
                trace.push(round.frame, sample);
            }
            let rng = Round::rng(&process, base);
            if Round::human_versus(&process, base) == Some(round) {
                if !callbacks_reported
                    && let Some(app) = word(&process, base + layout::APP_ROOT)
                    && app != 0
                    && let Some(tasks) = update_tasks(&process, app as usize)
                {
                    let callbacks: Vec<_> = tasks.into_iter().map(|(priority, callback, _)| {
                            json!({ "priority": priority, "rva": callback.checked_sub(base).filter(|rva| *rva < 0x180000) })
                        }).collect();
                    println!(
                        "{}",
                        json!({ "event": "update_tasks", "callbacks": callbacks })
                    );
                    callbacks_reported = true;
                }
                let key = (round.address, round.frame);
                if last_round != Some(key) {
                    if let Some((address, previous)) = last_round
                        && address == round.address
                    {
                        missed += u64::from(round.frame.saturating_sub(previous).saturating_sub(1));
                    }
                    frames += 1;
                    if frames <= 5 || frames.is_multiple_of(60) || last_inputs != Some(round.inputs)
                    {
                        println!(
                            "{}",
                            json!({ "event": "versus_sample", "frame": round.frame, "rng": rng, "inputs": round.inputs })
                        );
                    }
                    last_inputs = Some(round.inputs);
                    last_round = Some(key);
                }
            }
        } else {
            journal.interrupt();
            trace.interrupt();
            last_round = None;
        }
        std::thread::sleep(Duration::from_millis(4));
    }
    let replay = trace.verify(delay)?;
    println!(
        "{}",
        json!({ "event": "observation_complete", "unique_frames": frames, "skipped_frame_numbers": missed,
            "ggrs_replay":replay,
            "candidate_checkpoints": journal.captured, "max_rewind_frames_in_shadow": journal.max_rewind_frames,
            "layout_changes": journal.layout_changes, "audit_failures": journal.audit_failures,
            "input_matches":input_matches,"input_mismatches":input_mismatches,
            "verified_eight_frame_shadow_round_trips": journal.verified_eight_frame_windows })
    );
    Ok(())
}
