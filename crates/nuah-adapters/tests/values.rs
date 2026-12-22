// SPDX-License-Identifier: Apache-2.0
//! What goes in comes out: through a call, the database and back (ADR 0265).
use nuah_adapters::*;
use nuah_kernel::*;
use serde_json::{json, Value};
use std::sync::Arc;

struct Keep;
impl Plugin for Keep {
    fn manifest(&self) -> Manifest {
        let any = json!({"type":"object","required":["whole","money","raw","small","part"],"additionalProperties":false,"properties":{
            "whole":{"type":"string","format":"int64"},"money":{"type":"string","format":"decimal"},"raw":{"type":"string","format":"bytes"},
            "small":{"type":"integer","format":"int32"},"part":{"type":"number"},"none":{"type":["string","null"]},"text":{"type":"string"}}});
        serde_json::from_value(
            json!({"id":"@test/keep","version":"1.0.0","namespaces":["keep"],
            "data":{"schema":{"version":1,"collections":{"keep.values":any}}},
            "operations":{"keep.put":{"kind":"command","input":any,"output":any}}}),
        )
        .unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        b.op("keep.put", |tx, i| {
            let id = tx.create("keep.values", i)?.id;
            Ok(tx.get("keep.values", &id)?.unwrap().body)
        });
    }
}
#[test]
fn values_survive_the_database_exactly() {
    let plugins: Vec<Arc<dyn Plugin>> = vec![
        Arc::new(AdapterSqlite),
        Arc::new(PolicyRoles),
        Arc::new(StdIds),
        Arc::new(StdClock),
        Arc::new(AuthLocal),
        Arc::new(Keep),
    ];
    let mut profile = Profile {
        name: "v".into(),
        enabled: plugins.iter().map(|p| p.manifest().id).collect(),
        ..Default::default()
    };
    profile
        .settings
        .insert("@nuah/db-sqlite".into(), json!({"path": ":memory:"}));
    let core = Core::start(&Distribution {
        name: "v".into(),
        catalog: Catalog(plugins),
        profile,
    })
    .unwrap_or_else(|p| panic!("{p:#?}"));
    let put = |v: &Value| {
        core.call(CallRequest {
            op: "keep.put".into(),
            input: v.clone(),
            credential: None,
            key: None,
            contract: None,
        })
        .map(|r| r.output)
    };
    for part in [
        0.1 + 0.2,
        5e-324,
        f64::MAX,
        1.0 / 3.0,
        9007199254740993.0,
        2.2250738585072014e-308,
        123456.789e-30,
        -0.0,
    ] {
        let v = json!({"whole":"-9223372036854775808","money":"0.1","raw":"AP8=","small":-2147483648,"part":part,"none":null,"text":"e\u{301} \u{e9} 👍 \u{0}"});
        let back = put(&v).unwrap();
        assert_eq!(back, v);
        assert_eq!(
            back["part"].as_f64().unwrap().to_bits(),
            part.to_bits(),
            "{part:e}"
        );
        assert!(back.as_object().unwrap().contains_key("none"));
    }
    let bare = json!({"whole":"0","money":"0","raw":"","small":0,"part":0});
    assert!(
        put(&bare).unwrap().get("none").is_none(),
        "a field that was not given stays not given"
    );
}
