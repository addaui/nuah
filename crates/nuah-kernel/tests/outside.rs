// SPDX-License-Identifier: Apache-2.0
//! The kernel reaches nothing outside itself: files, environment, network and other programs belong to the Host and the Adapters.

use std::path::{Path, PathBuf};

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            sources(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

#[test]
fn the_kernel_opens_no_file_and_reads_no_environment() {
    let mut all = vec![];
    sources(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut all);
    assert!(all.len() > 30, "the sources are where this test looks");
    let mut found = vec![];
    for p in all {
        let text = std::fs::read_to_string(&p).unwrap();
        // what a file's own tests do is not the kernel
        let code = text.split("#[cfg(test)]\nmod ").next().unwrap();
        for (n, line) in code.lines().enumerate() {
            let line = line.split("//").next().unwrap();
            for what in [
                "std::env",
                "env::var",
                "std::fs",
                "fs::",
                "File::",
                "std::process",
                "Command::new",
                "TcpStream",
                "TcpListener",
                "UdpSocket",
                "ToSocketAddrs",
            ] {
                let whole = line
                    .match_indices(what)
                    .any(|(i, _)| !line[..i].ends_with(|c: char| c.is_alphanumeric() || c == '_'));
                if whole {
                    found.push(format!("{}:{}: {what}", p.display(), n + 1));
                }
            }
        }
    }
    assert!(found.is_empty(), "{found:#?}");
}
