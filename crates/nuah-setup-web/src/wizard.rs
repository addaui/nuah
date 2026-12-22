// SPDX-License-Identifier: Apache-2.0
//! The setup wizard's server mode ([ADR 0014]): serves `/setup/*` and the wizard Face before any
//! Core exists. It starts no plugin and opens no database; it only reads manifests, asks the
//! Resolver, and writes a Profile file that resolves.
//!
//!   GET  /setup/state    the Catalog, the current Profile (secrets hidden), the current Problems
//!   POST /setup/check    Problems of a draft Profile
//!   POST /setup/save     write the draft only if it has no Problems
//!
//! Every request needs the one-time code in `X-Nuah-Setup`.
//!
//! [ADR 0014]: https://docs.addaui.com/nuah/adr/0014-setup-wizard-is-a-separate-mode-with-a-setup-code-and-no-secrets/

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use nuah_http::{guard, header_str, refuse, Config};
use nuah_kernel::setup::redact_profile;
use nuah_kernel::{Category, Core, Profile, ShellServices};
use nuah_shell::change::Change;
use nuah_shell::edit::ProfileStore;
use nuah_shell::setup::{fill, review, Answers};
use serde_json::{json, Value};
use std::sync::Arc;

pub struct SetupConfig {
    /// The identity file and the catalog it is checked against; `saved` is told when a Profile has been written,
    /// so a host that started setup because no file existed can go on to serve it.
    pub store: Arc<ProfileStore>,
    /// The one-time code the operator types into the wizard.
    pub code: String,
    /// `/faces/setup` and so on; the server config's hosts apply.
    pub server: Config,
}

#[derive(Clone)]
struct Setup(Arc<SetupConfig>);

/// Equal-time comparison, so the code cannot be guessed from response timing.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

async fn need_code(State(s): State<Setup>, req: Request, next: Next) -> Response {
    if !header_str(req.headers(), "x-nuah-setup").is_some_and(|c| same(c.trim(), &s.0.code)) {
        return refuse(
            StatusCode::UNAUTHORIZED,
            "unauthenticated",
            "setup.bad_code",
            "Enter the setup code the server printed when it started.",
        );
    }
    next.run(req).await
}

async fn state(State(s): State<Setup>) -> Response {
    match s.0.store.state() {
        Ok(body) => Json(body).into_response(),
        Err(e) => refuse(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "setup.state_failed",
            &e,
        ),
    }
}

/// A draft with the answers beside it: `first_account` (username, password), `settings_password` and the `base` it was made from are not
/// part of a Profile.
fn draft(s: &Setup, body: &Value) -> Result<(Profile, Answers, Option<String>), Response> {
    let bad = |m: &str| refuse(StatusCode::BAD_REQUEST, "invalid", "setup.bad_profile", m);
    let mut body = body.clone();
    let mut take = |k: &str| {
        body.as_object_mut()
            .and_then(|o| o.remove(k))
            .unwrap_or(Value::Null)
    };
    let answers = json!({"first_account": take("first_account"), "settings_password": take("settings_password")});
    let base = take("base").as_str().map(String::from);
    let answers = serde_json::from_value(answers).map_err(|e| bad(&e.to_string()))?;
    let p = s.0.store.draft(&body).map_err(|m| bad(&m))?;
    Ok((p, answers, base))
}

async fn check(State(s): State<Setup>, Json(body): Json<Value>) -> Response {
    match draft(&s, &body) {
        Err(r) => r,
        Ok((p, answers, _)) => {
            let mut problems = review(&s.0.store.catalog.descriptors(), &p, &answers);
            problems.extend(Core::check_for_setup(&s.0.store.dist(p)));
            Json(json!({"problems": problems})).into_response()
        }
    }
}

async fn save(State(s): State<Setup>, Json(body): Json<Value>) -> Response {
    let (mut p, answers, base) = match draft(&s, &body) {
        Err(r) => return r,
        Ok(x) => x,
    };
    let store = &s.0.store;
    let no = |problems: Value| {
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({"ok": false, "problems": problems})),
        )
            .into_response()
    };
    let first_account = match fill(
        &store.catalog.descriptors(),
        &mut p,
        &answers,
        &["admin"],
        None,
    ) {
        Ok(first) => first,
        Err(problems) => return no(json!(problems)),
    };
    let shown = redact_profile(&store.dist(p.clone()));
    match store.change_now(&Change::Profile { profile: Box::new(p), base, first_account }) {
        Ok(done) => Json(json!({"ok": true, "saved": store.path.display().to_string(), "profile": shown, "revision": done["revision"]})).into_response(),
        Err(e) if e.params["problems"].is_array() => no(e.params["problems"].clone()),
        // somebody else saved first: said where the wizard shows what is wrong
        Err(e) if e.category == Category::Conflict => no(json!([{"code": "changed_meanwhile", "plugins": [], "message": e.message}])),
        Err(e) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "internal", "setup.write_failed", &e.message),
    }
}

pub fn setup_router(cfg: SetupConfig) -> Router {
    let server = Arc::new(Config {
        hosts: cfg.server.hosts.clone(),
        secure_cookie: false,
        faces: cfg.server.faces.clone(),
        ..Config::default()
    });
    let faces = cfg.server.faces.clone();
    let s = Setup(Arc::new(cfg));
    let api = Router::new()
        .route("/setup/state", get(state))
        .route("/setup/check", post(check))
        .route("/setup/save", post(save))
        .layer(middleware::from_fn_with_state(s.clone(), need_code))
        .with_state(s);
    let mut r = api.route("/healthz", get(|| async { Json(json!({"ok": true})) }));
    for (prefix, dir) in &faces {
        r = r.nest_service(prefix, tower_http::services::ServeDir::new(dir));
    }
    if let Some((prefix, _)) = faces.first() {
        let to = format!("{prefix}/");
        r = r.route(
            "/",
            get(move || async move { axum::response::Redirect::temporary(&to) }),
        );
    }
    r.layer(middleware::from_fn_with_state(server, guard))
}
