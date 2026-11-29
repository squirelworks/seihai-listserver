//! seihai-listserver: a Graal listserver for classic clients (2.00 to 2.31,
//! 3.x), Seihai and RCs. Gservers register with it and check accounts.
//!
//! Written from the Seihai protocol notes and the lab listserver v2
//! (`docs/reference/listserver.py`); no code from GServer-v2, gs2lib,
//! gs2-parser or graal-listserver.

#[macro_use]
pub mod log;
pub mod accounts;
pub mod buddies;
pub mod client;
pub mod config;
mod file;
pub mod gserver;
pub mod links;
pub mod machines;
pub mod profiles;
pub mod server;
pub mod state;
pub mod store;
pub mod text;
pub mod wire;

pub use config::Config;
pub use server::{fingerprint_command, login_key_lines, start, start_at, Running};
