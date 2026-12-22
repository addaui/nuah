// SPDX-License-Identifier: Apache-2.0
//! The `secrets` Port with a key in a file of its own, so the database, its copies and an export hold nothing readable
//! (doctrine PLAN-01). Losing the file loses the secrets: people give them again.

use chacha20poly1305::aead::{Aead, AeadCore, KeyInit, OsRng, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use nuah_kernel::*;
use serde_json::{json, Value};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// How a sealed value starts, so a later way of sealing can be told apart.
const FORM: &str = "x1:";
const NONCE: usize = 24;

struct KeyFile {
    path: PathBuf,
    key: Mutex<Option<XChaCha20Poly1305>>,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.is_ascii() || text.len() % 2 != 0 {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok())
        .collect()
}

impl KeyFile {
    fn failed(&self, what: &str) -> Error {
        Error::internal(format!("the secrets key {} {what}", self.path.display()))
    }

    fn read(&self) -> Result<Option<XChaCha20Poly1305>> {
        let text = match std::fs::read_to_string(&self.path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(self.failed(&format!("cannot be read: {e}"))),
            Ok(text) => text,
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&self.path)
                .map_err(|e| self.failed(&format!("cannot be read: {e}")))?
                .permissions()
                .mode();
            if mode & 0o077 != 0 {
                return Err(self.failed("can be read by others; allow only its owner (mode 600)"));
            }
        }
        let key = unhex(text.trim()).ok_or_else(|| self.failed("is not a key"))?;
        XChaCha20Poly1305::new_from_slice(&key)
            .map(Some)
            .map_err(|_| self.failed("is not a key"))
    }

    fn make(&self) -> Result<XChaCha20Poly1305> {
        let key = XChaCha20Poly1305::generate_key(&mut OsRng);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let written = options.open(&self.path).and_then(|mut f| {
            f.write_all(hex(&key).as_bytes())?;
            f.sync_all()
        });
        match written {
            Ok(()) => Ok(XChaCha20Poly1305::new(&key)),
            // another process made it first: use that one
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                self.read()?.ok_or_else(|| self.failed("is missing"))
            }
            Err(e) => Err(self.failed(&format!("cannot be written: {e}"))),
        }
    }

    fn cipher(&self, make: bool) -> Result<XChaCha20Poly1305> {
        let mut held = self.key.lock().unwrap_or_else(|e| e.into_inner());
        if held.is_none() {
            *held = match self.read()? {
                None if make => Some(self.make()?),
                found => found,
            };
        }
        held.clone().ok_or_else(|| self.failed("is missing"))
    }
}

impl Secrets for KeyFile {
    fn name(&self) -> &str {
        "file"
    }
    fn seal(&self, context: &str, value: &str) -> Result<String> {
        let nonce = XChaCha20Poly1305::generate_nonce(&mut OsRng);
        let sealed = self
            .cipher(true)?
            .encrypt(
                &nonce,
                Payload {
                    msg: value.as_bytes(),
                    aad: context.as_bytes(),
                },
            )
            .map_err(|_| Error::internal("a secret could not be sealed"))?;
        Ok(format!("{FORM}{}{}", hex(&nonce), hex(&sealed)))
    }
    fn open(&self, context: &str, sealed: &str) -> Result<String> {
        let unreadable = || Error::internal("a stored secret cannot be opened with this key");
        let bytes = sealed
            .strip_prefix(FORM)
            .and_then(unhex)
            .filter(|b| b.len() > NONCE)
            .ok_or_else(unreadable)?;
        let (nonce, body) = bytes.split_at(NONCE);
        let plain = self
            .cipher(false)?
            .decrypt(
                XNonce::from_slice(nonce),
                Payload {
                    msg: body,
                    aad: context.as_bytes(),
                },
            )
            .map_err(|_| unreadable())?;
        String::from_utf8(plain).map_err(|_| unreadable())
    }
}

pub struct SecretsFile;
impl Plugin for SecretsFile {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({
            "id": "@nuah/secrets-file", "version": "0.1.0", "name": "Secret storage", "fills": "secrets",
            "description": "Seals people's secrets with a key kept in a file outside the database. Back the file up apart from the database.",
            "settings_schema": {"type": "object", "additionalProperties": false, "required": ["key_file"], "properties": {
                "key_file": {"type": "string", "minLength": 1, "title": "Key file", "description": "Made on first use. Keep it out of the database's folder copies."}}}
        }))
        .unwrap()
    }
    fn fill(&self, s: &Value) -> Result<Option<PortImpl>> {
        let store = KeyFile {
            path: s["key_file"].as_str().unwrap_or("").into(),
            key: Mutex::new(None),
        };
        store.read()?; // a key others can read, or a broken one, is refused at start
        Ok(Some(PortImpl::Secrets(Arc::new(store))))
    }
}
