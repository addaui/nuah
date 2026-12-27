// SPDX-License-Identifier: Apache-2.0
//! How long a call may take and how much it may set off (doctrine EXT-03, RUNTIME-05; ADR 0237, 0345).
//!
//! One budget covers a call and everything it causes on the way: calls inside it, Hooks, Providers, requests to the network. What an
//! Operation or an Extension point states can only make it smaller; nothing starts afresh further in.
//!
//! What is enforced: a plugin that is over its budget is refused at its next step through the Core, and a transaction that is over it is
//! never committed. What is not: plugins share the program's memory, so code that computes without asking the Core for anything runs on
//! until it returns. A time limit here does not stop a thread.

use crate::error::{Category, Error, Result};
use crate::ports::{Net, NetFrame, NetHeard, NetOpened, NetRequest, NetResponse, NetSocket};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Budget {
    /// Milliseconds.
    #[serde(default)]
    pub ms: Option<u64>,
    /// Calls to Operations and Providers made inside it.
    #[serde(default)]
    pub calls: Option<u64>,
}

/// The operator's ceiling for every call, under `limits` in the Profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WorkLimits {
    /// A Query, a Command or a batch of a Listener: each holds a transaction open.
    #[serde(deserialize_with = "transaction")]
    pub transaction: Budget,
    /// An outbound Operation holds none and may work for long, so by default it has no end.
    pub outbound: Budget,
    /// The size of an answer, in bytes of JSON.
    pub output_bytes: u64,
}
/// A number that is not mentioned keeps what is delivered; only `null` takes a limit away.
fn transaction<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Budget, D::Error> {
    use serde::de::Error as _;
    let mut whole = json!(WorkLimits::default().transaction);
    let said = serde_json::Map::<String, Value>::deserialize(d)?;
    whole.as_object_mut().expect("a budget").extend(said);
    serde_json::from_value(whole).map_err(D::Error::custom)
}
impl Default for WorkLimits {
    fn default() -> Self {
        WorkLimits {
            transaction: Budget {
                ms: Some(30_000),
                calls: Some(10_000),
            },
            outbound: Budget {
                ms: None,
                calls: None,
            },
            output_bytes: 64 << 20,
        }
    }
}
impl WorkLimits {
    pub(crate) fn is_default(&self) -> bool {
        *self == WorkLimits::default()
    }
    /// A limit of nothing would stop all work.
    pub(crate) fn empty(&self) -> bool {
        self.output_bytes == 0 || self.transaction.empty() || self.outbound.empty()
    }
}
impl Budget {
    fn empty(&self) -> bool {
        self.ms == Some(0) || self.calls == Some(0)
    }
}

/// What one Operation may use, stated by its plugin.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OperationLimits {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub calls: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_bytes: Option<u64>,
}
impl OperationLimits {
    pub(crate) fn is_none(&self) -> bool {
        *self == OperationLimits::default()
    }
    pub(crate) fn empty(&self) -> bool {
        self.output_bytes == Some(0) || self.budget().empty()
    }
    pub(crate) fn budget(&self) -> Budget {
        Budget {
            ms: self.ms,
            calls: self.calls,
        }
    }
}

/// A budget being spent, inside the one it was opened in.
pub(crate) struct Running {
    until: Option<Instant>,
    left: Option<AtomicI64>,
    outer: Option<Arc<Running>>,
}
thread_local!(static NOW: RefCell<Option<Arc<Running>>> = const { RefCell::new(None) });

/// Puts the outer budget back when the work ends.
pub(crate) struct Open(Option<Arc<Running>>);
impl Drop for Open {
    fn drop(&mut self) {
        let outer = self.0.take();
        NOW.with(|n| *n.borrow_mut() = outer);
    }
}

pub(crate) fn current() -> Option<Arc<Running>> {
    NOW.with(|n| n.borrow().clone())
}
/// Go on under a budget that was opened on another thread.
pub(crate) fn go_on(running: Option<Arc<Running>>) -> Open {
    Open(NOW.with(|n| std::mem::replace(&mut *n.borrow_mut(), running)))
}
/// Open a budget inside the present one.
pub(crate) fn open(b: Budget) -> Open {
    let outer = current();
    let mine = b.ms.map(|ms| Instant::now() + Duration::from_millis(ms));
    let until = match (outer.as_ref().and_then(|o| o.until), mine) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    };
    go_on(Some(Arc::new(Running {
        until,
        left: b
            .calls
            .map(|n| AtomicI64::new(i64::try_from(n).unwrap_or(i64::MAX))),
        outer,
    })))
}

/// Refuses once the budget is used up. A plugin that hides the refusal meets it again before the commit.
pub(crate) fn check() -> Result<()> {
    let mut at = current();
    if at
        .as_ref()
        .and_then(|r| r.until)
        .is_some_and(|t| Instant::now() >= t)
    {
        return Err(late());
    }
    while let Some(r) = at {
        if r.left
            .as_ref()
            .is_some_and(|l| l.load(Ordering::SeqCst) < 0)
        {
            return Err(too_much());
        }
        at = r.outer.clone();
    }
    Ok(())
}
/// How long the work of this thread may still take; nothing when it has no end. For a Host that can stop what it waits for.
pub fn left() -> Option<Duration> {
    current()
        .and_then(|r| r.until)
        .map(|t| t.saturating_duration_since(Instant::now()))
}
/// One more call: it counts in every budget it is made in.
pub(crate) fn spend() -> Result<()> {
    let mut at = current();
    while let Some(r) = at {
        if let Some(l) = &r.left {
            l.fetch_sub(1, Ordering::SeqCst);
        }
        at = r.outer.clone();
    }
    check()
}
/// The refusal of work that took too long.
pub fn late() -> Error {
    Error::reason(
        Category::Internal,
        "kernel.timeout",
        "the work took longer than it may",
    )
}
fn too_much() -> Error {
    Error::reason(
        Category::Unsupported,
        "kernel.too_much_work",
        "the work made more calls than it may",
    )
}

pub(crate) fn check_size(out: &Value, most: u64) -> Result<()> {
    struct Count(u64, u64);
    impl std::io::Write for Count {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0 += b.len() as u64;
            if self.0 > self.1 {
                return Err(std::io::ErrorKind::FileTooLarge.into());
            }
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    serde_json::to_writer(Count(0, most), out).map_err(|_| {
        Error::reason(
            Category::Unsupported,
            "kernel.answer_too_large",
            "the answer is larger than it may be",
        )
        .with_params(json!({ "most": most }))
    })
}

/// The network under the budget of whoever asks: no request starts late, and none may last past the end.
pub(crate) struct Timed(pub Arc<dyn Net>);
impl Timed {
    fn within(&self, req: &NetRequest) -> Result<NetRequest> {
        check()?;
        let mut req = req.clone();
        if let Some(until) = current().and_then(|r| r.until) {
            let left = until.saturating_duration_since(Instant::now()).as_millis();
            req.timeout_ms = req.timeout_ms.min((left as u64).max(1));
        }
        Ok(req)
    }
}
impl Net for Timed {
    fn name(&self) -> &str {
        self.0.name()
    }
    fn fetch(&self, req: &NetRequest) -> Result<NetResponse> {
        self.0.fetch(&self.within(req)?)
    }
    fn fetch_stream(
        &self,
        req: &NetRequest,
        on_chunk: &mut dyn FnMut(&[u8]) -> bool,
    ) -> Result<NetResponse> {
        self.0.fetch_stream(&self.within(req)?, on_chunk)
    }
    fn open_socket(&self, req: &NetRequest) -> Result<NetOpened> {
        Ok(match self.0.open_socket(&self.within(req)?)? {
            NetOpened::Open(line) => NetOpened::Open(Box::new(TimedSocket(line))),
            refused => refused,
        })
    }
}

/// A socket under the budget of whoever uses it: past the end nothing is sent, and no wait lasts longer.
struct TimedSocket(Box<dyn NetSocket>);
impl NetSocket for TimedSocket {
    fn send(&mut self, frame: NetFrame) -> Result<()> {
        check()?;
        self.0.send(frame)
    }
    fn receive(&mut self, wait_ms: u64) -> Result<NetHeard> {
        check()?;
        let left = current()
            .and_then(|r| r.until)
            .map(|until| until.saturating_duration_since(Instant::now()).as_millis() as u64);
        self.0.receive(left.map_or(wait_ms, |l| wait_ms.min(l)))
    }
}
