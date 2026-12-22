// SPDX-License-Identifier: Apache-2.0
//! Looking after stored data, for an administrator (doctrine DATA-04, DATA-05). It asks the Core's storage and decides nothing itself:
//! what may go, what is still needed and what is on hold is worked out there, again at the moment of deleting. It shows how much there is
//! and who keeps it, never what is in it. It needs the capability `storage`.

use nuah_kernel::cleanup::Scope;
use nuah_kernel::{Bindings, Error, Manifest, Plugin};
use serde_json::{json, Value};

pub struct Storage;

fn text<'v>(i: &'v Value, k: &str) -> &'v str {
    i[k].as_str().unwrap_or("")
}

impl Plugin for Storage {
    fn manifest(&self) -> Manifest {
        let name = json!({"type": "string", "minLength": 1, "maxLength": 200});
        let object = |fields: Value, required: &[&str]| json!({"type": "object", "additionalProperties": false, "required": required, "properties": fields});
        let whole = json!({"type": "integer", "minimum": 0, "maximum": 9_007_199_254_740_991u64});
        let list = |of: &Value| json!({"type": "array", "items": of});
        let by_name = json!({"type": "object", "additionalProperties": whole, "properties": {}});
        let (words, yes) = (json!({"type": "string"}), json!({"type": "boolean"}));
        let lifecycle = json!({"type": ["string", "null"], "description": "What kind of data it is; null when the plugin never said, which counts as what people made"});
        let dataset = object(
            json!({"collection": words, "owner": words, "steward": {"type": "string", "enum": ["running", "away"]}, "lifecycle": lifecycle, "asks_for": lifecycle,
                "keep_days": whole, "documents": whole, "coverage": {"type": "string", "enum": ["complete", "not_stated", "rebuilding"]}, "on_hold": yes, "automatic": yes}),
            &[
                "collection",
                "owner",
                "steward",
                "lifecycle",
                "keep_days",
                "documents",
                "coverage",
                "on_hold",
                "automatic",
            ],
        );
        let removal = object(
            json!({"plugin": words, "stops": list(&words), "loses": list(&words), "keeps": list(&dataset), "points_here": by_name, "points_to": by_name}),
            &[
                "plugin",
                "stops",
                "loses",
                "keeps",
                "points_here",
                "points_to",
            ],
        );
        let hold = object(
            json!({"hold": words, "on": {"type": "string", "description": "A collection, or collection/id for one document"}, "reason": words, "by": words, "at": whole}),
            &["hold", "on", "reason", "by", "at"],
        );
        let candidate = object(
            json!({"collection": words, "id": words, "rev": whole, "bytes": whole}),
            &["collection", "id", "rev", "bytes"],
        );
        let what = json!({"type": "string", "enum": ["disposable", "unused", "all"], "description": "disposable: what says itself that it no longer matters. unused: originals nothing keeps any more. all: everything of a plugin that is away"});
        let scope = object(
            json!({"what": what, "collection": {"type": ["string", "null"]}, "plugin": {"type": ["string", "null"]}, "accept_unknown": yes}),
            &["what"],
        );
        let cleanup = object(
            json!({"id": words, "scope": scope, "by": words, "at": whole, "until": whole, "candidates": list(&candidate), "stays": by_name, "unknown": list(&words), "bytes": whole, "more": yes}),
            &[
                "id",
                "scope",
                "by",
                "at",
                "until",
                "candidates",
                "stays",
                "unknown",
                "bytes",
                "more",
            ],
        );
        let done = object(
            json!({"by": words, "at": whole, "deleted": whole, "bytes": whole}),
            &["by", "at", "deleted", "bytes"],
        );
        let nothing = object(json!({}), &[]);
        let query = |description: &str, input: Value, output: Value| json!({"kind": "query", "permission": "storage.inspect", "description": description, "input": input, "output": output});
        let command = |permission: &str,
                       description: &str,
                       input: Value,
                       output: Value,
                       effects: Value| {
            let mut e = effects;
            e["cancel"] = json!("finishes");
            json!({"kind": "command", "permission": permission, "description": description, "input": input, "output": output, "effects": e})
        };
        let collection = object(json!({"collection": name}), &["collection"]);
        serde_json::from_value(json!({
            "manifest": 2, "id": "@nuah/storage", "version": "0.1.0", "name": "Storage", "publisher": "nuah", "namespaces": ["storage"],
            "description": "Shows what is stored and who keeps it, and cleans up what nobody needs, after a preview",
            "requires": {"capabilities": ["storage"]},
            "permissions": {
                "storage.inspect": {"description": "See how much each plugin stores and what removing one would leave, never what is in it", "default": ["admin"]},
                "storage.hold": {"description": "Keep data from being deleted, and let it go again", "default": ["admin"]},
                "storage.clean": {"description": "Plan a cleanup and delete what the plan names", "default": ["admin"]},
                "storage.decide": {"description": "Let data be cleaned up by itself, or another plugin take it over", "default": ["admin"]}
            },
            "operations": {
                "storage.datasets": query("What is stored, by collection, also what a plugin left that is switched off or gone", object(json!({}), &[]), object(json!({"datasets": list(&dataset)}), &["datasets"])),
                "storage.removal": query("What stops working and what stays when a plugin is removed. Removing deletes nothing", object(json!({"plugin": name}), &["plugin"]), removal),
                "storage.holds": query("What is kept from being deleted, and why", object(json!({}), &[]), object(json!({"holds": list(&hold)}), &["holds"])),
                "storage.hold": command("storage.hold", "Keep a collection, or one document in it, from being deleted",
                    object(json!({"collection": name, "id": name, "reason": {"type": "string", "minLength": 1, "maxLength": 500}}), &["collection", "reason"]), object(json!({"hold": words}), &["hold"]),
                    json!({"changes": "Nothing can delete it until the hold is let go", "recovery": "reversible", "undo": "storage.release", "retry": "with_key"})),
                "storage.release": command("storage.hold", "Let a hold go", object(json!({"hold": name}), &["hold"]), nothing.clone(),
                    json!({"changes": "It can be deleted again", "recovery": "reversible", "undo": "storage.hold", "retry": "with_key"})),
                "storage.cleanup.plan": command("storage.clean", "Work out what a cleanup would delete, and what it would leave and why. Deletes nothing. The plan holds for 15 minutes",
                    object(json!({
                        "what": what,
                        "collection": name, "plugin": name,
                        "accept_unknown": {"type": "boolean", "description": "Go on where it is not known who else needs these"}}), &["what"]),
                    cleanup,
                    json!({"changes": "Keeps the plan; nothing is deleted", "recovery": "irreversible", "retry": "safe"})),
                "storage.cleanup.run": command("storage.clean", "Delete exactly what a plan names, if nothing about it has changed; otherwise nothing",
                    object(json!({"plan": name}), &["plan"]), done,
                    json!({"changes": "Deletes the documents in the plan for good", "recovery": "irreversible", "retry": "safe", "confirm": true})),
                "storage.rule": command("storage.decide", "Let the Core delete by itself what a collection says no longer matters, or stop that",
                    object(json!({"collection": name, "on": {"type": "boolean"}}), &["collection", "on"]), nothing.clone(),
                    json!({"changes": "From now on such documents are deleted without a preview, or no longer", "recovery": "reversible", "undo": "storage.rule", "retry": "safe", "confirm": true})),
                "storage.lifecycle.accept": command("storage.decide", "Agree that a plugin may treat a collection as easier to throw away than before", collection.clone(), nothing.clone(),
                    json!({"changes": "Cleanups may count this collection as waste sooner", "recovery": "irreversible", "retry": "safe", "confirm": true})),
                "storage.transfer.approve": command("storage.decide", "Let another plugin look after the data of one that is away, from the next start",
                    object(json!({"from": name, "to": name}), &["from", "to"]), nothing.clone(),
                    json!({"changes": "The other plugin can read and change that data", "recovery": "irreversible", "retry": "safe", "confirm": true}))
            }
        }))
        .expect("the manifest of @nuah/storage")
    }
    fn bind(&self, b: &mut Bindings) {
        b.op("storage.datasets", |tx, _| {
            Ok(json!({"datasets": tx.storage()?.datasets()?}))
        });
        b.op("storage.removal", |tx, i| {
            Ok(json!(tx.storage()?.removal(text(&i, "plugin"))?))
        });
        b.op("storage.holds", |tx, _| {
            Ok(json!({"holds": tx.storage()?.holds()?}))
        });
        b.op("storage.hold", |tx, i| {
            let hold =
                tx.storage()?
                    .hold(text(&i, "collection"), i["id"].as_str(), text(&i, "reason"))?;
            Ok(json!({"hold": hold}))
        });
        b.op("storage.release", |tx, i| {
            tx.storage()?.release(text(&i, "hold")).map(|_| json!({}))
        });
        b.op("storage.cleanup.plan", |tx, i| {
            let scope: Scope =
                serde_json::from_value(i).map_err(|e| Error::invalid("what", &e.to_string()))?;
            Ok(json!(tx.storage()?.plan(scope)?))
        });
        b.op("storage.cleanup.run", |tx, i| {
            Ok(json!(tx.storage()?.run(text(&i, "plan"))?))
        });
        b.op("storage.rule", |tx, i| {
            tx.storage()?
                .rule(text(&i, "collection"), i["on"] == true)
                .map(|_| json!({}))
        });
        b.op("storage.lifecycle.accept", |tx, i| {
            tx.storage()?
                .accept_lifecycle(text(&i, "collection"))
                .map(|_| json!({}))
        });
        b.op("storage.transfer.approve", |tx, i| {
            tx.storage()?
                .approve_transfer(text(&i, "from"), text(&i, "to"))
                .map(|_| json!({}))
        });
    }
}
