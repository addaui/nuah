// SPDX-License-Identifier: Apache-2.0
//! The product over HTTP, as a program of its own with its database on disk: how much it takes for a while, what happens above that, how it
//! comes back, and what a crash loses.

use crate::judge::{climb, judge, Goals, Stretch};
use crate::load::{closed, open, Caller};
use crate::product::*;
use nuah_kernel::Core;
use nuah_verify::{Link, Person};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// How long and how far. Everything ends by itself.
#[derive(Debug, Clone)]
pub struct Plan {
    pub goals: Goals,
    pub rates: Vec<f64>,
    pub step: Duration,
    pub sustained: Duration,
    pub repeats: usize,
    /// Connections, so at most this many calls are at the server at once.
    pub connections: usize,
}
impl Default for Plan {
    fn default() -> Self {
        Plan {
            goals: Goals::default(),
            rates: (0..16).map(|n| 100.0 * 1.6f64.powi(n)).collect(),
            step: Duration::from_millis(1500),
            sustained: Duration::from_secs(5),
            repeats: 2,
            connections: 64,
        }
    }
}

/// The arguments this program gives itself to be the server.
pub const SERVE: &str = "serve-for-load";
/// Serve until the input closes.
pub fn serve(args: &[String]) -> Result<(), String> {
    let [db, most] = args else {
        return Err("a database, and how many calls at once".into());
    };
    let most = most.parse().map_err(|_| "how many calls at once")?;
    let mut token = String::new();
    std::io::stdin()
        .read_line(&mut token)
        .map_err(|e| e.to_string())?;
    let l = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    let port = l.local_addr().map_err(|e| e.to_string())?.port();
    let d = distribution(Some(Path::new(db)), token.trim(), Some(l), most);
    let core = Core::start(&d).map_err(|p| {
        p.iter()
            .map(|p| p.message.as_str())
            .collect::<Vec<_>>()
            .join("; ")
    })?;
    let services = core.start_services().map_err(|e| e.message)?;
    println!("ready {port}");
    let _ = std::io::stdin().read_to_end(&mut vec![]);
    services.stop();
    Ok(())
}

pub(crate) struct Server {
    pub(crate) child: Child,
    pub(crate) port: u16,
    pub(crate) ready_ms: f64,
}
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Server {
    /// `Err` holds what it said when it did not start.
    pub(crate) fn start(
        program: &Path,
        db: &Path,
        token: &str,
        most: usize,
    ) -> Result<Server, String> {
        let at = Instant::now();
        let mut child = Command::new(program)
            .arg(SERVE)
            .arg(db)
            .arg(most.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        if let Some(i) = child.stdin.as_mut() {
            writeln!(i, "{token}").map_err(|e| e.to_string())?;
        }
        let mut line = String::new();
        if let Some(o) = child.stdout.take() {
            let _ = BufReader::new(o).read_line(&mut line);
        }
        let port = line.trim().strip_prefix("ready ");
        let mut s = Server {
            child,
            port: port.and_then(|p| p.parse().ok()).unwrap_or(0),
            ready_ms: 0.0,
        };
        if s.port == 0 {
            let mut said = String::new();
            if let Some(mut e) = s.child.stderr.take() {
                let _ = e.read_to_string(&mut said);
            }
            return Err(said.trim().into());
        }
        let ann = &people(token)["ann"];
        let end = at + Duration::from_secs(20);
        while Link::new(s.port)
            .call(&call(ann, "notes.allowed", &json!({})))
            .is_err()
        {
            if Instant::now() > end {
                return Err("it did not answer".into());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        s.ready_ms = at.elapsed().as_secs_f64() * 1000.0;
        Ok(s)
    }
    pub(crate) fn callers<'a>(
        &self,
        n: usize,
        ann: &'a Person,
        ids: &'a [String],
    ) -> Vec<Caller<'a>> {
        (0..n)
            .map(|_| -> Caller<'a> {
                let link = Link::new(self.port);
                Box::new(move |n| {
                    let (op, input) = mixed(n, ids);
                    ask(&link, ann, op, &input).map(|_| ())
                })
            })
            .collect()
    }
}
pub(crate) fn ask(link: &Link, ann: &Person, op: &str, input: &Value) -> Result<Value, String> {
    link.call(&call(ann, op, input))?
        .map(|r| r.output)
        .map_err(|e| e.message)
}

/// What the generator reaches against a program that answers at once and does nothing.
pub(crate) fn generator_most(
    connections: usize,
    ann: &Person,
    length: Duration,
) -> Result<f64, String> {
    let l = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    let port = l.local_addr().map_err(|e| e.to_string())?.port();
    std::thread::spawn(move || {
        for s in l.incoming().take(connections).flatten() {
            std::thread::spawn(move || nothing(s));
        }
    });
    let ids = vec!["0".repeat(32)];
    let list = (0..connections)
        .map(|_| -> Caller {
            let (link, ids) = (Link::new(port), &ids);
            Box::new(move |n| {
                let (op, input) = mixed(n, ids);
                ask(&link, ann, op, &input).map(|_| ())
            })
        })
        .collect();
    let (rate, _, failed) = closed(length, list);
    match failed {
        0 => Ok(rate),
        n => Err(format!(
            "{n} calls failed against a program that does nothing"
        )),
    }
}
fn nothing(s: TcpStream) -> Option<()> {
    let _ = s.set_nodelay(true);
    let mut r = BufReader::new(s);
    let body = r#"{"ok":true,"output":{},"replayed":false}"#;
    let answer = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    loop {
        let mut length = 0;
        loop {
            let mut l = String::new();
            if r.read_line(&mut l).ok()? == 0 {
                return None;
            }
            if l == "\r\n" {
                break;
            }
            if let Some(n) = l.strip_prefix("Content-Length: ") {
                length = n.trim().parse().ok()?;
            }
        }
        r.read_exact(&mut vec![0; length]).ok()?;
        r.get_mut().write_all(answer.as_bytes()).ok()?;
    }
}

/// `program`: this very program, which serves when it is started with [`SERVE`].
pub fn product(program: PathBuf, dir: &Path, plan: &Plan) -> Result<Value, String> {
    let (db, token) = (dir.join("product.db"), token());
    let ann = &people(&token)["ann"];
    let mut server = Server::start(&program, &db, &token, CALLS_AT_ONCE)?;
    let first_ms = server.ready_ms;
    let link = Link::new(server.port);
    let text = "x".repeat(TEXT);
    let mut ids = vec![];
    for _ in 0..NOTES {
        let (op, input) = write(&text);
        ids.push(
            ask(&link, ann, op, &input)?["id"]
                .as_str()
                .unwrap_or("")
                .to_string(),
        );
    }
    // two programs on one database would each think it is theirs
    let second = match Server::start(&program, &db, &token, CALLS_AT_ONCE) {
        Ok(_) => return Err("a second program started on the same database".into()),
        Err(why) => why,
    };

    let most = generator_most(plan.connections, ann, plan.step)?;
    let mut stretches: Vec<Stretch> = vec![];
    let mut run = |server: &Server, what, rate: f64, length| {
        let callers = server.callers(plan.connections, ann, &ids);
        let mut s = open(what, rate, length, callers, server.child.id());
        s.is = judge(&s, &plan.goals, most);
        stretches.push(s);
        stretches[stretches.len() - 1].clone()
    };
    // connections, caches and the database's first pages are not what is asked
    run(&server, "warming up", plan.rates[0], plan.step);
    let (highest, next) = climb(&plan.rates, plan.repeats, |rate, again| match again {
        false => run(&server, "step", rate, plan.step).is,
        true => run(&server, "sustained", rate, plan.sustained).is,
    });
    let mut around = json!(null);
    if let Some(rate) = highest {
        run(&server, "spike of three times", rate * 3.0, plan.step / 2);
        let (at, mut back) = (Instant::now(), None);
        let calm = rate / 2.0;
        while back.is_none() && at.elapsed() < Duration::from_secs(10) {
            let s = run(&server, "after the spike", calm, Duration::from_millis(250));
            back = (s.is == "met").then(|| at.elapsed().as_secs_f64() * 1000.0);
        }
        let over = run(&server, "overload of twice", rate * 2.0, plan.sustained / 2);
        let after = run(&server, "after the overload", calm, plan.step);
        around = json!({"well_again_after_a_spike_within_ms": back, "overload": {"failed": over.failed, "waiting_half_way": over.waiting_half_way, "waiting_at_the_end": over.waiting_at_the_end, "p99_ms": over.p99_ms},
            "after_the_overload": after.is});
    }

    // killed in the middle of writing: what was answered must be there
    let n = |link: &Link| {
        Ok::<_, String>(
            ask(link, ann, "notes.count", &json!({}))?["n"]
                .as_u64()
                .unwrap_or(0),
        )
    };
    let before = n(&link)?;
    let (port, answered) = (server.port, std::sync::atomic::AtomicU64::new(0));
    let restarted = std::thread::scope(|s| {
        for _ in 0..8 {
            let (answered, text) = (&answered, &text);
            s.spawn(move || {
                let (link, (op, input)) = (Link::new(port), write(text));
                while ask(&link, ann, op, &input).is_ok() {
                    answered.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
            });
        }
        std::thread::sleep(plan.step / 3);
        let _ = server.child.kill();
        let _ = server.child.wait();
        Server::start(&program, &db, &token, CALLS_AT_ONCE)
    })?;
    let (there, answered) = (n(&Link::new(restarted.port))?, answered.into_inner());
    server = restarted;
    let lost = (before + answered).saturating_sub(there);
    Ok(json!({
        "goals": plan.goals, "connections": plan.connections,
        "mix": {"reads_of_ten": READS_OF_TEN, "text_bytes": TEXT, "notes_at_the_start": NOTES, "arrivals": "evenly spaced"},
        "generator_reaches_per_second": most.round(),
        "highest_that_held_per_second": highest, "next": next.map(|(rate, is)| json!({"per_second": rate, "is": is})),
        "spike_and_overload": around,
        "start_ms": first_ms,
        "killed_while_writing": {"answered_writes": answered, "lost": lost, "kept_without_an_answer": there.saturating_sub(before + answered), "answers_again_after_ms": server.ready_ms, "notes": there},
        "second_program_on_the_database": second,
        "stretches": stretches,
    }))
}
