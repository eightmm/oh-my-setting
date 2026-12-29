//! Who may read, and who may act: a browser that was given a code of this user's terminal,
//! by the cookie it got for it. Being on this computer or in the same network is no login.
use super::{hex, random};
use oms_core::{store::write_atomic, types::Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
};

/// Crockford's, without letters that pass for another when they are read off a screen.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const LENGTH: usize = 10;
pub const CODE_SECS: i64 = 600;
/// Wrong codes after which the right one is worth nothing either.
const TRIES: u32 = 10;
pub const SESSION_SECS: i64 = 30 * 86_400;
/// Explicit terminal grants last at most 8 hours and never survive a server restart.
pub const TERMINAL_SECS: i64 = 8 * 3600;
const MOST_SESSIONS: usize = 16;

/// Where a request came in. A session of one is worth nothing at the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Door {
    /// The loopback port.
    Local,
    /// The socket that Tailscale Serve passes requests to.
    Tailnet,
}

/// Whether a login may act at this door. Only on Linux the loopback port knows whose a
/// connection is: elsewhere another account's server on another port of it is sent our cookie.
pub fn acts(door: Door) -> bool {
    door == Door::Tailnet || cfg!(target_os = "linux")
}

#[derive(Serialize, Deserialize)]
struct Code {
    code: String,
    until: i64,
    tries: u32,
    /// Only for [`Door::Local`]: other accounts here can read the arguments of the browser.
    local: bool,
    /// Whoever logs in with it may act.
    #[serde(default)]
    control: bool,
    /// Whoever logs in with it may also open a real shell, for up to [`TERMINAL_SECS`].
    #[serde(default)]
    terminal: bool,
}

/// The token itself is kept, not a digest: OMS has no cryptographic one, and the file is
/// this user's alone like the runs that the token opens.
#[derive(Serialize, Deserialize)]
struct Session {
    /// Process-local pane identity. Older audit names may be short or absent.
    #[serde(skip)]
    id: Arc<()>,
    token: String,
    door: Door,
    until: i64,
    #[serde(default)]
    control: bool,
    #[serde(default)]
    terminal: bool,
    #[serde(default)]
    terminal_until: Option<i64>,
    /// What the log of actions calls it. It is no part of the token.
    #[serde(default)]
    name: String,
}

/// What a login may do, and its name in the log of actions.
pub struct Known {
    pub id: Arc<()>,
    pub control: bool,
    pub terminal: bool,
    pub name: String,
}

/// One process at a time reads and changes the code: `oms web link` is another one.
fn turn(dir: &Path) -> Result<fs::File> {
    let dir = fs::File::open(dir)?;
    dir.lock()?;
    Ok(dir)
}

/// A new code, which ends the one before.
pub fn new_code(dir: &Path, local: bool, control: bool, terminal: bool) -> Result<String> {
    // 32 letters, so that each byte gives one without a bias.
    let bytes = random::<LENGTH>()?;
    let code: String = bytes
        .iter()
        .map(|b| ALPHABET[usize::from(b % 32)] as char)
        .collect();
    let _turn = turn(dir)?;
    save(
        dir,
        &Code {
            code: code.clone(),
            until: oms_core::now() + CODE_SECS,
            tries: 0,
            local,
            control,
            terminal: control && terminal,
        },
    )?;
    Ok(code)
}

fn save(dir: &Path, code: &Code) -> Result<()> {
    write_atomic(
        &dir.join("code"),
        serde_json::json!(code).to_string().as_bytes(),
    )
}

/// As it was typed: small letters, spaces, and letters that the alphabet leaves out.
fn plain(said: &str) -> String {
    let letters = said.chars().filter(|c| !c.is_whitespace() && *c != '-');
    letters
        .map(|c| match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            c => c,
        })
        .collect()
}

/// Takes as long for a wrong value as for the right one.
fn same(a: &str, b: &str) -> bool {
    let differ = |n, (a, b): (u8, u8)| n | (a ^ b);
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, differ) == 0
}

pub struct Logins {
    dir: PathBuf,
    sessions: Mutex<Vec<Session>>,
}

impl Logins {
    /// With the sessions from before a restart, but for those of the loopback port: while OMS
    /// was off any account here could have that, and was sent their cookies. Terminal rights
    /// never carry across a restart.
    /// `clean`: nobody else can have been where the last server was reached from Tailscale.
    /// Else they are gone for good, as only this start can tell.
    pub fn open(dir: &Path, clean: bool) -> Result<Self> {
        let file = dir.join("logins.json");
        if !clean {
            write_atomic(&file, b"[]")?;
        }
        let kept = fs::read(file).ok();
        let kept = kept.and_then(|text| serde_json::from_slice(&text).ok());
        let mut kept: Vec<Session> = kept.unwrap_or_default();
        kept.retain(|s| s.door == Door::Tailnet);
        for s in &mut kept {
            s.terminal = false;
            s.terminal_until = None;
        }
        Ok(Self {
            dir: dir.into(),
            sessions: Mutex::new(kept),
        })
    }

    fn sessions(&self) -> MutexGuard<'_, Vec<Session>> {
        self.sessions.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A new session's token for the right code, which is used up by that.
    pub fn claim(&self, said: &str, door: Door, now: i64) -> Result<Option<String>> {
        let mut sessions = self.sessions();
        let _turn = turn(&self.dir)?;
        let file = self.dir.join("code");
        let kept = fs::read(&file).ok();
        let Some(mut code) = kept.and_then(|t| serde_json::from_slice::<Code>(&t).ok()) else {
            return Ok(None);
        };
        let right = same(&plain(said), &code.code) && (door == Door::Local || !code.local);
        code.tries += 1;
        if right || code.until <= now || code.tries >= TRIES {
            fs::remove_file(&file)?;
        } else {
            save(&self.dir, &code)?;
        }
        if !right || code.until <= now {
            return Ok(None);
        }
        let token = hex(&random::<32>()?);
        sessions.retain(|s| s.until > now);
        let extra = (sessions.len() + 1).saturating_sub(MOST_SESSIONS);
        sessions.drain(..extra);
        let until = now + SESSION_SECS;
        let terminal = code.control && code.terminal;
        let terminal_until = terminal.then_some((now + TERMINAL_SECS).min(until));
        sessions.push(Session {
            id: Arc::default(),
            token: token.clone(),
            door,
            until,
            control: code.control,
            terminal,
            terminal_until,
            name: if terminal {
                hex(&random::<16>()?)
            } else {
                hex(&random::<4>()?)
            },
        });
        self.write(&sessions)?;
        Ok(Some(token))
    }

    pub fn knows(&self, token: &str, door: Door, now: i64) -> Option<Known> {
        let fits = |s: &&Session| s.door == door && s.until > now && same(&s.token, token);
        self.sessions().iter().find(fits).map(|s| {
            let control = s.control && acts(door);
            let terminal =
                control && s.terminal && s.terminal_until.is_some_and(|until| until > now);
            Known {
                id: s.id.clone(),
                control,
                terminal,
                name: s.name.clone(),
            }
        })
    }

    /// Recheck after reading the body and waiting for the project disk.
    pub fn terminal(&self, known: &Known, owner_mode: bool) -> bool {
        let now = oms_core::now();
        known.terminal
            && self.sessions().iter().any(|s| {
                Arc::ptr_eq(&s.id, &known.id)
                    && s.control
                    && s.until > now
                    && if owner_mode {
                        s.door == Door::Tailnet
                    } else {
                        s.terminal && s.terminal_until.is_some_and(|end| end > now)
                    }
            })
    }

    pub fn end(&self, token: &str) -> Result<()> {
        let mut sessions = self.sessions();
        sessions.retain(|s| !same(&s.token, token));
        self.write(&sessions)
    }

    fn write(&self, sessions: &[Session]) -> Result<()> {
        write_atomic(
            &self.dir.join("logins.json"),
            serde_json::json!(sessions).to_string().as_bytes(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let name = format!("oms-web-login-{}", hex(&random::<8>().unwrap()));
            let path = std::env::temp_dir().join(name);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn an_owner_request_rechecks_the_session_not_its_audit_name() {
        let dir = TempDir::new();
        let now = oms_core::now();
        let saved = ["first", "second"].map(|token| {
            serde_json::json!({
                "token": token, "door": "tailnet", "until": now + SESSION_SECS - TERMINAL_SECS - 1,
                "control": true, "name": "same"
            })
        });
        write_atomic(
            &dir.0.join("logins.json"),
            &serde_json::to_vec(&saved).unwrap(),
        )
        .unwrap();
        let logins = Logins::open(&dir.0, true).unwrap();
        let mut first = logins.knows("first", Door::Tailnet, now).unwrap();
        assert!(!logins.terminal(&first, true));
        first.terminal = true; // Serve identified the owner on this request only.
        assert!(logins.terminal(&first, true));
        assert!(!logins.terminal(&first, false));
        logins.end("first").unwrap();
        assert!(!logins.terminal(&first, true));
        let mut second = logins.knows("second", Door::Tailnet, now).unwrap();
        assert!(!second.terminal);
        second.terminal = true;
        assert!(logins.terminal(&second, true));
        logins.sessions()[0].until = now;
        assert!(!logins.terminal(&second, true));
    }

    #[test]
    fn terminal_grant_requires_control_expires_at_eight_hours_and_strips_on_restart() {
        let dir = TempDir::new();
        let logins = Logins::open(&dir.0, true).unwrap();
        let now = oms_core::now();

        // Terminal without control is never granted, even if requested or written to disk.
        let code = new_code(&dir.0, false, false, true).unwrap();
        let token = logins.claim(&code, Door::Tailnet, now).unwrap().unwrap();
        let known = logins.knows(&token, Door::Tailnet, now).unwrap();
        assert!(!known.control && !known.terminal);

        // Even a crafted code file with control:false, terminal:true cannot escalate.
        write_atomic(
            &dir.0.join("code"),
            serde_json::json!({
                "code": "AAAAAAAAAA",
                "until": now + CODE_SECS,
                "tries": 0,
                "local": false,
                "control": false,
                "terminal": true,
            })
            .to_string()
            .as_bytes(),
        )
        .unwrap();
        let token = logins
            .claim("AAAAAAAAAA", Door::Tailnet, now)
            .unwrap()
            .unwrap();
        let known = logins.knows(&token, Door::Tailnet, now).unwrap();
        assert!(!known.control && !known.terminal);

        // Control-only code does not grant terminal.
        let code = new_code(&dir.0, false, true, false).unwrap();
        let token = logins.claim(&code, Door::Tailnet, now).unwrap().unwrap();
        let known = logins.knows(&token, Door::Tailnet, now).unwrap();
        assert!(known.control && !known.terminal);

        // Control + terminal grants terminal for at most TERMINAL_SECS (8 hours).
        let code = new_code(&dir.0, false, true, true).unwrap();
        let term_token = logins.claim(&code, Door::Tailnet, now).unwrap().unwrap();
        let at_start = logins.knows(&term_token, Door::Tailnet, now).unwrap();
        assert!(at_start.control && at_start.terminal);
        let before_end = logins
            .knows(&term_token, Door::Tailnet, now + TERMINAL_SECS - 1)
            .unwrap();
        assert!(before_end.control && before_end.terminal);
        // At 8 hours, terminal expires while control remains valid.
        let at_end = logins
            .knows(&term_token, Door::Tailnet, now + TERMINAL_SECS)
            .unwrap();
        assert!(at_end.control && !at_end.terminal);
        let before_session_end = logins
            .knows(&term_token, Door::Tailnet, now + SESSION_SECS - 1)
            .unwrap();
        assert!(before_session_end.control && !before_session_end.terminal);
        assert!(
            logins
                .knows(&term_token, Door::Tailnet, now + SESSION_SECS)
                .is_none()
        );

        // Restarting (re-opening Logins) strips terminal rights while keeping Tailnet control.
        let reopened = Logins::open(&dir.0, true).unwrap();
        let after_restart = reopened.knows(&term_token, Door::Tailnet, now).unwrap();
        assert!(after_restart.control && !after_restart.terminal);

        // Old persisted logins without terminal fields deserialize cleanly as terminal = false.
        write_atomic(
            &dir.0.join("logins.json"),
            serde_json::json!([{
                "token": "oldtoken",
                "door": "tailnet",
                "until": now + SESSION_SECS,
                "control": true,
                "name": "legacy"
            }])
            .to_string()
            .as_bytes(),
        )
        .unwrap();
        let legacy = Logins::open(&dir.0, true).unwrap();
        let known = legacy.knows("oldtoken", Door::Tailnet, now).unwrap();
        assert!(known.control && !known.terminal);
    }
}
