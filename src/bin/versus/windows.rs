use prism_netplay::{
    compatibility::{Manifest, identify},
    game_process::running_games,
    installation::{Installation, Profile},
    pairing::{self, Progress},
    rooms::Role,
    trial::{Outcome, Result, Trial, local_rooms},
};
use prism_th19::bridge::Pick;
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};
use tokio::{sync::oneshot, time::sleep};

mod display;
mod memory;
mod ui;

const LOADER: &str = "d374d4b9fee99052d74b2f1899bb9dff540e891f205b9434dbb4a04320a39a3c";
const MODULE: &str = "modules/th19_prism.dll";
const MARKER: &str = "modules/prism-lab.txt";
const HOST: &str = "modules/prism-lab.jsonl";
const GUEST: &str = "modules/prism-guest.jsonl";
const PROXY: &str = "d3d9.dll";
const GAME: &str = "th19.exe";

fn steam_folder() -> PathBuf {
    env::var_os("PRISM_STEAM")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env::var_os("ProgramFiles(x86)").unwrap_or_default()).join("Steam")
        })
}

fn directory() -> Result<PathBuf> {
    Ok(env::current_exe()?
        .parent()
        .ok_or("Missing trial directory")?
        .to_owned())
}

fn game_folder() -> PathBuf {
    if let Some(path) = env::var_os("PRISM_TH19") {
        return path.into();
    }
    if let Ok(dir) = directory()
        && let Ok(path) = fs::read_to_string(dir.join("game-folder.txt"))
        && Path::new(path.trim()).join(GAME).is_file()
    {
        return path.trim().into();
    }
    steam_folder().join("steamapps/common/th19")
}

struct Setup {
    steam: Option<PathBuf>,
    game: PathBuf,
    loader: Vec<u8>,
    adapter: Vec<u8>,
    manifest: Manifest,
    display: display::Display,
}
impl Setup {
    fn read(path: &Path, local: bool) -> Result<Self> {
        let dir = directory()?;
        let steam = steam_folder();
        if !path.join(GAME).is_file() {
            return Err("Choose the folder containing th19.exe.".into());
        }
        let game = path.canonicalize()?;
        if !running_games()?.is_empty() {
            return Err("Close TH19 first".into());
        }
        if game.join(PROXY).try_exists()? || game.join("modules").try_exists()? {
            return Err("Existing d3d9.dll or modules folder found. Use a clean install. See the trial guide for recovery.".into());
        }
        let loader = fs::read(dir.join("th19loader.dll"))
            .map_err(|_| "Extract the complete trial zip including th19loader.dll")?;
        if hex::encode(Sha256::digest(&loader)) != LOADER {
            return Err("Unexpected th19loader build".into());
        }
        let adapter = fs::read(dir.join("th19_prism.dll"))
            .map_err(|_| "Missing th19_prism.dll in the trial directory")?;
        println!("Checking TH19 v1.10c and game data...");
        let manifest = Installation::scan(&game, Profile::Stock)?.manifest;
        let steam = match identify(manifest.executable)
            .filter(|b| b.version == "v1.10c")
            .map(|b| b.edition)
        {
            Some("Standalone" | "Large Address Aware") => {
                prism_th19::layout::verify_image(&fs::read(game.join(GAME))?)?;
                None
            }
            Some("Steam") if steam.join("steam.exe").is_file() => Some(steam),
            Some("Steam") => {
                return Err("Set PRISM_STEAM to the directory containing steam.exe".into());
            }
            _ => return Err("Use standalone, standalone 4 GB or Steam v1.10c.".into()),
        };
        let display = display::Display::read(local)?;
        Ok(Self {
            steam,
            game,
            loader,
            adapter,
            manifest,
            display,
        })
    }
    fn digest(&self) -> [u8; 32] {
        Sha256::digest(&self.adapter).into()
    }

    async fn launch(
        &self,
        first: &Trial,
        same_folder_guest: Option<&Trial>,
        paired_guest: bool,
        started: &mut bool,
    ) -> Result<()> {
        if !paired_guest && !running_games()?.is_empty() {
            return Err("Close TH19 before the trial".into());
        }
        if display::Display::read(false)? != self.display {
            return Err("TH19 display settings changed. Restart the trial.".into());
        }
        fs::create_dir(self.game.join("modules")).map_err(|e| format!(
            "Could not stage Prism in the game folder. Check write access and existing mods. {e}"
        ))?;
        let mut staging = Staging {
            setup: self,
            owned: vec![],
            started: false,
        };
        staging.create(MODULE, &self.adapter)?;
        staging.create(MARKER, first.marker()?.as_bytes())?;
        staging.create(PROXY, &self.loader)?;
        if let Some(steam) = &self.steam {
            Command::new(steam.join("steam.exe"))
                .args(["-applaunch", "2400340"])
                .spawn()?;
        } else {
            Command::new(self.game.join(GAME))
                .current_dir(&self.game)
                .spawn()?;
        }
        staging.started = true;
        *started = true;
        let first_log = if first.marker()?.starts_with("offline-host") {
            HOST
        } else {
            GUEST
        };
        self.wait_for_load(first_log).await?;
        if let Some(guest) = same_folder_guest {
            fs::write(self.game.join(MARKER), guest.marker()?)?;
            let mut second = Command::new(self.game.join(GAME));
            if self.steam.is_some() {
                second
                    .env("SteamAppId", "2400340")
                    .env("SteamGameId", "2400340");
            }
            second.current_dir(&self.game).spawn()?;
            self.wait_for_load(GUEST).await?;
        }
        Ok(())
    }

    async fn wait_for_load(&self, name: &str) -> Result<()> {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(35) {
            if let Ok(text) = fs::read_to_string(self.game.join(name))
                && let Some(line) = text.lines().next()
                && let Ok(row) = serde_json::from_str::<serde_json::Value>(line)
            {
                if row["event"] == "offline_lab_loaded"
                    && running_games()?.iter().any(|pid| row["pid"] == *pid)
                {
                    return Ok(());
                }
                return Err(format!("Unexpected game startup record {row}").into());
            }
            sleep(Duration::from_millis(100)).await;
        }
        Err("TH19 did not start the verified adapter in time".into())
    }

    async fn archive(&self, logs: &Path, setup: &LogSetup, failure: Option<&str>) -> Result<()> {
        let match_id = setup.id;
        let start = Instant::now();
        while !running_games()?.is_empty() {
            if start.elapsed() > Duration::from_secs(30) {
                return Err(
                    "TH19 is still running. Close it and follow the cleanup steps in the guide."
                        .into(),
                );
            }
            sleep(Duration::from_millis(150)).await;
        }
        if self
            .game
            .join("modules")
            .symlink_metadata()?
            .file_type()
            .is_symlink()
            || fs::read(self.game.join(PROXY))? != self.loader
            || fs::read(self.game.join(MODULE))? != self.adapter
        {
            return Err("Files changed during the test. Check the game directory manually.".into());
        }
        for (name, role) in [(HOST, "host"), (GUEST, "guest")] {
            let source = self.game.join(name);
            if source.try_exists()? {
                let path = match_log(logs, match_id, role);
                let mut out = gzip(&path)?;
                let mut replay = gzip(&input_log(logs, match_id, role))?;
                let full = env::var_os("PRISM_FULL_LOG").is_some();
                // Keep the ID even if somebody renames the download. The
                // launcher can diagnose failures invisible to the adapter.
                let header = serde_json::json!({
                    "event":"trial_log", "match_id":format!("{match_id:016x}"),
                    "role":role, "launcher_error":failure, "host_ping_us":setup.host_ping_us,
                    "compact":!full,"auto_delay":setup.auto, "delay":setup.delay
                });
                writeln!(out, "{header}")?;
                writeln!(replay, "{header}")?;
                pack_log(&source, &mut out, &mut replay, full)?;
                out.finish()?.sync_all()?;
                replay.finish()?.sync_all()?;
                fs::remove_file(source)?;
            }
        }
        for name in [PROXY, MODULE, MARKER] {
            fs::remove_file(self.game.join(name))?;
        }
        fs::remove_dir(self.game.join("modules"))?;
        Ok(())
    }
}

fn match_log(folder: &Path, id: u64, role: &str) -> PathBuf {
    folder.join(format!("{id:016x}-match-{role}.jsonl.gz"))
}

fn input_log(folder: &Path, id: u64, role: &str) -> PathBuf {
    folder.join(format!("{id:016x}-inputs-{role}.jsonl.gz"))
}

fn bundle_logs(folder: &Path, id: u64, role: &str, session: PathBuf) -> Result<PathBuf> {
    let destination = folder.join(format!("{id:016x}-logs-{role}.zip"));
    let mut files = vec![session];
    for side in ["host", "guest"] {
        for path in [match_log(folder, id, side), input_log(folder, id, side)] {
            if path.try_exists()? {
                files.push(path);
            }
        }
    }
    let mut staged = tempfile::NamedTempFile::new_in(folder)?;
    let mut archive = zip::ZipWriter::new(staged.as_file_mut());
    for path in &files {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("Invalid log filename")?;
        // The diagnostics and inputs are already compressed.
        archive.start_file(name, zip::write::SimpleFileOptions::default())?;
        std::io::copy(&mut fs::File::open(path)?, &mut archive)?;
    }
    archive.finish()?.sync_all()?;
    staged.persist_noclobber(&destination)?;
    for path in files {
        if let Err(error) = fs::remove_file(&path) {
            eprintln!(
                "Could not remove the archived copy at {}. {error}",
                path.display()
            );
        }
    }
    Ok(destination)
}

fn gzip(path: &Path) -> Result<flate2::write::GzEncoder<fs::File>> {
    Ok(flate2::write::GzEncoder::new(
        fs::File::create_new(path)?,
        flate2::Compression::default(),
    ))
}

#[cfg(test)]
#[test]
fn bundle_preserves_logs_when_destination_exists() -> Result<()> {
    let folder = tempfile::tempdir()?;
    let id = 1;
    let session = folder.path().join("0000000000000001-session.txt");
    let log = match_log(folder.path(), id, "host");
    let destination = folder.path().join("0000000000000001-logs-host.zip");
    fs::write(&session, b"setup")?;
    fs::write(&log, b"diagnostics")?;
    fs::write(&destination, b"previous archive")?;

    assert!(bundle_logs(folder.path(), id, "host", session.clone()).is_err());
    assert_eq!(fs::read(session)?, b"setup");
    assert_eq!(fs::read(log)?, b"diagnostics");
    assert_eq!(fs::read(destination)?, b"previous archive");
    Ok(())
}

// Run only after the game exits. Fingerprint the complete confirmed world
// before removing the high-entropy component hashes from the archive.
fn pack_log(
    source: &Path,
    out: &mut impl Write,
    replay: &mut impl Write,
    full: bool,
) -> Result<()> {
    use serde_json::{Value, json};
    for line in BufReader::new(fs::File::open(source)?).lines() {
        let line = line?;
        let Ok(mut row) = serde_json::from_str::<Value>(&line) else {
            writeln!(out, "{line}")?;
            continue;
        };
        let event = row["event"].as_str().unwrap_or_default().to_owned();
        if full {
            writeln!(out, "{line}")?;
        }
        if matches!(
            event.as_str(),
            "network_start" | "match_complete" | "replay_end" | "desync" | "victory_input"
        ) {
            writeln!(replay, "{row}")?;
        }
        if let Some(worlds) = row.get_mut("worlds").and_then(Value::as_array_mut) {
            for w in worlds {
                writeln!(replay, "{}", w["inputs"])?;
                if !full {
                    // Keep the original replay hash comparable to pre-v10 recordings.
                    // Live peers always compare the entire world, including ECL.
                    let ecl = w.as_object_mut().and_then(|obj| obj.remove("ecl"));
                    let digest = Sha256::digest(serde_json::to_vec(w)?);
                    let mut compact = json!({"frame":w["frame"],"inputs":w["inputs"],"hash":hex::encode(&digest[..16]),
                        "players": [ &w["players"][0].as_array().ok_or("missing P1")?[..4],
                                    &w["players"][1].as_array().ok_or("missing P2")?[..4]]});
                    if let Some(ecl) = ecl {
                        compact["ecl"] = ecl
                            .as_str()
                            .and_then(|s| s.get(..32))
                            .ok_or("invalid enemy script digest")?
                            .into();
                    }
                    if matches!(event.as_str(), "confirmed_knockout" | "confirmed_timeout") {
                        compact["combat"] = w["combat"].take();
                    }
                    if w.get("timeout").is_some() {
                        compact["timeout"] = w["timeout"].take();
                        compact["native_frame"] = w["native_frame"].take();
                    }
                    *w = compact;
                }
            }
        }
        if matches!(event.as_str(), "confirmed_knockout" | "confirmed_timeout") {
            writeln!(
                replay,
                "{}",
                json!({"event":event,"winner":row["winner"],"score":row["score"]})
            )?;
        }
        if !full {
            if event == "network_tick"
                && let Some(obj) = row.as_object_mut()
            {
                obj.retain(|k, _| {
                    matches!(
                        k.as_str(),
                        "event"
                            | "index"
                            | "submitted"
                            | "depths"
                            | "worlds"
                            | "total_us"
                            | "interval_us"
                    )
                });
            }
            writeln!(out, "{row}")?;
        }
    }
    Ok(())
}

#[cfg(test)]
#[test]
#[ignore = "requires a directory of archived trial logs"]
fn compress_archived_matches() -> Result<()> {
    let dir = PathBuf::from(env::var("PRISM_LOG_SOURCE")?);
    let output = PathBuf::from(env::var("PRISM_LOG_OUTPUT")?);
    fs::create_dir_all(&output)?;
    for entry in fs::read_dir(dir)? {
        let source = entry?.path();
        let name = source.file_stem().unwrap().to_string_lossy();
        if !name.ends_with("-host") && !name.ends_with("-guest") {
            continue;
        }
        let mut log = gzip(&output.join(format!("{name}.jsonl.gz")))?;
        let mut replay = gzip(&output.join(format!("{name}.inputs.jsonl.gz")))?;
        pack_log(&source, &mut log, &mut replay, false)?;
        println!(
            "{name} original {} compact {} replay {}",
            source.metadata()?.len(),
            log.finish()?.metadata()?.len(),
            replay.finish()?.metadata()?.len()
        );
    }
    Ok(())
}

fn game_failure(path: &Path) -> Option<String> {
    let file = flate2::read::GzDecoder::new(fs::File::open(path).ok()?);
    let mut tail = Vec::new();
    for line in BufReader::new(file).split(b'\n') {
        let line = line.ok()?;
        if tail.len() > 16384 {
            tail.drain(..tail.len() - 8192);
        }
        tail.extend(line);
        tail.push(b'\n');
    }
    let mut lines = tail
        .rsplit(|b| *b == b'\n')
        .filter_map(|line| serde_json::from_slice::<serde_json::Value>(line).ok());
    let last = lines.next()?;
    if last["event"] != "replay_end" {
        return None;
    }
    let reason = last["result"]["Err"].as_str()?;
    if reason == "local peer stopped" {
        return None;
    }
    if let Some(row) = lines.next()
        && row["event"] == "network_error"
        && let Some(frame) = row["frame"].as_u64()
    {
        return Some(format!("TH19 stopped at frame {frame}. {reason}"));
    }
    Some(format!("TH19 stopped. {reason}"))
}

// Before launch a failed staging attempt removes only files this attempt
// created. Once Steam starts, archive after the game releases its files.
struct Staging<'a> {
    setup: &'a Setup,
    owned: Vec<PathBuf>,
    started: bool,
}
impl Staging<'_> {
    fn create(&mut self, name: &str, data: &[u8]) -> Result<()> {
        let path = self.setup.game.join(name);
        let mut file = fs::File::create_new(&path)?;
        self.owned.push(path);
        file.write_all(data)?;
        Ok(())
    }
}
impl Drop for Staging<'_> {
    fn drop(&mut self) {
        if !self.started {
            for path in &self.owned {
                let _ = fs::remove_file(path);
            }
            let _ = fs::remove_dir(self.setup.game.join("modules"));
        }
    }
}

struct LogSetup {
    id: u64,
    host_ping_us: u64,
    auto: bool,
    delay: u8,
}

enum Mode {
    Host(Option<u8>),
    Join(String),
    Local { full: bool },
    RoomTest { path: PathBuf, controls: bool },
}

enum Event {
    GameCopy(std::result::Result<PathBuf, String>),
    Logs(PathBuf),
    Code(String),
    Status(String),
    Starting,
    Done(std::result::Result<Outcome, String>),
}

type Events = std::sync::mpsc::Sender<Event>;

struct Session {
    events: Events,
    folder: PathBuf,
    log_path: PathBuf,
    log: fs::File,
    match_id: Option<u64>,
    began: Instant,
}

impl Session {
    fn start(events: Events) -> Result<Self> {
        let root = directory()?;
        let folder = root.join("logs");
        fs::create_dir_all(&folder)?;
        let log_path = folder.join(format!(
            "attempt-{:016x}-session.txt",
            rand::random::<u64>()
        ));
        let log = fs::File::create_new(&log_path)?;
        println!("Logs in {}", folder.display());
        let _ = events.send(Event::Logs(log_path.clone()));
        let session = Self {
            events,
            folder,
            log_path,
            log,
            match_id: None,
            began: Instant::now(),
        };
        if let Ok(info) = fs::read_to_string(root.join("BUILD.txt"))
            && let Some(build_id) = info.lines().next()
            && !build_id.is_empty()
        {
            session.status(format!("Prism build {build_id}"));
        }
        session.status("Checking TH19 v1.10c and game files");
        Ok(session)
    }

    fn status(&self, message: impl Into<String>) {
        let line = message.into();
        let _ = writeln!(
            &self.log,
            "[{:>6.2}s] {line}",
            self.began.elapsed().as_secs_f64()
        );
        println!("{line}");
        let _ = self.events.send(Event::Status(line));
    }

    fn progress(&self, update: Progress) {
        match update {
            Progress::Stage(label) => self.status(label),
            Progress::Code(code) => {
                self.status("Waiting for your friend");
                let _ = self.events.send(Event::Code(code));
            }
        }
    }

    fn finish(self, role: &str) {
        let Some(id) = self.match_id else {
            return;
        };
        let path = self.folder.join(format!("{id:016x}-session.txt"));
        drop(self.log);
        if !path.exists() && fs::rename(&self.log_path, &path).is_ok() {
            let selected = match bundle_logs(&self.folder, id, role, path.clone()) {
                Ok(archive) => archive,
                Err(error) => {
                    eprintln!(
                        "Could not bundle logs. Separate files are in {}. {error}",
                        self.folder.display()
                    );
                    path
                }
            };
            let _ = self.events.send(Event::Logs(selected));
        } else {
            eprintln!("Session log saved as {}", self.log_path.display());
        }
    }

    async fn play(
        &mut self,
        game: PathBuf,
        mode: Mode,
        mut cancel: oneshot::Receiver<()>,
    ) -> Result<Outcome> {
        let test = matches!(mode, Mode::Local { .. } | Mode::RoomTest { .. });
        use prism_th19::bridge::{ROUND_LIMIT, TEST_TICKS};
        let limit = if matches!(mode, Mode::Local { full: true }) {
            ROUND_LIMIT
        } else {
            TEST_TICKS
        };
        let controls = matches!(mode, Mode::RoomTest { controls: true, .. });
        let setup = Setup::read(&game, test)?;
        self.status(format!(
            "{}   {}",
            setup.manifest.build_label(),
            setup.display
        ));
        writeln!(&self.log, "Adapter {}", hex::encode(setup.digest()))?;
        let mut other = None;
        let role = if matches!(mode, Mode::Join(..)) {
            Role::Guest
        } else {
            Role::Host
        };
        let delay = match &mode {
            Mode::Host(d) => *d,
            Mode::Local { full } => Some(u8::from(!full)),
            _ => None,
        };
        let pick = Pick::DEFAULTS[usize::from(role == Role::Guest)];
        let test_picks = if test {
            match env::var("PRISM_TEST_PICKS") {
                Ok(raw) => serde_json::from_str::<[Pick; 2]>(&raw)?,
                Err(_) => Pick::DEFAULTS,
            }
        } else {
            Pick::DEFAULTS
        };
        let (mut room, mut second) = match mode {
            Mode::Local { .. } => {
                self.status("Local WebRTC test with 75 ms extra delay each way");
                let (a, b) = local_rooms(&setup.manifest).await?;
                (a, Some(b))
            }
            Mode::RoomTest { path, .. } => {
                // Exercise the actual internet service and independent installs.
                // Only pass the code across. The rest goes over the real link.
                let guest = Setup::read(&path, true)?;
                if guest.game == setup.game {
                    return Err("Choose two different installations".into());
                }
                self.status(format!(
                    "Testing against {} with 75 ms extra delay each way",
                    guest.manifest.build_label()
                ));
                let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
                let host = pairing::connect(
                    &setup.manifest,
                    None,
                    |event| match event {
                        Progress::Code(code) => {
                            let _ = tx.send(code);
                        }
                        stage => self.progress(stage),
                    },
                    std::future::pending(),
                );
                let join = async {
                    let code = rx.recv().await.ok_or("Host did not create a code")?;
                    pairing::connect(&guest.manifest, Some(&code), |_| {}, std::future::pending())
                        .await
                };
                let (a, b) = tokio::try_join!(host, join)?;
                other = Some(guest);
                (a, Some(b))
            }
            request => {
                let code = match &request {
                    Mode::Join(code) => Some(code.as_str()),
                    _ => None,
                };
                self.status(if code.is_some() {
                    "Joining private room"
                } else {
                    "Creating private room"
                });
                let room = pairing::connect(&setup.manifest, code, |p| self.progress(p), async {
                    let _ = (&mut cancel).await;
                })
                .await?;
                (room, None)
            }
        };
        self.status(format!(
            "Connected to {}   {}   {} ms",
            room.peer_manifest.build_label(),
            room.route.label(),
            room.ping.as_millis()
        ));
        let mut started = false;
        let mut other_started = false;
        let mut log_setup = None;
        let result: Result<Outcome> = async {
            let (trial, guest) = if let Some(b) = &mut second {
                let (host, guest) = tokio::try_join!(
                    Trial::prepare(&mut room, Role::Host, setup.digest(), delay, limit, controls, test_picks[0]),
                    Trial::prepare(b, Role::Guest, other.as_ref().unwrap_or(&setup).digest(), None, limit, controls, test_picks[1])
                )?;
                (host, Some(guest))
            } else {
                let trial = tokio::select! {
                    _ = &mut cancel => return Err("Room cancelled".into()),
                    trial = Trial::prepare(&mut room, role, setup.digest(), delay, ROUND_LIMIT, true, pick) => trial?,
                };
                (trial, None)
            };
            log_setup = Some(LogSetup {id:trial.match_id, host_ping_us:trial.host_ping_us, auto:trial.auto, delay:trial.delay});
            self.match_id = Some(trial.match_id);
            self.status(format!("Match ID {:016x}", trial.match_id));
            self.status(format!("Host {:.1} ms   {} delay {}",trial.host_ping_us as f64 / 1000., if trial.auto {"Auto"}else{"Manual"},trial.delay));
            let _ = self.events.send(Event::Starting);
            self.status(format!("Starting TH19 with {} frames of delay", trial.delay));
            let same_folder = guest.as_ref().filter(|_| other.is_none());
            setup.launch(&trial, same_folder, false, &mut started).await?;
            if let (Some(install), Some(guest)) = (&other, &guest) {
                install.launch(guest, None, true, &mut other_started).await?;
            }
            self.status("Game loaded. Waiting for character select");
            if let (Some(guest), Some(b)) = (guest, second.as_mut()) {
                let (a, b) = tokio::try_join!(
                    trial.run(&mut room, |s| self.status(s)),
                    guest.run(b, |s| self.status(format!("Guest  {s}")))
                )?;
                if a != b {
                    return Err("Final counts differ".into());
                }
                Ok(a)
            } else {
                trial.run(&mut room, |s| self.status(s)).await
            }
        }.await;
        if let Err(e) = &result {
            self.status(format!("Trial stopped. {e}"));
        }
        let _ = tokio::time::timeout(Duration::from_secs(2), room.close()).await;
        if let Some(other) = second {
            let _ = tokio::time::timeout(Duration::from_secs(2), other.close()).await;
        }
        if started {
            self.status("Collecting match logs");
            let details = log_setup.ok_or("Missing match ID")?;
            let failure = result.as_ref().err().map(ToString::to_string);
            let first = setup
                .archive(&self.folder, &details, failure.as_deref())
                .await;
            if other_started && let Some(guest) = other {
                guest
                    .archive(&self.folder, &details, failure.as_deref())
                    .await?;
            }
            first?;
            if result.is_err()
                && let Some(reason) = ["host", "guest"]
                    .iter()
                    .find_map(|role| game_failure(&match_log(&self.folder, details.id, role)))
            {
                return Err(reason.into());
            }
        }
        result
    }
}

async fn execute(
    game: PathBuf,
    mode: Mode,
    events: Events,
    cancel: oneshot::Receiver<()>,
) -> Result<Outcome> {
    let role = if matches!(mode, Mode::Join(_)) {
        "guest"
    } else {
        "host"
    };
    let mut session = Session::start(events)?;
    let result = session.play(game, mode, cancel).await;
    match &result {
        Ok(n) => session.status(format!("Match complete. {n}")),
        Err(e) => session.status(format!("Stopped. {e}")),
    }
    session.finish(role);
    result
}

pub async fn run() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let Some(arg) = args.next() else {
        return ui::run().map_err(|e| e.to_string().into());
    };
    let mode = if arg == "--local-test" || arg == "--match-test" {
        Mode::Local {
            full: arg == "--match-test",
        }
    } else if arg == "--room-test" || arg == "--controls-test" {
        Mode::RoomTest {
            path: args.next().ok_or("Provide the guest game folder")?.into(),
            controls: arg == "--controls-test",
        }
    } else {
        return Err("Unknown trial option".into());
    };
    let (events, _updates) = std::sync::mpsc::channel();
    let (_stop, cancel) = oneshot::channel();
    execute(game_folder(), mode, events, cancel)
        .await
        .map(|_| ())
}
