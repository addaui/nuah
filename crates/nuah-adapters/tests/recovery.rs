// SPDX-License-Identifier: Apache-2.0
//! What is left when a backup is bad, or when reading it is cut off, on each database (DATA-06).
#[path = "common/pg.rs"]
mod pg;
use nuah_adapters::transfer::{export_backup, import_verified, measure, verify, Backup};
use nuah_adapters::*;
use nuah_kernel::*;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;

/// More documents than one page holds, each kind of number a document can hold, a deleted one, and a log whose first records are gone.
fn source() -> MemoryDb {
    let db = MemoryDb::new();
    db.write(&mut |w| {
        for i in 0..1500 {
            w.put(
                "c",
                &format!("d{i:05}"),
                "t",
                json!({"i": i, "text": "x".repeat(200)}),
                Expect::Any,
                7,
            )?;
        }
        w.delete("c", "d00005", Expect::Any, 8)?;
        for at in 0..9 {
            w.append_change(record(at))?;
        }
        w.prune_changes(4)
    })
    .unwrap();
    db
}
fn record(at: u64) -> ChangeRecord {
    serde_json::from_value(json!({"seq": 0, "at": at, "actor": "a", "request": "r", "operation": "op", "docs": [], "events": []})).unwrap()
}
fn file(db: &dyn Db) -> (Vec<u8>, Backup) {
    let mut f = vec![];
    let b = export_backup(db, &mut f).unwrap();
    assert_eq!(verify(&mut &f[..]).unwrap(), b);
    (f, b)
}
fn empty(db: &dyn Db) -> bool {
    let mut is = false;
    db.read(&mut |r| {
        is = r.scan("", "", 1)?.is_empty() && r.latest_change()? == 0;
        Ok(())
    })
    .unwrap();
    is
}
/// The same file with its lines changed and a checksum that is right again: damage a checksum does not show.
fn rewritten(f: &[u8], change: impl Fn(&mut Vec<String>)) -> Vec<u8> {
    use sha2::{Digest, Sha256};
    let mut lines: Vec<String> = f.lines().map(|l| l.unwrap()).collect();
    let mut end: Value = serde_json::from_str(&lines.pop().unwrap()).unwrap();
    change(&mut lines);
    let docs = lines.iter().filter(|l| l.starts_with("{\"doc\"")).count();
    let text = lines.join("\n") + "\n";
    end["end"]["docs"] = json!(docs);
    end["end"]["collections"] = json!({ "c": docs });
    end["end"]["sha256"] = json!(format!("{:x}", Sha256::digest(text.as_bytes())));
    format!("{text}{end}\n").into_bytes()
}

/// `fresh` gives a new empty database each time.
fn bad_files_leave_nothing(fresh: &dyn Fn() -> Box<dyn Db>) {
    let from = source();
    let before = measure(&from, 1).unwrap();
    let (good, b) = file(&from);
    let mut flipped = good.clone();
    let middle = good.len() / 2;
    flipped[middle] = if flipped[middle] == b'x' { b'y' } else { b'x' };
    let twice = rewritten(&good, |l| {
        let again = l[1200].clone();
        l.insert(1201, again);
    });
    let other = {
        let db = source();
        db.write(&mut |w| {
            w.put("c", "d00001", "t", json!({"i": "other"}), Expect::Any, 9)
                .map(|_| ())
        })
        .unwrap();
        file(&db).0
    };
    let cases: [(&str, Vec<u8>); 5] = [
        ("cut off in the last line", good[..good.len() - 9].to_vec()),
        (
            "without its last line",
            good[..good.len() - 2]
                .rsplitn(2, |c| *c == b'\n')
                .nth(1)
                .unwrap()
                .to_vec(),
        ),
        ("one letter changed", flipped),
        ("one document twice", twice),
        ("another whole backup", other),
    ];
    for (what, f) in &cases {
        let db = fresh();
        assert!(import_verified(&*db, &mut &f[..], &b).is_err(), "{what}");
        assert!(empty(&*db), "{what}: something was left");
        // and the database is still good for the right file
        assert!(
            import_verified(&*db, &mut &good[..], &b).unwrap().identical,
            "{what}"
        );
        assert_eq!(measure(&*db, b.taken_at).unwrap(), b);
        // the numbers of the log go on
        db.write(&mut |w| w.append_change(record(1)).map(|n| assert_eq!(n, 10)))
            .unwrap();
    }
    assert_eq!(
        measure(&from, 1).unwrap(),
        before,
        "the original is as it was"
    );
}

/// Numbers one database writes in another way than the next. Their value must come through; a changed one must not.
fn numbers_keep_their_value(to: &dyn Db, to_changed: &dyn Db, identical: bool) {
    let from = MemoryDb::new();
    let n = json!([
        1.0,
        1e16,
        1e19,
        1e25,
        1e300,
        0.1,
        5e-324,
        -2.5e-7,
        1.7976931348623157e308,
        u64::MAX,
        i64::MIN,
        0,
        -1e16
    ]);
    from.write(&mut |w| {
        w.put("c", "n", "t", json!({"n": n}), Expect::Any, 1)
            .map(|_| ())
    })
    .unwrap();
    let (f, b) = file(&from);
    let r = import_verified(to, &mut &f[..], &b).unwrap();
    assert_eq!(r.identical, identical);
    let mut back = Value::Null;
    to.read(&mut |r| {
        back = r.get("c", "n")?.unwrap().body["n"].clone();
        Ok(())
    })
    .unwrap();
    for (a, b) in n.as_array().unwrap().iter().zip(back.as_array().unwrap()) {
        assert!(a == b || a.as_f64() == b.as_f64(), "{a} came back as {b}");
    }
    // what came out of it goes round again
    let (f, b) = file(to);
    let again = MemoryDb::new();
    assert!(import_verified(&again, &mut &f[..], &b).unwrap().identical);
    // a number that is really another one is not let through
    let f = rewritten(&f, |l| l[1] = l[1].replace("0.1,", "0.10000000000000002,"));
    assert!(import_verified(to_changed, &mut &f[..], &b).is_err());
    assert!(empty(to_changed));
}

fn an_empty_log_keeps_its_number(to: &dyn Db) {
    let from = source();
    from.write(&mut |w| w.prune_changes(0)).unwrap();
    let (f, b) = file(&from);
    assert_eq!(b.changes, 0);
    import_verified(to, &mut &f[..], &b).unwrap();
    to.write(&mut |w| w.append_change(record(1)).map(|n| assert_eq!(n, 10)))
        .unwrap();
}

/// Hands out the file, and stops for good after `left` bytes.
struct Stops<'a>(&'a [u8], usize);
impl Read for Stops<'_> {
    fn read(&mut self, to: &mut [u8]) -> std::io::Result<usize> {
        if self.1 == 0 {
            println!("half way");
            std::thread::sleep(std::time::Duration::from_secs(60));
        }
        let n = to.len().min(self.1).min(self.0.len());
        to[..n].copy_from_slice(&self.0[..n]);
        (self.0, self.1) = (&self.0[n..], self.1 - n);
        Ok(n)
    }
}
/// The other half of the test below: run by it, in a process of its own.
#[test]
fn reads_half_a_backup_when_asked_to() {
    let Ok(what) = std::env::var("NUAH_TEST_HALF_IMPORT") else {
        return;
    };
    let db: Box<dyn Db> = match what.strip_prefix("pg:") {
        Some(schema) => Box::new(PgDb::open(&pg::url(), Some(schema), 1).unwrap()),
        None => Box::new(SqliteDb::open(&what).unwrap()),
    };
    let (f, b) = file(&source());
    let half = f.len() * 2 / 3;
    let _ = import_verified(&*db, &mut BufReader::new(Stops(&f, half)), &b);
}
fn killed_while_it_reads(what: &str) {
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "reads_half_a_backup_when_asked_to",
            "--exact",
            "--nocapture",
        ])
        .env("NUAH_TEST_HALF_IMPORT", what)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let out = BufReader::new(child.stdout.take().unwrap());
    let reached = out
        .lines()
        .map_while(|l| l.ok())
        .any(|l| l.contains("half way"));
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(reached, "it never got half way");
}
fn after_the_kill(open: &dyn Fn() -> Box<dyn Db>) {
    let db = open();
    assert!(empty(&*db), "half a backup was left");
    let (f, b) = file(&source());
    assert!(import_verified(&*db, &mut &f[..], &b).unwrap().identical);
    drop(db);
    assert_eq!(
        measure(&*open(), b.taken_at).unwrap(),
        b,
        "after another start"
    );
}

struct Folder(PathBuf);
impl Folder {
    fn new(name: &str) -> Folder {
        let p = std::env::temp_dir().join(format!("nuah-recovery-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Folder(p)
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn memory() {
    let new = || Box::new(MemoryDb::new()) as Box<dyn Db>;
    bad_files_leave_nothing(&new);
    numbers_keep_their_value(&*new(), &*new(), true);
    an_empty_log_keeps_its_number(&*new());
}
#[test]
fn sqlite() {
    let d = Folder::new("sqlite");
    let n = std::cell::Cell::new(0);
    let new = || {
        n.set(n.get() + 1);
        Box::new(SqliteDb::open(d.0.join(format!("{}.db", n.get())).to_str().unwrap()).unwrap())
            as Box<dyn Db>
    };
    bad_files_leave_nothing(&new);
    numbers_keep_their_value(&*new(), &*new(), true);
    an_empty_log_keeps_its_number(&*new());
}
#[test]
fn sqlite_killed_while_it_reads() {
    let d = Folder::new("killed");
    let at = d.0.join("k.db").to_string_lossy().to_string();
    killed_while_it_reads(&at);
    after_the_kill(&|| Box::new(SqliteDb::open(&at).unwrap()));
}
#[test]
#[ignore = "needs a PostgreSQL server"]
fn postgres() {
    let schemas: Vec<_> = (0..8).map(|_| pg::Schema::new()).collect();
    let n = std::cell::Cell::new(0);
    let new = || {
        n.set(n.get() + 1);
        Box::new(schemas[n.get() - 1].open(1).unwrap()) as Box<dyn Db>
    };
    bad_files_leave_nothing(&new);
    numbers_keep_their_value(&*new(), &*new(), false);
    an_empty_log_keeps_its_number(&*new());
}
#[test]
#[ignore = "needs a PostgreSQL server"]
fn postgres_killed_while_it_reads() {
    let s = pg::Schema::new();
    killed_while_it_reads(&format!("pg:{}", s.0));
    // the server needs a moment to see that the program is gone
    let open = || {
        for _ in 0..100 {
            if let Ok(db) = s.open(1) {
                return Box::new(db) as Box<dyn Db>;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        panic!("the database stayed taken")
    };
    after_the_kill(&open);
}

#[test]
fn a_database_that_stores_another_value_than_it_was_given_gets_nothing() {
    let d = Folder::new("alters");
    let path = d.0.join("alters.db");
    let db = SqliteDb::open(path.to_str().unwrap()).unwrap();
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch("CREATE TRIGGER alters AFTER INSERT ON docs WHEN new.id = 'd00700' BEGIN UPDATE docs SET body = json_set(body, '$.i', 701) WHERE collection = new.collection AND id = new.id; END;")
        .unwrap();
    let (f, b) = file(&source());
    let e = import_verified(&db, &mut &f[..], &b).unwrap_err();
    assert!(e.message.contains("staged data differs"), "{e:?}");
    assert!(empty(&db));
}
