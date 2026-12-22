// SPDX-License-Identifier: Apache-2.0
//! Reads the declaration file and what it includes. YAML is only another way to write the JSON model: string keys, JSON's own scalars, and
//! every other plain word is text (`2026-12-22` and `yes` too). Whatever could make a file mean something other than what it shows is
//! refused: a key written twice, anchors, aliases, merges, tags, several documents. Nothing is interpolated.

use saphyr_parser::{Event, Parser, ScalarStyle};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub struct Source {
    pub value: Value,
    /// JSON pointer -> file and line.
    places: BTreeMap<String, (String, usize)>,
}

impl Source {
    /// `what`, with where the closest known parent of `pointer` stands.
    pub fn at(&self, pointer: &str, what: &str) -> String {
        let mut p = pointer;
        loop {
            if let Some((file, line)) = self.places.get(p) {
                return format!("{file}:{line}: {what}");
            }
            match p.rfind('/') {
                Some(n) => p = &p[..n],
                None => return what.into(),
            }
        }
    }

    /// `what`, with the place of the longest declared name it mentions.
    pub fn near(&self, what: &str) -> String {
        let words: Vec<&str> = what
            .split(|c: char| c.is_whitespace() || ",():;`\"".contains(c))
            .collect();
        let hit = self
            .places
            .keys()
            .filter(|p| p.matches('/').count() == 2)
            .filter_map(|p| {
                Some((
                    p,
                    p.rsplit('/').next()?.replace("~1", "/").replace("~0", "~"),
                ))
            })
            .filter(|(_, name)| words.contains(&name.as_str()))
            .max_by_key(|(_, name)| name.len());
        self.at(hit.map_or("", |(p, _)| p), what)
    }
}

const LIMIT: u64 = 1024 * 1024;

/// The one declaration in `dir`, with its includes.
pub fn read(dir: &Path) -> Result<Source, Vec<String>> {
    let one = |e: String| vec![e];
    let root = dir
        .canonicalize()
        .map_err(|e| one(format!("{}: {e}", dir.display())))?;
    let found: Vec<&str> = ["plugin.yaml", "plugin.json"]
        .into_iter()
        .filter(|f| root.join(f).exists())
        .collect();
    let [file] = found[..] else {
        return Err(one(if found.is_empty() {
            format!("{}: there is no plugin.yaml or plugin.json", dir.display())
        } else {
            "there are both plugin.yaml and plugin.json; a plugin has one declaration".into()
        }));
    };
    let mut out = Source {
        value: Value::Object(Map::new()),
        places: BTreeMap::new(),
    };
    include(&root, file, &mut vec![], &mut out).map_err(one)?;
    Ok(out)
}

fn include(
    root: &Path,
    file: &str,
    open: &mut Vec<PathBuf>,
    out: &mut Source,
) -> Result<(), String> {
    let rel = Path::new(file);
    let plain = rel
        .components()
        .all(|c| matches!(c, std::path::Component::Normal(_)));
    if !plain || file.contains('\\') {
        return Err(format!(
            "{file}: an included file is named by its path inside the plugin's folder"
        ));
    }
    // a link that leads out of the folder shows here
    let path = root
        .join(rel)
        .canonicalize()
        .map_err(|e| format!("{file}: {e}"))?;
    if !path.starts_with(root) {
        return Err(format!("{file}: leads out of the plugin's folder"));
    }
    if open.contains(&path) {
        return Err(format!("{file}: includes itself"));
    }
    let size = std::fs::metadata(&path).map_err(|e| format!("{file}: {e}"))?;
    if !size.is_file() || size.len() > LIMIT {
        return Err(format!("{file}: not a file, or larger than 1 MB"));
    }
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{file}: {e}"))?;
    let (mut value, places) = parse(file, &text)?;
    let part = value
        .as_object_mut()
        .ok_or_else(|| format!("{file}: a declaration is a list of fields"))?;
    let more = part.remove("include");
    open.push(path);
    let into = out.value.as_object_mut().expect("starts as an object");
    out.places.entry(String::new()).or_insert((file.into(), 1));
    let mut moved: BTreeMap<String, usize> = BTreeMap::new();
    for (key, v) in std::mem::take(part) {
        match (into.get_mut(&key), v) {
            (None, v) => {
                into.insert(key, v);
            }
            (Some(Value::Object(have)), Value::Object(new)) => {
                for (k, v) in new {
                    if have.contains_key(&k) {
                        return Err(format!("{file}: {key} already has {k}, from another file"));
                    }
                    have.insert(k, v);
                }
            }
            (Some(Value::Array(have)), Value::Array(mut new)) => {
                moved.insert(key, have.len());
                have.append(&mut new);
            }
            _ => return Err(format!("{file}: {key} is already given in another file")),
        }
    }
    for (p, line) in places {
        // a list that was added to another keeps its places
        let mut parts: Vec<String> = p.split('/').map(String::from).collect();
        if let (Some(by), Some(n)) = (
            parts.get(1).and_then(|k| moved.get(k)),
            parts.get(2).and_then(|n| n.parse::<usize>().ok()),
        ) {
            parts[2] = (n + by).to_string();
        }
        out.places
            .entry(parts.join("/"))
            .or_insert((file.into(), line));
    }
    let files = match more {
        None => vec![],
        Some(Value::Array(a)) if a.iter().all(Value::is_string) => a,
        Some(_) => return Err(format!("{file}: `include` is a list of files")),
    };
    for f in files {
        include(root, f.as_str().unwrap_or(""), open, out)?;
    }
    open.pop();
    Ok(())
}

type Parsed = (Value, Vec<(String, usize)>);

pub fn parse(file: &str, text: &str) -> Result<Parsed, String> {
    if file.ends_with(".json") {
        let v = nuah_kernel::strict_json(text).map_err(|e| format!("{file}: {e}"))?;
        // the places are a help, not a need
        let places = yaml(file, text).map(|(_, p)| p).unwrap_or_default();
        return Ok((v, places));
    }
    yaml(file, text)
}

enum Open {
    Map(Map<String, Value>, Option<String>),
    List(Vec<Value>),
}

fn yaml(file: &str, text: &str) -> Result<Parsed, String> {
    let mut stack: Vec<Open> = vec![];
    let mut places = vec![];
    let mut path: Vec<String> = vec![];
    let mut done: Option<Value> = None;
    for event in Parser::new_from_str(text) {
        let (event, span) = event.map_err(|e| format!("{file}: {e}"))?;
        let line = span.start.line();
        let no = |what: &str| Err(format!("{file}:{line}: {what}"));
        let marked = |anchor: usize, tag: bool| {
            match (anchor, tag) {
            (0, false) => Ok(()),
            (0, true) => Err(format!("{file}:{line}: tags (`!`) are not used here")),
            _ => Err(format!("{file}:{line}: anchors (`&`) are not used here; write the value where it is needed")),
        }
        };
        let finished = match event {
            Event::Alias(_) => {
                return no("aliases (`*`) are not used here; write the value where it is needed")
            }
            Event::DocumentStart(_) if done.is_some() => return no("a file holds one document"),
            Event::MappingStart(a, t) => {
                marked(a, t.is_some())?;
                if let Some(Open::Map(_, None)) = stack.last() {
                    return no("a key is plain text");
                }
                places.push((pointer(&path), line));
                stack.push(Open::Map(Map::new(), None));
                None
            }
            Event::SequenceStart(a, t) => {
                marked(a, t.is_some())?;
                if let Some(Open::Map(_, None)) = stack.last() {
                    return no("a key is plain text");
                }
                places.push((pointer(&path), line));
                stack.push(Open::List(vec![]));
                path.push("0".into());
                None
            }
            Event::MappingEnd => match stack.pop() {
                Some(Open::Map(m, _)) => Some(Value::Object(m)),
                _ => return no("cannot be read"),
            },
            Event::SequenceEnd => match stack.pop() {
                Some(Open::List(l)) => {
                    path.pop();
                    Some(Value::Array(l))
                }
                _ => return no("cannot be read"),
            },
            Event::Scalar(text, style, a, t) => {
                marked(a, t.is_some())?;
                if let Some(Open::Map(m, key @ None)) = stack.last_mut() {
                    if text == "<<" {
                        return no("merges (`<<`) are not used here");
                    }
                    if m.contains_key(text.as_ref()) {
                        return Err(format!("{file}:{line}: {text:?} is written twice"));
                    }
                    path.push(text.to_string());
                    places.push((pointer(&path), line));
                    *key = Some(text.to_string());
                    None
                } else {
                    Some(if style == ScalarStyle::Plain {
                        plain(&text).ok_or_else(|| {
                            format!(
                                "{file}:{line}: nothing is written here; write null, \"\" or {{}}"
                            )
                        })?
                    } else {
                        Value::String(text.into())
                    })
                }
            }
            _ => None,
        };
        let Some(v) = finished else { continue };
        match stack.last_mut() {
            None => done = Some(v),
            Some(Open::List(l)) => {
                l.push(v);
                if let Some(last) = path.last_mut() {
                    *last = l.len().to_string();
                }
            }
            Some(Open::Map(m, key)) => {
                path.pop();
                m.insert(key.take().unwrap_or_default(), v);
            }
        }
    }
    let v = done.ok_or_else(|| format!("{file}: is empty"))?;
    Ok((v, places))
}

fn pointer(path: &[String]) -> String {
    path.iter()
        .map(|p| format!("/{}", p.replace('~', "~0").replace('/', "~1")))
        .collect()
}

/// JSON's own words and numbers, or text.
fn plain(s: &str) -> Option<Value> {
    if s.is_empty() {
        return None;
    }
    Some(match serde_json::from_str::<Value>(s) {
        Ok(v @ (Value::Null | Value::Bool(_) | Value::Number(_))) => v,
        _ => Value::String(s.into()),
    })
}
