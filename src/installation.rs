use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};

use prism_th19::{
    layout,
    versus::{self, Rules},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::compatibility::{
    Fingerprint, Manifest, PROTOCOL_REVISION, PatchIdentity, SIMULATION_REVISION, identify,
};

const GAME_FILES: &[&str] = &["th19.exe", "th19.dat", "thbgm.dat"];
const RUNTIME_FILES: &[&str] = &[
    "thcrap_loader.exe",
    "thcrap.dll",
    "thcrap_tsa.dll",
    "jansson.dll",
    "libpng16.dll",
    "libcrypto-3.dll",
    "libssl-3.dll",
    "libssl-1_1.dll",
    "libcurl.dll",
    "fribidi.dll",
    "win32_utf8.dll",
    "zlib-ng.dll",
    "act_nut_lib.dll",
    "bmpfont_create_gdi.dll",
    "bmpfont_create_gdiplus.dll",
];
const REQUIRED_RUNTIME: &[&str] = &["thcrap_loader.exe", "thcrap.dll", "thcrap_tsa.dll"];

#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    #[error("{path}: {source}")]
    Io { path: PathBuf, source: io::Error },
    #[error("{path}: {message}")]
    Config { path: PathBuf, message: String },
    #[error("The source files changed during staging. Scan the installation again.")]
    Changed,
}

fn at<T>(path: &Path, result: io::Result<T>) -> Result<T, InstallError> {
    result.map_err(|source| InstallError::Io {
        path: path.to_owned(),
        source,
    })
}

fn invalid(path: &Path, message: impl Into<String>) -> InstallError {
    InstallError::Config {
        path: path.to_owned(),
        message: message.into(),
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Profile {
    Stock,
    Thcrap(String),
}

impl Profile {
    pub fn label(&self) -> &str {
        match self {
            Self::Stock => "Stock",
            Self::Thcrap(name) => name,
        }
    }
}

pub fn profiles(game: &Path) -> Result<Vec<Profile>, InstallError> {
    let path = game.join("thcrap/config");
    let mut names = vec![];
    match fs::read_dir(&path) {
        Ok(entries) => {
            for entry in entries {
                let entry = at(&path, entry)?;
                let entry_path = entry.path();
                if !at(&entry_path, entry.file_type())?.is_file() {
                    continue;
                }
                if let Some(name) = entry.file_name().to_str().and_then(profile_name) {
                    names.push(name.to_owned());
                }
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(source) => return Err(InstallError::Io { path, source }),
    }
    names.sort_unstable();
    let mut profiles = vec![Profile::Stock];
    profiles.extend(names.into_iter().map(Profile::Thcrap));
    Ok(profiles)
}

fn profile_name(filename: &str) -> Option<&str> {
    let name = filename.strip_suffix(".js")?;
    if name.is_empty() || ["games", "global", "config"].contains(&name) {
        return None;
    }
    name.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ' '))
        .then_some(name)
}

pub struct Installation {
    pub manifest: Manifest,
    pub has_local_d3d9: bool,
    pub profile: Profile,
    root: PathBuf,
    config: Value,
    patch_dirs: Vec<(PathBuf, Vec<PathBuf>)>,
}

impl Installation {
    pub fn scan(game: &Path, profile: Profile) -> Result<Self, InstallError> {
        let root = at(game, game.canonicalize())?;
        let executable = file_hash(&root.join(GAME_FILES[0]))?;
        let mut data_hash = Sha256::new();
        for name in &GAME_FILES[1..] {
            record(
                &mut data_hash,
                name.as_bytes(),
                file_hash(&root.join(name))?,
            );
        }
        let thcrap = root.join("thcrap");
        let (mut config, config_path) = match &profile {
            Profile::Stock => (json!({ "patches": [] }), thcrap.join("config")),
            Profile::Thcrap(name) => {
                let filename = format!("{name}.js");
                if profile_name(&filename) != Some(name) {
                    return Err(invalid(&thcrap, "invalid profile name"));
                }
                let path = thcrap.join("config").join(filename);
                (read_json5(&path)?, path)
            }
        };
        let config_object = config
            .as_object_mut()
            .ok_or_else(|| invalid(&config_path, "expected a profile object"))?;
        for key in ["console", "dat_dump", "patched_files_dump"] {
            config_object.remove(key);
        }
        let entries = config_object
            .get_mut("patches")
            .and_then(Value::as_array_mut)
            .ok_or_else(|| invalid(&config_path, "expected an ordered patches array"))?;
        if entries.len() > 64 {
            return Err(invalid(
                &config_path,
                "profiles can contain up to 64 patches",
            ));
        }
        let mut patches = Vec::new();
        let mut patch_dirs = Vec::new();
        let mut dependencies = Vec::new();
        for entry in entries {
            let object = entry
                .as_object_mut()
                .ok_or_else(|| invalid(&config_path, "expected a patch object"))?;
            let raw_archive = object
                .get("archive")
                .and_then(Value::as_str)
                .ok_or_else(|| invalid(&config_path, "patch is missing its archive"))?;
            let normalized = raw_archive.replace('\\', "/");
            let archive = normalized.trim_end_matches('/');
            let parts: Vec<_> = archive.split('/').collect();
            if parts.len() != 3
                || parts[0] != "repos"
                || !parts[1..].iter().all(|s| patch_component(s))
            {
                return Err(invalid(
                    &config_path,
                    format!("expected repos/<repository>/<patch>/, found {raw_archive}"),
                ));
            }
            let relative = PathBuf::from(archive);
            let directory = thcrap.join(&relative);
            for ancestor in [
                thcrap.join("repos"),
                thcrap.join("repos").join(parts[1]),
                directory.clone(),
            ] {
                checked_metadata(&ancestor)?;
            }
            let description = directory.join("patch.js");
            let metadata = read_json5(&description)?;
            if metadata.get("id").and_then(Value::as_str) != Some(parts[2]) {
                return Err(invalid(&description, "patch ID does not match its archive"));
            }
            let id = format!("{}/{}", parts[1], parts[2]);
            if patches.iter().any(|patch: &PatchIdentity| patch.id == id) {
                return Err(invalid(&config_path, format!("duplicate patch {id}")));
            }
            if let Some(required) = metadata.get("dependencies") {
                let required = required
                    .as_array()
                    .ok_or_else(|| invalid(&description, "expected a dependency array"))?;
                for dependency in required {
                    let dependency = dependency
                        .as_str()
                        .ok_or_else(|| invalid(&description, "expected a dependency name"))?;
                    let full_name = if dependency.contains('/') {
                        dependency.to_owned()
                    } else {
                        format!("{}/{dependency}", parts[1])
                    };
                    dependencies.push((id.clone(), full_name));
                }
            }
            let files = list_files(&directory)?;
            let mut digest = Sha256::new();
            for file in &files {
                let name = portable_path(file)?;
                record(
                    &mut digest,
                    name.as_bytes(),
                    file_hash(&directory.join(file))?,
                );
            }
            patches.push(PatchIdentity {
                id,
                contents: Fingerprint(digest.finalize().into()),
            });
            patch_dirs.push((relative, files));
            object.insert("archive".to_owned(), json!(format!("{archive}/")));
        }
        for (patch, dependency) in dependencies {
            if !patches.iter().any(|entry| entry.id == dependency) {
                return Err(invalid(
                    &config_path,
                    format!("{patch} requires {dependency}"),
                ));
            }
        }
        let patch_engine = match &profile {
            Profile::Stock => None,
            Profile::Thcrap(_) => Some(runtime_fingerprint(&thcrap.join("bin"))?),
        };
        let config_bytes = serde_json::to_vec(&config)
            .map_err(|error| invalid(&config_path, error.to_string()))?;
        let manifest = Manifest {
            protocol: PROTOCOL_REVISION,
            simulation: SIMULATION_REVISION,
            executable,
            game_data: Fingerprint(data_hash.finalize().into()),
            patch_engine,
            patch_settings: Fingerprint(Sha256::digest(config_bytes).into()),
            patches,
        };
        Ok(Self {
            manifest,
            has_local_d3d9: root.join("d3d9.dll").is_file(),
            profile,
            root,
            config,
            patch_dirs,
        })
    }

    /// Stage the inspected files in a fresh directory. Every gameplay file is
    /// verified again after copying to catch concurrent updates to the source.
    pub fn stage(&self, parent: &Path, probe: Option<&Path>) -> Result<StagedGame, InstallError> {
        self.stage_with_rules(parent, probe, None)
    }

    pub fn stage_versus(
        &self,
        parent: &Path,
        probe: &Path,
        rules: Rules,
    ) -> Result<StagedGame, InstallError> {
        if rules.encode().is_none() || self.profile != Profile::Stock {
            return Err(invalid(
                &self.root,
                "Versus setup requires valid rules and a stock standalone probe",
            ));
        }
        self.stage_with_rules(parent, Some(probe), Some(rules))
    }

    fn stage_with_rules(
        &self,
        parent: &Path,
        probe: Option<&Path>,
        rules: Option<Rules>,
    ) -> Result<StagedGame, InstallError> {
        if probe.is_some()
            && !identify(self.manifest.executable).is_some_and(|build| build.probe_available)
        {
            return Err(invalid(
                &self.root,
                "the probe requires the verified standalone v1.10c executable",
            ));
        }
        if probe.is_some() {
            let executable = self.root.join(GAME_FILES[0]);
            layout::verify_image(&at(&executable, fs::read(&executable))?)
                .map_err(|error| invalid(&executable, error))?;
        }
        at(parent, fs::create_dir_all(parent))?;
        let parent = at(parent, parent.canonicalize())?;
        let directory = at(
            &parent,
            tempfile::Builder::new().prefix("game-").tempdir_in(&parent),
        )?;
        let path = directory.path();
        for name in GAME_FILES {
            copy_file(&self.root.join(name), &path.join(name))?;
        }
        for name in ["th19.cfg", "scoreth19.dat"] {
            let source = self.root.join(name);
            if source.is_file() {
                copy_file(&source, &path.join(name))?;
            }
        }

        let uses_loader = probe.is_some() || matches!(self.profile, Profile::Thcrap(_));
        let mut config_name = match &self.profile {
            Profile::Stock => "prism-stock".to_owned(),
            Profile::Thcrap(name) => name.clone(),
        };
        if uses_loader {
            let thcrap_source = self.root.join("thcrap");
            let thcrap_stage = path.join("thcrap");
            let bin_source = thcrap_source.join("bin");
            let bin_stage = thcrap_stage.join("bin");
            let expected_runtime = runtime_fingerprint(&bin_source)?;
            for name in RUNTIME_FILES {
                let source = bin_source.join(name);
                if source.is_file() {
                    copy_file(&source, &bin_stage.join(name))?;
                }
            }
            if runtime_fingerprint(&bin_stage)? != expected_runtime {
                return Err(InstallError::Changed);
            }
            for (relative, files) in &self.patch_dirs {
                for file in files {
                    let file = relative.join(file);
                    copy_file(&thcrap_source.join(&file), &thcrap_stage.join(file))?;
                }
            }
            let mut staged_config = self.config.clone();
            if matches!(self.profile, Profile::Stock) {
                let id_path = "repos/Prism/identify/";
                let id_dir = thcrap_stage.join(id_path);
                write_json(&id_dir.join("patch.js"), &json!({ "id": "identify" }))?;
                let hash = self.manifest.executable.to_string();
                write_json(
                    &id_dir.join("versions.js"),
                    &json!({
                        "hashes": { (hash): ["th19", "v1.10c", "standalone"] }
                    }),
                )?;
                staged_config["patches"] = json!([{ "archive": id_path }]);
            }
            let config_path = thcrap_stage
                .join("config")
                .join(format!("{config_name}.js"));
            write_json(&config_path, &staged_config)?;
            write_json(
                &thcrap_stage.join("config/games.js"),
                &json!({ "th19": "../th19.exe" }),
            )?;
            if let Some(probe) = probe {
                let probe_dir = thcrap_stage.join("repos/Prism/probe");
                copy_file(probe, &bin_stage.join("prism_th19.dll"))?;
                write_json(&probe_dir.join("patch.js"), &json!({ "id": "probe" }))?;
                let binhacks: serde_json::Map<_, _> = layout::CALLS
                    .into_iter()
                    .map(|site| {
                        (
                            site.name.to_owned(),
                            json!({
                                "addr": format!("Rx{:X}", site.rva),
                                "expected": hex::encode(site.instruction),
                                "code": format!("E8[{}]", site.name),
                            }),
                        )
                    })
                    .collect();
                let mut patch = json!({
                    "binhacks": binhacks,
                    "breakpoints": {
                        "prism_input_tick": {
                            "addr": format!("Rx{:X}", layout::INPUT_POLL),
                            "cavesize": layout::INPUT_POLL_BYTES.len(),
                            "expected": hex::encode(layout::INPUT_POLL_BYTES),
                        }
                    }
                });
                if rules.is_some() {
                    for site in versus::ROSTER {
                        patch["binhacks"][format!("prism_roster_{:x}", site.rva)] = json!({
                            "addr":format!("Rx{:X}",site.rva),
                            "expected":hex::encode(site.original),"code":hex::encode(site.enabled)
                        });
                    }
                    patch["breakpoints"]["prism_versus_setup"] = json!({
                        "addr":format!("Rx{:X}",versus::SETUP),
                        "cavesize":versus::SETUP_BYTES.len(),
                        "expected":hex::encode(versus::SETUP_BYTES)
                    });
                }
                write_json(&probe_dir.join("th19.v1.10c.js"), &patch)?;
                let patches = staged_config["patches"]
                    .as_array_mut()
                    .expect("validated patch array");
                patches.push(json!({ "archive": "repos/Prism/probe/" }));
                config_name = "prism-runtime-probe".to_owned();
                write_json(
                    &thcrap_stage.join("config/prism-runtime-probe.js"),
                    &staged_config,
                )?;
            }
        }
        let actual = Self::scan(path, self.profile.clone())?;
        if actual.manifest != self.manifest {
            return Err(InstallError::Changed);
        }
        Ok(StagedGame {
            directory,
            uses_loader,
            config_name,
            probe: probe.is_some(),
            rules,
        })
    }
}

pub struct StagedGame {
    directory: tempfile::TempDir,
    uses_loader: bool,
    config_name: String,
    probe: bool,
    rules: Option<Rules>,
}

impl StagedGame {
    pub fn path(&self) -> &Path {
        self.directory.path()
    }

    pub fn command(&self) -> std::process::Command {
        let path = self.path();
        if self.uses_loader {
            let thcrap = path.join("thcrap");
            let mut command = std::process::Command::new(thcrap.join("bin/thcrap_loader.exe"));
            command
                .current_dir(&thcrap)
                .arg(format!("{}.js", self.config_name))
                .arg("th19");
            command
                .env_remove("PRISM_MATCH_RULES")
                .env_remove("PRISM_STAGE_TRIAL");
            if let Some(rules) = self.rules {
                command.env(
                    "PRISM_MATCH_RULES",
                    serde_json::to_string(&rules).expect("serializable rules"),
                );
            }
            if self.probe {
                command.env("PRISM_TH19_PROBE_REPORT", path.join("prism-probe.jsonl"));
            }
            command
        } else {
            let mut command = std::process::Command::new(path.join("th19.exe"));
            command.current_dir(path);
            command
        }
    }

    pub fn persist(self) -> PathBuf {
        self.directory.keep()
    }
}

fn patch_component(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-'))
}

fn read_json5(path: &Path) -> Result<Value, InstallError> {
    checked_metadata(path)?;
    let contents = at(path, fs::read_to_string(path))?;
    json5::from_str(contents.trim_start_matches('\u{feff}'))
        .map_err(|error| invalid(path, error.to_string()))
}

fn write_json(path: &Path, value: &Value) -> Result<(), InstallError> {
    if let Some(parent) = path.parent() {
        at(parent, fs::create_dir_all(parent))?;
    }
    let mut file = at(path, File::create(path))?;
    let bytes =
        serde_json::to_vec_pretty(value).map_err(|error| invalid(path, error.to_string()))?;
    at(path, file.write_all(&bytes))
}

fn runtime_fingerprint(bin: &Path) -> Result<Fingerprint, InstallError> {
    for name in REQUIRED_RUNTIME {
        checked_metadata(&bin.join(name))?;
    }
    let mut digest = Sha256::new();
    for name in RUNTIME_FILES {
        let file = bin.join(name);
        if file.is_file() {
            record(&mut digest, name.as_bytes(), file_hash(&file)?);
        }
    }
    Ok(Fingerprint(digest.finalize().into()))
}

fn record(digest: &mut Sha256, name: &[u8], fingerprint: Fingerprint) {
    digest.update((name.len() as u64).to_le_bytes());
    digest.update(name);
    digest.update(fingerprint.0);
}

fn file_hash(path: &Path) -> Result<Fingerprint, InstallError> {
    if !checked_metadata(path)?.is_file() {
        return Err(invalid(path, "expected a regular file"));
    }
    let mut digest = Sha256::new();
    let mut file = at(path, File::open(path))?;
    let mut buffer = vec![0; 1024 * 1024];
    loop {
        let length = at(path, file.read(&mut buffer))?;
        if length == 0 {
            break;
        }
        digest.update(&buffer[..length]);
    }
    Ok(Fingerprint(digest.finalize().into()))
}

fn checked_metadata(path: &Path) -> Result<fs::Metadata, InstallError> {
    let metadata = at(path, fs::symlink_metadata(path))?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(invalid(
                path,
                "expected a file or directory without a reparse point",
            ));
        }
    }
    if metadata.file_type().is_symlink() {
        return Err(invalid(
            path,
            "symbolic links are unsupported inside a profile",
        ));
    }
    Ok(metadata)
}

fn list_files(root: &Path) -> Result<Vec<PathBuf>, InstallError> {
    let mut pending = vec![PathBuf::new()];
    let mut files = vec![];
    while let Some(relative) = pending.pop() {
        let directory = root.join(&relative);
        for entry in at(&directory, fs::read_dir(&directory))? {
            let entry = at(&directory, entry)?;
            let path = entry.path();
            let metadata = checked_metadata(&path)?;
            let name = relative.join(entry.file_name());
            if metadata.is_dir() {
                pending.push(name);
            } else if metadata.is_file() {
                files.push((portable_path(&name)?, name));
            } else {
                return Err(invalid(&path, "expected a regular file or directory"));
            }
        }
    }
    files.sort_unstable_by(|left, right| left.0.cmp(&right.0));
    if files.windows(2).any(|pair| pair[0].0 == pair[1].0) {
        return Err(invalid(
            root,
            "profile contains duplicate case-insensitive file names",
        ));
    }
    Ok(files.into_iter().map(|(_, path)| path).collect())
}

fn portable_path(path: &Path) -> Result<String, InstallError> {
    let mut pieces = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(piece) => {
                let piece = piece
                    .to_str()
                    .ok_or_else(|| invalid(path, "expected a UTF-8 file name"))?;
                pieces.push(piece.to_ascii_lowercase());
            }
            _ => return Err(invalid(path, "expected a relative path")),
        }
    }
    Ok(pieces.join("/"))
}

fn copy_file(source: &Path, destination: &Path) -> Result<(), InstallError> {
    checked_metadata(source)?;
    if let Some(parent) = destination.parent() {
        at(parent, fs::create_dir_all(parent))?;
    }
    at(destination, fs::copy(source, destination)).map(|_| ())
}
