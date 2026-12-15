use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use prism_netplay::compatibility::{Manifest, identify};
use prism_netplay::installation::{Installation, Profile, profiles};

#[cfg(windows)]
#[path = "../steam_observer.rs"]
mod steam_observer;

fn main() -> ExitCode {
    match run(std::env::args_os().skip(1).collect()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: Vec<OsString>) -> Result<(), Box<dyn std::error::Error>> {
    let help = "Usage:\n  prism-check benchmark\n  prism-check versus PID RULES.json\n  prism-check profiles GAME_FOLDER\n  prism-check inspect GAME_FOLDER [PROFILE]\n  prism-check compare LOCAL.json PEER.json\n  prism-check probe GAME_FOLDER PROFILE PRISM_TH19.dll STAGE_PARENT\n  prism-check stage-probe GAME_FOLDER Stock PRISM_TH19.dll STAGE_PARENT\n  prism-check rules-probe GAME_FOLDER PRISM_TH19.dll STAGE_PARENT RULES.json\n  prism-check rollback-layout GAME_FOLDER\n  prism-check observe PID SECONDS [PACKET_DELAY_TICKS]\n  prism-check stage PID SECONDS";
    match args.as_slice() {
        #[cfg(windows)]
        [command, pid, path] if command == "versus" => {
            use prism_th19::versus::{MatchCheck, Rules};
            let rules: Rules = serde_json::from_reader(std::fs::File::open(path)?)?;
            rules.encode().ok_or("Invalid match rules")?;
            let (process, base, _) =
                prism_netplay::game_process::verified(pid.to_string_lossy().parse()?)?;
            let result = MatchCheck::inspect(&process, base, rules);
            println!(
                "{}",
                serde_json::json!({"check":result,"active":Rules::read(&process,base),"expected":rules})
            );
            if result != MatchCheck::Verified {
                return Err(result.label().into());
            }
        }
        [command, game] if command == "profiles" => {
            for profile in profiles(Path::new(game))? {
                println!("{}", profile.label());
            }
        }
        [command, game] | [command, game, _] if command == "inspect" => {
            let profile = arg_profile(args.get(2))?;
            let install = Installation::scan(Path::new(game), profile)?;
            println!("{}", serde_json::to_string_pretty(&install.manifest)?);
        }
        [command, local, peer] if command == "compare" => {
            let local = parse_manifest(Path::new(local))?;
            let peer = parse_manifest(Path::new(peer))?;
            local.compare(&peer)?;
            println!(
                "Matching installation fingerprints ({} / {}).",
                local.build_label(),
                local.balance_label()
            );
        }
        [command, game, module, parent, config] if command == "rules-probe" => {
            let rules = serde_json::from_reader(std::fs::File::open(config)?)?;
            let install = Installation::scan(Path::new(game), Profile::Stock)?;
            let stage = install.stage_versus(Path::new(parent), Path::new(module), rules)?;
            let _launcher = stage.command().spawn()?;
            println!("{}", stage.persist().display());
        }
        [command, game] if command == "rollback-layout" => {
            let exe = Path::new(game).join("th19.exe");
            let bytes = std::fs::read(exe)?;
            prism_th19::layout::verify_image(&bytes)?;
            for site in prism_th19::layout::CALLS {
                println!(
                    "{} RVA {:06x} calls {:06x}",
                    site.name, site.rva, site.target
                );
            }
        }
        #[cfg(windows)]
        [command, pid, duration] if command == "stage" => {
            steam_observer::stage(
                pid.to_string_lossy().parse()?,
                duration.to_string_lossy().parse()?,
            )?;
        }
        #[cfg(windows)]
        [command, pid, duration] | [command, pid, duration, _] if command == "observe" => {
            let pid = pid.to_string_lossy().parse::<u32>()?;
            let seconds = duration.to_string_lossy().parse::<u64>()?;
            let delay = args
                .get(3)
                .map(|s| s.to_string_lossy().parse::<usize>())
                .transpose()?
                .unwrap_or(3);
            steam_observer::observe(pid, seconds, delay)?;
        }
        [command, game, profile, module, parent]
            if command == "probe" || command == "stage-probe" =>
        {
            let restore_trial = command == "stage-probe";
            if restore_trial && profile != "Stock" {
                return Err(
                    "The experimental restore probe supports only the stock standalone layout"
                        .into(),
                );
            }
            let install = Installation::scan(Path::new(game), arg_profile(Some(profile))?)?;
            if !identify(install.manifest.executable).is_some_and(|build| build.probe_available) {
                return Err(format!(
                    "The frame probe currently requires Standalone v1.10c. Found {}.",
                    install.manifest.build_label()
                )
                .into());
            }
            let stage = install.stage(Path::new(parent), Some(Path::new(module)))?;
            let path = stage.path().canonicalize()?;
            let mut command = stage.command();
            if restore_trial {
                command.env("PRISM_STAGE_TRIAL", "1");
            } else {
                command.env_remove("PRISM_STAGE_TRIAL");
            }
            let _launcher = command.spawn()?;
            stage.persist();
            println!("{}", path.display());
        }
        [command] if command == "benchmark" => {
            for report in prism_netplay::th19_replay::benchmark()? {
                println!("{}", serde_json::to_string(&report)?);
            }
        }
        [] => println!("{help}"),
        _ => return Err(help.into()),
    }
    Ok(())
}

fn arg_profile(name: Option<&OsString>) -> Result<Profile, Box<dyn std::error::Error>> {
    let label = name
        .map(|name| name.to_str().ok_or("profile names must be UTF-8"))
        .transpose()?;
    Ok(match label {
        None | Some("Stock") => Profile::Stock,
        Some(name) => Profile::Thcrap(name.to_owned()),
    })
}

fn parse_manifest(path: &Path) -> Result<Manifest, Box<dyn std::error::Error>> {
    let path = PathBuf::from(path);
    Ok(serde_json::from_reader(std::fs::File::open(path)?)?)
}
