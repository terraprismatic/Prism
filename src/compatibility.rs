use std::fmt;

use serde::{Deserialize, Serialize, de};

pub const PROTOCOL_REVISION: u16 = 3;
pub const SIMULATION_REVISION: u16 = 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Fingerprint(pub [u8; 32]);

impl fmt::Display for Fingerprint {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&hex::encode(self.0))
    }
}

impl Serialize for Fingerprint {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Fingerprint {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let source = String::deserialize(deserializer)?;
        let mut digest = [0; 32];
        hex::decode_to_slice(source, &mut digest).map_err(de::Error::custom)?;
        Ok(Self(digest))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GameBuild {
    pub version: &'static str,
    pub edition: &'static str,
    pub probe_available: bool,
}

// Exact executable fingerprints from thcrap-tsa/base_tsa/versions.js.
const BUILDS: &[(&str, GameBuild)] = &[
    (
        "8918fb39d511c9906ef769c6dd2761e7cb44ded5b7c4c1cd99c8992d12c078e9",
        GameBuild {
            version: "v1.10c",
            edition: "Standalone",
            probe_available: true,
        },
    ),
    (
        "fe8b1584420d3c2cca08d66f3ab54d0b7a0b383f18a2eae5b3c9607f67405b72",
        GameBuild {
            version: "v1.10c",
            edition: "Steam",
            probe_available: false,
        },
    ),
    (
        "804107d9033601f69c251a5e6e449bd88d9add36591129db394765295893bac6",
        GameBuild {
            version: "v1.10c",
            edition: "Unpacked Steam",
            probe_available: false,
        },
    ),
    (
        "4d626a087a253ec65e4058d50b693b1fe4cd7c33a659bcf9d53324747f170f16",
        GameBuild {
            version: "v1.10c",
            edition: "Large Address Aware",
            probe_available: false,
        },
    ),
    (
        "70bd0434cd6e6c56a43844b26b59682acd45234f0e0d3ff17f56e4b3f059430d",
        GameBuild {
            version: "v1.00a",
            edition: "Standalone",
            probe_available: false,
        },
    ),
    (
        "e93984618c69ecaabdd0c4ea3a4fba4c2f851bb9c048cefce5143700a4c2414b",
        GameBuild {
            version: "v1.00a",
            edition: "Steam",
            probe_available: false,
        },
    ),
    (
        "d096bb605b1820f5bf0c561318d350ae74e1ace98562385fba01b21e319e5f8f",
        GameBuild {
            version: "v1.00a",
            edition: "Unpacked Steam",
            probe_available: false,
        },
    ),
    (
        "5e378a0a1774f437de83224b71b0d899cd80ddcf7ad973400b219b87e5b45232",
        GameBuild {
            version: "v0.01a",
            edition: "Trial",
            probe_available: false,
        },
    ),
    (
        "10769adc9b30933f8cafedeb53c39ada97d6e8454b3ceaa5631a73d350e6c9d5",
        GameBuild {
            version: "v0.02a",
            edition: "Trial",
            probe_available: false,
        },
    ),
];

pub fn identify(executable: Fingerprint) -> Option<GameBuild> {
    let executable = executable.to_string();
    BUILDS
        .iter()
        .find_map(|(hash, build)| (*hash == executable).then_some(*build))
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchIdentity {
    pub id: String,
    pub contents: Fingerprint,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub protocol: u16,
    pub simulation: u16,
    pub executable: Fingerprint,
    pub game_data: Fingerprint,
    pub patch_engine: Option<Fingerprint>,
    pub patch_settings: Fingerprint,
    pub patches: Vec<PatchIdentity>,
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum Mismatch {
    #[error("Prism protocol versions differ ({local} and {remote}).")]
    Protocol { local: u16, remote: u16 },
    #[error("Prism simulation revisions differ ({local} and {remote}).")]
    Simulation { local: u16, remote: u16 },
    #[error("Touhou 19 builds differ ({local} and {remote}).")]
    GameBuild { local: String, remote: String },
    #[error("The game executable is unrecognized.")]
    UnknownBuild,
    #[error("The game data archives differ.")]
    GameData,
    #[error("The patch engines differ.")]
    PatchEngine,
    #[error("Patch {position} differs ({local} and {remote}).")]
    PatchOrder {
        position: usize,
        local: String,
        remote: String,
    },
    #[error("The installed files for {0} differ.")]
    PatchFiles(String),
    #[error("The patch profile settings differ.")]
    PatchSettings,
}

impl Manifest {
    /// The verified v1.10c images have different packaging and identical
    /// simulation code at our verified sites. Preserve the real hash on wire.
    pub(crate) fn supports_executable(&self, other: Fingerprint) -> bool {
        let stock = |hash| {
            matches!(
                identify(hash),
                Some(GameBuild {
                    version: "v1.10c",
                    edition: "Steam" | "Standalone" | "Large Address Aware",
                    ..
                })
            )
        };
        self.executable == other
            || (self.patch_engine.is_none()
                && self.patches.is_empty()
                && stock(self.executable)
                && stock(other))
    }

    pub fn build_label(&self) -> String {
        identify(self.executable)
            .map(|build| format!("{} {}", build.edition, build.version))
            .unwrap_or_else(|| format!("Unknown build {}", &self.executable.to_string()[..12]))
    }

    pub fn balance_label(&self) -> &'static str {
        if self
            .patches
            .iter()
            .any(|patch| patch.id == "SuperChrim/Th19BalanceTest")
        {
            "Th19BalanceTest"
        } else if self
            .patches
            .iter()
            .any(|patch| patch.id == "SuperChrim/Th19Balance")
        {
            "Th19Balance"
        } else if self.patches.is_empty() {
            "Stock"
        } else {
            "Patched"
        }
    }

    /// Compares all simulation inputs known before loading the game. A match is
    /// necessary, and the game adapter still has to attest to its own readiness.
    pub fn compare(&self, peer: &Self) -> Result<(), Mismatch> {
        if self.protocol != peer.protocol {
            return Err(Mismatch::Protocol {
                local: self.protocol,
                remote: peer.protocol,
            });
        }
        if self.simulation != peer.simulation {
            return Err(Mismatch::Simulation {
                local: self.simulation,
                remote: peer.simulation,
            });
        }
        if !self.supports_executable(peer.executable) || !peer.supports_executable(self.executable)
        {
            return Err(Mismatch::GameBuild {
                local: self.build_label(),
                remote: peer.build_label(),
            });
        }
        if identify(self.executable).is_none() {
            return Err(Mismatch::UnknownBuild);
        }
        if self.game_data != peer.game_data {
            return Err(Mismatch::GameData);
        }
        for index in 0..self.patches.len().max(peer.patches.len()) {
            let local = self.patches.get(index);
            let remote = peer.patches.get(index);
            match (local, remote) {
                (Some(local), Some(remote)) if local.id == remote.id => {
                    if local.contents != remote.contents {
                        return Err(Mismatch::PatchFiles(local.id.clone()));
                    }
                }
                _ => {
                    return Err(Mismatch::PatchOrder {
                        position: index + 1,
                        local: local.map_or("absent", |patch| &patch.id).to_owned(),
                        remote: remote.map_or("absent", |patch| &patch.id).to_owned(),
                    });
                }
            }
        }
        if self.patch_engine != peer.patch_engine {
            return Err(Mismatch::PatchEngine);
        }
        if self.patch_settings != peer.patch_settings {
            return Err(Mismatch::PatchSettings);
        }
        Ok(())
    }
}
