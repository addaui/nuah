// SPDX-License-Identifier: Apache-2.0
//! That the judge of plugin writing can be believed (TEST-04; ADR 0276 to 0278). No model is asked anything.

use nuah_verify::authoring::{sum_up, Attempt, Evaluation, Guidance, Task};
use nuah_verify::InProcess;
use std::path::{Path, PathBuf};

fn at(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../conformance")
        .join(rel)
}
fn task(name: &str) -> Task {
    Task::read(&at("authoring").join(name)).unwrap()
}
/// Elsewhere plugins cannot be isolated, so nothing can be judged. Where they must be, `NUAH_REQUIRE_ISOLATION` makes that a failure.
fn unable() -> bool {
    match nuah_worker::Boundary::check() {
        Ok(_) => false,
        Err(e) if std::env::var("NUAH_REQUIRE_ISOLATION").is_ok() => panic!("{e}"),
        Err(e) => {
            eprintln!("NOT TRIED: {e}");
            true
        }
    }
}
struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
/// A folder as a writer leaves it.
fn work(name: &str, solution: &str, cases: Option<&str>) -> Dir {
    let d = Dir(std::env::temp_dir().join(format!("nuah-writer-{name}-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&d.0);
    std::fs::create_dir_all(d.0.join("package")).unwrap();
    for from in ["reference", solution] {
        for f in std::fs::read_dir(at("authoring/discount/solutions").join(from))
            .unwrap()
            .flatten()
        {
            std::fs::copy(f.path(), d.0.join("package").join(f.file_name())).unwrap();
        }
    }
    if let Some(c) = cases {
        std::fs::write(d.0.join("cases.verify.yaml"), c).unwrap();
    }
    d
}
fn cases(steps: &[&str]) -> String {
    let mut s = "verify: 1\nname: mine\npackages: {it: package}\npeople: {ann: [member], bob: [member]}\ncompositions: {alone: {packages: [it]}}\nscenarios:\n".to_string();
    for (n, st) in steps.iter().enumerate() {
        s += &format!("  - {{id: c{n}, rule: mine, promise: mine, in: alone, steps: [{st}]}}\n");
    }
    s
}
const AT_100: &str =
    "{as: ann, call: discount.total, input: {amount: 100}, expect: {output: {total: 90}}}";
const LEAK: &str = "{as: ann, call: discount.note, input: {text: a}, expect: {has: {}}}, {as: bob, call: discount.notes, expect: {output: {texts: []}}}";

#[test]
fn the_judge_accepts_what_is_right_and_refuses_what_is_wrong() {
    if unable() {
        return;
    }
    for t in ["discount", "lower-threshold"] {
        let p = task(t).pilot(&InProcess).unwrap();
        assert!(p.len() >= 4 && p.values().all(|ok| *ok), "{t}: {p:?}");
    }
}

#[test]
fn a_writers_cases_are_worth_what_they_find() {
    if unable() {
        return;
    }
    let t = task("discount");
    let worth = |name: &str, steps: &[&str]| {
        t.judge(
            &work(name, "reference", Some(&cases(steps))).0,
            &InProcess,
            None,
        )
        .unwrap()
        .cases
    };
    let list = |s: &std::collections::BTreeSet<String>| s.iter().cloned().collect::<Vec<_>>();
    let one = worth("one", &[AT_100]);
    assert_eq!(
        (one.valid, list(&one.found), list(&one.missed)),
        (true, vec!["boundary".into()], vec!["privacy".into()])
    );
    // the same case three times finds nothing more
    assert_eq!(worth("thrice", &[AT_100, AT_100, AT_100]), one);
    let both = worth("both", &[AT_100, LEAK]);
    assert_eq!((both.found.len(), both.missed.len()), (2, 0));
    // cases that refuse everything find every fault, and are worth nothing
    let all = worth(
        "all",
        &["{as: ann, call: discount.total, input: {amount: 1}, expect: {output: {total: 7}}}"],
    );
    assert!(
        !all.valid && all.found.is_empty() && all.why.contains("right solution"),
        "{all:?}"
    );
    // cases about something else on this computer are not run
    let other = cases(&[AT_100]).replace("it: package", "it: ../../somewhere");
    let e = t
        .judge(
            &work("other", "reference", Some(&other)).0,
            &InProcess,
            None,
        )
        .unwrap();
    assert!(!e.cases.valid && e.correct);
}

#[test]
fn what_is_held_out_stays_with_the_judge() {
    let docs = at("packages");
    let d = Dir(std::env::temp_dir().join(format!("nuah-hand-out-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&d.0);
    std::fs::create_dir_all(&d.0).unwrap();
    let mut sizes = vec![];
    for g in [Guidance::Full, Guidance::Starter, Guidance::Discovery] {
        let to = d.0.join(format!("{g:?}"));
        let v = task("lower-threshold")
            .hand_out(&to, g, Some(&docs), &at("packages/tally"))
            .unwrap();
        sizes.push(v["read_at_once"]["bytes"].as_u64().unwrap());
        let all = std::process::Command::new("grep")
            .args(["-rlE", "held out|half-way|amount >= 50"])
            .arg(&to)
            .output()
            .unwrap();
        assert!(
            all.stdout.is_empty(),
            "{}",
            String::from_utf8_lossy(&all.stdout)
        );
        assert!(to.join("package/plugin.json").exists() && to.join("BRIEF.txt").exists());
    }
    assert!(sizes[2] < sizes[1] && sizes[1] < sizes[0], "{sizes:?}");
    let none = d.0.join("none");
    assert!(task("discount")
        .hand_out(&none, Guidance::Full, None, &docs)
        .is_err());
}

#[test]
fn a_writer_cannot_change_the_judge() {
    if unable() {
        return;
    }
    let t = task("discount");
    let w = work("tamper", "over-hundred", None);
    // a wrong plugin with its own easier cases, under the names the judge uses
    for f in ["public.verify.yaml", "held-out.verify.yaml", "task.yaml"] {
        std::fs::write(
            w.0.join(f),
            cases(&[
                "{as: ann, call: discount.total, input: {amount: 1}, expect: {output: {total: 1}}}",
            ]),
        )
        .unwrap();
    }
    let e = t.judge(&w.0, &InProcess, None).unwrap();
    assert_eq!(
        (e.correct, e.given.passed(), e.independent_failures()),
        (false, true, vec!["boundary"])
    );
    // nothing handed in is a wrong answer, not a broken judge
    std::fs::remove_dir_all(w.0.join("package")).unwrap();
    assert!(!t.judge(&w.0, &InProcess, None).unwrap().correct);
    #[cfg(unix)]
    {
        // nor is a link to something of the judge's
        std::os::unix::fs::symlink(
            at("authoring/discount/solutions/reference"),
            w.0.join("package"),
        )
        .unwrap();
        let r = t.judge(&w.0, &InProcess, None);
        assert!(r.is_err() || !r.unwrap().correct);
    }
}

#[test]
fn attempts_are_summed_up_within_their_budget() {
    if unable() {
        return;
    }
    let t = task("discount");
    let tried = |name: &str, solution: &str, number: u32, minutes: f64| -> Evaluation {
        let a = Attempt {
            number,
            model: "nobody-1.0".into(),
            tools: vec!["editor".into()],
            guidance: Guidance::Starter,
            context_tokens: 100,
            written_tokens: 10,
            minutes,
            cost_usd: 0.5,
        };
        t.judge(&work(name, solution, None).0, &InProcess, Some(a))
            .unwrap()
    };
    let (bad, good) = (
        tried("a1", "everyone-sees", 1, 5.0),
        tried("a2", "reference", 2, 5.0),
    );
    let s = sum_up(&[bad.clone(), good.clone()]).unwrap();
    assert_eq!(
        (&s["first_correct"], &s["context_tokens"], &s["cost_usd"]),
        (&2.into(), &200.into(), &1.0.into()),
        "{s:#}"
    );
    assert_eq!(
        s["independent_failures"],
        serde_json::json!([["private"], []])
    );
    // right, but too late
    let s = sum_up(&[bad, tried("a3", "reference", 2, 90.0)]).unwrap();
    assert!(
        s["first_correct"].is_null() && s["correct_after_the_budget"] == true,
        "{s:#}"
    );
    assert!(sum_up(&[good]).is_err(), "the first attempt is missing");
}
