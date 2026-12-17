//! How the Hub reaches each connected node over iroh right now (`GET /nodes/links`).
//!
//! A node's connection starts on whatever address works first: a direct UDP address (the Hub's
//! `hub.addrs` file on the same computer, the `addrs` of `GET /health` on a LAN) or an iroh
//! relay. iroh keeps trying the other paths (holepunching) and moves the traffic to the best one;
//! this says which one carries it at the moment.

use crate::ids::NodeId;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum LinkPath {
    /// UDP straight between the two computers.
    Direct,
    /// Through an iroh relay server (slower; needs the internet).
    Relay,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct NodeLink {
    pub node_id: NodeId,
    pub path: LinkPath,
    /// Direct: the node's address as the Hub sees it (`192.168.1.20:41234`). Relay: the relay's host.
    pub via: String,
    /// Round-trip time of that path in milliseconds.
    pub rtt_ms: u32,
}
