// SPDX-License-Identifier: Apache-2.0
//! `nuah-author <check|build|behaviours|rules|rust|typescript> <folder> [--with <manifest.json>]... [--out <file>] [--verify]`

use std::path::PathBuf;
use std::process::ExitCode;

const HELP: &str = "nuah-author <command> <folder of the plugin> [options]

  check         read plugin.yaml or plugin.json and say what is wrong
  build         write the normalized Manifest
  behaviours    write behaviours.json, for the handlers of the reusable Behaviours the plugin chose
  rules         write rules.json, for what decides the rules the plugin wrote
  rust          write typed Rust handlers and import clients
  typescript    write the same as TypeScript types

  --with FILE   the normalized Manifest of a plugin that is imported by name, or that carries an imported contract
  --out FILE    write there instead of to the screen
  --verify      write nothing; fail when the file at --out is not what would be written";

fn run() -> Result<(), Vec<String>> {
    let mut args = std::env::args().skip(1);
    let (mut words, mut with, mut out, mut verify) = (vec![], vec![], None, false);
    while let Some(a) = args.next() {
        let mut value = |what: &str| {
            args.next()
                .map(PathBuf::from)
                .ok_or(vec![format!("{what} needs a file")])
        };
        match a.as_str() {
            "--with" => with.push(value("--with")?),
            "--out" => out = Some(value("--out")?),
            "--verify" => verify = true,
            "-h" | "--help" => {
                println!("{HELP}");
                return Ok(());
            }
            w if w.starts_with('-') => {
                return Err(vec![format!("there is no option {w}\n\n{HELP}")])
            }
            w => words.push(w.to_string()),
        }
    }
    let [command, folder] = &words[..] else {
        return Err(vec![HELP.into()]);
    };
    if ![
        "check",
        "build",
        "behaviours",
        "rules",
        "rust",
        "typescript",
    ]
    .contains(&command.as_str())
    {
        return Err(vec![format!("there is no command {command}\n\n{HELP}")]);
    }
    let built = nuah_author::build(&PathBuf::from(folder))?;
    let known = nuah_author::known(&with)?;
    let one = |e: String| vec![e];
    let text = match command.as_str() {
        "check" => {
            println!(
                "{} {} is complete",
                built.manifest.id, built.manifest.version
            );
            return Ok(());
        }
        "build" => built.json,
        "behaviours" => built
            .behaviours
            .ok_or(vec!["the plugin chose no behaviours".to_string()])?,
        "rules" => built
            .rules
            .ok_or(vec!["the plugin wrote no rules".to_string()])?,
        "rust" => nuah_author::rust::generate(&built.to_write(), &known).map_err(one)?,
        _ => nuah_author::typescript::generate(&built.manifest, &known).map_err(one)?,
    };
    match out {
        None if verify => Err(vec!["--verify needs --out".into()]),
        None => {
            print!("{text}");
            Ok(())
        }
        Some(f) if verify => match std::fs::read_to_string(&f) {
            Ok(have) if have == text => Ok(()),
            _ => Err(vec![format!(
                "{} is out of date; generate it again",
                f.display()
            )]),
        },
        Some(f) => std::fs::write(&f, text).map_err(|e| vec![format!("{}: {e}", f.display())]),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(all) => {
            for e in all {
                eprintln!("{e}");
            }
            ExitCode::FAILURE
        }
    }
}
