// SPDX-License-Identifier: Apache-2.0
//! Secrets met during a request stay out of what is written down about it.
//!
//! While a call runs, with everything it causes, the Core remembers the values it knows to be secret: what came in or goes out in a field
//! the Operation's schema marks `"x-secret": true` (an object or a list so marked is secret with all that is in it), what a plugin read
//! or wrote in such a field of its data, and a person's secret it set or used. They are replaced in every log line and every error of that
//! call, whoever wrote it: a service that repeats a key in its refusal cannot put it in the log.

use serde_json::Value;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

/// Shorter ones would blot out ordinary words and numbers.
const SHORTEST: usize = 4;

pub(crate) type Heard = Option<Arc<Mutex<BTreeSet<String>>>>;
thread_local!(static NOW: RefCell<Heard> = const { RefCell::new(None) });

/// Puts back what was there before when the work ends.
pub(crate) struct Open(Heard);
impl Drop for Open {
    fn drop(&mut self) {
        let before = self.0.take();
        NOW.with(|n| *n.borrow_mut() = before);
    }
}
pub(crate) fn current() -> Heard {
    NOW.with(|n| n.borrow().clone())
}
/// Go on with what was heard on another thread.
pub(crate) fn go_on(heard: Heard) -> Open {
    Open(NOW.with(|n| std::mem::replace(&mut *n.borrow_mut(), heard)))
}
/// Start listening, or go on when the work is part of a call that already does.
pub(crate) fn open() -> Open {
    go_on(Some(current().unwrap_or_default()))
}

pub(crate) fn note(value: &str) {
    if value.chars().count() < SHORTEST {
        return;
    }
    if let Some(h) = current() {
        h.lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(value.into());
    }
}
fn note_all(v: &Value) {
    match v {
        Value::String(s) => note(s),
        Value::Array(a) => a.iter().for_each(note_all),
        Value::Object(o) => o.values().for_each(note_all),
        _ => {}
    }
}

fn marked(schema: &Value) -> bool {
    schema["x-secret"] == true
}
/// The schemas that say something about `key` of an object, or about an item of a list.
fn below<'s>(schema: &'s Value, key: Option<&str>) -> Vec<&'s Value> {
    let mut out: Vec<&Value> = vec![];
    match key {
        Some(k) => out.extend(
            schema["properties"]
                .get(k)
                .or_else(|| schema.get("additionalProperties")),
        ),
        None => out.extend(schema.get("items")),
    }
    for all in ["anyOf", "oneOf", "allOf"] {
        for s in schema[all].as_array().into_iter().flatten() {
            out.extend(below(s, key));
        }
    }
    out
}

/// Remember what `schema` marks as secret in `v`.
pub(crate) fn note_marked(schema: &Value, v: &Value) {
    if marked(schema) {
        return note_all(v);
    }
    match v {
        Value::Object(o) => {
            for (k, v) in o {
                below(schema, Some(k))
                    .iter()
                    .for_each(|s| note_marked(s, v));
            }
        }
        Value::Array(a) => {
            for s in below(schema, None) {
                a.iter().for_each(|v| note_marked(s, v));
            }
        }
        _ => {}
    }
}

fn heard() -> Vec<String> {
    let mut all: Vec<String> = current()
        .map(|h| {
            h.lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    // one that holds another goes first, or its rest would stay
    all.sort_by_key(|s| std::cmp::Reverse(s.len()));
    all
}

/// `v` without what is secret, and where something was taken out (`links[].pin`), for keeping.
pub(crate) fn without(schema: &Value, v: &Value) -> (Value, Vec<String>) {
    fn go(
        schemas: &[&Value],
        v: &Value,
        at: &str,
        heard: &[String],
        out: &mut BTreeSet<String>,
    ) -> Option<Value> {
        let known = v.as_str().is_some_and(|s| heard.iter().any(|h| h == s));
        if known || (!v.is_null() && schemas.iter().any(|s| marked(s))) {
            out.insert(at.trim_start_matches('.').into());
            return None;
        }
        let below = |key: Option<&str>| -> Vec<&Value> {
            schemas.iter().flat_map(|s| below(s, key)).collect()
        };
        Some(match v {
            Value::Object(o) => Value::Object(
                o.iter()
                    .filter_map(|(k, v)| {
                        go(&below(Some(k)), v, &format!("{at}.{k}"), heard, out)
                            .map(|v| (k.clone(), v))
                    })
                    .collect(),
            ),
            // the others keep their places
            Value::Array(a) => Value::Array(
                a.iter()
                    .map(|v| {
                        go(&below(None), v, &format!("{at}[]"), heard, out).unwrap_or(Value::Null)
                    })
                    .collect(),
            ),
            other => other.clone(),
        })
    }
    let mut out = BTreeSet::new();
    let kept = go(&[schema], v, "", &heard(), &mut out).unwrap_or(Value::Null);
    (kept, out.into_iter().collect())
}

fn clean(text: &mut String, heard: &[String]) {
    for h in heard {
        if text.contains(h.as_str()) {
            *text = text.replace(h.as_str(), "[secret]");
        }
    }
}
fn clean_value(v: &mut Value, heard: &[String]) {
    match v {
        Value::String(s) => clean(s, heard),
        Value::Array(a) => a.iter_mut().for_each(|v| clean_value(v, heard)),
        Value::Object(o) => o.values_mut().for_each(|v| clean_value(v, heard)),
        _ => {}
    }
}
pub(crate) fn error(e: &mut crate::error::Error) {
    let heard = heard();
    clean(&mut e.message, &heard);
    clean_value(&mut e.params, &heard);
}
pub(crate) fn record(r: &mut crate::telemetry::Record) {
    let heard = heard();
    clean_value(&mut r.fields, &heard);
    if let Some(e) = &mut r.error {
        clean(&mut e.message, &heard);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn what_is_marked_is_taken_out_wherever_it_is_and_the_rest_stays() {
        let schema = json!({"properties": {"pin": {"x-secret": true}, "all": {"items": {"properties": {"key": {"x-secret": true}}}},
            "by_name": {"additionalProperties": {"x-secret": true}}, "either": {"anyOf": [{"type": "null"}, {"properties": {"t": {"x-secret": true}}}]}}});
        let v = json!({"id": 1, "pin": 12345, "all": [{"key": "a", "n": 2}], "by_name": {"x": ["b"]}, "either": {"t": "c", "u": "d"}, "list": ["heard-it"]});
        let _open = open();
        note("heard-it");
        let (kept, out) = without(&schema, &v);
        assert_eq!(
            kept,
            json!({"id": 1, "all": [{"n": 2}], "by_name": {}, "either": {"u": "d"}, "list": [null]})
        );
        assert_eq!(out, ["all[].key", "by_name.x", "either.t", "list[]", "pin"]);
        // nothing there is nothing taken out
        assert_eq!(
            without(&schema, &json!({"pin": null})),
            (json!({"pin": null}), vec![])
        );
    }

    #[test]
    fn the_longer_secret_goes_first_and_a_short_one_is_not_remembered() {
        let _open = open();
        for s in ["abcd", "abcd-efgh", "it"] {
            note(s);
        }
        let mut e = crate::error::Error::internal("it was abcd-efgh");
        error(&mut e);
        assert_eq!(e.message, "it was [secret]");
        {
            let _inner = open();
            note("inner-one");
        }
        assert!(
            heard().contains(&"inner-one".to_string()),
            "one call, one memory"
        );
        drop(_open);
        assert!(heard().is_empty());
    }
}
