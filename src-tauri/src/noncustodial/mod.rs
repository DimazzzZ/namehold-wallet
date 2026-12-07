//! Non-custodial signing engine for Handshake.
//!
//! This module holds all logic for a wallet model where Namehold holds the
//! keys and signs transactions locally, using a node only for broadcast and
//! chain reads. All Handshake-specific constants are verified against the
//! canonical `hsd` source (see per-module doc comments).

pub mod actions;
pub mod address;
pub mod bids;
pub mod cookie_vault;
pub mod covenants;
pub mod derivation;
pub mod exchange;
pub mod hd;
pub mod message;
pub mod names;
pub mod network;
pub mod node_config;
pub mod node_rpc;
pub mod resource;
pub mod review;
pub mod rosen;
pub mod rpc;
pub mod send;
pub mod session;
pub mod shakedex;
pub mod speed_up;
pub mod spv_wallet;
pub mod sync;
pub mod tx;
pub mod tx_evidence;
pub mod types;
pub mod vault;
