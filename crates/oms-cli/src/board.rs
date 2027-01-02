//! `oms board`, for agents and people in any program that can run a command.
use clap::Subcommand;
use oms_core::{
    board::{Op, Request, call, peer},
    config::Paths,
    process::RUN_ENV,
    projects::ago,
    store::Store,
    types::Result,
};
use serde_json::Value;

#[derive(Subcommand)]
pub enum Verb {
    /// Leave a note for the others. Everybody in the project can read it
    Post {
        text: String,
        /// A name from the board, for a note that is meant for one of them
        #[arg(long, default_value = "all")]
        to: String,
    },
    /// Say that you change these files for the next 30 minutes. It locks nothing
    Claim {
        #[arg(required = true)]
        files: Vec<String>,
    },
    /// Give up claims: of these files, or all of yours
    Release { files: Vec<String> },
}

/// The conversation this command was called from, or else the terminal.
fn me(store: &Store) -> String {
    let run = std::env::var(RUN_ENV).ok();
    match run.and_then(|id| store.load(&id).ok()) {
        Some(run) => peer(&run),
        None => format!(
            "terminal:{}",
            rustix::process::getsid(None).map_or(0, |id| id.as_raw_nonzero().get())
        ),
    }
}

pub async fn run(verb: Option<Verb>, json: bool) -> Result<()> {
    let store = Store::open(&Paths::from_env()?.state)?;
    let mut req = Request {
        cwd: std::env::current_dir()?.display().to_string(),
        peer: me(&store),
        op: Op::Read,
        text: None,
        mention: None,
        id: None,
        files: None,
        since: None,
    };
    match verb {
        None => {}
        Some(Verb::Post { text, to }) => {
            req.op = Op::Post;
            (req.text, req.mention) = (Some(text), Some(to));
        }
        Some(Verb::Claim { files }) => (req.op, req.files) = (Op::Claim, Some(files)),
        Some(Verb::Release { files }) => {
            req.op = Op::Release;
            req.files = (!files.is_empty()).then_some(files);
        }
    }
    let (op, me) = (req.op, req.peer.clone());
    let out = call(&store, req).await?;
    if json {
        say!("{out:#}");
        return Ok(());
    }
    match op {
        Op::Post => say!("Posted as {me}."),
        Op::Claim => {
            for c in rows(&out, "conflicts") {
                say!("{} changes {} too.", word(c, "peer"), word(c, "path"));
            }
            say!("Claimed as {me} for 30 minutes.");
        }
        Op::Release => say!("Released."),
        Op::Read | Op::News => show(&out, &me),
    }
    Ok(())
}

fn rows<'a>(out: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    out[key].as_array().into_iter().flatten()
}

fn word<'a>(row: &'a Value, key: &str) -> &'a str {
    row[key].as_str().unwrap_or_default()
}

fn show(out: &Value, me: &str) {
    let now = oms_core::now();
    let since = |row: &Value, key: &str| ago(now - row[key].as_i64().unwrap_or(now));
    let name = |row: &Value| {
        let peer = word(row, "peer");
        if peer == me {
            format!("{peer} (you)")
        } else {
            peer.into()
        }
    };
    let mut empty = true;
    for a in rows(out, "active") {
        let about = word(a, "about");
        let about = if about.is_empty() { "commands" } else { about };
        let (peer, when, n) = (name(a), since(a, "since"), &a["running"]);
        say!("{peer}  {n} running, last {when} ago  {about}");
        empty = false;
    }
    for c in rows(out, "claims") {
        say!("{}  changes {}", name(c), word(c, "path"));
        empty = false;
    }
    for n in rows(out, "posts") {
        let to = match word(n, "mention") {
            "all" => String::new(),
            to => format!(" to {to}"),
        };
        let text = word(n, "text").replace('\n', "\n  ");
        say!("{}{to}, {} ago: {text}", name(n), since(n, "at"));
        empty = false;
    }
    if empty {
        say!("Nobody else works here, and there are no notes.");
    }
}
