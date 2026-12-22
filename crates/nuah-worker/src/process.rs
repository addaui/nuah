// SPDX-License-Identifier: Apache-2.0
//! One process of a guest: lines of JSON in and out, each with a limit on its length and on the time to wait for it. Dropping it ends it.

use serde_json::Value;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::Child;
use std::sync::mpsc::{channel, sync_channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The longest message, in bytes. A guest that writes more without ending the line is stopped.
pub const LONGEST: usize = 16 << 20;
const SAID: usize = 2000;

pub enum Lost {
    /// The time was up.
    Late,
    /// It ended, or wrote something that is no message.
    Broken(String),
}

pub struct Process {
    child: Child,
    to: Sender<String>,
    from: Receiver<Result<Value, String>>,
    said: Arc<Mutex<Vec<u8>>>,
}

impl Process {
    pub fn new(mut child: Child) -> Result<Process, String> {
        let (Some(mut stdin), Some(stdout), Some(mut stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err("the process has no pipes".into());
        };
        // writing has a thread of its own: a guest that does not read must not hold up whoever talks to it
        let (to, lines) = channel::<String>();
        let writer = move || {
            for l in lines {
                if stdin
                    .write_all(l.as_bytes())
                    .and_then(|_| stdin.flush())
                    .is_err()
                {
                    break;
                }
            }
        };
        let (out, from) = sync_channel(4);
        let reader = move || {
            let mut r = BufReader::new(stdout);
            loop {
                let mut line = vec![];
                let read = r
                    .by_ref()
                    .take(LONGEST as u64 + 1)
                    .read_until(b'\n', &mut line);
                let message = match read {
                    Err(_) | Ok(0) => break,
                    Ok(_) if line.last() != Some(&b'\n') => {
                        Err("a message is too long or cut off".to_string())
                    }
                    Ok(_) => std::str::from_utf8(&line)
                        .map_err(|e| e.to_string())
                        .and_then(|l| nuah_kernel::strict_json(l).map_err(|e| e.to_string())),
                };
                let bad = message.is_err();
                if out.send(message).is_err() || bad {
                    break;
                }
            }
        };
        let said = Arc::new(Mutex::new(vec![]));
        let keep = said.clone();
        let listener = move || {
            let mut buf = [0u8; 1024];
            while let Ok(n @ 1..) = stderr.read(&mut buf) {
                let mut s = keep.lock().unwrap_or_else(|e| e.into_inner());
                s.extend_from_slice(&buf[..n]);
                let over = s.len().saturating_sub(SAID);
                s.drain(..over);
            }
        };
        let threads: [(&str, Box<dyn FnOnce() + Send>); 3] = [
            ("nuah-guest-in", Box::new(writer)),
            ("nuah-guest-out", Box::new(reader)),
            ("nuah-guest-err", Box::new(listener)),
        ];
        let me = Process {
            child,
            to,
            from,
            said,
        };
        for (name, f) in threads {
            std::thread::Builder::new()
                .name(name.into())
                .spawn(f)
                .map_err(|e| format!("cannot start a thread: {e}"))?;
        }
        Ok(me)
    }
    pub fn send(&self, m: &Value) -> Result<(), Lost> {
        self.to
            .send(format!("{m}\n"))
            .map_err(|_| Lost::Broken("it stopped reading".into()))
    }
    pub fn receive(&self, until: Option<Instant>) -> Result<Value, Lost> {
        let ended = || Lost::Broken("it ended".into());
        let got = match until {
            None => self.from.recv().map_err(|_| ended())?,
            Some(t) => match self
                .from
                .recv_timeout(t.saturating_duration_since(Instant::now()))
            {
                Ok(m) => m,
                Err(RecvTimeoutError::Timeout) => return Err(Lost::Late),
                Err(RecvTimeoutError::Disconnected) => return Err(ended()),
            },
        };
        got.map_err(|e| Lost::Broken(format!("it wrote something that is no message: {e}")))
    }
    /// The end of what it wrote to its error output.
    pub fn said(&self) -> String {
        // what it wrote just before it ended may still be on its way
        std::thread::sleep(Duration::from_millis(20));
        let s = self.said.lock().unwrap_or_else(|e| e.into_inner());
        String::from_utf8_lossy(&s).trim().to_string()
    }
}

impl Drop for Process {
    /// Ends the process and, as it is the first one of its room, everything it started there.
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
