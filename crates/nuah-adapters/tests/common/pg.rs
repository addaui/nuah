// SPDX-License-Identifier: Apache-2.0
//! A schema of its own on a real PostgreSQL server, dropped at the end. Tests that use it carry `#[ignore]`, so a run without a server
//! counts them as ignored and not as passed. `NUAH_TEST_PG_URL=postgres://… cargo test -- --include-ignored` runs them.
#![allow(dead_code)]
use nuah_adapters::PgDb;
use nuah_kernel::Result;
use std::sync::atomic::{AtomicU32, Ordering};

static N: AtomicU32 = AtomicU32::new(0);

pub fn url() -> String {
    std::env::var("NUAH_TEST_PG_URL")
        .expect("this test needs a PostgreSQL server for tests: set NUAH_TEST_PG_URL")
}
pub struct Schema(pub String, pub String);
impl Schema {
    pub fn new() -> Schema {
        let n = N.fetch_add(1, Ordering::SeqCst);
        Schema(format!("nt_{}_{n}", std::process::id()), url())
    }
    pub fn open(&self, readers: usize) -> Result<PgDb> {
        PgDb::open(&self.1, Some(&self.0), readers)
    }
}
impl Drop for Schema {
    fn drop(&mut self) {
        if let Ok(mut c) = postgres::Client::connect(&self.1, postgres::NoTls) {
            let _ = c.batch_execute(&format!("DROP SCHEMA IF EXISTS {} CASCADE", self.0));
        }
    }
}
