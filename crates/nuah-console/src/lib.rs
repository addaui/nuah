// SPDX-License-Identifier: Apache-2.0
//! The console plugin ([ADR 0033], [ADR 0039], [ADR 0041]): publishes the generic console Face (files in
//! `<faces dir>/nuah/console`, default `./faces/nuah/console`; it needs the `http` plugin to be served) and, when the
//! operator grants it the capability `shell`, lets an administrator read and change the identity file.
//!
//!   console.profile.get      the catalog and the stored Profile (secrets hidden), with its Problems and the `base` to make a draft from
//!   console.profile.check    the Problems of a draft
//!   console.status           what was chosen, what it resolves to and what is seen running
//!   console.history          the saved revisions and starts, or what differs between two
//!   console.change.preview   what a change would do; nothing is kept and nothing is granted
//!   console.compare          how two compositions differ: a revision, a change, or the choices saved now
//!   console.change.plan      work out a change and what it would do; the configuration stays as it is
//!   console.change.show      a plan that waits
//!   console.change.approve   a signed-in person agrees to exactly that plan
//!   console.change.apply     write it; takes effect on restart
//!   console.auth.switch      plan another way to sign in (ADR 0085): the chosen sign-in plugin on and the others off, with the first administrator, who
//!                            keeps what the Owner of an instance without sign-in made
//!   console.restart          stop, read the file again, start
//!
//! Looking, proposing, approving and applying are separate permissions, so an agent can be allowed to propose and nothing more. The Host
//! decides who may approve; this plugin only passes on who asks.
//!
//! [ADR 0033]: https://docs.addaui.com/nuah/adr/0033-the-console-is-a-generic-face-and-an-admin-plugin-edits-the-profile-settings-have-tiers/
//! [ADR 0039]: https://docs.addaui.com/nuah/adr/0039-accounts-belong-to-the-auth-plugin-and-live-in-the-database-faces-setup-and-console-are-plugins/
//! [ADR 0041]: https://docs.addaui.com/nuah/adr/0041-the-console-edits-the-identity-file-through-a-host-capability-and-an-operator-can-recover-a-locked-out-instance/

use nuah_kernel::{Bindings, Error, Manifest, Plugin};
use serde_json::{json, Value};

mod inspect;
mod storage;
pub use inspect::Inspect;
pub use storage::Storage;

pub struct Console;

fn shell_error(message: String) -> Error {
    Error::internal(message)
}

/// The shell's services, or why the console cannot change anything here (the program running the Core attached none).
fn shell(
    cx: &nuah_kernel::Outbound,
) -> nuah_kernel::Result<std::sync::Arc<dyn nuah_kernel::ShellServices>> {
    cx.shell().map_err(|_| Error::reason(nuah_kernel::Category::Denied, "console.no_shell", "This instance does not let the console change its configuration (the program running it offers no shell services)"))
}

impl Plugin for Console {
    fn manifest(&self) -> Manifest {
        let draft = json!({"type":"object","required":["profile"],"properties":{"profile":{"type":"object"}},"additionalProperties":false});
        let plan = json!({"type":"object","required":["plan"],"properties":{"plan":{"type":"string","maxLength":64}},"additionalProperties":false});
        let no_shell = "The program running this instance offers the console no shell services";
        let stale = "The configuration, the program or the last start is not what the plan was made from; plan the change again";
        let unknown = "There is no such plan any more";
        let problems = "The choices do not resolve; nothing was written";
        let op = |permission: &str,
                  description: &str,
                  input: Option<&Value>,
                  output: &[&str],
                  reasons: Value| {
            let mut o = json!({"kind": "outbound", "permission": permission, "description": description, "output": {"type": "object", "required": output}, "reasons": reasons});
            o["reasons"]["console.no_shell"] = json!(no_shell);
            if let Some(i) = input {
                o["input"] = i.clone();
            }
            o
        };
        let change = json!({"profile":{"type":"object"},"base":{"type":"string"},"without":{"type":"string"},"go_back":{"type":"integer"},"with_grants":{"type":"boolean"},"accept_release":{"type":"boolean"}});
        let wanted = json!({"type":"object","properties":change,"additionalProperties":false});
        let mut side = wanted.clone();
        side["properties"]["revision"] = json!({"type":"integer"});
        let mut tried = wanted.clone();
        tried["properties"]["cases"] = json!({"type":"string","minLength":1,"maxLength":200000});
        tried["required"] = json!(["cases"]);
        let sides = json!({"type":"object","properties":{"from":side,"to":side},"additionalProperties":false});
        let environment = json!({"type":"object","required":["plugin","key"],"additionalProperties":false,
            "properties":{"plugin":{"type":"string","minLength":1,"maxLength":180},
                "key":{"type":"string","minLength":1,"maxLength":180},
                "value":{"type":"string","minLength":1,"maxLength":4096,"x-secret":true}}});
        serde_json::from_value(json!({
            "id": "@nuah/console", "version": "0.7.1", "name": "Console", "namespaces": ["console"],
            "description": "A generic Face that shows the Core's Operations and health, and lets an administrator change the configuration",
            "requires": {"plugins": ["@nuah/http"], "capabilities": ["shell","environment"],"optional":["environment"]},
            "face": "console",
            "defines": {"extension_points": {"console.look": {"policy": "single", "browser": true, "version": "1.0.0", "input": {"type": "object"},
                "description": "The look and language a person chose, for the Console to follow; without one it keeps its own. A Browser module whose default export is {version, events, look(place)}. `place` is {describe, call(operation, input), dark, language}; the answer is null, or {scheme: light or dark, language, values} where values may name bg, surface, text, muted, line, accent, accent-ink, primary, on-primary, danger, warn, ok, radius, font, size. `events` names what is heard when the choice changes"}}},
            "offers": {
                "areas": ["administration"], "openers": true,
                "views": ["nuah/value@1", "nuah/list@1", "nuah/checks@1", "nuah/metrics@1"],
                "slots": {"administration.actions": {"results": ["none"]}}
            },
            "permissions": {
                "console.inspect": {"description": "See the configuration, its history and what runs, without secrets", "default": ["admin"]},
                "console.propose": {"description": "Plan a change of plugins, grants or settings, for somebody to approve", "default": ["admin"]},
                "console.approve": {"description": "Approve a planned change, in person", "default": ["admin"]},
                "console.activate": {"description": "Apply an approved change and restart", "default": ["admin"]}
            },
            "operations": {
                "console.environment.list":{"kind":"query","permission":"console.inspect",
                    "description":"Read declared environment settings and their status, without credential values"},
                "console.environment.save":{"kind":"command","permission":"console.activate",
                    "description":"Replace a declared installation credential, or clear the saved credential",
                    "input":environment},
                "console.profile.get": op("console.inspect", "The catalog and the stored Profile, secrets hidden.", None, &[], json!({})),
                "console.profile.check": op("console.inspect", "The Problems of a draft Profile.", Some(&draft), &["problems"], json!({})),
                "console.status": op("console.inspect", "What was chosen, what that resolves to and what is seen running, apart from each other.", None, &["chosen", "resolved", "observed"], json!({})),
                "console.history": op("console.inspect", "The saved revisions and starts, newest first. With `from` and `to`, what differs between those two revisions.",
                    Some(&json!({"type":"object","properties":{"from":{"type":"integer"},"to":{"type":"integer"}},"additionalProperties":false})), &[], json!({})),
                "console.change.plan": op("console.propose", "Work out a change and what it would do. Nothing changes until a person approves the plan and it is applied. Give one of: profile (with the base it was made from), without (a plugin), go_back (a revision), accept_release.",
                    Some(&wanted),
                    &["plan", "ready", "impact"], json!({"console.stale": stale})),
                "console.change.preview": op("console.inspect", "What a change would do, as console.change.plan works it out. Nothing is kept, nothing is granted and there is nothing to approve.", Some(&wanted), &["state", "ready", "impact"], json!({"console.stale": stale})),
                "console.change.simulate": op("console.propose", "Try a change out with these cases, on made-up data in processes that reach nothing, beside the same cases on the configuration as it is. Only the report is kept.", Some(&tried), &["passed", "scenarios", "says_nothing_about"],
                    json!({"console.stale": stale, "console.simulation_busy": "Another simulation is still running", "console.simulation_not_isolated": "This computer cannot shut the simulation off from everything else, so nothing was tried", "console.simulation_unsupported": "This composition cannot be tried out here"})),
                "console.compare": op("console.inspect", "How two compositions differ. Each side is a revision, a change as for console.change.preview, or nothing for the choices saved now.", Some(&sides), &["from", "to", "nodes", "edges", "unknown"], json!({"console.stale": stale})),
                "console.change.show": op("console.inspect", "A plan that waits for approval or was approved, as it was worked out.", Some(&plan), &["plan", "ready", "impact"], json!({"console.stale": stale, "console.unknown_plan": unknown})),
                "console.change.approve": op("console.approve", "Agree to exactly this plan. Only a person who is signed in can, never a key or a plugin.", Some(&plan), &["plan", "state"],
                    json!({"console.stale": stale, "console.unknown_plan": unknown, "console.problems": problems, "console.not_a_person": "Only a person who is signed in can approve", "console.same_person": "Somebody other than the one who asked has to approve"})),
                "console.change.apply": op("console.activate", "Write an approved plan. It takes effect on restart.", Some(&plan), &["applied", "revision", "restart_required"],
                    json!({"console.stale": stale, "console.unknown_plan": unknown, "console.problems": problems, "console.needs_approval": "A person has to approve this plan first"})),
                "console.auth.switch": op("console.propose", "Plan another way of signing in. For one with accounts, the first administrator is made with it; when the instance had no sign-in, that person keeps everything the Owner made.",
                    Some(&json!({"type":"object","required":["plugin"],"properties":{"plugin":{"type":"string"},"username":{"type":"string","maxLength":200},"display":{"type":"string","maxLength":200},"password":{"type":"string","maxLength":1000}},"additionalProperties":false})),
                    &["plan", "ready", "adopts_owner"], json!({"console.stale": stale, "console.first_account": "Choose a username (2 to 32 letters, numbers, dots, dashes or underscores) and a password of at least 8 characters for the first administrator"})),
                "console.restart": op("console.activate", "Stop, read the configuration again and start.", None, &[], json!({}))
            }
        }))
        .expect("console manifest")
    }

    fn bind(&self, b: &mut Bindings) {
        b.op("console.environment.list", |tx, _| tx.environment_overview());
        b.op("console.environment.save", |tx, input| {
            let changed = tx.set_instance_secret(
                input["plugin"].as_str().unwrap_or_default(),
                input["key"].as_str().unwrap_or_default(),
                input["value"].as_str(),
            )?;
            Ok(json!({"changed":changed}))
        });
        b.outbound("console.profile.get", |cx, _| {
            shell(cx)?.state().map_err(shell_error)
        });
        b.outbound("console.profile.check", |cx, i| {
            let problems = shell(cx)?
                .check(&i["profile"])
                .map_err(|m| Error::invalid("profile", &m))?;
            Ok(json!({"problems": problems}))
        });
        b.outbound("console.status", |cx, _| shell(cx)?.status().map_err(ours));
        b.outbound("console.history", |cx, i| {
            shell(cx)?.history(&i).map_err(ours)
        });
        b.outbound("console.change.plan", |cx, i| {
            let plan = shell(cx)?.plan(&i, cx.who()).map_err(ours)?;
            log(cx, "console.planned", &plan);
            Ok(plan)
        });
        b.outbound("console.change.preview", |cx, i| {
            shell(cx)?.preview(&i, cx.who()).map_err(ours)
        });
        b.outbound("console.change.simulate", |cx, mut i| {
            let cases = i["cases"].take();
            if let Some(o) = i.as_object_mut() {
                o.remove("cases");
            }
            shell(cx)?
                .simulate(&i, cases.as_str().unwrap_or(""), cx.who())
                .map_err(ours)
        });
        b.outbound("console.compare", |cx, i| {
            let shell = shell(cx)?;
            let from = shell.composition(&i["from"]).map_err(ours)?;
            Ok(from.compare(&shell.composition(&i["to"]).map_err(ours)?))
        });
        b.outbound("console.change.show", |cx, i| {
            shell(cx)?
                .show(i["plan"].as_str().unwrap_or(""))
                .map_err(ours)
        });
        b.outbound("console.change.approve", |cx, i| {
            let plan = shell(cx)?
                .approve(
                    i["plan"].as_str().unwrap_or(""),
                    cx.who(),
                    "console.approve",
                )
                .map_err(ours)?;
            log(cx, "console.approved", &plan);
            Ok(plan)
        });
        b.outbound("console.change.apply", |cx, i| {
            let done = shell(cx)?
                .apply(i["plan"].as_str().unwrap_or(""), cx.who())
                .map_err(ours)?;
            log(
                cx,
                "console.applied",
                &json!({"plan": i["plan"], "revision": done["revision"]}),
            );
            Ok(done)
        });
        b.outbound("console.auth.switch", |cx, i| {
            let plan = shell(cx)?
                .plan(&json!({"sign_in": i}), cx.who())
                .map_err(ours)?;
            log(cx, "console.auth_planned", &plan);
            Ok(plan)
        });
        b.outbound("console.restart", |cx, _| {
            let shell_services = shell(cx)?;
            log(cx, "console.restart", &json!({}));
            shell_services.restart();
            Ok(Value::Object(Default::default()))
        });
    }
}

/// The Host's refusal, under this plugin's own name.
fn ours(mut e: Error) -> Error {
    if let Some(r) = e.reason.as_deref().and_then(|r| r.strip_prefix("change.")) {
        e.reason = Some(format!("console.{r}"));
    } else if let Some(r) = e
        .reason
        .as_deref()
        .and_then(|r| r.strip_prefix("simulation."))
    {
        e.reason = Some(format!("console.simulation_{r}"));
    }
    e
}

fn log(cx: &nuah_kernel::Outbound, what: &str, about: &Value) {
    let who = cx.who();
    cx.log(nuah_kernel::Level::Warn, what, json!({"by": who.subject, "via": who.via, "acting_for": who.acting_for, "plan": about["plan"], "revision": about["revision"]}));
}
