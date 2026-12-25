//! Kabar, a self-hosted WhatsApp API gateway.
#![recursion_limit = "512"]

pub mod access;
pub mod content;
mod convert;
pub mod core;
pub mod engine;
pub mod http;
mod inbox;
pub mod mcp;
pub mod media;
pub mod ops;
pub mod outbox;
mod preview;
pub mod store;
pub mod webhook;
