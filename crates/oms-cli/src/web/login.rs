//! Who may read, and who may act: a browser that was given a code of this user's terminal,
//! by the cookie it got for it. Being on this computer or in the same network is no login.
use super::{hex, random};
use oms_core::{store::write_atomic, types::Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
};

/// Crockford's, without letters that pass for another when they are read off a screen.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const LENGTH: usize = 10;
pub const CODE_SECS: i64 = 600;
/// Wrong codes after which the right one is worth nothing either.
const TRIES: u32 = 10;
pub const SESSION_SECS: i64 = 30 * 86_400;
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
}

/// The token itself is kept, not a digest: OMS has no cryptographic one, and the file is
/// this user's alone like the runs that the token opens.
#[derive(Serialize, Deserialize)]
struct Session {
    token: String,
    door: Door,
    until: i64,
    #[serde(default)]
    control: bool,
    /// What the log of actions calls it. It is no part of the token.
    #[serde(default)]
    name: String,
}

/// What a login may do, and its name in the log of actions.
pub struct Known {
    pub control: bool,
    pub name: String,
}

/// One process at a time reads and changes the code: `oms web link` is another one.
fn turn(dir: &Path) -> Result<fs::File> {
    let dir = fs::File::open(dir)?;
    dir.lock()?;
    Ok(dir)
}

/// A new code, which ends the one before.
pub fn new_code(dir: &Path, local: bool, control: bool) -> Result<String> {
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
    /// was off any account here could have that, and was sent their cookies.
    /// `clean`: nobody else can have been where the last server was reached from Tailscale.
    pub fn open(dir: &Path, clean: bool) -> Self {
        let kept = fs::read(dir.join("logins.json")).ok();
        let kept = kept.and_then(|text| serde_json::from_slice(&text).ok());
        let mut kept: Vec<Session> = kept.unwrap_or_default();
        kept.retain(|s| clean && s.door == Door::Tailnet);
        Self {
            dir: dir.into(),
            sessions: Mutex::new(kept),
        }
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
        sessions.push(Session {
            token: token.clone(),
            door,
            until: now + SESSION_SECS,
            control: code.control,
            name: hex(&random::<4>()?),
        });
        self.write(&sessions)?;
        Ok(Some(token))
    }

    pub fn knows(&self, token: &str, door: Door, now: i64) -> Option<Known> {
        let fits = |s: &&Session| s.door == door && s.until > now && same(&s.token, token);
        self.sessions().iter().find(fits).map(|s| Known {
            control: s.control && acts(door),
            name: s.name.clone(),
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
