// SPDX-License-Identifier: Apache-2.0
//! Deciding. All rules of an Operation are asked, in no order that matters: any refusal stops the work, what is needed first adds up,
//! and what is not known stops it too, unless only a warning or advice wanted to know.

use crate::num::Num;
use crate::{Compare, Decided, Expr, Fact, Made, Outcome, Proof, Source, Table, Type, When};
use crate::{SOURCE, VERSION};
use nuah_kernel::telemetry::Level;
use nuah_kernel::{schema, Bindings, Budget, Category, Doc, Error, Result, Tx};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// How long a person's yes holds.
const PROOF_MS: i64 = 10 * 60 * 1000;
/// The longest text a calculation puts together.
const TEXT_MOST: usize = 10_000;

/// A value while deciding.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Val {
    Null,
    Bool(bool),
    Num(Num),
    Text(String),
    List(Vec<Val>),
    Other,
}
impl Val {
    pub(crate) fn read(v: &Value, t: &Type) -> Option<Val> {
        if v.is_null() {
            return Some(Val::Null);
        }
        Some(match t {
            Type::Bool => Val::Bool(v.as_bool()?),
            Type::Text => Val::Text(v.as_str()?.into()),
            Type::List(of) => Val::List(
                v.as_array()?
                    .iter()
                    .map(|v| Val::read(v, of))
                    .collect::<Option<_>>()?,
            ),
            Type::Other => Val::Other,
            _ => Val::Num(match v {
                Value::String(s) => Num::read(s)?,
                v => Num::whole(v.as_i64().map(i128::from).or(v.as_u64().map(i128::from))?),
            }),
        })
    }
    pub(crate) fn write(&self, t: &Type) -> Option<Value> {
        Some(match (self, t) {
            (Val::Null, _) => Value::Null,
            (Val::Bool(b), _) => json!(b),
            (Val::Text(s), _) => json!(s),
            (Val::Num(n), Type::Whole) => {
                let n = n.as_whole()?;
                match i64::try_from(n) {
                    Ok(n) => json!(n),
                    Err(_) => json!(u64::try_from(n).ok()?),
                }
            }
            (Val::Num(n), Type::Long) => json!(n.as_whole()?.to_string()),
            (Val::Num(n), _) => json!(n.to_string()),
            (Val::List(l), Type::List(of)) => {
                l.iter().map(|v| v.write(of)).collect::<Option<Value>>()?
            }
            _ => return None,
        })
    }
    pub(crate) fn num(&self) -> Option<Num> {
        match self {
            Val::Num(n) => Some(*n),
            _ => None,
        }
    }
    /// Only numbers have an order.
    pub(crate) fn order(&self, o: &Val) -> Option<Ordering> {
        Some(self.num()?.cmp(&o.num()?))
    }
}

/// Why something could not be decided.
enum Stop {
    /// These are not known.
    Unknown(BTreeSet<String>),
    Bad(Error),
}
impl Stop {
    fn unknown(what: &str) -> Stop {
        Stop::Unknown([what.to_string()].into())
    }
    fn told(self) -> Error {
        match self {
            Stop::Bad(e) => e,
            Stop::Unknown(what) => unknown(&what),
        }
    }
}
type Decide<T> = std::result::Result<T, Stop>;

fn unknown(what: &BTreeSet<String>) -> Error {
    Error::reason(
        Category::Internal,
        "rules.unknown",
        "something this depends on is not known right now",
    )
    .with_params(json!({ "missing": what }))
}
fn out_of_range() -> Stop {
    Stop::Bad(Error::reason(
        Category::Invalid,
        "rules.out_of_range",
        "a number is outside what can be worked with",
    ))
}
fn bad(what: &str) -> Stop {
    Stop::Bad(Error::internal(format!("rules: {what}")))
}

/// The rules of one plugin, for its own handlers: the values they calculate, and what they say about a request.
#[derive(Clone)]
pub struct Rules(Arc<Made>);

/// Bind the rules `rules.json` names. Panics when the file is not one this version understands: it is built into the plugin, so that is
/// a mistake in the build and not in any input.
pub fn bind(b: &mut Bindings, rules: &str) -> Rules {
    let made: Made = serde_json::from_str(rules).expect("rules.json");
    assert!(
        made.source == SOURCE && made.version == VERSION,
        "rules.json was made for {} {}, this is {SOURCE} {VERSION}",
        made.source,
        made.version
    );
    let rules = Rules(Arc::new(made));
    for (op, d) in &rules.0.operations {
        if !d.rules.is_empty() {
            let (me, name) = (rules.clone(), op.clone());
            b.rules(op, move |tx, i| me.judge(tx, &name, i)?.refusal());
        }
        if d.check {
            let (me, name) = (rules.clone(), op.clone());
            b.op(&format!("{op}.check"), move |tx, i| me.look(tx, &name, &i));
        }
    }
    rules
}

impl Rules {
    fn asking<'t, 'a>(
        &'t self,
        tx: &'t mut Tx<'a>,
        op: &str,
        input: &'t Value,
    ) -> Result<Asking<'t, 'a>> {
        let (op, d) = self
            .0
            .operations
            .get_key_value(op)
            .ok_or_else(|| Error::internal(format!("no rules are written for {op}")))?;
        let current = match &d.about {
            None => None,
            Some(a) => Some(
                tx.get(&a.collection, input[&a.id].as_str().unwrap_or(""))?
                    .ok_or_else(|| Error::not_found(&a.collection))?,
            ),
        };
        let settings = tx.settings();
        Ok(Asking {
            made: &self.0,
            op,
            d,
            tx,
            input,
            current,
            settings,
            facts: BTreeMap::new(),
            request: None,
        })
    }

    /// A calculation's result for this input. For `input`, give what the handler was given.
    pub fn value(&self, tx: &mut Tx, op: &str, name: &str, input: &Value) -> Result<Value> {
        let mut a = self.asking(tx, op, input)?;
        a.value(name).map(|(v, _)| v).map_err(Stop::told)
    }

    /// What the rules say about a request, without doing anything (ADR 0328). It names rules and where facts came from, never what a
    /// fact said. Plugins that change requests have not been asked, so the Operation itself decides again.
    pub fn look(&self, tx: &mut Tx, op: &str, input: &Value) -> Result<Value> {
        self.judge(tx, op, input).map(|j| j.shown())
    }

    fn judge(&self, tx: &mut Tx, op: &str, input: &Value) -> Result<Judged> {
        self.asking(tx, op, input)?.judge()
    }
}

#[derive(Default)]
struct Judged {
    rejected: Vec<Value>,
    needs: BTreeMap<String, Value>,
    warnings: Vec<Value>,
    advice: Vec<Value>,
    /// Warnings and advice nobody could work out.
    skipped: Vec<String>,
    missing: BTreeSet<String>,
    /// A calculation that has no answer, by the rule that asked.
    failed: Option<Error>,
    facts: Vec<Value>,
}
impl Judged {
    fn allowed(&self) -> bool {
        self.rejected.is_empty()
            && self.needs.is_empty()
            && self.missing.is_empty()
            && self.failed.is_none()
    }
    fn needs(&self) -> Vec<&Value> {
        self.needs.values().collect()
    }
    fn refusal(&self) -> Result<()> {
        if self.allowed() {
            return Ok(());
        }
        let first = self.rejected.first().map(|r| (&r["rule"], &r["message"]));
        if first.is_none() {
            if let Some(e) = &self.failed {
                return Err(e.clone());
            }
            if !self.missing.is_empty() {
                return Err(unknown(&self.missing));
            }
        }
        let need = self.needs.values().next().map(|n| (&n["rule"], &n["ask"]));
        let (rule, message) = first.or(need).expect("something stops it");
        Err(
            Error::conflict(rule.as_str().unwrap_or(""), message.as_str().unwrap_or(""))
                .with_params(json!({"rejected": self.rejected, "needs": self.needs()})),
        )
    }
    fn shown(&self) -> Value {
        json!({
            "allowed": self.allowed(), "simulated": true, "rules": format!("{SOURCE} {VERSION}"),
            "rejected": self.rejected, "needs": self.needs(), "warnings": self.warnings, "advice": self.advice,
            "skipped": self.skipped, "missing": self.missing, "facts": self.facts,
            "failed": self.failed.as_ref().and_then(|e| e.reason.clone()),
        })
    }
}
/// The shape of [`Judged::shown`].
pub(crate) fn shown_schema() -> Value {
    let object = |p: Value| json!({"type": "object", "additionalProperties": false, "required": p.as_object().map(|o| o.keys().collect::<Vec<_>>()), "properties": p});
    let list = |of: Value| json!({"type": "array", "items": of});
    let text = json!({"type": "string"});
    let said = object(json!({"rule": text, "message": text}));
    let mut need = object(json!({"rule": text, "name": text, "ask": text, "evidence": text}));
    need["properties"]["until"] =
        json!({"type": "integer", "minimum": 0, "maximum": 9007199254740991i64});
    object(json!({
        "allowed": {"type": "boolean"}, "simulated": {"const": true}, "rules": text,
        "rejected": list(said.clone()), "needs": list(need), "warnings": list(said.clone()), "advice": list(said),
        "skipped": list(text.clone()), "missing": list(text.clone()),
        "facts": list(object(json!({"fact": text, "from": text, "known": {"type": "boolean"}}))),
        "failed": {"type": ["string", "null"]},
    }))
}

struct Asking<'t, 'a> {
    made: &'t Made,
    op: &'t str,
    d: &'t Decided,
    tx: &'t mut Tx<'a>,
    input: &'t Value,
    current: Option<Doc>,
    settings: Value,
    /// `None` for one that did not answer as it must.
    facts: BTreeMap<String, Option<Value>>,
    request: Option<String>,
}

fn hash(parts: &Value) -> String {
    let h = Sha256::digest(parts.to_string().as_bytes());
    format!("{h:x}")[..40].to_string()
}
fn walk<'v>(mut v: &'v Value, path: &str) -> Option<&'v Value> {
    for p in path.split('.') {
        v = v.get(p)?;
    }
    Some(v)
}

impl Asking<'_, '_> {
    fn judge(mut self) -> Result<Judged> {
        let mut j = Judged::default();
        let mut failed: BTreeMap<&str, Error> = BTreeMap::new();
        let d = self.d;
        for r in &d.rules {
            match self.when(&r.when) {
                Ok(false) => {}
                Ok(true) => {
                    let said = |m: &String| json!({"rule": r.id, "message": m});
                    match &r.then {
                        Outcome::Reject(m) => j.rejected.push(said(m)),
                        Outcome::Warn(m) => j.warnings.push(said(m)),
                        Outcome::Recommend(m) => j.advice.push(said(m)),
                        Outcome::Require { name, ask, proof } => {
                            if !j.needs.contains_key(name) {
                                if let Some((evidence, until)) = self.unproven(name, proof) {
                                    let mut n = json!({"rule": r.id, "name": name, "ask": ask, "evidence": evidence});
                                    if let Some(t) = until {
                                        n["until"] = json!(t);
                                    }
                                    j.needs.insert(name.clone(), n);
                                }
                            }
                        }
                    }
                }
                Err(_) if r.then.optional() => j.skipped.push(r.id.clone()),
                Err(Stop::Unknown(what)) => j.missing.extend(what),
                Err(Stop::Bad(e)) => {
                    failed.insert(&r.id, e);
                }
            }
        }
        j.failed = failed.into_values().next();
        for (name, answer) in &self.facts {
            let from = match &d.facts[name].from {
                Source::Query(q) => q.clone(),
                Source::Import { import, member } => format!("{import}.{member}"),
            };
            j.facts
                .push(json!({"fact": name, "from": from, "known": answer.is_some()}));
        }
        Ok(j)
    }

    /// What this exact request is, by whom, and what it was judged by. Made of everything but the proofs themselves.
    fn request(&mut self) -> String {
        if let Some(r) = &self.request {
            return r.clone();
        }
        let mut input = self.input.clone();
        let d = self.d;
        for r in &d.rules {
            if let Outcome::Require {
                proof: Proof::Input(f),
                ..
            } = &r.then
            {
                input.as_object_mut().map(|o| o.remove(f));
            }
        }
        let mut facts = Map::new();
        for (name, f) in d.facts.iter().filter(|(_, f)| !f.late()) {
            let mut v = self.fact(name).ok().cloned().unwrap_or(Value::Null);
            // being asked again is no change
            if let Some(o) = f.fresh.as_ref().and_then(|t| Some((t, v.as_object_mut()?))) {
                o.1.remove(&o.0.at);
            }
            facts.insert(name.clone(), v);
        }
        let about = self.current.as_ref().map(|d| (d.id.clone(), d.rev));
        let made = json!([
            self.op,
            self.tx.who().subject,
            input,
            about,
            facts,
            d,
            self.made.tables
        ]);
        let r = hash(&made);
        self.request = Some(r.clone());
        r
    }

    /// The evidence somebody still has to give, and until when it holds; none when it was given.
    fn unproven(&mut self, name: &str, proof: &Proof) -> Option<(String, Option<i64>)> {
        let request = self.request();
        match proof {
            Proof::Fact { fact, field } => match self.fact(fact) {
                Ok(v) if v[field] == true => None,
                _ => Some((request, None)),
            },
            Proof::Input(field) => {
                let now = self.tx.now();
                let made = |until: i64| format!("{until}.{}", hash(&json!([request, name, until])));
                if let Some(given) = self.input[field].as_str() {
                    let until = given.split('.').next().and_then(|t| t.parse().ok());
                    if until
                        .is_some_and(|t| (now..=now + PROOF_MS).contains(&t) && made(t) == given)
                    {
                        return None;
                    }
                }
                Some((made(now + PROOF_MS), Some(now + PROOF_MS)))
            }
        }
    }

    fn fact(&mut self, name: &str) -> Decide<&Value> {
        if !self.facts.contains_key(name) {
            let f = &self.d.facts[name];
            let answer = match self.ask(f) {
                Ok(v) => Some(v),
                Err(why) => {
                    self.tx.log(
                        Level::Warn,
                        "rules.fact_unavailable",
                        json!({"fact": name, "operation": self.op, "why": why}),
                    );
                    None
                }
            };
            self.facts.insert(name.into(), answer);
        }
        self.facts[name]
            .as_ref()
            .ok_or_else(|| Stop::unknown(&format!("facts.{name}")))
    }
    /// Ask once, as the same person. Why it failed is said without the answer or the provider's own words.
    fn ask(&mut self, f: &Fact) -> std::result::Result<Value, String> {
        let mut input = Map::new();
        for (k, e) in &f.input {
            let v = match self.eval(e) {
                Ok(v) => v,
                Err(_) => return Err(format!("{k} is not known")),
            };
            if let Some(v) = v {
                let v = v.write(&e.kind()).ok_or(format!("{k} has no such value"))?;
                input.insert(k.clone(), v);
            }
        }
        let limit = Budget {
            ms: Some(f.ms),
            calls: None,
        };
        let v = self
            .tx
            .reading(limit, |tx| match &f.from {
                Source::Query(op) => tx.call(op, Value::Object(input)),
                Source::Import { import, member } => {
                    tx.import(import, member, Value::Object(input))
                }
            })
            .map_err(|e| e.reason.unwrap_or_else(|| format!("{:?}", e.category)))?;
        schema::validate(&f.gives, &v).map_err(|_| "the answer has another shape".to_string())?;
        if let Some(fresh) = &f.fresh {
            let age = v[&fresh.at]
                .as_i64()
                .and_then(|t| self.tx.now().checked_sub(t))
                .ok_or("the answer has no time")?;
            let most = fresh.seconds.saturating_mul(1000);
            if u64::try_from(age).ok().is_none_or(|a| a > most) {
                return Err("the answer is too old".into());
            }
        }
        Ok(v)
    }

    /// A calculation's result, checked against its declared shape.
    fn value(&mut self, name: &str) -> Decide<(Value, Type)> {
        let (e, shape) = self
            .d
            .values
            .get(name)
            .ok_or_else(|| bad(&format!("there is no value {name}")))?;
        let (t, _) = crate::write::type_of(shape);
        let v = self
            .eval(e)?
            .ok_or_else(|| Stop::unknown(&format!("values.{name}")))?;
        let v = v.write(&t).ok_or_else(out_of_range)?;
        schema::validate(shape, &v).map_err(|_| out_of_range())?;
        Ok((v, t))
    }

    fn from(&mut self, from: &str, t: &Type, default: &Option<Value>) -> Decide<Option<Val>> {
        let (root, path) = from.split_once('.').unwrap_or((from, ""));
        let found: Option<Value> = match root {
            "input" => walk(self.input, path).cloned(),
            "current" => self.now_is(path),
            "proposed" => match self.input.get(path) {
                Some(v) if self.takes(path) => Some(v.clone()),
                _ => self.now_is(path),
            },
            "settings" => walk(&self.settings, path).or(default.as_ref()).cloned(),
            "subject" => Some(json!(self.tx.who().subject)),
            "context" if path == "now" => Some(json!(self.tx.now())),
            "context" => Some(json!(self.request())),
            "facts" => {
                let (name, path) = path.split_once('.').unwrap_or((path, ""));
                walk(self.fact(name)?, path).cloned()
            }
            _ => Some(self.value(path)?.0),
        };
        found
            .map(|v| {
                Val::read(&v, t).ok_or_else(|| bad(&format!("{from} is not what it was declared")))
            })
            .transpose()
    }
    fn takes(&self, field: &str) -> bool {
        self.d
            .about
            .as_ref()
            .is_some_and(|a| a.takes.iter().any(|t| t == field))
    }
    fn now_is(&self, path: &str) -> Option<Value> {
        walk(&self.current.as_ref()?.body, path).cloned()
    }

    fn num(&mut self, e: &Expr) -> Decide<Num> {
        self.eval(e)?
            .and_then(|v| v.num())
            .ok_or_else(|| Stop::unknown(e.name()))
    }
    fn text(&mut self, e: &Expr) -> Decide<String> {
        match self.eval(e)? {
            Some(Val::Text(s)) => Ok(s),
            _ => Err(Stop::unknown(e.name())),
        }
    }
    /// `None` when it was left out.
    fn eval(&mut self, e: &Expr) -> Decide<Option<Val>> {
        let n = |n: Option<Num>| n.map(|n| Some(Val::Num(n))).ok_or_else(out_of_range);
        match e {
            Expr::Is(v, t) => Ok(Val::read(v, t)),
            Expr::From {
                from,
                kind,
                default,
            } => self.from(from, kind, default),
            Expr::Add(all) => {
                let mut sum = Num::whole(0);
                for e in all {
                    sum = sum.add(self.num(e)?).ok_or_else(out_of_range)?;
                }
                n(Some(sum))
            }
            Expr::Sub(two) => {
                let (a, b) = (self.num(&two.0)?, self.num(&two.1)?);
                n(b.neg().and_then(|b| a.add(b)))
            }
            Expr::Mul(all) => {
                let mut product = Num::whole(1);
                for e in all {
                    product = product.mul(self.num(e)?).ok_or_else(out_of_range)?;
                }
                n(Some(product))
            }
            Expr::Div { of, digits, mode } => {
                let (a, b) = (self.num(&of.0)?, self.num(&of.1)?);
                if b == Num::whole(0) {
                    return Err(Stop::Bad(Error::reason(
                        Category::Invalid,
                        "rules.divided_by_zero",
                        "this would divide by zero",
                    )));
                }
                n(a.div(b, *digits, *mode))
            }
            Expr::Round { of, digits, mode } => {
                let v = self.num(of)?;
                n(v.round(*digits, *mode))
            }
            Expr::Count(e) => match self.eval(e)? {
                Some(Val::List(l)) => n(Some(Num::whole(l.len() as i128))),
                Some(Val::Text(s)) => n(Some(Num::whole(s.chars().count() as i128))),
                _ => Err(Stop::unknown(e.name())),
            },
            Expr::Concat(all) => {
                let mut out = String::new();
                for e in all {
                    out += &self.text(e)?;
                    if out.len() > TEXT_MOST {
                        return Err(out_of_range());
                    }
                }
                Ok(Some(Val::Text(out)))
            }
            Expr::Coalesce(all) => {
                for e in all {
                    match self.eval(e)? {
                        None | Some(Val::Null) => {}
                        found => return Ok(found),
                    }
                }
                Ok(None)
            }
            Expr::After { time, plus } => {
                let mut t = self.num(time)?;
                for (e, ms) in plus {
                    let more = self.num(e)?.mul(Num::whole((*ms).into()));
                    t = more.and_then(|m| t.add(m)).ok_or_else(out_of_range)?;
                }
                n(Some(t))
            }
            Expr::Table { name, given } => {
                let table: &Table = &self.made.tables[name];
                let mut have = BTreeMap::new();
                let mut fits = true;
                for (k, e) in given {
                    let v = match self.eval(e)? {
                        None | Some(Val::Null) => return Err(Stop::unknown(e.name())),
                        Some(v) => v,
                    };
                    fits &= v
                        .write(&table.given[k])
                        .is_some_and(|v| schema::validate(&table.shapes[k], &v).is_ok());
                    have.insert(k.clone(), v);
                }
                let case = table.fitting(&have).first().filter(|_| fits).copied();
                let then = case
                    .map(|c| &table.cases[c].then)
                    .or(table.otherwise.as_ref());
                let v = self.eval(then.ok_or_else(out_of_range)?)?;
                let ok = |v: &Val| {
                    v.write(&table.out_type)
                        .is_some_and(|v| schema::validate(&table.out, &v).is_ok())
                };
                v.filter(ok).map(Some).ok_or_else(out_of_range)
            }
        }
    }

    fn when(&mut self, w: &When) -> Decide<bool> {
        match w {
            When::Always(b) => Ok(*b),
            When::True(e) => Ok(self.eval(e)? == Some(Val::Bool(true))),
            When::Compare(c, a, b) => {
                let (left, right) = (self.eval(a)?, self.eval(b)?);
                let same = left.is_some() && left == right;
                let order = left.zip(right).and_then(|(a, b)| a.order(&b));
                let by =
                    |ok: fn(Ordering) -> bool| order.map(ok).ok_or_else(|| Stop::unknown(a.name()));
                match c {
                    Compare::Eq => Ok(same),
                    Compare::Ne => Ok(!same),
                    Compare::Lt => by(Ordering::is_lt),
                    Compare::Lte => by(Ordering::is_le),
                    Compare::Gt => by(Ordering::is_gt),
                    Compare::Gte => by(Ordering::is_ge),
                }
            }
            When::In(e, all) => {
                let v = self.eval(e)?;
                let mut found = false;
                for o in all {
                    found |= v.is_some() && self.eval(o)? == v;
                }
                Ok(found)
            }
            When::Contains(e, of) => Ok(match (self.eval(e)?, self.eval(of)?) {
                (Some(Val::List(l)), Some(v)) => l.contains(&v),
                (Some(Val::Text(s)), Some(Val::Text(part))) => s.contains(&part),
                _ => false,
            }),
            When::Present(e) => Ok(self.eval(e)?.is_some()),
            When::IsNull(e) => Ok(self.eval(e)? == Some(Val::Null)),
            When::Changed(f) => {
                let is = self.now_is(f);
                Ok(self.input.get(f).is_some_and(|v| is.as_ref() != Some(v)))
            }
            When::Not(w) => self.when(w).map(|b| !b),
            When::All(all) => self.settled(all, false),
            When::Any(all) => self.settled(all, true),
        }
    }
    /// One part that is `by` settles the whole; if none does, a part that is not known leaves it open. The order says nothing.
    fn settled(&mut self, all: &[When], by: bool) -> Decide<bool> {
        let (mut open, mut wrong) = (BTreeSet::new(), vec![]);
        for w in all {
            match self.when(w) {
                Ok(b) if b == by => return Ok(by),
                Ok(_) => {}
                Err(Stop::Unknown(what)) => open.extend(what),
                Err(Stop::Bad(e)) => wrong.push(e),
            }
        }
        if !open.is_empty() {
            return Err(Stop::Unknown(open));
        }
        wrong.sort_by(|a, b| a.reason.cmp(&b.reason));
        match wrong.into_iter().next() {
            Some(e) => Err(Stop::Bad(e)),
            None => Ok(!by),
        }
    }
}
