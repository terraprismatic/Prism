//! TH19 v1.10c display preferences belong to this PC. Keep them outside
//! the room manifest, rules and initial gameplay digest.
use super::{Result, Role, prompt};
use sha2::{Digest, Sha256};
use std::{env, fmt, fs, path::Path, process::Command};

const CUSTOM: &str = "76922aae71fdf7c1141d8990afa7f3451721c4d348b7f3f7181e295ca06d1b22";
// Indices saved by custom.exe, which differ from the order in the dialog.
const MODES: [&str; 10] = [
    "Fullscreen 640x480",
    "Fullscreen 960x720",
    "Fullscreen 1280x960",
    "Windowed 640x480",
    "Windowed 960x720",
    "Windowed 1280x960",
    "Windowed 1920x1440",
    "Windowed 2560x1920",
    "Borderless DOT by DOT",
    "Borderless maximized",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Display {
    mode: u8,
    skip: u8,
}

impl fmt::Display for Display {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}   Frame skip {}",
            MODES[self.mode as usize], self.skip
        )
    }
}

impl Display {
    pub(super) fn read(local: bool) -> Result<Self> {
        let dir = env::var_os("APPDATA").ok_or("Missing APPDATA")?;
        let cfg = fs::read(Path::new(&dir).join("ShanghaiAlice/th19/th19.cfg"))
            .map_err(|_| "Save your display settings in TH19's custom.exe first.")?;
        Self::parse(&cfg, local)
    }

    fn parse(cfg: &[u8], local: bool) -> Result<Self> {
        // TH19 resets an unrecognized config at startup. It can then open
        // the display dialog while the other player is waiting for a seed.
        if cfg.len() != 256
            || cfg[..4] != [6, 0, 0x19, 0]
            || cfg[196..202]
                .iter()
                .zip([2, 3, 2, 10, 3, 3])
                .any(|(&v, limit)| v >= limit)
        {
            return Err("Unrecognized th19.cfg. Save settings with v1.10c custom.exe.".into());
        }
        if cfg[209] & 1 != 0 {
            return Err(
                "Uncheck 'Ask each startup time' in custom.exe so TH19 can start automatically."
                    .into(),
            );
        }
        if local && cfg[199] < 3 {
            return Err("Use windowed or borderless mode in custom.exe for the two-game local test. Fullscreen needs one game per PC.".into());
        }
        Ok(Self {
            mode: cfg[199],
            skip: cfg[200],
        })
    }
}

fn configure(game: &Path) -> Result<()> {
    // Only run the stock configuration utility on an explicit request.
    let path = game.join("custom.exe");
    if hex::encode(Sha256::digest(fs::read(&path)?)) != CUSTOM {
        return Err("Unrecognized custom.exe. Check your stock v1.10c installation.".into());
    }
    println!(
        "Choose a display mode, uncheck 'Ask each startup time' and save. Use frame skip 0 for 60 FPS."
    );
    Command::new(path).current_dir(game).status()?;
    Ok(())
}

pub(super) fn select(game: &Path, local: bool) -> Result<(Display, Role)> {
    if !local {
        println!(
            "One round with a trusted friend. Both use P1 controls.\nTH19 closes after the trial. Keep Prism open for cleanup."
        );
    }
    loop {
        let display = match Display::read(local) {
            Ok(d) => d,
            Err(e) if !local => {
                println!("{e}");
                if prompt("[D] Display settings    [Enter] Exit")?.eq_ignore_ascii_case("d") {
                    configure(game)?;
                    continue;
                }
                return Err(e);
            }
            Err(e) => return Err(e),
        };
        println!("Display   {display}");
        if display.skip != 0 {
            println!("For 60 FPS, set Frame skip to 0 in custom.exe.");
        }
        if local {
            return Ok((display, Role::Host));
        }
        match prompt("[H] Host as Reimu    [J] Join as Marisa    [D] Display settings")?
            .to_ascii_lowercase()
            .as_str()
        {
            "h" | "host" => return Ok((display, Role::Host)),
            "j" | "join" => return Ok((display, Role::Guest)),
            "d" => configure(game)?,
            _ => println!("Choose H, J or D."),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(mode: u8) -> [u8; 256] {
        let mut cfg = [0; 256];
        cfg[..4].copy_from_slice(&[6, 0, 0x19, 0]);
        cfg[196..202].copy_from_slice(&[0, 1, 1, mode, 0, 2]);
        cfg
    }

    #[test]
    fn all_native_modes_are_local_preferences() {
        for mode in 0..10 {
            let cfg = config(mode);
            assert_eq!(Display::parse(&cfg, false).unwrap().mode, mode);
            assert_eq!(Display::parse(&cfg, true).is_ok(), mode >= 3);
        }
        assert_eq!(
            Display::parse(&config(3), true).unwrap().to_string(),
            "Windowed 640x480   Frame skip 0"
        );
    }

    #[test]
    fn catch_config_reset_or_startup_prompt_before_connecting() {
        let mut cfg = config(9);
        assert!(Display::parse(&cfg[..255], false).is_err());
        assert!(Display::parse(&config(10), false).is_err());
        cfg[209] = 1;
        assert!(Display::parse(&cfg, false).is_err());
        cfg[209] = 2;
        assert!(Display::parse(&cfg, false).is_ok());
        cfg[0] = 0;
        assert!(Display::parse(&cfg, false).is_err());
    }
}
