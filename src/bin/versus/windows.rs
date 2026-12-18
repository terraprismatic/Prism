use prism_netplay::{
    compatibility::{Manifest, identify},
    game_process::running_games,
    installation::{Installation, Profile},
    lobby::RoomPlan,
    rooms::{self, ConnectedRoom, Invitation, Invite, Role},
    trial::{Result, Trial, local_rooms},
};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};
use tokio::{sync::oneshot, time::sleep};

const LOADER: &str = "d374d4b9fee99052d74b2f1899bb9dff540e891f205b9434dbb4a04320a39a3c";
const MODULE: &str = "modules/th19_prism.dll";
const MARKER: &str = "modules/prism-lab.txt";
const HOST: &str = "modules/prism-lab.jsonl";
const GUEST: &str = "modules/prism-guest.jsonl";
const PROXY: &str = "d3d9.dll";
const GAME: &str = "th19.exe";

pub fn prompt(label: &str) -> Result<String> {
    print!("{label}  > ");
    io::stdout().flush()?;
    let mut answer = String::new();
    if io::stdin().read_line(&mut answer)? == 0 {
        return Err("Input closed".into());
    }
    Ok(answer.trim().to_owned())
}

struct Setup {
    dir: PathBuf,
    steam: Option<PathBuf>,
    game: PathBuf,
    loader: Vec<u8>,
    adapter: Vec<u8>,
    manifest: Manifest,
}
impl Setup {
    fn read(local: bool) -> Result<Self> {
        let dir = env::current_exe()?
            .parent()
            .ok_or("Missing trial directory")?
            .to_owned();
        let steam = env::var_os("PRISM_STEAM")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(env::var_os("ProgramFiles(x86)").unwrap_or_default()).join("Steam")
            });
        let default = steam.join("steamapps/common/th19");
        let game = if let Some(game) = env::var_os("PRISM_TH19") {
            PathBuf::from(game)
        } else if default.join(GAME).is_file()
            && (local
                || prompt("Enter for Steam, or B to browse for a different TH19 folder")?
                    .is_empty())
        {
            default
        } else {
            rfd::FileDialog::new()
                .set_title("Select the v1.10c folder containing th19.exe")
                .pick_folder()
                .ok_or("No TH19 installation selected")?
        };
        let game = game.canonicalize()?;
        let cfg = fs::read(
            PathBuf::from(env::var_os("APPDATA").ok_or("Missing APPDATA")?)
                .join("ShanghaiAlice/th19/th19.cfg"),
        )
        .map_err(|_| "Run TH19 once and select 640x480 windowed mode")?;
        if cfg.get(199) != Some(&3) || cfg.get(197) != Some(&1) {
            return Err("Set 640x480 windowed mode in TH19 and close the game first".into());
        }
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
            Some("Standalone") => {
                prism_th19::layout::verify_image(&fs::read(game.join(GAME))?)?;
                None
            }
            Some("Steam") if steam.join("steam.exe").is_file() => Some(steam),
            Some("Steam") => {
                return Err("Set PRISM_STEAM to the directory containing steam.exe".into());
            }
            _ => return Err("Use stock standalone or Steam v1.10c.".into()),
        };
        println!(
            "Detected {}. Both players must select the same build.",
            manifest.build_label()
        );
        Ok(Self {
            dir,
            steam,
            game,
            loader,
            adapter,
            manifest,
        })
    }
    fn digest(&self) -> [u8; 32] {
        Sha256::digest(&self.adapter).into()
    }

    async fn launch(
        &self,
        first: &Trial,
        second: Option<&Trial>,
        started: &mut bool,
    ) -> Result<()> {
        if !running_games()?.is_empty() {
            return Err("Close TH19 before the trial".into());
        }
        fs::create_dir(self.game.join("modules"))?;
        let mut staging = Staging {
            setup: self,
            owned: vec![],
            started: false,
        };
        staging.create(MODULE, &self.adapter)?;
        staging.create(MARKER, first.marker()?.as_bytes())?;
        staging.create(PROXY, &self.loader)?;
        println!("Starting TH19. Do not touch the menus or pause.");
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
        if let Some(guest) = second {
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

    async fn archive(&self, logs: &Path) -> Result<()> {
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
        for name in [HOST, GUEST] {
            let source = self.game.join(name);
            if source.try_exists()? {
                let out = logs.join(source.file_name().unwrap());
                fs::copy(&source, &out)?;
                fs::remove_file(source)?;
                if let Ok(text) = fs::read_to_string(out)
                    && let Some(line) = text.lines().last()
                    && let Ok(row) = serde_json::from_str::<serde_json::Value>(line)
                {
                    println!("Game log ends with {} {}", row["event"], row["result"]);
                }
            }
        }
        for name in [PROXY, MODULE, MARKER] {
            fs::remove_file(self.game.join(name))?;
        }
        fs::remove_dir(self.game.join("modules"))?;
        Ok(())
    }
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

async fn direct(setup: &Setup, role: Role) -> Result<ConnectedRoom> {
    let (outgoing, receive) = oneshot::channel::<String>();
    let (reply, incoming) = oneshot::channel::<String>();
    let dir = setup.dir.clone();
    let transfer = async move {
        let read_file = || async {
            tokio::task::spawn_blocking(move || -> Result<String> {
                let which = if role == Role::Host {
                    "answer"
                } else {
                    "offer"
                };
                prompt(&format!(
                    "Save your friend's {which} file, then press Enter to choose it"
                ))?;
                let path = rfd::FileDialog::new()
                    .set_title(format!("Open your friend's {which}"))
                    .add_filter("Prism invitation", &["txt"])
                    .pick_file()
                    .ok_or("No file selected")?;
                if fs::metadata(&path)?.len() > rooms::MAX_SIGNAL as u64 {
                    return Err("Invalid invitation size".into());
                }
                Ok(fs::read_to_string(path)?)
            })
            .await?
        };
        let mut selected = None;
        if role == Role::Guest {
            selected = Some(read_file().await?);
        }
        if let Some(text) = selected {
            reply.send(text).map_err(|_| "Invitation closed")?;
        } else {
            write_invite(&dir, "offer", receive.await?)?;
            reply
                .send(read_file().await?)
                .map_err(|_| "Invitation closed")?;
            return Ok::<_, Box<dyn std::error::Error + Send + Sync>>(());
        }
        write_invite(&dir, "answer", receive.await?)?;
        Ok(())
    };
    let plan = RoomPlan::private(role, Invite::generate());
    let stun = env::var("PRISM_STUN_URL").unwrap_or_else(|_| "stun:stun.l.google.com:19302".into());
    let connect = async {
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(
            rooms::direct(
                plan,
                &setup.manifest,
                Invitation { outgoing, incoming },
                (!stun.is_empty()).then_some(stun),
            )
            .await?,
        )
    };
    let (room, ()) = tokio::try_join!(connect, transfer)?;
    Ok(room)
}

fn write_invite(dir: &Path, kind: &str, text: String) -> Result<()> {
    let path = dir.join(format!("Prism-{kind}-{:08x}.txt", rand::random::<u32>()));
    fs::File::create_new(&path)?.write_all(text.as_bytes())?;
    println!(
        "Send this {kind} privately to your friend now.\n{}\nKeep Prism open.",
        path.display()
    );
    Ok(())
}

pub async fn run() -> Result<()> {
    println!(
        "\nPRISM    /    TH19    /    PRIVATE TRIAL\nv1.10c    Lunatic    Reimu vs Marisa    2 lives    300 seconds\n"
    );
    let mode = env::args().nth(1);
    let local = mode.as_deref() == Some("--local-test");
    if mode.is_some() && !local {
        return Err("Run without arguments or use --local-test".into());
    }
    let setup = Setup::read(local)?;
    let folder = setup.dir.join("logs").join(format!(
        "{}-{:04x}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs(),
        rand::random::<u16>()
    ));
    fs::create_dir_all(&folder)?;
    let mut log = fs::File::create_new(folder.join("session.txt"))?;
    let (trial, mut room, mut second) = if local {
        println!("Local WebRTC smoke test. Two bots, 75 ms each way.");
        let (mut a, mut b) = local_rooms(&setup.manifest).await?;
        let (host, guest) = tokio::try_join!(
            Trial::prepare(&mut a, Role::Host, setup.digest(), Some(1), 300, false),
            Trial::prepare(&mut b, Role::Guest, setup.digest(), None, 300, false)
        )?;
        (host, a, Some((guest, b)))
    } else {
        println!(
            "Play one round with a trusted friend. TH19 will close after the trial.\nEach player uses their own P1 controls. Keep Prism open for cleanup."
        );
        let role = match prompt("[H] Host as Reimu    [J] Join as Marisa")?
            .to_ascii_lowercase()
            .as_str()
        {
            "h" | "host" => Role::Host,
            "j" | "join" => Role::Guest,
            _ => return Err("Choose H or J".into()),
        };
        let delay = if role == Role::Host {
            let input = prompt("Delay 0-9 frames, or press Enter for Auto")?;
            if input.is_empty() {
                None
            } else {
                Some(
                    input
                        .parse::<u8>()
                        .ok()
                        .filter(|n| *n <= 9)
                        .ok_or("Invalid delay")?,
                )
            }
        } else {
            None
        };
        let mut room = if let Ok(url) = env::var("PRISM_SIGNAL_URL") {
            let text = prompt("Private room code")?;
            rooms::connect(&url, Invite::parse(&text)?, role, &setup.manifest).await?
        } else {
            println!(
                "Direct WebRTC uses STUN. Invitation files include network addresses.\nShare them only with your opponent."
            );
            direct(&setup, role).await?
        };
        let trial = Trial::prepare(&mut room, role, setup.digest(), delay, 18000, true).await?;
        (trial, room, None)
    };
    let info = format!(
        "{:?}   {} ms   delay {}   adapter {}",
        room.route,
        room.ping.as_millis(),
        trial.delay,
        hex::encode(setup.digest())
    );
    println!("{info}\nLogs in {}", folder.display());
    writeln!(log, "{info}")?;
    let mut started = false;
    let result: Result<usize> = async {
        setup
            .launch(&trial, second.as_ref().map(|x| &x.0), &mut started)
            .await?;
        let status = |line: String| {
            println!("{line}");
            let _ = writeln!(log, "{line}");
        };
        if let Some((guest, other)) = second.as_mut() {
            let (a, b) = tokio::try_join!(
                trial.run(&mut room, status),
                guest.run(other, |s| println!("Guest  {s}"))
            )?;
            if a != b {
                return Err("Final counts differ".into());
            }
            Ok(a)
        } else {
            trial.run(&mut room, status).await
        }
    }
    .await;
    if let Err(e) = &result {
        eprintln!("Connection stopped. {e}");
    }
    let _ = writeln!(log, "Result {result:?}");
    let _ = tokio::time::timeout(Duration::from_secs(2), room.close()).await;
    if let Some((_, other)) = second {
        let _ = tokio::time::timeout(Duration::from_secs(2), other.close()).await;
    }
    if started {
        setup.archive(&folder).await?;
    }
    println!("Verified {} updates on both games.", result?);
    Ok(())
}
