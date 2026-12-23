// SPDX-License-Identifier: Apache-2.0
//! Changing the configuration from the command line (doctrine ADMIN-01, ADR 0297): the same plans, checks and refusals as the console, for
//! someone at the machine. The answer is JSON with a `format`. `plan`, `status` and `history` write nothing.
//!
//!   plan     --file draft.json --base <base> | --without <plugin> | --go-back <n> | --accept-release
//!   propose  the same, and keep the plan for a person to approve
//!   approve  <plan>
//!   apply    <plan>, or the same as plan; `--yes` approves it on the spot
//!   recover  [--to <n>] --yes
//!   backup <file>, rehearse <file>, restore <file> --yes [--incomplete]
//!   packages, prepare [--update]
//!   status, history [--from <n> --to <n>]
//!
//! Exit codes: 0 done, 1 failed, 2 wrong use, 3 a person has to approve it first, 4 out of date, 5 the choices have problems.

use crate::change::Change;
use crate::edit::ProfileStore;
use crate::ledger::Actor;
use nuah_kernel::{Category, Error};
use serde_json::{json, Value};
use std::path::PathBuf;

pub const FAILED: i32 = 1;
pub const WRONG_USE: i32 = 2;
pub const NEEDS_APPROVAL: i32 = 3;
pub const OUT_OF_DATE: i32 = 4;
pub const PROBLEMS: i32 = 5;

#[derive(clap::Args, Clone, Default)]
pub struct At {
    #[arg(long, env = "NUAH_PROFILE")]
    pub profile: Option<PathBuf>,
    #[arg(long, env = "NUAH_HOME")]
    pub home: Option<PathBuf>,
}

#[derive(clap::Args, Clone, Default)]
pub struct Wanted {
    /// A Profile to change to. Hidden secrets stay as they are.
    #[arg(long, requires = "base", group = "wanted")]
    pub file: Option<PathBuf>,
    /// The `base` that `status` showed when the draft was made.
    #[arg(long)]
    pub base: Option<String>,
    /// Switch a plugin off, and what needs it.
    #[arg(long, group = "wanted")]
    pub without: Option<String>,
    /// The choices of an earlier revision.
    #[arg(long, group = "wanted")]
    pub go_back: Option<u64>,
    /// With `--go-back`: the grants of that revision too.
    #[arg(long, requires = "go_back")]
    pub with_grants: bool,
    /// The program as it is installed now.
    #[arg(long, group = "wanted")]
    pub accept_release: bool,
}

#[derive(clap::Subcommand, Clone)]
pub enum Admin {
    /// Show what a change would do. Writes nothing.
    Plan {
        #[command(flatten)]
        wanted: Wanted,
        #[command(flatten)]
        at: At,
    },
    /// Try a change out on made-up data in a process that reaches nothing, beside the same cases on the configuration as it is.
    Simulate {
        #[command(flatten)]
        wanted: Wanted,
        /// The cases: who calls what, and what must come of it.
        #[arg(long)]
        cases: PathBuf,
        #[arg(long, value_enum, default_value_t)]
        level: crate::simulate::Level,
        #[command(flatten)]
        at: At,
    },
    /// Keep a plan for a person to approve.
    Propose {
        #[command(flatten)]
        wanted: Wanted,
        #[command(flatten)]
        at: At,
    },
    /// Agree to exactly this plan.
    Approve {
        plan: String,
        #[command(flatten)]
        at: At,
    },
    /// Write an approved plan. It runs from the next start.
    Apply {
        plan: Option<String>,
        #[command(flatten)]
        wanted: Wanted,
        /// Approve it now.
        #[arg(long)]
        yes: bool,
        #[command(flatten)]
        at: At,
    },
    /// Go back to the last revision that worked, also when nobody can sign in. It changes the configuration only.
    Recover {
        #[arg(long)]
        to: Option<u64>,
        /// Approve it now.
        #[arg(long)]
        yes: bool,
        #[command(flatten)]
        at: At,
    },
    /// What the registries in `product.yaml` offer, read from declarations alone. Copies nothing and runs nothing.
    Packages {
        #[command(flatten)]
        at: At,
    },
    /// Copy the packages `product.yaml` wants here, exactly as they were signed. It switches nothing on.
    Prepare {
        /// Take the newest that fits, also where another one was prepared before.
        #[arg(long)]
        update: bool,
        #[command(flatten)]
        at: At,
    },
    /// Write everything in the database to a new file. It holds what people wrote: keep it private.
    Backup {
        to: PathBuf,
        #[command(flatten)]
        at: At,
    },
    /// Try a backup out in a copy of its own, and remember what came of it.
    Rehearse {
        from: PathBuf,
        #[command(flatten)]
        at: At,
    },
    /// Put a backup into the instance's database, which must be empty. Stop the instance first.
    Restore {
        from: PathBuf,
        /// Go on when something in the backup is missing or does not fit.
        #[arg(long)]
        incomplete: bool,
        /// Approve it now.
        #[arg(long)]
        yes: bool,
        #[command(flatten)]
        at: At,
    },
    /// What was chosen, what it resolves to and what is seen.
    Status {
        #[command(flatten)]
        at: At,
    },
    /// The saved revisions and starts, or what differs between two revisions.
    History {
        #[arg(long, requires = "to")]
        from: Option<u64>,
        #[arg(long, requires = "from")]
        to: Option<u64>,
        #[command(flatten)]
        at: At,
    },
}

impl Admin {
    pub fn at(&self) -> &At {
        match self {
            Admin::Plan { at, .. }
            | Admin::Simulate { at, .. }
            | Admin::Propose { at, .. }
            | Admin::Approve { at, .. }
            | Admin::Apply { at, .. }
            | Admin::Recover { at, .. }
            | Admin::Backup { at, .. }
            | Admin::Rehearse { at, .. }
            | Admin::Restore { at, .. }
            | Admin::Packages { at }
            | Admin::Prepare { at, .. }
            | Admin::Status { at }
            | Admin::History { at, .. } => at,
        }
    }
}

fn change(store: &ProfileStore, w: &Wanted) -> Result<Change, Error> {
    if let Some(file) = &w.file {
        let text = std::fs::read_to_string(file)
            .map_err(|e| Error::invalid("file", &format!("cannot read {}: {e}", file.display())))?;
        let v: Value =
            nuah_kernel::strict_json(&text).map_err(|e| Error::invalid("file", &e.to_string()))?;
        let p = store.draft(&v).map_err(|e| Error::invalid("file", &e))?;
        return Ok(Change::Profile {
            profile: Box::new(p),
            base: w.base.clone(),
            first_account: None,
        });
    }
    if let Some(p) = &w.without {
        return Ok(Change::Without(p.clone()));
    }
    if let Some(n) = w.go_back {
        return Ok(Change::GoBack {
            revision: n,
            with_grants: w.with_grants,
        });
    }
    if w.accept_release {
        return Ok(Change::AcceptRelease);
    }
    Err(Error::invalid(
        "change",
        "say what to change: --file, --without, --go-back or --accept-release",
    ))
}

fn planned(v: Value) -> (Value, i32) {
    let code = if v["ready"] == true { 0 } else { PROBLEMS };
    (v, code)
}

/// Run one command. Answers what to print and the exit code.
pub fn run(store: &ProfileStore, cmd: Admin) -> (Value, i32) {
    let who = Actor::operator();
    let now = |c: &Change, yes: bool| {
        if yes {
            store.change_now(c).map(|v| (v, 0))
        } else {
            store.preview(c, &who).map(|v| if v["ready"] == true { (json!({"format": 1, "needs_approval": true, "how": "look at the plan, then run this again with --yes", "plan": v}), NEEDS_APPROVAL) } else { planned(v) })
        }
    };
    let done = match cmd {
        Admin::Plan { wanted, .. } => change(store, &wanted)
            .and_then(|c| store.preview(&c, &who))
            .map(planned),
        Admin::Simulate {
            wanted,
            cases,
            level,
            ..
        } => change(store, &wanted)
            .and_then(|c| store.simulate(&c, &cases, level, &who))
            .map(|v| {
                let code = if v["passed"] == true { 0 } else { PROBLEMS };
                (v, code)
            }),
        Admin::Propose { wanted, .. } => change(store, &wanted)
            .and_then(|c| store.propose(&c, &who))
            .map(planned),
        Admin::Approve { plan, .. } => store.approve_plan(&plan, &who).map(|v| (v, 0)),
        Admin::Apply {
            plan: Some(id),
            yes,
            ..
        } => if yes {
            store.approve_plan(&id, &who).map(|_| ())
        } else {
            Ok(())
        }
        .and_then(|_| store.apply_plan(&id, &who))
        .map(|v| (v, 0)),
        Admin::Apply {
            plan: None,
            wanted,
            yes,
            ..
        } => change(store, &wanted).and_then(|c| now(&c, yes)),
        Admin::Recover { to, yes, .. } => to
            .or_else(|| store.last_good_revision())
            .ok_or_else(|| Error::not_found("a revision that worked; name one with --to"))
            .and_then(|n| {
                now(
                    &Change::GoBack {
                        revision: n,
                        with_grants: false,
                    },
                    yes,
                )
            }),
        Admin::Packages { .. } => store.find_packages().map(|v| (v, 0)),
        Admin::Prepare { update, .. } => store.prepare_packages(update).map(|v| (v, 0)),
        Admin::Backup { to, .. } => store.back_up(&to).map(|v| (v, 0)),
        Admin::Rehearse { from, .. } => store.rehearse_restore(&from).map(|v| {
            let code = if v["passed"] == true { 0 } else { FAILED };
            (v, code)
        }),
        Admin::Restore {
            from,
            incomplete,
            yes,
            ..
        } => store.restore_from(&from, yes, incomplete).map(|v| {
            let code = if yes { 0 } else { NEEDS_APPROVAL };
            (v, code)
        }),
        Admin::Status { .. } => store.status_now().map(|v| (v, 0)).map_err(Error::internal),
        Admin::History { from, to, .. } => store
            .history_now(&json!({"from": from, "to": to}))
            .map(|v| (v, 0)),
    };
    done.unwrap_or_else(|e| {
        let code = match (e.reason.as_deref(), e.category) {
            (Some("change.needs_approval" | "change.same_person"), _) => NEEDS_APPROVAL,
            (Some("change.stale"), _) => OUT_OF_DATE,
            (Some("change.problems" | "restore.incomplete" | "packages.refused"), _) => PROBLEMS,
            (_, Category::Invalid) => WRONG_USE,
            _ => FAILED,
        };
        (json!({"format": 1, "error": e}), code)
    })
}
