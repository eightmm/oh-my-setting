//! `oms search`: literal text in a log of the user's own project.
use clap::Args;
use oms_core::{scrub, store::search_project_log, types::Result};
use std::{path::PathBuf, process::ExitCode};

#[derive(Args)]
pub struct Search {
    /// The text as it stands in the log, case included; 256 bytes at most.
    query: String,
    /// The log's path from the top of the project, such as logs/train.log. Its name has a
    /// word such as log, out or err, and neither it nor a folder on the way is hidden or a link.
    log: PathBuf,
    /// Matches on one page, 20 at most.
    #[arg(long, default_value_t = 5)]
    limit: usize,
    /// Go on where an earlier page ended: what that page gave for it.
    #[arg(long)]
    cursor: Option<String>,
}

pub fn run(args: Search, json: bool) -> Result<ExitCode> {
    let cwd = std::env::current_dir()?;
    let cursor = args.cursor.as_deref();
    let page = search_project_log(&cwd, &args.log, &args.query, cursor, args.limit)?;
    if json {
        say!("{:#}", serde_json::json!(page));
        return Ok(ExitCode::SUCCESS);
    }
    for found in &page.matches {
        // On one line, so that nothing in the log passes for a line of ours.
        say!("{}: {}", found.offset, scrub::visible(&found.text, false));
    }
    if page.matches.is_empty() {
        say!("No match in the searched bytes.");
    }
    let part = format!("bytes {} to {} of {}", page.from, page.to, page.size);
    match page.next {
        Some(next) => say!("[partial: {part}; continue with --cursor {next}]"),
        None if page.partial => say!("[partial: {part}, the end of the log]"),
        None => say!("[the whole log: {} bytes]", page.size),
    }
    Ok(ExitCode::SUCCESS)
}
