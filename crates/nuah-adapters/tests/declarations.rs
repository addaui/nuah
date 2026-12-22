// SPDX-License-Identifier: Apache-2.0
//! A declaration of the current version says everything; an older one keeps its meaning (doctrine BUILD-03, BUILD-05).
use nuah_adapters::*;
use nuah_kernel::*;
use serde_json::{json, Value};

/// A complete declaration; tests take something out of it.
fn shop() -> Value {
    let none = json!({"type":"object","additionalProperties":false});
    json!({"manifest":2,"id":"@test/shop","version":"1.0.0","name":"Shop","description":"Sells things","publisher":"test","namespaces":["shop"],
    "requires":{"capabilities":["net"]},
    "permissions":{"shop.buy":{"description":"Buy things","default":["member"]}},
    "events":{"shop.charged":{"description":"A card was charged","data":none}},
    "operations":{
        "shop.price":{"kind":"query","description":"What it costs","signed_in":true,"input":none,"output":{"type":"object","additionalProperties":false,"required":["amount"],"properties":{"amount":{"type":"string","format":"decimal"}}}},
        "shop.charge":{"kind":"outbound","description":"Charge the card","permission":"shop.buy","input":none,"output":none,"reasons":{"shop.unsure":"The payment service did not answer"},
            "effects":{"changes":"Takes the price from the card","external":"The payment service","recovery":"compensatable","undo":"shop.refund","retry":"with_key","confirm":true,"preview":"shop.price","events":["shop.charged"],"unknown_outcome":"shop.unsure"}},
        "shop.refund":{"kind":"outbound","description":"Give the money back","permission":"shop.buy","input":none,"output":none,
            "effects":{"changes":"Pays the price back","external":"The payment service","recovery":"irreversible","retry":"with_key"}},
        "shop.trash":{"kind":"command","description":"Bin an item","permission":"shop.buy","input":none,"output":none,
            "effects":{"changes":"Moves the item to the bin","recovery":"reversible","undo":"shop.restore"}},
        "shop.restore":{"kind":"command","description":"Take it out","permission":"shop.buy","input":none,"output":none,
            "effects":{"changes":"Puts the item back","recovery":"reversible","undo":"shop.trash"}}
    }})
}
fn problems(m: &Value) -> Vec<(String, String)> {
    let shop: Manifest = Manifest::parse(&m.to_string()).unwrap();
    let mut all: Vec<Manifest> = [
        &AdapterSqlite as &dyn Plugin,
        &PolicyRoles,
        &StdIds,
        &StdClock,
        &AuthLocal,
        &NetPublic {
            allow_private: false,
        },
    ]
    .iter()
    .map(|p| p.manifest())
    .collect();
    all.push(shop);
    let mut profile = Profile {
        name: "d".into(),
        enabled: all.iter().map(|m| m.id.clone()).collect(),
        ..Default::default()
    };
    profile
        .settings
        .insert("@nuah/db-sqlite".into(), json!({"path": ":memory:"}));
    profile
        .grants
        .insert("@test/shop".into(), vec!["net".into()]);
    let source = DeclarationSource::Descriptor;
    resolve_inert(
        &DescriptorCatalog {
            manifests: all,
            source,
        },
        &profile,
    )
    .problems
    .into_iter()
    .map(|p| (p.code.to_string(), p.message))
    .collect()
}
fn without(path: &str) -> Value {
    let mut m = shop();
    let (parent, last) = path.rsplit_once('/').unwrap();
    m.pointer_mut(parent)
        .unwrap()
        .as_object_mut()
        .unwrap()
        .remove(last)
        .unwrap();
    m
}

#[test]
fn a_complete_declaration_is_accepted() {
    assert_eq!(problems(&shop()), []);
}
#[test]
fn whatever_is_left_unsaid_is_named() {
    for (path, what) in [
        ("/publisher", "publisher"),
        ("/description", "description"),
        ("/operations/shop.price/signed_in", "who may use it"),
        ("/operations/shop.price/output", "what its output is"),
        (
            "/operations/shop.price/output/additionalProperties",
            "other fields",
        ),
        ("/operations/shop.trash/effects/changes", "what it changes"),
        ("/operations/shop.trash/effects/recovery", "taken back"),
        ("/operations/shop.trash/effects/undo", "takes it back"),
        (
            "/operations/shop.charge/effects/external",
            "reaches outside",
        ),
        ("/operations/shop.charge/effects/retry", "second call"),
        ("/events/shop.charged/data", "what it carries"),
        ("/permissions/shop.buy/description", "permission shop.buy"),
    ] {
        let found = problems(&without(path));
        assert!(
            found
                .iter()
                .any(|(c, m)| c == "incomplete_declaration" && m.contains(what)),
            "{path}: {found:?}"
        );
    }
}
#[test]
fn an_older_declaration_keeps_its_meaning() {
    let mut m = without("/operations/shop.trash/effects");
    m["manifest"] = json!(1);
    m["operations"]["shop.price"]["input"] =
        json!({"type":"object","properties":{"n":{"type":"integer"}}});
    assert_eq!(problems(&m), []);
    m["manifest"] = json!(3);
    assert_eq!(problems(&m)[0].0, "unknown_manifest_version");
}
#[test]
fn effects_point_at_things_that_exist() {
    for (op, field, value) in [
        ("shop.charge", "preview", "shop.trash"),
        ("shop.charge", "undo", "shop.gone"),
        ("shop.charge", "unknown_outcome", "shop.other"),
        ("shop.trash", "external", "Somewhere"),
    ] {
        let mut m = shop();
        m["operations"][op]["effects"][field] = json!(value);
        assert_eq!(problems(&m)[0].0, "bad_effects", "{op} {field}");
    }
    let mut m = shop();
    m["operations"]["shop.charge"]["effects"]["events"] = json!(["shop.gone"]);
    assert_eq!(problems(&m)[0].0, "bad_effects");
    m = shop();
    m["operations"]["shop.charge"]["effects"]["recovery"] = json!("maybe");
    assert!(Manifest::parse(&m.to_string()).is_err());
}
#[test]
fn an_agent_can_tell_a_read_a_trash_and_a_charge_apart() {
    let ops: serde_json::Map<String, Value> = shop()["operations"].as_object().unwrap().clone();
    let tools = nuah_kernel::contract::tool_definitions(&json!({ "operations": ops }));
    let of = |op: &str| {
        tools
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["op"] == op)
            .unwrap()
            .clone()
    };
    assert_eq!(
        of("shop.price")["annotations"],
        json!({"readOnlyHint":true})
    );
    assert_eq!(
        of("shop.trash")["annotations"],
        json!({"readOnlyHint":false,"destructiveHint":false})
    );
    let charge = of("shop.charge");
    assert_eq!(
        charge["annotations"],
        json!({"readOnlyHint":false,"destructiveHint":true,"idempotentHint":false,"openWorldHint":true})
    );
    let words = charge["description"].as_str().unwrap();
    assert!(
        words.contains("shop.refund makes up for it") && words.contains("Ask the person first"),
        "{words}"
    );
    let plain =
        nuah_kernel::contract::tool_definitions(&json!({"operations":{"a.b":{"kind":"command"}}}));
    assert_eq!(
        plain[0]["annotations"],
        json!({"readOnlyHint":false}),
        "what is not declared stays unknown"
    );
}
