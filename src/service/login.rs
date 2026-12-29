//! Name and password of the settings page: web-login.json in the data directory. Without that file the page is off.
//! The password itself is not saved, only what PBKDF2 makes of it.
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{chown, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use base64::prelude::{Engine, BASE64_STANDARD};
use pbkdf2::pbkdf2_hmac;
use serde_json::{json, Value};
use sha2::Sha256;

const ROUNDS: u32 = 100_000;
const SHORTEST: usize = 8;

pub struct Login {
    user: String,
    salt: Vec<u8>,
    hash: Vec<u8>,
    rounds: u32,
}

pub fn path(data: &Path) -> PathBuf {
    data.join("web-login.json")
}

fn derive(password: &str, salt: &[u8], rounds: u32) -> Vec<u8> {
    let mut out = vec![0; 32];
    pbkdf2_hmac::<Sha256>(password.as_bytes(), salt, rounds, &mut out);
    out
}

/// Takes as long for a wrong one as for the right one.
pub fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |all, (x, y)| all | (x ^ y)) == 0
}

impl Login {
    pub fn new(user: &str, password: &str) -> Result<Login, String> {
        if user.is_empty() || user.contains(':') || user.chars().any(char::is_control) {
            return Err("the user name must not be empty or contain a colon".into());
        }
        if password.chars().count() < SHORTEST || password.chars().any(char::is_control) {
            return Err(format!("the password must have at least {SHORTEST} characters"));
        }
        let mut salt = vec![0; 16];
        fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut salt)).map_err(|e| format!("/dev/urandom: {e}"))?;
        Ok(Login { user: user.into(), hash: derive(password, &salt, ROUNDS), salt, rounds: ROUNDS })
    }

    pub fn load(data: &Path) -> Option<Login> {
        let v: Value = serde_json::from_str(&fs::read_to_string(path(data)).ok()?).ok()?;
        let bytes = |key: &str| BASE64_STANDARD.decode(v.get(key)?.as_str()?).ok();
        let (salt, hash) = (bytes("salt")?, bytes("hash")?);
        let rounds = u32::try_from(v.get("rounds")?.as_u64()?).ok()?;
        Some(Login { user: v.get("user")?.as_str()?.into(), salt, hash, rounds })
    }

    /// Only for the user of the service, to whom the data directory belongs; the command is run by root.
    pub fn save(&self, data: &Path) -> io::Result<()> {
        let text = json!({"user": self.user, "salt": BASE64_STANDARD.encode(&self.salt), "hash": BASE64_STANDARD.encode(&self.hash),
                          "rounds": self.rounds});
        let (owner, tmp) = (fs::metadata(data)?, data.join(".web-login.json.tmp"));
        let _ = fs::remove_file(&tmp); // left behind by a crash
        let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
        file.write_all(format!("{text:#}\n").as_bytes())?;
        chown(&tmp, Some(owner.uid()), Some(owner.gid()))?;
        fs::rename(&tmp, path(data))
    }

    /// `authorization`: the header of HTTP Basic
    pub fn allows(&self, authorization: &str) -> bool {
        let sent = authorization.split_once(' ').filter(|(kind, _)| kind.eq_ignore_ascii_case("basic"));
        let text = sent.and_then(|(_, code)| BASE64_STANDARD.decode(code.trim()).ok()).and_then(|b| String::from_utf8(b).ok());
        let Some((user, password)) = text.as_deref().and_then(|t| t.split_once(':')) else { return false };
        let right = same(&derive(password, &self.salt, self.rounds), &self.hash);
        same(user.as_bytes(), self.user.as_bytes()) && right
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::util::TempDir;

    pub fn basic(user: &str, password: &str) -> String {
        format!("Basic {}", BASE64_STANDARD.encode(format!("{user}:{password}")))
    }

    #[test]
    fn saved_and_checked() {
        let dir = TempDir::new();
        assert!(Login::load(&dir.0).is_none());
        Login::new("admin", "pass:wörd 1").unwrap().save(&dir.0).unwrap();
        let text = fs::read_to_string(path(&dir.0)).unwrap();
        assert!(!text.contains("rd 1"));
        assert_eq!(fs::metadata(path(&dir.0)).unwrap().mode() & 0o777, 0o600);
        let login = Login::load(&dir.0).unwrap();
        assert!(login.allows(&basic("admin", "pass:wörd 1")));
        for wrong in [basic("admin", "pass:wörd 2"), basic("Admin", "pass:wörd 1"), "Basic ?".into(), "Bearer x".into(), String::new()] {
            assert!(!login.allows(&wrong), "{wrong}");
        }
        for (user, password) in [("", "long enough"), ("a:b", "long enough"), ("admin", "short"), ("admin", "")] {
            assert!(Login::new(user, password).is_err());
        }
    }
}
