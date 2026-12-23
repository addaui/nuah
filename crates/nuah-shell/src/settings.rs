// SPDX-License-Identifier: Apache-2.0
//! Settings that point at their value (`{"$env": "NAME"}`, `{"$file": "/path"}`) are read here, just before the kernel is given them. The
//! kernel reads no file and no environment, and refuses a reference that is still there.

use nuah_kernel::setup::is_ref;
use nuah_kernel::{Distribution, Problem};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// Replace every reference in `v` by the text it points at.
pub fn follow(v: &Value) -> Result<Value, String> {
    if is_ref(v) {
        if let Some(name) = v["$env"].as_str() {
            return std::env::var(name)
                .map(Value::String)
                .map_err(|_| format!("the environment variable {name} is not set"));
        }
        let path = v["$file"].as_str().unwrap_or_default();
        return std::fs::read_to_string(path)
            .map(|s| Value::String(s.trim_end_matches(['\r', '\n']).to_string()))
            .map_err(|e| format!("cannot read {path}: {e}"));
    }
    match v {
        Value::Object(o) => o
            .iter()
            .map(|(k, x)| follow(x).map(|x| (k.clone(), x)))
            .collect::<Result<Map<_, _>, _>>()
            .map(Value::Object),
        Value::Array(a) => a
            .iter()
            .map(follow)
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array),
        x => Ok(x.clone()),
    }
}

/// The Distribution with the settings of every plugin that is on as the kernel needs them, and why some could not be read: those stay as
/// they were, so the kernel refuses them and reports everything else too. It holds secrets: use it and drop it.
pub fn read(mut dist: Distribution) -> (Distribution, BTreeMap<String, String>) {
    let mut unread = BTreeMap::new();
    let on = &dist.profile.enabled;
    for (id, v) in dist.profile.settings.iter_mut() {
        if !on.contains(id) {
            continue;
        }
        match follow(v) {
            Ok(r) => *v = r,
            Err(why) => {
                unread.insert(id.clone(), why);
            }
        }
    }
    (dist, unread)
}

/// Give the kernel a Distribution whose settings were read, and say in its Problems why one could not be.
pub fn with_settings<T>(
    dist: Distribution,
    run: impl FnOnce(&Distribution) -> Result<T, Vec<Problem>>,
) -> Result<T, Vec<Problem>> {
    let (dist, unread) = read(dist);
    run(&dist).map_err(|mut problems| {
        for p in problems.iter_mut().filter(|p| p.code == "bad_secret_ref") {
            if let Some((id, why)) = p.plugins.first().and_then(|id| unread.get_key_value(id)) {
                p.message = format!("settings of {id}: {why}");
            }
        }
        problems
    })
}
