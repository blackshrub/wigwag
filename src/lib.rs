//! Wigwag, a self-hosted WhatsApp API gateway.
#![recursion_limit = "512"]

pub mod access;
pub mod blast;
pub mod calls;
pub mod cli;
pub mod content;
mod convert;
pub mod core;
pub mod doctor;
pub mod engine;
pub mod events;
mod gowa;
pub mod guests;
pub mod health;
pub mod http;
mod inbox;
pub mod keep;
pub mod limits;
pub mod live;
pub mod mcp;
pub mod media;
pub mod moves;
pub mod ops;
pub mod outbox;
pub mod people;
mod preview;
pub mod rules;
pub mod schedule;
pub mod session;
pub mod settings;
pub mod store;
pub mod story;
pub mod talk;
pub mod template;
mod tls;
pub mod web;
pub mod webhook;
