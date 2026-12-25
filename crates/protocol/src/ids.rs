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

id_type!(/// `users.id`
    UserId);
id_type!(/// `user_tokens.id`
    UserTokenId);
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
id_type!(/// One run of a command of `.turnout.toml` on a branch ([`crate::apps::AppRun`]). On its node it is
    /// also the owner of the run's port block and process groups, in the place a chat's `BlockId` has
    /// ([`RunId::owner`]).
    RunId);
id_type!(/// A terminal: a shell on a branch's folder on one node ([`crate::terminals::Terminal`]). On its
    /// node it is also the owner of the terminal's port block and process groups, like [`RunId`].
    TerminalId);
id_type!(/// Idempotency key for daemon outbox operations (offline mode).
    OpId);

impl RunId {
    /// What the node's ports and processes know the run as: the id a chat has there. It is never
    /// a chat of the Hub.
    pub fn owner(self) -> BlockId {
        BlockId(self.0)
    }
}

impl TerminalId {
    /// What the node's ports and processes know the terminal as (see [`RunId::owner`]). It is never
    /// a chat of the Hub.
    pub fn owner(self) -> BlockId {
        BlockId(self.0)
    }
}

impl From<BlockId> for TerminalId {
    /// The terminal an owner id on a node stands for (see [`TerminalId::owner`]).
    fn from(owner: BlockId) -> Self {
        Self(owner.0)
    }
}

impl From<BlockId> for RunId {
    /// The run an owner id on a node stands for (see [`RunId::owner`]).
    fn from(owner: BlockId) -> Self {
        Self(owner.0)
    }
}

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
