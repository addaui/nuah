// SPDX-License-Identifier: Apache-2.0
//! Keeps one program apart from the computer it runs on, and from every other program kept the same way (doctrine RUNTIME-05).
//!
//! The one wall here is light: ordinary parts of Linux around an ordinary process. A user of its own, Landlock for files and TCP, a
//! filter for system calls, a control group for memory, processor and number of processes. It needs a container with SETUID, SETGID,
//! CHOWN and KILL and writable control groups, never `privileged`.
//!
//! It is not taken on trust. [`gaps`] says what it does not stop.
#![cfg(target_os = "linux")]

mod filter;
mod light;
mod proof;

pub use light::{clear, gaps, hit, peak_mb, stop, strength, sweep, Light};
pub use proof::{break_out_if_asked, prove, Proof};
use std::path::PathBuf;

/// How much one room may take. Time and disk are watched by whoever starts it: the wall has no clock of its own.
#[derive(Debug, Clone, PartialEq)]
pub struct Limits {
    pub cores: f32,
    pub memory_mb: u64,
    pub ms: u64,
    pub disk_mb: u64,
    pub processes: u64,
}

/// What runs, as whom, and what it sees.
#[derive(Debug, Clone)]
pub struct Spec {
    /// A user number nobody else has while this room exists.
    pub uid: u32,
    /// The only folder it can write to. It belongs to `uid`.
    pub home: PathBuf,
    /// Files and folders it can read and run. Nothing else exists for it.
    pub shows: Vec<PathBuf>,
    pub command: Vec<String>,
    /// All of its environment. Nothing is inherited.
    pub env: Vec<(String, String)>,
    /// The one TCP port it can call. `None`: no internet socket at all.
    pub way_out: Option<u16>,
    pub limits: Limits,
}

/// A program that runs in its room.
#[derive(Debug)]
pub struct Inside {
    pub child: std::process::Child,
    pub cgroup: PathBuf,
    /// What it prints, normal and error output in the order they came.
    pub output: std::io::PipeReader,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limit {
    Time,
    Memory,
    Disk,
    Processes,
}

/// A way to build rooms. A test can hand in one with a hole.
pub trait Wall: Send + Sync {
    /// Start a program in its room, or say why the room could not be built. It never starts without one.
    fn start(&self, spec: &Spec) -> Result<Inside, String>;
}
