//! Strongly typed identifiers. All are UUIDv7 (time-ordered, safe for offline creation).
//! Serialized as the canonical hyphenated UUID string (`"0193..."`) in JSON and TS.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;
use uuid::Uuid;

macro_rules! id_type {
    ($(#[$m:meta])* $name:ident) => {
        $(#[$m])*
        #[derive(
            Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash,
            Serialize, Deserialize, specta::Type,
        )]
        #[serde(transparent)]
        pub struct $name(pub Uuid);

        impl $name {
            /// New time-ordered UUIDv7.
            pub fn new() -> Self {
                Self(Uuid::now_v7())
            }
            pub fn as_uuid(&self) -> &Uuid {
                &self.0
            }
        }
        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }
        impl FromStr for $name {
            type Err = uuid::Error;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Uuid::parse_str(s).map(Self)
            }
        }
        impl From<Uuid> for $name {
            fn from(u: Uuid) -> Self {
                Self(u)
            }
        }
    };
}

id_type!(/// `projects.id`
    ProjectId);
id_type!(/// `nodes.id`
    NodeId);
id_type!(/// `blocks.id`
    BlockId);
id_type!(/// `session_events.id`
    SessionEventId);
id_type!(/// `harness_profiles.id`
    HarnessProfileId);
id_type!(/// `credentials.id`
    CredentialId);
id_type!(/// `credential_grants.id`: a credential handed to (or asked for by) one chat. Also the id of
    /// the request in the chat.
    GrantId);
id_type!(/// `trials.id`: one *Try N×* ([`crate::tasks::Trial`]).
    TrialId);
id_type!(/// Idempotency key for daemon outbox operations (offline mode).
    OpId);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_json_and_str() {
        let id = BlockId::new();
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(json, format!("\"{id}\""));
        let back: BlockId = serde_json::from_str(&json).unwrap();
        assert_eq!(back, id);
        assert_eq!(id.to_string().parse::<BlockId>().unwrap(), id);
    }
}
