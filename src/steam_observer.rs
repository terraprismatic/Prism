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
    let (process, base) = checked_game(pid, seconds)?;
    observe_game(process, base, seconds, delay)
}

fn checked_game(pid: u32, seconds: u64) -> Result<(Process, usize), Box<dyn std::error::Error>> {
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
    Ok((process, base))
}

pub fn stage(pid: u32, seconds: u64) -> Result<(), Box<dyn std::error::Error>> {
    let (process, base) = checked_game(pid, seconds)?;
    let until = Instant::now() + Duration::from_secs(seconds);
    let mut history = prism_th19::stage::History::default();
    let mut frames = 0usize;
    let mut errors = std::collections::BTreeMap::new();
    let mut peak = [0; 2];
    let mut enemies = [0; 2];
    let mut windows = 0;
    let mut trials = Vec::new();
    let mut stable = None;
    let mut max_activity = 0;
    let mut elapsed = 0;
    while Instant::now() < until {
        let Some(round) = Round::human_versus(&process, base) else {
            history.clear();
            std::thread::sleep(Duration::from_millis(4));
            continue;
        };
        if history.latest().is_some_and(|s| s.frame() == round.frame) {
            std::thread::sleep(Duration::from_millis(1));
            continue;
        }
        let start = Instant::now();
        if let Err(e) = history.capture(&process, base, round) {
            *errors.entry(e).or_insert(0usize) += 1;
            std::thread::sleep(Duration::from_millis(1));
            continue;
        }
        let micros = start.elapsed().as_micros();
        elapsed += micros;
        let state = history.latest().unwrap();
        for i in 0..2 {
            peak[i] = peak[i].max(state.bullets[i]);
            enemies[i] = enemies[i].max(state.enemies[i]);
        }
        frames += 1;
        if let Ok(old) = history.checkpoint(8) {
            windows += 1;
            if stable.is_none() && history.stable_entities() {
                stable = Some(history.window()?);
            }
            let activity = state.enemies[0].abs_diff(old.enemies[0])
                + state.enemies[1].abs_diff(old.enemies[1])
                + state.bullets.iter().sum::<usize>();
            if windows == 1 || activity > max_activity {
                max_activity = activity;
                trials.truncate(1);
                trials.push(history.window()?);
            }
        }
        if frames <= 3 || frames.is_multiple_of(60) {
            println!(
                "{}",
                json!({"event":"stage_sample","frame":state.frame(),"bytes":state.bytes,
                "fresh_bytes":state.fresh_bytes,"bullets":state.bullets,"enemies":state.enemies,"capture_us":micros})
            );
        }
    }
    let mut diverged = false;
    for window in trials.into_iter().chain(stable) {
        let audit = window.audit()?;
        diverged |= audit.first_input_mismatch.is_some()
            || audit.first_movement_mismatch.is_some()
            || audit.input_steps != 8;
        println!(
            "{}",
            json!({"event":"stage_restore_verified","from":audit.end_frame,"to":audit.start_frame,
            "restored_bytes":audit.restored_bytes,"restore_us":audit.restore_us,
            "private_trial_bytes":audit.trial_bytes,
            "catch_up":{"input_steps":audit.input_steps,"movement_steps":audit.movement_steps,
                "first_input_mismatch":audit.first_input_mismatch,"first_movement_mismatch":audit.first_movement_mismatch},
            "verified_forward_frames":audit.replayed,"enemy_births":audit.created,"enemy_removals":audit.removed})
        );
    }
    println!(
        "{}",
        json!({"event":"stage_complete","frames":frames,"eight_frame_windows":windows,
        "peak_bullets":peak,"peak_enemies":enemies,"mean_capture_us":elapsed/(frames.max(1) as u128),"rejected":errors})
    );
    if windows == 0 {
        return Err("No uninterrupted eight-frame stage window was captured".into());
    }
    if diverged {
        return Err("Stage bytes restored but input or movement catch-up diverged".into());
    }
    Ok(())
}

fn observe_game(
    process: Process,
    base: usize,
    seconds: u64,
    delay: usize,
) -> Result<(), Box<dyn std::error::Error>> {
    let until = Instant::now() + Duration::from_secs(seconds);
    let mut last_mode = None;
    let mut last_rules = None;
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
            use prism_th19::versus::{self, Rules};
            let rules = Rules::read(&process, base);
            if last_rules != Some((round.address, rules)) {
                let roster = versus::saved_roster(&process, base);
                println!(
                    "{}",
                    json!({"event":"active_versus_rules","rules":rules,"saved_characters":roster.map(u32::count_ones),
                    "full_roster":roster==Some(versus::FULL_ROSTER) || versus::roster_enabled(&process,base)})
                );
                last_rules = Some((round.address, rules));
                trace.interrupt();
                journal.interrupt();
            }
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
