// SPDX-License-Identifier: Apache-2.0
//! Reads the `rules` a plugin wrote, checks every name, type and bound, and says where a mistake stands. Whatever passes here has an end
//! and means one thing; the short forms are gone from what comes out.

use crate::num::Num;
use crate::run::shown_schema;
use crate::table::Case;
use crate::*;
use serde_json::{json, Map};
use std::collections::BTreeSet;

type Wrong = Vec<(String, String)>;

/// How deep conditions and calculations may go, and how many parts one may have.
const DEEP: usize = 10;
const PARTS: usize = 256;
/// The parts of everything that is decided about one Operation.
const OPERATION_PARTS: usize = 2_000;
/// The longest evidence: a time and a digest.
const EVIDENCE: u64 = 54;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Written {
    source: String,
    version: u64,
    /// Operations that also get `<operation>.check`.
    #[serde(default)]
    check: Vec<String>,
    #[serde(default)]
    about: BTreeMap<String, About>,
    #[serde(default)]
    facts: BTreeMap<String, WrittenFact>,
    #[serde(default)]
    tables: BTreeMap<String, WrittenTable>,
    #[serde(default)]
    values: BTreeMap<String, WrittenValue>,
    #[serde(default)]
    rules: Vec<WrittenRule>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WrittenFact {
    from: Source,
    #[serde(default)]
    input: BTreeMap<String, Value>,
    #[serde(default)]
    gives: Value,
    fresh: Option<Fresh>,
    #[serde(default = "second")]
    ms: u64,
}
fn second() -> u64 {
    1000
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WrittenTable {
    #[serde(rename = "in")]
    given: BTreeMap<String, Value>,
    out: Value,
    #[serde(rename = "match", default)]
    fits: Match,
    cases: Vec<WrittenCase>,
    #[serde(rename = "else")]
    otherwise: Option<Value>,
}
#[derive(Deserialize, Default, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Match {
    #[default]
    Unique,
    First,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WrittenCase {
    #[serde(default)]
    when: BTreeMap<String, Value>,
    then: Value,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WrittenValue {
    on: Vec<String>,
    #[serde(rename = "type")]
    shape: Value,
    is: Value,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WrittenRule {
    id: String,
    on: Vec<String>,
    when: Value,
    reject: Option<String>,
    require: Option<Require>,
    warn: Option<String>,
    recommend: Option<String>,
}
#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct Require {
    name: String,
    ask: String,
    proof: WrittenProof,
}
#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct WrittenProof {
    input: Option<String>,
    fact: Option<String>,
    field: Option<String>,
}

/// The type a schema gives a value, and whether it may be null.
pub(crate) fn type_of(s: &Value) -> (Type, bool) {
    let words: Vec<&str> = match &s["type"] {
        Value::String(t) => vec![t],
        Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
        // a list of values says its type itself
        _ => {
            let all = s["enum"]
                .as_array()
                .into_iter()
                .flatten()
                .chain(s.get("const"));
            let all: BTreeSet<&str> = all
                .map(|v| match v {
                    Value::Null => "null",
                    Value::Bool(_) => "boolean",
                    Value::Number(n) if !n.is_f64() => "integer",
                    Value::String(_) => "string",
                    _ => "other",
                })
                .collect();
            all.into_iter().collect()
        }
    };
    let null = words.contains(&"null");
    let rest: Vec<&str> = words.into_iter().filter(|w| *w != "null").collect();
    let t = match (&rest[..], s["format"].as_str()) {
        (["boolean"], _) => Type::Bool,
        (["integer"], _) => Type::Whole,
        (["string"], Some("int64" | "uint64")) => Type::Long,
        (["string"], Some("decimal")) => Type::Decimal,
        (["string"], _) => Type::Text,
        (["array"], _) => Type::List(Box::new(type_of(&s["items"]).0)),
        _ => Type::Other,
    };
    (t, null)
}
fn word(t: &Type) -> &'static str {
    match t {
        Type::Bool => "true or false",
        Type::Whole | Type::Long => "a whole number",
        Type::Decimal => "a decimal number",
        Type::Text => "text",
        Type::List(_) => "a list",
        Type::Other => "of a kind rules cannot look into",
    }
}

/// Expand `v["rules"]` in place: the Operations get their rule ids and reasons, and `<operation>.check` where it is asked for. `at` gives
/// the file and line of a pointer. Answers `rules.json`, or `None` when the plugin wrote no rules.
pub fn expand(v: &mut Value, at: &dyn Fn(&str) -> String) -> Result<Option<Made>, Wrong> {
    let Some(raw) = v.as_object_mut().and_then(|o| o.remove("rules")) else {
        return Ok(None);
    };
    let one = |p: &str, what: String| vec![(p.to_string(), what)];
    let w: Written =
        serde_json::from_value(raw).map_err(|e| one("/rules", format!("rules: {e}")))?;
    if w.source != SOURCE {
        let what = format!(
            "there are no rules called {}; this tool knows {SOURCE}",
            w.source
        );
        return Err(one("/rules/source", what));
    }
    if w.version != VERSION {
        let what = format!(
            "this tool knows version {VERSION} of {SOURCE}, not version {}",
            w.version
        );
        return Err(one("/rules/version", what));
    }
    let mut c = Check {
        v,
        w: &w,
        facts: BTreeMap::new(),
        tables: BTreeMap::new(),
        wrong: vec![],
    };
    for (name, f) in &w.facts {
        c.fact(name, f);
    }
    for (name, t) in &w.tables {
        if let Some(t) = c.table(name, t) {
            c.tables.insert(name.clone(), t);
        }
    }
    c.names();
    let mut operations = BTreeMap::new();
    let mut named: BTreeSet<&String> = w.check.iter().chain(w.about.keys()).collect();
    named.extend(w.values.values().flat_map(|x| &x.on));
    named.extend(w.rules.iter().flat_map(|r| &r.on));
    for op in named {
        if c.v["operations"][op].is_object() {
            operations.insert(op.clone(), c.operation(op, at));
        }
    }
    let mut made = Made {
        source: w.source.clone(),
        version: w.version,
        tables: std::mem::take(&mut c.tables),
        operations,
    };
    let mut wrong = c.wrong;
    for (op, d) in &mut made.operations {
        declare(v, op, d, &mut wrong);
    }
    let mut seen = BTreeSet::new();
    wrong.retain(|w| seen.insert(w.clone()));
    if wrong.is_empty() {
        Ok(Some(made))
    } else {
        Err(wrong)
    }
}

/// Write into the Manifest what others can see of the rules.
fn declare(v: &mut Value, op: &str, d: &Decided, wrong: &mut Wrong) {
    let o = &mut v["operations"][op];
    if !d.rules.is_empty() {
        o["rules"] = d.rules.iter().map(|r| r.id.as_str()).collect();
    }
    for r in &d.rules {
        let (Outcome::Reject(text) | Outcome::Require { ask: text, .. }) = &r.then else {
            continue;
        };
        if !o["reasons"].is_object() {
            o["reasons"] = json!({});
        }
        o["reasons"][&r.id] = json!(text);
    }
    if d.check {
        let mut look = json!({
            "kind": "query",
            "description": format!("What would happen: {}", o["description"].as_str().unwrap_or(op)),
            "input": o["input"], "output": shown_schema(),
        });
        for k in ["permission", "public", "signed_in", "resource"] {
            if !o[k].is_null() {
                look[k] = o[k].clone();
            }
        }
        let name = format!("{op}.check");
        if v["operations"][&name].is_null() {
            v["operations"][&name] = look;
        } else {
            wrong.push(("/rules/check".into(), format!("{name} is there already")));
        }
    }
}

struct Check<'a> {
    v: &'a Value,
    w: &'a Written,
    /// What each Fact gives.
    facts: BTreeMap<String, Value>,
    tables: BTreeMap<String, Table>,
    wrong: Wrong,
}

impl<'a> Check<'a> {
    fn say(&mut self, place: &str, what: impl Into<String>) {
        self.wrong.push((place.into(), what.into()));
    }

    /// Ids, and the Operations that are named.
    fn names(&mut self) {
        let w = self.w;
        let mut on: Vec<(String, &String)> = vec![];
        on.extend(
            w.check
                .iter()
                .enumerate()
                .map(|(i, o)| (format!("/rules/check/{i}"), o)),
        );
        on.extend(w.about.keys().map(|o| (format!("/rules/about/{o}"), o)));
        for (name, x) in &w.values {
            on.extend(x.on.iter().map(|o| (format!("/rules/values/{name}/on"), o)));
        }
        let mut seen = BTreeSet::new();
        for (i, r) in w.rules.iter().enumerate() {
            let place = format!("/rules/rules/{i}");
            on.extend(r.on.iter().map(|o| (format!("{place}/on"), o)));
            if !seen.insert(&r.id) {
                self.say(&place, format!("the rule {} is there twice", r.id));
            }
            let own = self.v["namespaces"].as_array().into_iter().flatten();
            if !own
                .filter_map(Value::as_str)
                .any(|n| r.id.strip_prefix(n).is_some_and(|s| s.starts_with('.')))
            {
                self.say(
                    &place,
                    format!("the rule {} is not in a namespace of this plugin", r.id),
                );
            }
            let outcomes = [
                r.reject.is_some(),
                r.require.is_some(),
                r.warn.is_some(),
                r.recommend.is_some(),
            ];
            if outcomes.iter().filter(|o| **o).count() != 1 {
                self.say(
                    &place,
                    format!(
                        "the rule {} needs one outcome: reject, require, warn or recommend",
                        r.id
                    ),
                );
            }
        }
        for (place, op) in on {
            if !self.v["operations"][op].is_object() {
                self.say(&place, format!("there is no operation {op}"));
            }
        }
    }

    fn fact(&mut self, name: &str, f: &WrittenFact) {
        let place = format!("/rules/facts/{name}");
        let own = match &f.from {
            Source::Query(q) => Some(&self.v["operations"][q])
                .filter(|o| o.is_object())
                .map(|o| (q, o)),
            Source::Import { .. } => None,
        };
        let mut gives = f.gives.clone();
        if let Some((q, o)) = own {
            if o["kind"] != "query" {
                self.say(&place, format!("{q} is not a query, and a fact only asks"));
            }
            if gives.is_null() {
                gives = o["output"].clone();
            }
            let takes = &o["input"];
            for k in f.input.keys().filter(|k| takes["properties"][k].is_null()) {
                self.say(&place, format!("{q} takes no {k}"));
            }
            for k in takes["required"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                if !f.input.contains_key(k) {
                    self.say(&place, format!("{q} needs {k}"));
                }
            }
        } else if gives.is_null() {
            self.say(
                &place,
                format!("{name} comes from another plugin, so say what it `gives`"),
            );
        }
        if let Some(fresh) = &f.fresh {
            let t = field(&gives, &fresh.at);
            if !matches!(&t, Some((Type::Whole, None))) {
                self.say(
                    &place,
                    format!("{name} gives no time in milliseconds called {}", fresh.at),
                );
            }
        }
        if f.ms == 0 {
            self.say(&place, format!("{name} gets no time to answer"));
        }
        self.facts.insert(name.into(), gives);
    }

    fn table(&mut self, name: &str, t: &WrittenTable) -> Option<Table> {
        let place = format!("/rules/tables/{name}");
        let before = self.wrong.len();
        let mut given = BTreeMap::new();
        for (k, s) in &t.given {
            let (kind, null) = type_of(s);
            if null || matches!(kind, Type::List(_) | Type::Other) {
                self.say(&place, format!("a table cannot look at {k}; it takes true or false, numbers and text, and no null"));
            }
            given.insert(k.clone(), kind);
        }
        let out_type = type_of(&t.out).0;
        if matches!(out_type, Type::List(_) | Type::Other) {
            self.say(&place, "a table gives true or false, a number or text");
        }
        let mut cases = vec![];
        for (i, c) in t.cases.iter().enumerate() {
            let here = format!("{place}/cases/{i}");
            let mut when = BTreeMap::new();
            for (k, raw) in &c.when {
                let Some(kind) = given.get(k) else {
                    self.say(&here, format!("the table takes no {k}"));
                    continue;
                };
                if let Some(test) = self.test(k, raw, kind, &here) {
                    when.insert(k.clone(), test);
                }
            }
            if let Some(then) = self.result(&c.then, &t.out, &out_type, &here) {
                cases.push(Case { when, then });
            }
        }
        let otherwise = match &t.otherwise {
            None => None,
            Some(o) => Some(self.result(o, &t.out, &out_type, &format!("{place}/else"))?),
        };
        if self.wrong.len() > before {
            return None;
        }
        let table = Table {
            given,
            shapes: t.given.clone(),
            out: t.out.clone(),
            out_type,
            first: t.fits == Match::First,
            cases,
            otherwise,
        };
        if let Err((case, what)) = table.gaps() {
            let here = case.map_or(place.clone(), |c| format!("{place}/cases/{c}"));
            self.say(&here, format!("the table {name}: {what}"));
        }
        Some(table)
    }
    /// What a table answers: written out, or a setting.
    fn result(&mut self, raw: &Value, out: &Value, t: &Type, place: &str) -> Option<Expr> {
        if let Some(from) = raw.as_str().and_then(|s| s.strip_prefix("$settings.")) {
            let Some((kind, default)) = self.setting(from) else {
                self.say(place, format!("there is no setting {from}"));
                return None;
            };
            if !kind.like(t) {
                self.say(
                    place,
                    format!("the setting {from} is {}, not {}", word(&kind), word(t)),
                );
            }
            return Some(Expr::From {
                from: format!("settings.{from}"),
                kind,
                default,
            });
        }
        match nuah_kernel::schema::validate(out, raw) {
            Ok(()) => Some(Expr::Is(raw.clone(), t.clone())),
            Err(e) => {
                self.say(
                    place,
                    format!("{raw} is no answer of this table: {}", e.message),
                );
                None
            }
        }
    }
    fn setting(&self, path: &str) -> Option<(Type, Option<Value>)> {
        let s = find(&self.v["settings_schema"], path)?;
        Some((
            type_of(s).0,
            Some(s["default"].clone()).filter(|d| !d.is_null()),
        ))
    }
    fn test(&mut self, k: &str, raw: &Value, t: &Type, place: &str) -> Option<Test> {
        let mut all = vec![];
        let test = match raw {
            Value::Object(o) if o.len() == 1 && o.get("in").is_some_and(Value::is_array) => {
                all.extend(o["in"].as_array().into_iter().flatten().cloned());
                Test::OneOf(all.clone())
            }
            Value::Object(o) => {
                if let Some(w) = o
                    .keys()
                    .find(|w| !["gte", "gt", "lte", "lt"].contains(&w.as_str()))
                {
                    self.say(place, format!("{k}: there is no comparison {w} in a table; use a value, `in`, gte, gt, lte or lt"));
                    return None;
                }
                if !t.number() {
                    self.say(
                        place,
                        format!("{k} is {}, and only numbers have a range", word(t)),
                    );
                    return None;
                }
                all.extend(o.values().cloned());
                let b = |w: &str| o.get(w).cloned();
                Test::Within {
                    gte: b("gte"),
                    gt: b("gt"),
                    lte: b("lte"),
                    lt: b("lt"),
                }
            }
            v => {
                all.push(v.clone());
                Test::OneOf(all.clone())
            }
        };
        for v in &all {
            if let Err(e) = literal(v, Some(t)) {
                self.say(place, format!("{k}: {e}"));
                return None;
            }
        }
        Some(test)
    }

    fn operation(&mut self, op: &str, at: &dyn Fn(&str) -> String) -> Decided {
        let w = self.w;
        let mut d = Decided {
            check: w.check.iter().any(|c| c == op),
            ..Default::default()
        };
        if let Some(a) = w.about.get(op) {
            self.about(op, a);
            d.about = Some(a.clone());
        }
        let proofs: BTreeSet<&str> = w
            .rules
            .iter()
            .filter(|r| r.on.iter().any(|o| o == op))
            .filter_map(|r| r.require.as_ref()?.proof.input.as_deref())
            .collect();
        let mut parts = 0;
        let mut used = BTreeSet::new();
        let mut needs: BTreeMap<&str, String> = BTreeMap::new();
        for (i, r) in w.rules.iter().enumerate() {
            if !r.on.iter().any(|o| o == op) {
                continue;
            }
            let place = format!("/rules/rules/{i}");
            let mut b = Build::new(self, op, &place, &proofs, Reach::All);
            let when = b.when(&r.when, 1, &BTreeSet::new());
            parts += b.parts;
            let then = if let Some(m) = &r.reject {
                Outcome::Reject(m.clone())
            } else if let Some(m) = &r.warn {
                Outcome::Warn(m.clone())
            } else if let Some(m) = &r.recommend {
                Outcome::Recommend(m.clone())
            } else if let Some(q) = &r.require {
                let same = format!(
                    "{:?} {:?} {:?} {}",
                    q.proof.input, q.proof.fact, q.proof.field, q.ask
                );
                if needs
                    .insert(&q.name, same.clone())
                    .is_some_and(|b| b != same)
                {
                    self.say(
                        &place,
                        format!("two rules ask for {} in different ways", q.name),
                    );
                }
                let Some(proof) = self.proof(op, q, &place) else {
                    continue;
                };
                if let Proof::Fact { fact, .. } = &proof {
                    used.insert(fact.clone());
                }
                Outcome::Require {
                    name: q.name.clone(),
                    ask: q.ask.clone(),
                    proof,
                }
            } else {
                continue;
            };
            if let Some(when) = when {
                when.each(&mut |e| used.extend(fact_of(e)));
                d.rules.push(Rule {
                    id: r.id.clone(),
                    when,
                    then,
                    at: at(&place),
                });
            }
        }
        d.rules.sort_by(|a, b| a.id.cmp(&b.id));
        // two requirements must not be met by one yes
        let mut fields = BTreeMap::new();
        for r in &d.rules {
            if let Outcome::Require {
                name,
                proof: Proof::Input(f),
                ..
            } = &r.then
            {
                if fields
                    .insert(f.clone(), name.clone())
                    .is_some_and(|n| n != *name)
                {
                    self.say(
                        "/rules/rules",
                        format!("the input field {f} is the proof of two requirements"),
                    );
                }
            }
        }
        for (name, x) in w
            .values
            .iter()
            .filter(|(_, x)| x.on.iter().any(|o| o == op))
        {
            let place = format!("/rules/values/{name}");
            let mut b = Build::new(self, op, &place, &proofs, Reach::All);
            let got = b.expr(&x.is, Some(&type_of(&x.shape).0), 1, &BTreeSet::new());
            let got = got.and_then(|g| b.sure(g));
            parts += b.parts;
            let Some(got) = got else { continue };
            if let Err(e) = assign(&got.kind, &type_of(&x.shape).0) {
                self.say(&place, format!("{name} {e}"));
            }
            got.expr.each(&mut |e| used.extend(fact_of(e)));
            d.values.insert(name.clone(), (got.expr, x.shape.clone()));
        }
        self.circles(&d);
        for name in used {
            let f = &w.facts[&name];
            let place = format!("/rules/facts/{name}");
            let mut input = BTreeMap::new();
            for (k, raw) in &f.input {
                let want = match &f.from {
                    Source::Query(q) => field(&self.v["operations"][q]["input"], k).map(|(t, _)| t),
                    _ => None,
                };
                let mut b = Build::new(self, op, &place, &proofs, Reach::Request);
                let got = b.expr(raw, want.as_ref(), 1, &BTreeSet::new());
                parts += b.parts;
                let Some(got) = got else { continue };
                if let Some(Err(e)) = want.map(|t| assign(&got.kind, &t)) {
                    self.say(&place, format!("{k} {e}"));
                }
                input.insert(k.clone(), got.expr);
            }
            let fact = Fact {
                from: f.from.clone(),
                input,
                gives: self.facts[&name].clone(),
                fresh: f.fresh.clone(),
                ms: f.ms,
            };
            let proof = d.rules.iter().any(|r| matches!(&r.then, Outcome::Require { proof: Proof::Fact { fact, .. }, .. } if *fact == name));
            if proof && !fact.late() {
                self.say(&place, format!("{name} is a proof, so it has to be given $context.request; else it would prove any request"));
            }
            let mut early = false;
            let mut look = |e: &Expr| early |= fact_of(e).as_ref() == Some(&name);
            d.rules.iter().for_each(|r| r.when.each(&mut look));
            d.values.values().for_each(|(e, _)| e.each(&mut look));
            if early && fact.late() {
                self.say(
                    &place,
                    format!("{name} is asked about one exact request, so only a proof can use it"),
                );
            }
            d.facts.insert(name, fact);
        }
        if parts > OPERATION_PARTS {
            self.say(
                "/rules",
                format!("what is decided about {op} has more than {OPERATION_PARTS} parts"),
            );
        }
        d
    }

    fn about(&mut self, op: &str, a: &About) {
        let place = format!("/rules/about/{op}");
        let input = &self.v["operations"][op]["input"];
        let stored = &self.v["data"]["schema"]["collections"][&a.collection];
        if !stored.is_object() {
            return self.say(&place, format!("there is no collection {}", a.collection));
        }
        if field(input, &a.id) != Some((Type::Text, None)) {
            self.say(
                &place,
                format!("{op} needs a text field {} that is always given", a.id),
            );
        }
        for k in &a.takes {
            match (field(input, k), field(stored, k)) {
                (Some((i, _)), Some((s, _))) if i == s => {}
                _ => self.say(
                    &place,
                    format!("{k} is not the same in {op} and in {}", a.collection),
                ),
            }
        }
    }

    fn proof(&mut self, op: &str, q: &Require, place: &str) -> Option<Proof> {
        match (&q.proof.input, &q.proof.fact, &q.proof.field) {
            (Some(f), None, None) => {
                let s = &self.v["operations"][op]["input"]["properties"][f];
                let fits = type_of(s) == (Type::Text, false)
                    && ["format", "enum", "pattern", "const"]
                        .iter()
                        .all(|k| s[k].is_null())
                    && s["maxLength"].as_u64().is_none_or(|n| n >= EVIDENCE);
                let own = field(&self.v["operations"][op]["input"], f)
                    .is_some_and(|(_, gap)| gap.is_some());
                if !fits || !own {
                    self.say(place, format!("the proof of {} needs a plain text input field of its own that may be left out and holds {EVIDENCE} characters; {f} is not one", q.name));
                    return None;
                }
                Some(Proof::Input(f.clone()))
            }
            (None, Some(fact), Some(f)) => {
                let Some(gives) = self.facts.get(fact) else {
                    self.say(place, format!("there is no fact {fact}"));
                    return None;
                };
                if field(gives, f) != Some((Type::Bool, None)) {
                    self.say(place, format!("{fact} gives no true or false called {f:?}"));
                    return None;
                }
                Some(Proof::Fact {
                    fact: fact.clone(),
                    field: f.clone(),
                })
            }
            _ => {
                self.say(
                    place,
                    format!(
                        "the proof of {} is an `input` field, or a `fact` and its `field`",
                        q.name
                    ),
                );
                None
            }
        }
    }

    fn circles(&mut self, d: &Decided) {
        fn reaches(d: &Decided, from: &str, to: &str, seen: &mut BTreeSet<String>) -> bool {
            let mut next = BTreeSet::new();
            if let Some((e, _)) = d.values.get(from) {
                e.each(&mut |e| {
                    if let Expr::From { from, .. } = e {
                        next.extend(from.strip_prefix("values.").map(String::from));
                    }
                });
            }
            next.into_iter()
                .any(|n| n == to || (seen.insert(n.clone()) && reaches(d, &n, to, seen)))
        }
        for name in d.values.keys() {
            if reaches(d, name, name, &mut BTreeSet::new()) {
                self.say(
                    &format!("/rules/values/{name}"),
                    format!("{name} is worked out from itself"),
                );
            }
        }
    }
}

fn fact_of(e: &Expr) -> Option<String> {
    match e {
        Expr::From { from, .. } => Some(from.strip_prefix("facts.")?.split('.').next()?.into()),
        _ => None,
    }
}
/// The schema of a field, by its path.
fn find<'v>(s: &'v Value, path: &str) -> Option<&'v Value> {
    path.split('.').try_fold(s, |s, p| s["properties"].get(p))
}
/// Its type, and why it may not be there.
fn field(s: &Value, path: &str) -> Option<(Type, Option<&'static str>)> {
    let mut at = s;
    let mut gap = None;
    for p in path.split('.') {
        if at["required"]
            .as_array()
            .is_none_or(|r| !r.iter().any(|r| r == p))
        {
            gap = Some("may be left out");
        }
        at = at["properties"].get(p)?;
        if gap.is_none() && type_of(at).1 {
            gap = Some("may be null");
        }
    }
    Some((type_of(at).0, gap))
}
fn literal(v: &Value, want: Option<&Type>) -> Result<Type, String> {
    let exact = || format!("{v} is not exact; write such a number as text, like \"0.5\"");
    let as_number = |v: &Value| match v {
        Value::Number(n) if n.is_f64() => Err(exact()),
        Value::Number(_) => Ok(Type::Whole),
        Value::String(s) if Num::read(s).is_some() => Ok(Type::Decimal),
        _ => Err(format!("{v} is not a number")),
    };
    match (want, v) {
        (Some(t), v) if t.number() => as_number(v),
        (Some(Type::Text), Value::String(_)) | (None, Value::String(_)) => Ok(Type::Text),
        (Some(Type::Bool), Value::Bool(_)) | (None, Value::Bool(_)) => Ok(Type::Bool),
        (None, Value::Number(_)) => as_number(v),
        (Some(t), _) => Err(format!("{v} should be {}", word(t))),
        _ => Err(format!("{v} cannot be written here")),
    }
}
fn assign(from: &Type, to: &Type) -> Result<(), String> {
    let whole = |t: &Type| matches!(t, Type::Whole | Type::Long);
    if from == to || (whole(from) && to.number()) {
        Ok(())
    } else if whole(to) && *from == Type::Decimal {
        Err("gives a decimal number, not a whole number; round it to 0 digits".into())
    } else {
        Err(format!("gives {}, not {}", word(from), word(to)))
    }
}

/// What may be named in here.
#[derive(Clone, Copy, PartialEq)]
enum Reach {
    All,
    /// The input of a Fact: not other facts and calculations, but the request itself.
    Request,
}
struct Typed {
    expr: Expr,
    kind: Type,
    /// Why it may have no value: `input.x may be left out`.
    gap: Option<String>,
}
struct Build<'c, 'a> {
    c: &'c mut Check<'a>,
    op: &'c str,
    place: &'c str,
    proofs: &'c BTreeSet<&'a str>,
    reach: Reach,
    parts: usize,
}
/// What is known to be there, because the same `all` asks for it.
type Known = BTreeSet<String>;

impl<'c, 'a> Build<'c, 'a> {
    fn new(
        c: &'c mut Check<'a>,
        op: &'c str,
        place: &'c str,
        proofs: &'c BTreeSet<&'a str>,
        reach: Reach,
    ) -> Self {
        Build {
            c,
            op,
            place,
            proofs,
            reach,
            parts: 0,
        }
    }
    fn say<T>(&mut self, what: impl Into<String>) -> Option<T> {
        self.c.say(self.place, what);
        None
    }
    /// One part more, this deep.
    fn count(&mut self, deep: usize) -> Option<()> {
        self.parts += 1;
        if deep > DEEP {
            return self.say(format!("this is more than {DEEP} deep"));
        }
        if self.parts == PARTS + 1 {
            return self.say(format!("this has more than {PARTS} parts"));
        }
        (self.parts <= PARTS).then_some(())
    }
    /// It has to have a value here.
    fn sure(&mut self, t: Typed) -> Option<Typed> {
        match &t.gap {
            Some(g) => {
                let g = g.clone();
                self.say(format!("{g}; ask for it with `present` or `isNull` in the same `all`, or say what holds instead with `coalesce`"))
            }
            None => Some(t),
        }
    }
    fn number(&mut self, raw: &Value, deep: usize, known: &Known) -> Option<Typed> {
        let t = self.expr(raw, Some(&Type::Decimal), deep, known)?;
        let t = self.sure(t)?;
        if !t.kind.number() {
            return self.say(format!(
                "{raw} is {}, and a number is needed",
                word(&t.kind)
            ));
        }
        Some(t)
    }

    fn from(&mut self, name: &str, known: &Known) -> Option<Typed> {
        let (root, path) = name.split_once('.').unwrap_or((name, ""));
        let op = &self.c.v["operations"][self.op]["input"];
        let about = self.c.w.about.get(self.op);
        let stored = about.map(|a| &self.c.v["data"]["schema"]["collections"][&a.collection]);
        let mut default = None;
        let found = match root {
            "input" if self.proofs.contains(path) => {
                return self.say(format!("{name} is a proof; a rule only learns whether it holds"));
            }
            "input" => field(op, path),
            "current" | "proposed" => {
                let Some(stored) = stored else {
                    return self.say(format!("{name} needs to know what {} is `about`", self.op));
                };
                field(stored, path)
            }
            "settings" => self.c.setting(path).map(|(t, d)| {
                let gap = d.is_none().then_some("may be left out");
                default = d;
                (t, gap)
            }),
            "subject" if path == "id" => Some((Type::Text, None)),
            "context" if path == "now" => Some((Type::Whole, None)),
            "context" if path == "request" => {
                if self.reach != Reach::Request {
                    return self.say("only a fact is given $context.request");
                }
                Some((Type::Text, None))
            }
            "facts" | "values" if self.reach == Reach::Request => {
                return self.say(format!("a fact cannot depend on {name}"));
            }
            "facts" => {
                let (fact, path) = path.split_once('.').unwrap_or((path, ""));
                let Some(gives) = self.c.facts.get(fact) else {
                    return self.say(format!("there is no fact {fact}"));
                };
                field(gives, path)
            }
            "values" => match self.c.w.values.get(path) {
                Some(x) if x.on.iter().any(|o| o == self.op) => Some((type_of(&x.shape).0, None)),
                _ => return self.say(format!("{name} is not worked out for {}", self.op)),
            },
            _ => return self.say(format!("there is no {root} to read from; there are input, current, proposed, subject, settings, facts, values and context")),
        };
        let Some((kind, gap)) = found else {
            return self.say(format!("there is no {name}"));
        };
        Some(Typed {
            expr: Expr::From {
                from: name.into(),
                kind: kind.clone(),
                default,
            },
            kind,
            gap: gap
                .filter(|_| !known.contains(name))
                .map(|g| format!("{name} {g}")),
        })
    }

    fn expr(
        &mut self,
        raw: &Value,
        want: Option<&Type>,
        deep: usize,
        known: &Known,
    ) -> Option<Typed> {
        self.count(deep)?;
        let done = |expr, kind| {
            Some(Typed {
                expr,
                kind,
                gap: None,
            })
        };
        let o = match raw {
            Value::String(s) if s.starts_with("$$") => {
                return done(Expr::Is(json!(s[1..]), Type::Text), Type::Text);
            }
            Value::String(s) if s.starts_with('$') => return self.from(&s[1..], known),
            Value::Object(o) => o,
            v => {
                return match literal(v, want) {
                    Ok(t) => done(Expr::Is(v.clone(), t.clone()), t),
                    Err(e) => self.say(e),
                }
            }
        };
        let words = [
            "add", "sub", "mul", "div", "round", "count", "concat", "coalesce", "after", "table",
        ];
        let Some(verb) = words.into_iter().find(|w| o.contains_key(*w)) else {
            let have: Vec<_> = o.keys().map(String::as_str).collect();
            return self.say(format!(
                "there is no calculation {}; there are {}",
                have.join(", "),
                words.join(", ")
            ));
        };
        let more: &[&str] = match verb {
            "div" | "round" => &["digits", "mode"],
            "after" => &["days", "hours", "minutes"],
            "table" => &["in"],
            _ => &[],
        };
        if let Some(k) = o.keys().find(|k| *k != verb && !more.contains(&k.as_str())) {
            return self.say(format!("{verb} takes no {k}"));
        }
        let of = &o[verb];
        let list = of.as_array().filter(|a| !a.is_empty());
        let next = deep + 1;
        let whole = |all: &[Typed]| match all.iter().all(|t| t.kind != Type::Decimal) {
            true => Type::Whole,
            false => Type::Decimal,
        };
        match verb {
            "add" | "mul" | "sub" | "div" => {
                let two = ["sub", "div"].contains(&verb);
                let Some(list) = list.filter(|l| !two || l.len() == 2) else {
                    return self.say(format!(
                        "{verb} takes a list of {}numbers",
                        if two { "two " } else { "" }
                    ));
                };
                let mut all = vec![];
                for raw in list {
                    all.push(self.number(raw, next, known)?);
                }
                let kind = whole(&all);
                let mut all: Vec<Expr> = all.into_iter().map(|t| t.expr).collect();
                match verb {
                    "add" => done(Expr::Add(all), kind),
                    "mul" => done(Expr::Mul(all), kind),
                    _ => {
                        let b = all.pop()?;
                        let two = Box::new((all.pop()?, b));
                        if verb == "sub" {
                            return done(Expr::Sub(two), kind);
                        }
                        let (digits, mode) = self.rounding(verb, o)?;
                        done(
                            Expr::Div {
                                of: two,
                                digits,
                                mode,
                            },
                            digits_kind(digits),
                        )
                    }
                }
            }
            "round" => {
                let of = Box::new(self.number(of, next, known)?.expr);
                let (digits, mode) = self.rounding(verb, o)?;
                done(Expr::Round { of, digits, mode }, digits_kind(digits))
            }
            "count" => {
                let t = self.expr(of, None, next, known)?;
                let t = self.sure(t)?;
                if !matches!(t.kind, Type::List(_) | Type::Text) {
                    return self.say("count takes a list or text");
                }
                done(Expr::Count(Box::new(t.expr)), Type::Whole)
            }
            "concat" => {
                let mut all = vec![];
                for raw in list.into_iter().flatten() {
                    let t = self.expr(raw, Some(&Type::Text), next, known)?;
                    let t = self.sure(t)?;
                    if t.kind != Type::Text {
                        return self.say(format!("concat joins text, and {raw} is not text"));
                    }
                    all.push(t.expr);
                }
                done(Expr::Concat(all), Type::Text)
            }
            "coalesce" => {
                let Some(list) = list else {
                    return self.say("coalesce takes a list");
                };
                let (mut all, mut kind, mut gap) = (vec![], want.cloned(), None);
                for raw in list {
                    let t = self.expr(raw, kind.as_ref(), next, known)?;
                    if kind.as_ref().is_some_and(|k| !k.like(&t.kind)) {
                        return self.say(format!(
                            "coalesce: {raw} is {}, unlike the others",
                            word(&t.kind)
                        ));
                    }
                    kind = match kind {
                        Some(k) if !all.is_empty() && k != t.kind => Some(Type::Decimal),
                        _ => Some(t.kind),
                    };
                    // the last one decides whether there always is a value
                    gap = t.gap;
                    all.push(t.expr);
                }
                Some(Typed {
                    expr: Expr::Coalesce(all),
                    kind: kind?,
                    gap,
                })
            }
            "after" => {
                let time = Box::new(self.whole(of, next, known)?);
                let mut plus = vec![];
                for (unit, ms) in [
                    ("days", 86_400_000),
                    ("hours", 3_600_000),
                    ("minutes", 60_000),
                ] {
                    if let Some(raw) = o.get(unit) {
                        plus.push((self.whole(raw, next, known)?, ms));
                    }
                }
                done(Expr::After { time, plus }, Type::Whole)
            }
            _ => self.table(of, o.get("in"), next, known),
        }
    }
    fn whole(&mut self, raw: &Value, deep: usize, known: &Known) -> Option<Expr> {
        let t = self.number(raw, deep, known)?;
        if t.kind == Type::Decimal {
            return self.say(format!("{raw} has to be a whole number"));
        }
        Some(t.expr)
    }
    fn rounding(&mut self, word: &str, o: &Map<String, Value>) -> Option<(u32, Rounding)> {
        let digits = o.get("digits").and_then(Value::as_u64).filter(|d| *d <= 18);
        let mode = o
            .get("mode")
            .and_then(|m| serde_json::from_value(m.clone()).ok());
        match (digits, mode) {
            (Some(d), Some(m)) => Some((d as u32, m)),
            _ => self.say(format!(
                "{word} needs `digits` (0 to 18) and `mode` (half_even, half_up or toward_zero)"
            )),
        }
    }
    fn table(
        &mut self,
        name: &Value,
        given: Option<&Value>,
        deep: usize,
        known: &Known,
    ) -> Option<Typed> {
        let Some(w) = name.as_str().and_then(|n| self.c.w.tables.get(n)) else {
            return self.say(format!("there is no table {name}"));
        };
        let empty = Map::new();
        let given = given.and_then(Value::as_object).unwrap_or(&empty);
        if let Some(k) = given.keys().find(|k| !w.given.contains_key(*k)) {
            return self.say(format!("the table {name} takes no {k}"));
        }
        let mut have = BTreeMap::new();
        for (k, shape) in &w.given {
            let Some(raw) = given.get(k) else {
                return self.say(format!("the table {name} needs {k}"));
            };
            let want = type_of(shape).0;
            let t = self.expr(raw, Some(&want), deep, known)?;
            let t = self.sure(t)?;
            if let Err(e) = assign(&t.kind, &want) {
                return self.say(format!("{k} {e}"));
            }
            have.insert(k.clone(), t.expr);
        }
        Some(Typed {
            expr: Expr::Table {
                name: name.as_str()?.into(),
                given: have,
            },
            kind: type_of(&w.out).0,
            gap: None,
        })
    }

    fn when(&mut self, raw: &Value, deep: usize, known: &Known) -> Option<When> {
        self.count(deep)?;
        let o = match raw {
            Value::Bool(b) => return Some(When::Always(*b)),
            Value::String(s) if s.starts_with('$') => {
                let t = self.from(&s[1..], known)?;
                if t.kind != Type::Bool {
                    return self.say(format!("{s} is {}, not true or false", word(&t.kind)));
                }
                return Some(When::True(t.expr));
            }
            Value::Object(o) if !o.is_empty() => o,
            _ => return self.say(format!("{raw} is not a condition")),
        };
        let mut all = vec![];
        for (k, of) in o {
            all.push(self.part(k, of, deep, known));
        }
        let mut all = all.into_iter().collect::<Option<Vec<_>>>()?;
        Some(match all.len() {
            1 => all.remove(0),
            _ => When::All(all),
        })
    }
    fn part(&mut self, k: &str, of: &Value, deep: usize, known: &Known) -> Option<When> {
        match k {
            "all" | "any" => {
                let Some(list) = of.as_array().filter(|a| !a.is_empty()) else {
                    return self.say(format!("{k} takes a list of conditions"));
                };
                let mut known = known.clone();
                if k == "all" {
                    known.extend(self.given(list));
                }
                let mut out = vec![];
                for w in list {
                    if self.parts > PARTS {
                        break;
                    }
                    out.push(self.when(w, deep + 1, &known));
                }
                let out = out.into_iter().collect::<Option<Vec<_>>>()?;
                Some(if k == "all" {
                    When::All(out)
                } else {
                    When::Any(out)
                })
            }
            "not" => Some(When::Not(Box::new(self.when(of, deep + 1, known)?))),
            "present" | "isNull" => {
                let Some(name) = of.as_str().and_then(|s| s.strip_prefix('$')) else {
                    return self.say(format!("{k} takes one name, like $input.x"));
                };
                let t = self.from(name, known)?;
                Some(if k == "present" {
                    When::Present(t.expr)
                } else {
                    When::IsNull(t.expr)
                })
            }
            "changed" => {
                let about = self.c.w.about.get(self.op);
                match of
                    .as_str()
                    .filter(|f| about.is_some_and(|a| a.takes.iter().any(|t| t == f)))
                {
                    Some(f) => Some(When::Changed(f.into())),
                    None => self.say(format!(
                        "changed takes a field {} `takes`, and {of} is not one",
                        self.op
                    )),
                }
            }
            name => {
                let left = self.from(name, known)?;
                let o = match of {
                    Value::Null => return Some(When::IsNull(left.expr)),
                    Value::Object(o) => o.clone(),
                    v => Map::from_iter([("eq".to_string(), v.clone())]),
                };
                let mut all = vec![];
                for (word, raw) in &o {
                    all.push(self.compare(name, &left, word, raw, deep, known));
                }
                let mut all = all.into_iter().collect::<Option<Vec<_>>>()?;
                match all.len() {
                    0 => self.say(format!("{name} is compared with nothing")),
                    1 => Some(all.remove(0)),
                    _ => Some(When::All(all)),
                }
            }
        }
    }
    fn compare(
        &mut self,
        name: &str,
        left: &Typed,
        op: &str,
        raw: &Value,
        deep: usize,
        known: &Known,
    ) -> Option<When> {
        let words = [
            ("eq", Compare::Eq),
            ("ne", Compare::Ne),
            ("lt", Compare::Lt),
            ("lte", Compare::Lte),
            ("gt", Compare::Gt),
            ("gte", Compare::Gte),
        ];
        let same = |b: &mut Self, raw: &Value, want: &Type| {
            let t = b.expr(raw, Some(want), deep + 1, known)?;
            if !want.like(&t.kind) {
                return b.say(format!(
                    "{name} is {}, and {raw} is {}",
                    word(want),
                    word(&t.kind)
                ));
            }
            Some(t)
        };
        match op {
            "in" => {
                let Some(list) = raw.as_array() else {
                    return self.say(format!("{name}: `in` takes a list"));
                };
                let mut all = vec![];
                for raw in list {
                    all.push(same(self, raw, &left.kind)?.expr);
                }
                Some(When::In(left.expr.clone(), all))
            }
            "contains" => {
                let want = match &left.kind {
                    Type::List(t) => (**t).clone(),
                    Type::Text => Type::Text,
                    t => {
                        return self.say(format!(
                            "{name} is {}, and only a list or text contains something",
                            word(t)
                        ))
                    }
                };
                let t = same(self, raw, &want)?;
                Some(When::Contains(left.expr.clone(), t.expr))
            }
            op => {
                let Some((_, c)) = words.into_iter().find(|(w, _)| *w == op) else {
                    return self.say(format!("there is no comparison {op}; there are eq, ne, lt, lte, gt, gte, in and contains"));
                };
                let order = !matches!(c, Compare::Eq | Compare::Ne);
                if order && !left.kind.number() {
                    return self.say(format!(
                        "{name} is {}, and only numbers have an order",
                        word(&left.kind)
                    ));
                }
                let mut right = same(self, raw, &left.kind)?;
                if order {
                    right = self.sure(right)?;
                    let left = Typed {
                        expr: left.expr.clone(),
                        kind: left.kind.clone(),
                        gap: left.gap.clone(),
                    };
                    self.sure(left)?;
                }
                Some(When::Compare(c, left.expr.clone(), right.expr))
            }
        }
    }
    /// What the parts of an `all` make sure of.
    fn given(&self, list: &[Value]) -> Known {
        let name = |v: &Value| {
            v.as_str()
                .and_then(|s| s.strip_prefix('$'))
                .map(String::from)
        };
        let null = |n: &str| {
            let op = &self.c.v["operations"][self.op]["input"];
            n.strip_prefix("input.")
                .and_then(|p| find(op, p))
                .is_some_and(|s| type_of(s).1)
        };
        let not_null: Known = list
            .iter()
            .filter_map(|w| name(&w["not"]["isNull"]))
            .collect();
        let there = list.iter().filter_map(|w| name(&w["present"]));
        // a field that may be null has to be asked for both ways
        there
            .filter(|n| !null(n) || not_null.contains(n))
            .chain(not_null.iter().filter(|n| self.required(n)).cloned())
            .collect()
    }
    fn required(&self, name: &str) -> bool {
        let op = &self.c.v["operations"][self.op]["input"];
        let gap = name.strip_prefix("input.").and_then(|p| field(op, p));
        matches!(gap, Some((_, Some("may be null"))))
    }
}
fn digits_kind(digits: u32) -> Type {
    match digits {
        0 => Type::Whole,
        _ => Type::Decimal,
    }
}
