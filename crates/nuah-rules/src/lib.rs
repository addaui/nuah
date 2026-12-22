// SPDX-License-Identifier: Apache-2.0
//! Rules a plugin states instead of programming them (doctrine RULE-01, RULE-02; ADR 0320 to 0329).
//!
//! A plugin writes conditions, facts, tables and calculations under `rules` in its declaration. `nuah-author` checks them with
//! [`write::expand`] and writes `rules.json`; the plugin hands that to [`bind`]. The kernel knows only that an Operation has rules and
//! asks them, read-only, about the input the handler is going to get. A rule can refuse, ask for something first, warn or advise. It
//! cannot change anything, and a rule that is content gives nobody a right.
//!
//! Everything has an end: there are no loops, no calls of the plugin's own code and no addresses worked out while running. What a rule
//! needs from elsewhere is a Fact, an answer of a Query under the same person's rights, with a time limit. What is not known never
//! counts as yes.

pub mod num;
mod run;
pub mod table;
pub mod write;

pub use num::{Num, Rounding};
pub use run::{bind, Rules};
pub use table::{Table, Test};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub const SOURCE: &str = "@nuah/rules";
/// The version of what the words mean. Raised when one means something else.
pub const VERSION: u64 = 1;

/// The type of a value a rule works with. All kinds of numbers are exact and compare with each other.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Type {
    Bool,
    /// A JSON whole number.
    Whole,
    /// A 64-bit number that travels as text.
    Long,
    Decimal,
    Text,
    List(Box<Type>),
    /// Only whether it is there can be asked.
    Other,
}
impl Type {
    pub fn number(&self) -> bool {
        matches!(self, Type::Whole | Type::Long | Type::Decimal)
    }
    /// Can a value of this type be compared with one of the other?
    pub fn like(&self, o: &Type) -> bool {
        *self != Type::Other && (self == o || (self.number() && o.number()))
    }
}

/// Something with a value.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Expr {
    Is(Value, Type),
    /// `input.days`, `facts.plan.tier`: always a name that was known while writing.
    From {
        from: String,
        #[serde(rename = "as")]
        kind: Type,
        /// What a setting is while the operator chose nothing.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default: Option<Value>,
    },
    Add(Vec<Expr>),
    Sub(Box<(Expr, Expr)>),
    Mul(Vec<Expr>),
    Div {
        of: Box<(Expr, Expr)>,
        digits: u32,
        mode: Rounding,
    },
    Round {
        of: Box<Expr>,
        digits: u32,
        mode: Rounding,
    },
    Count(Box<Expr>),
    Concat(Vec<Expr>),
    /// The first that is there.
    Coalesce(Vec<Expr>),
    /// A time in milliseconds, so many days, hours and minutes of fixed length later (UTC has no other).
    After {
        time: Box<Expr>,
        plus: Vec<(Expr, i64)>,
    },
    Table {
        name: String,
        #[serde(rename = "in")]
        given: BTreeMap<String, Expr>,
    },
}

impl Expr {
    /// The type of a value given to a Fact, which is written as it is or read from somewhere.
    pub(crate) fn kind(&self) -> Type {
        match self {
            Expr::Is(_, t) | Expr::From { kind: t, .. } => t.clone(),
            Expr::Concat(_) => Type::Text,
            Expr::Coalesce(all) => all.first().map_or(Type::Other, Expr::kind),
            Expr::Count(_) | Expr::After { .. } => Type::Whole,
            _ => Type::Decimal,
        }
    }
    /// What to call it when it is not there.
    pub(crate) fn name(&self) -> &str {
        match self {
            Expr::From { from, .. } => from,
            _ => "a calculation",
        }
    }
    pub(crate) fn each(&self, f: &mut dyn FnMut(&Expr)) {
        f(self);
        match self {
            Expr::Is(..) | Expr::From { .. } => {}
            Expr::Add(all) | Expr::Mul(all) | Expr::Concat(all) | Expr::Coalesce(all) => {
                all.iter().for_each(|e| e.each(f))
            }
            Expr::Sub(two) | Expr::Div { of: two, .. } => {
                two.0.each(f);
                two.1.each(f);
            }
            Expr::Round { of, .. } | Expr::Count(of) => of.each(f),
            Expr::After { time, plus } => {
                time.each(f);
                plus.iter().for_each(|(e, _)| e.each(f));
            }
            Expr::Table { given, .. } => given.values().for_each(|e| e.each(f)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Compare {
    Eq,
    Ne,
    Lt,
    Lte,
    Gt,
    Gte,
}

/// Something that holds or does not. When a part is not known, the whole is only known if the other parts settle it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum When {
    Always(bool),
    True(Expr),
    Compare(Compare, Expr, Expr),
    In(Expr, Vec<Expr>),
    /// A list holds the value, or a text holds the text.
    Contains(Expr, Expr),
    /// It was given, be it null.
    Present(Expr),
    /// It was given and is null.
    IsNull(Expr),
    /// The field will be another than it is.
    Changed(String),
    All(Vec<When>),
    Any(Vec<When>),
    Not(Box<When>),
}

impl When {
    pub(crate) fn each(&self, f: &mut dyn FnMut(&Expr)) {
        match self {
            When::Always(_) | When::Changed(_) => {}
            When::True(e) | When::Present(e) | When::IsNull(e) => e.each(f),
            When::Compare(_, a, b) | When::Contains(a, b) => {
                a.each(f);
                b.each(f);
            }
            When::In(e, all) => {
                e.each(f);
                all.iter().for_each(|e| e.each(f));
            }
            When::All(all) | When::Any(all) => all.iter().for_each(|w| w.each(f)),
            When::Not(w) => w.each(f),
        }
    }
}

/// Where a Fact comes from.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Source {
    /// A Query, the plugin's own or one it was granted.
    Query(String),
    /// A member of an import.
    Import { import: String, member: String },
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fresh {
    /// The field of the answer with the time (milliseconds) it is from.
    pub at: String,
    pub seconds: u64,
}
/// Information a decision is made with, from outside the request. It is asked for anew for every decision, in the same transaction, and
/// under the rights of the person the decision is about.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Fact {
    pub from: Source,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub input: BTreeMap<String, Expr>,
    /// The shape the answer must have.
    pub gives: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fresh: Option<Fresh>,
    /// Milliseconds it may take.
    pub ms: u64,
}

impl Fact {
    /// It is asked about one exact request, so only a proof can use it.
    pub(crate) fn late(&self) -> bool {
        let mut late = false;
        for e in self.input.values() {
            e.each(&mut |e| {
                late |= matches!(e, Expr::From { from, .. } if from == "context.request")
            });
        }
        late
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Proof {
    /// The person says yes: the input field holds the evidence they were shown.
    Input(String),
    /// A Fact says so; it is asked with `context.request`.
    Fact { fact: String, field: String },
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Reject(String),
    Require {
        name: String,
        ask: String,
        proof: Proof,
    },
    Warn(String),
    Recommend(String),
}
impl Outcome {
    /// Nobody is stopped by it, so it may stay unknown.
    pub fn optional(&self) -> bool {
        matches!(self, Outcome::Warn(_) | Outcome::Recommend(_))
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Rule {
    pub id: String,
    pub when: When,
    pub then: Outcome,
    /// The file and line it is written in.
    pub at: String,
}

/// The document an Operation is about, for `current`, `proposed` and `changed`. It is read with the plugin's own rights and before the
/// handler runs, so use it where the Operation's permission or resource already covers the document: what a rule says tells something
/// about it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct About {
    pub collection: String,
    /// The input field with its id.
    pub id: String,
    /// The input fields that will replace the document's fields of the same name.
    #[serde(default)]
    pub takes: Vec<String>,
}

/// All that is decided about one Operation.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Decided {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<About>,
    pub facts: BTreeMap<String, Fact>,
    /// A calculation, and the schema its result must fit.
    pub values: BTreeMap<String, (Expr, Value)>,
    pub rules: Vec<Rule>,
    /// `<operation>.check` tells what the rules say, and does nothing.
    pub check: bool,
}

/// `rules.json`
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Made {
    pub source: String,
    pub version: u64,
    pub tables: BTreeMap<String, Table>,
    pub operations: BTreeMap<String, Decided>,
}
