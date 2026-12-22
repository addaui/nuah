// SPDX-License-Identifier: Apache-2.0
//! The one setup (doctrine SETUP-01): what is still missing, whether the answers will do, and putting them into the Profile. The terminal,
//! the web wizard and the console only collect answers. The first administrator, the password for the settings area and the operator's own
//! way back in are three different things; an answer for one never fills another, and what is already protected is never replaced.

use nuah_adapters::{auth, AuthPassword};
use nuah_kernel::{asks, Category, DescriptorCatalog, Error, Problem, Profile};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const MIN_PASSWORD: usize = auth::INITIAL_PASSWORD_MIN;

/// What a person answered. Held in memory only until it is hashed.
#[derive(Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Answers {
    pub first_account: Option<FirstAccount>,
    pub settings_password: Option<String>,
}

#[derive(Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FirstAccount {
    pub username: String,
    pub password: String,
    pub display: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Missing {
    /// `first_account` or `settings_password`.
    pub input: &'static str,
    pub plugin: String,
    /// The setting it ends up in.
    pub setting: String,
    pub password_min: usize,
}

fn setting_marked(
    catalog: &DescriptorCatalog,
    p: &Profile,
    marked: impl Fn(&str, &Value) -> bool,
) -> Option<(String, String)> {
    catalog
        .manifests
        .iter()
        .filter(|m| p.enabled.contains(&m.id))
        .find_map(|m| {
            let props = m.settings_schema["properties"].as_object()?;
            props
                .iter()
                .find(|(k, v)| marked(k, v))
                .map(|(k, _)| (m.id.clone(), k.clone()))
        })
}

/// The enabled plugin that keeps accounts and wants a first one made at setup (`x-first-account` on its `accounts` setting).
fn accounts_plugin(catalog: &DescriptorCatalog, p: &Profile) -> Option<String> {
    setting_marked(catalog, p, |k, v| {
        k == "accounts" && v["x-first-account"] == "password-hash"
    })
    .map(|(id, _)| id)
}

/// Does the Profile hold accounts for that plugin already? A hidden secret stands for accounts that are saved.
pub fn has_accounts(p: &Profile, plugin: &str) -> bool {
    auth::initial_account_present(
        p.settings
            .get(plugin)
            .map_or(&Value::Null, |s| &s["accounts"]),
    )
}

/// What the Profile still needs from a person. Reads declarations and choices; nothing is written.
pub fn missing(catalog: &DescriptorCatalog, p: &Profile) -> Vec<Missing> {
    let mut out = vec![];
    if let Some(plugin) = accounts_plugin(catalog, p).filter(|id| !has_accounts(p, id)) {
        out.push(Missing {
            input: "first_account",
            plugin,
            setting: "accounts".into(),
            password_min: MIN_PASSWORD,
        });
    }
    if let Some((plugin, setting)) =
        setting_marked(catalog, p, |_, v| v["x-wizard-password"] == true)
    {
        let there = match p.settings.get(&plugin).map(|v| &v[&setting]) {
            Some(Value::String(s)) => !s.is_empty(),
            Some(Value::Object(_)) => true,
            _ => false,
        };
        if !there {
            out.push(Missing {
                input: "settings_password",
                plugin,
                setting,
                password_min: MIN_PASSWORD,
            });
        }
    }
    out
}

/// Will the answers do? Checks only: nothing is hashed and nothing is kept.
pub fn review(catalog: &DescriptorCatalog, p: &Profile, answers: &Answers) -> Vec<Problem> {
    let mut out = vec![];
    for m in missing(catalog, p) {
        let refused = if m.input == "first_account" {
            let a = answers.first_account.clone().unwrap_or_default();
            auth::validate_initial_account(&a.username, &a.password)
                .err()
                .map(|e| ("first_account_missing", e.message))
        } else {
            let long = answers
                .settings_password
                .as_deref()
                .unwrap_or("")
                .chars()
                .count()
                >= MIN_PASSWORD;
            (!long).then(|| ("settings_password_missing", format!("Choose a password of at least {MIN_PASSWORD} characters for the settings area.")))
        };
        if let Some((code, message)) = refused {
            out.push(Problem {
                code: code.into(),
                plugins: vec![m.plugin],
                message,
                details: Value::Null,
            });
        }
    }
    out
}

/// Put the answers into the Profile, hashed. Says which plugin got its first administrator, so that whoever saves it can make sure
/// nobody else was first. `owner` is the subject the first administrator takes over, if any.
pub fn fill(
    catalog: &DescriptorCatalog,
    p: &mut Profile,
    answers: &Answers,
    roles: &[&str],
    owner: Option<&str>,
) -> Result<Option<String>, Vec<Problem>> {
    let refused = review(catalog, p, answers);
    if !refused.is_empty() {
        return Err(refused);
    }
    let mut first = None;
    for m in missing(catalog, p) {
        let value = if m.input == "first_account" {
            let a = answers.first_account.clone().unwrap_or_default();
            let display = if a.display.trim().is_empty() {
                a.username.trim()
            } else {
                a.display.trim()
            };
            let account = auth::initial_account(&a.username, display, &a.password, roles, owner)
                .map_err(|e| {
                    vec![Problem {
                        code: "first_account_missing".into(),
                        plugins: vec![m.plugin.clone()],
                        message: e.message,
                        details: Value::Null,
                    }]
                })?;
            first = Some(m.plugin.clone());
            json!([account])
        } else {
            json!(AuthPassword::hash_password(
                answers.settings_password.as_deref().unwrap_or("")
            ))
        };
        let slot = p.settings.entry(m.plugin).or_insert_with(|| json!({}));
        if !slot.is_object() {
            *slot = json!({});
        }
        slot[&m.setting] = value;
    }
    Ok(first)
}

/// The sign-in plugin of the Owner of an instance with no sign-in: the account that takes over its subject keeps what the Owner made (ADR 0085).
const OPEN: &str = "@nuah/auth-open";
const OWNER_SUBJECT: &str = "owner";

/// The Profile with the chosen sign-in plugin on and the others off, who got a first administrator, and whether that person takes over
/// from the Owner.
pub fn switch_sign_in(
    catalog: &DescriptorCatalog,
    now: &Profile,
    plugin: &str,
    answers: &Answers,
) -> Result<(Profile, Option<String>, bool), Error> {
    let ways: Vec<_> = catalog
        .manifests
        .iter()
        .filter(|m| m.fills.as_deref() == Some("auth"))
        .collect();
    let target = ways
        .iter()
        .find(|m| m.id == plugin)
        .ok_or_else(|| Error::invalid("plugin", "that is not a way of signing in"))?;
    let mut p = now.clone();
    let was_open = p.enabled.iter().any(|id| id == OPEN);
    p.enabled.retain(|id| !ways.iter().any(|m| m.id == *id));
    p.enabled.push(plugin.into());
    p.bindings.remove("auth");
    let on: Vec<_> = catalog
        .manifests
        .iter()
        .filter(|m| p.enabled.contains(&m.id))
        .collect();
    for a in asks(target, on.iter().copied())
        .into_iter()
        .filter(|a| !a.optional)
    {
        let g = p.grants.entry(plugin.into()).or_default();
        if !g.contains(&a.grant) {
            g.push(a.grant);
        }
    }
    let first = fill(
        catalog,
        &mut p,
        answers,
        &["member", "admin"],
        was_open.then_some(OWNER_SUBJECT),
    )
    .map_err(|e| {
        Error::reason(
            Category::Invalid,
            "change.first_account",
            &e.iter()
                .map(|p| p.message.as_str())
                .collect::<Vec<_>>()
                .join(" "),
        )
    })?;
    let adopts = was_open && first.is_some();
    Ok((p, first, adopts))
}
