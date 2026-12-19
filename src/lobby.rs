//! Public summaries are untrusted until the peers confirm over WebRTC.
use prism_th19::versus::Rules;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::compatibility::{Fingerprint, Manifest, identify};
use crate::rooms::{Invite, Role, RoomError};

pub const LIMIT: usize = 256;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Listing {
    pub name: String,
    pub executable: Fingerprint,
    pub balance: String,
    pub installation: Fingerprint,
    pub rules: Rules,
}

pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.trim() == name
        && name.chars().count() <= 24
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || " _.-".contains(c))
}

impl Listing {
    pub fn new(name: String, manifest: &Manifest, rules: Rules) -> Self {
        Self {
            name,
            executable: manifest.executable,
            balance: manifest.balance_label().into(),
            installation: Fingerprint(
                Sha256::digest(serde_json::to_vec(manifest).expect("serializable manifest")).into(),
            ),
            rules,
        }
    }
    pub fn valid(&self) -> bool {
        valid_name(&self.name)
            && self.rules.encode().is_some()
            && identify(self.executable).is_some()
            && matches!(
                self.balance.as_str(),
                "Stock" | "Patched" | "Th19Balance" | "Th19BalanceTest"
            )
    }
    pub fn compatible(&self, manifest: &Manifest) -> bool {
        if !self.valid() || !manifest.supports_executable(self.executable) {
            return false;
        }
        let mut expected = manifest.clone();
        expected.executable = self.executable;
        *self == Self::new(self.name.clone(), &expected, self.rules)
    }
    pub fn build(&self) -> String {
        identify(self.executable).map_or_else(
            || "Unknown".into(),
            |b| format!("{} {}", b.edition, b.version),
        )
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub code: String,
    pub listing: Listing,
}

#[derive(Clone, Debug)]
pub struct RoomPlan {
    pub role: Role,
    pub invite: Invite,
    pub name: String,
    pub rules: Rules,
    /// The guest pins exactly the selected advertisement. The host publishes
    /// only when explicitly requested. Private rooms send none of these fields to signaling.
    pub public: Option<Listing>,
}

impl RoomPlan {
    pub fn private(role: Role, invite: Invite) -> Self {
        Self {
            role,
            invite,
            name: "Player".into(),
            rules: Rules::default(),
            public: None,
        }
    }

    pub fn validate(&self, manifest: &Manifest) -> Result<(), RoomError> {
        if !valid_name(&self.name) {
            return Err(RoomError::Protocol(
                "Use 1-24 letters, numbers, spaces, dots, underscores or hyphens for your name."
                    .into(),
            ));
        }
        if self.rules.encode().is_none() {
            return Err(RoomError::Protocol("Unsupported Versus rules.".into()));
        }
        if let Some(listing) = &self.public
            && (!listing.compatible(manifest)
                || self.rules != listing.rules
                || (self.role == Role::Host && self.name != listing.name))
        {
            return Err(RoomError::Protocol(
                "The public room does not match this installation or selection.".into(),
            ));
        }
        Ok(())
    }
}
