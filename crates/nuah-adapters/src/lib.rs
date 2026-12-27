// SPDX-License-Identifier: Apache-2.0
//! Adapters for the kernel's Ports: memory and SQLite data, local and password sign-in, allow-all and
//! role policy, system and fixed clock/ids. Also the data conformance suite every data Adapter passes.

pub mod auth;
pub mod conformance;
pub mod db_plugins;
pub mod log;
pub mod memory;
pub mod net;
mod net_socket;
pub mod pg;
pub mod policy;
pub mod secrets;
pub mod sqlite;
pub mod std_ports;
pub mod transfer;

pub use auth::{valid_username, AuthLocal, AuthOpen, AuthPassword};
pub use db_plugins::{AdapterMemory, AdapterPostgres, AdapterSqlite};
pub use log::{LogConsole, LogFile};
pub use memory::MemoryDb;
pub use net::{is_public, NetPublic};
pub use pg::PgDb;
pub use policy::{PolicyAllowAll, PolicyRoles};
pub use secrets::SecretsFile;
pub use sqlite::SqliteDb;
pub use std_ports::*;
pub use transfer::{export, import, verify};
