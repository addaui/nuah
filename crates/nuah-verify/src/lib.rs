// SPDX-License-Identifier: Apache-2.0
//! Checks compositions against results somebody wrote down beforehand (doctrine TEST-01, TEST-02, RUNTIME-01; ADR 0267, 0271, 0282).

pub mod authoring;
pub mod host;
pub mod run;
pub mod suite;

pub use host::{
    made_up_auth, Call, Database, Direct, Host, InProcess, Link, MadeUpPeople, NoStart, NodeHost,
    OverHttp, Person, Refusal, Reply, Running, Setup, MADE_UP,
};
pub use run::{environment, run, About, Outcome, Report, Status};
pub use suite::{Answer, Composition, Expect, Origin, Scenario, Step, Suite};
