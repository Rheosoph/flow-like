//! Async access to Flow-Like projects, workflows, execution, data and device REST APIs.
//!
//! Credentials stay on platform requests. Poll tokens and signed storage transfers use
//! their own authorization. Dropping a request future or event stream cancels its I/O.
#![allow(
    clippy::result_large_err,
    reason = "Error::Api carries the full server response and callers destructure it (`Error::Api { status, body, .. }`, see BOTS.md); boxing it would break that public contract"
)]

mod bots;
mod client;
mod endpoints;
mod execution;
mod files;
mod inbox;
mod models;
mod stream;
mod types;

pub use bots::*;
pub use bytes::Bytes;
pub use client::{Auth, Client, ClientBuilder, Error, RequestOptions, Result};
pub use inbox::*;
pub use reqwest::{Method, header};
pub use serde_json::{Value, json};
pub use stream::{EventStream, SseEvent};
pub use types::*;
