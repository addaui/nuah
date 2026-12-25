// SPDX-License-Identifier: Apache-2.0
//! What a guest may ask for while it handles a call. Everything goes through the plugin's own [`Tx`] or [`Outbound`], which check it as
//! they do for a plugin in the program; nothing is decided here.

use base64::{engine::general_purpose::STANDARD, Engine};
use nuah_kernel::{Audience, Cond, Error, Expect, Level, NetRequest, Outbound, Query, Result, Tx};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Map, Value};

pub trait Ask {
    fn context(&self) -> Value;
    fn ask(&mut self, what: &str, with: Value) -> Result<Value>;
    /// Keep what went wrong in the log.
    fn note(&self, fields: Value);
}

fn read<T: DeserializeOwned>(what: &str, v: Value) -> Result<T> {
    serde_json::from_value(v).map_err(|e| Error::invalid(what, &e.to_string()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct One {
    collection: String,
    id: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Many {
    collection: String,
    #[serde(default, rename = "where")]
    conds: Option<Vec<Cond>>,
    /// A field and `asc` or `desc`.
    #[serde(default)]
    order: Option<(String, Direction)>,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    offset: Option<usize>,
}
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Direction {
    Asc,
    Desc,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct New {
    collection: String,
    body: Value,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Put {
    collection: String,
    id: String,
    body: Value,
    /// `any`, `absent` or the revision it must have.
    expect: Expected,
}
#[derive(Deserialize)]
#[serde(untagged)]
enum Expected {
    Rev(u64),
    Word(Word),
}
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Word {
    Any,
    Absent,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Emit {
    kind: String,
    audience: Audience,
    data: Value,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Call {
    operation: String,
    input: Value,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Import {
    alias: String,
    member: String,
    input: Value,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Extension {
    point: String,
    input: Value,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Log {
    level: Level,
    key: String,
    #[serde(default)]
    fields: Map<String, Value>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fetch {
    url: String,
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    headers: Vec<(String, String)>,
    #[serde(default)]
    body_base64: Option<String>,
    #[serde(default)]
    max_bytes: Option<usize>,
    #[serde(default)]
    timeout_ms: Option<u64>,
    /// Whether a redirect is followed; yes when not said.
    #[serde(default)]
    follow: Option<bool>,
}

fn unknown(what: &str) -> Error {
    Error::invalid("do", &format!("{what} cannot be asked for here"))
}
const NOTE: &str = "guest.stopped";

impl Ask for Tx<'_> {
    fn context(&self) -> Value {
        json!({"subject": self.who().subject, "now": self.now(), "request": self.request_id()})
    }
    fn note(&self, fields: Value) {
        self.log(Level::Warn, NOTE, fields);
    }
    fn ask(&mut self, what: &str, with: Value) -> Result<Value> {
        Ok(match what {
            "get" => {
                let a: One = read(what, with)?;
                json!(self.get(&a.collection, &a.id)?)
            }
            "query" => {
                let a: Many = read(what, with)?;
                let q = Query::default();
                let q = Query {
                    conds: a.conds.unwrap_or_default(),
                    order: a.order.map(|(f, d)| (f, matches!(d, Direction::Desc))),
                    limit: a.limit.unwrap_or(q.limit),
                    offset: a.offset.unwrap_or(0),
                };
                let page = self.query(&a.collection, &q)?;
                json!({"items": page.items, "next": page.next})
            }
            "count" => {
                let a: Many = read(what, with)?;
                json!(self.count(&a.collection, &a.conds.unwrap_or_default())?)
            }
            "create" => {
                let a: New = read(what, with)?;
                json!(self.create(&a.collection, a.body)?)
            }
            "put" => {
                let a: Put = read(what, with)?;
                let expect = match a.expect {
                    Expected::Rev(n) => Expect::Rev(n),
                    Expected::Word(Word::Any) => Expect::Any,
                    Expected::Word(Word::Absent) => Expect::Absent,
                };
                json!(self.put(&a.collection, &a.id, a.body, expect)?)
            }
            "delete" => {
                let a: One = read(what, with)?;
                json!(self.delete(&a.collection, &a.id)?)
            }
            "emit" => {
                let a: Emit = read(what, with)?;
                self.emit(&a.kind, a.audience, a.data)?;
                Value::Null
            }
            "call" => {
                let a: Call = read(what, with)?;
                self.call(&a.operation, a.input)?
            }
            "import" => {
                let a: Import = read(what, with)?;
                self.import(&a.alias, &a.member, a.input)?
            }
            "extension" => {
                let a: Extension = read(what, with)?;
                self.extension_call(&a.point, a.input)?
            }
            "settings" => self.settings(),
            "new_id" => json!(self.new_id()),
            "log" => {
                let a: Log = read(what, with)?;
                self.log(a.level, &a.key, Value::Object(a.fields));
                Value::Null
            }
            _ => return Err(unknown(what)),
        })
    }
}

/// A Hook's `Tx`, with the Operation it was set on.
pub struct At<'a, 'b>(pub &'a mut Tx<'b>, pub &'a str);
impl Ask for At<'_, '_> {
    fn context(&self) -> Value {
        let mut c = self.0.context();
        c["operation"] = json!(self.1);
        c
    }
    fn note(&self, fields: Value) {
        self.0.note(fields);
    }
    fn ask(&mut self, what: &str, with: Value) -> Result<Value> {
        self.0.ask(what, with)
    }
}

impl Ask for Outbound<'_> {
    fn context(&self) -> Value {
        json!({"subject": self.who().subject, "now": self.now(), "request": self.request_id()})
    }
    fn note(&self, fields: Value) {
        self.log(Level::Warn, NOTE, fields);
    }
    fn ask(&mut self, what: &str, with: Value) -> Result<Value> {
        Ok(match what {
            "call" => {
                let a: Call = read(what, with)?;
                self.call(&a.operation, a.input)?
            }
            "call_as_self" => {
                let a: Call = read(what, with)?;
                self.call_as_self(&a.operation, a.input)?
            }
            "import" => {
                let a: Import = read(what, with)?;
                self.import(&a.alias, &a.member, a.input)?
            }
            "fetch" => {
                let a: Fetch = read(what, with)?;
                let mut r = NetRequest::get(&a.url);
                r.method = a.method.unwrap_or(r.method);
                r.headers = a.headers;
                r.body = a
                    .body_base64
                    .map(|b| STANDARD.decode(b))
                    .transpose()
                    .map_err(|e| Error::invalid("body_base64", &e.to_string()))?;
                // the answer has to fit into one message
                r.max_bytes = a.max_bytes.unwrap_or(r.max_bytes).min(8 << 20);
                r.timeout_ms = a.timeout_ms.unwrap_or(r.timeout_ms).min(120_000);
                r.follow = a.follow.unwrap_or(r.follow);
                let got = self.net()?.fetch(&r)?;
                json!({"status": got.status, "url": got.url, "headers": got.headers, "body_base64": STANDARD.encode(got.body), "truncated": got.truncated})
            }
            "settings" => self.settings(),
            "new_id" => json!(self.new_id()),
            "log" => {
                let a: Log = read(what, with)?;
                self.log(a.level, &a.key, Value::Object(a.fields));
                Value::Null
            }
            _ => return Err(unknown(what)),
        })
    }
}
