use super::{STORE, complete_row, row_fingerprint};
use crate::json::{number, object, string};
use crate::{
    Context, HostServices, Options, Output, Result, Value, checkpoint, epoch, error, json,
    json_output, require, storage, timestamp,
};
use oms_safe_fs::{
    ByteError, ByteReadOptions, MutationError, MutationOptions, MutationPhase, Root,
};
use rustix::fs::{self, Mode, OFlags, Stat};
use std::ffi::{OsStr, OsString};
use std::path::Path;

const LEAF: &str = "failures.jsonl";
const LEDGER: &str = "expected-ledger-sha256";
const ROW: &str = "expected-row-sha256";
const READ: ByteReadOptions = ByteReadOptions {
    missing_ok: false,
    max_bytes: storage::MAX_STREAM,
};

fn controls(args: &[OsString], ctx: &Context<'_>) -> Result<Options> {
    const INVALID: &str = "invalid fail-ledger quarantine controls";
    let opts = Options::parse(args, &["repo", "line", LEDGER, ROW], &["json", "apply"])
        .map_err(|_| error(2, INVALID))?;
    let line = opts.get("line");
    let apply = opts.flag("apply");
    require(
        opts.pos == ["quarantine"]
            && !opts.flag("help")
            && !args.iter().any(|arg| arg == "--")
            // Options collapses repeated flags, so count their raw spellings.
            && args.iter().filter(|arg| *arg == "--json").count() == 1
            && opts.flag("json")
            && args.iter().filter(|arg| *arg == "--apply").count() == usize::from(apply)
            && opts.all("repo").len() <= 1
            && opts.all("line").len() == 1
            && line.parse::<usize>().is_ok_and(|n| n > 1 && line == n.to_string())
            && [LEDGER, ROW].iter().all(|key| {
                opts.all(key).len() == usize::from(apply) && (!apply || json::hex(opts.get(key), 64))
            }),
        INVALID,
    )?;
    require(
        (opts.all("repo").is_empty()
            || OsStr::new(opts.get("repo")) == ctx.repo.as_os_str()
            || (opts.get("repo") == "." && ctx.cwd == ctx.repo))
            && ctx.cwd.starts_with(&ctx.repo)
            && ctx.state_repo == ctx.repo
            && canonical_environment(&ctx.repo, |key| std::env::var_os(key)),
        "quarantine requires parent authority and the current repository's canonical ledger",
    )?;
    Ok(opts)
}

fn canonical_environment(repo: &Path, get: impl Fn(&str) -> Option<OsString>) -> bool {
    get("OMS_STATE_REPO").is_none_or(|v| v.is_empty() || v == repo.as_os_str())
        && [
            "OMS_FAIL_LEDGER",
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_COMMON_DIR",
        ]
        .iter()
        .all(|k| get(k).is_none())
        && ["OMS_HARNESS_CHILD", "OMS_HARNESS_DELEGATE_DEPTH"]
            .iter()
            .all(|k| get(k).is_none_or(|v| v.is_empty() || v == "0"))
}

// A dialect mismatch, a resource limit, or an unknown schema is not evidence
// of a fragment. Parse the target independently of the failure-row decoder.
fn malformed(body: &[u8]) -> bool {
    use oms_json::ParseError::*;
    !body.trim_ascii().starts_with(b"\xef\xbb\xbf")
        && matches!(
            oms_json::parse_python(body),
            Err(UnexpectedEnd
                | InvalidSyntax
                | InvalidNumber
                | InvalidEscape
                | UnescapedControl
                | TrailingData)
        )
        && json::parse_legacy(body, storage::MAX_FILE).is_err()
}

fn inspect(bytes: &[u8], line: usize, fingerprint: &str) -> Result<std::ops::Range<usize>> {
    let mut offset = 0;
    let mut target = None;
    for (i, row) in bytes.split_inclusive(|b| *b == b'\n').enumerate() {
        let body = row
            .strip_suffix(b"\n")
            .ok_or_else(|| error(2, "unfinished failure stream"))?;
        require(
            !body.trim_ascii().is_empty() && body.len() <= storage::MAX_FILE,
            "empty or oversized failure row",
        )?;
        if i + 1 == line {
            require(
                i > 0 && offset + row.len() < bytes.len() && malformed(body),
                "expected an interior malformed JSON row",
            )?;
            target = Some(offset..offset + row.len());
        } else {
            require(
                json::parse_bounded(body, storage::MAX_FILE).is_ok()
                    && json::parse_legacy(body, storage::MAX_FILE).is_ok_and(|value| {
                        complete_row(&value) && row_fingerprint(&value) != fingerprint
                    }),
                "incomplete or conflicting failure history",
            )?;
        }
        offset += row.len();
    }
    target.ok_or_else(|| error(2, "failure row missing"))
}

struct Recovery {
    report: Value,
    replacement: Vec<u8>,
    name: String,
}

fn check_proof(report: &Value, ledger: &str, row: &str) -> Result<()> {
    require(
        ledger == report.text("ledger_sha256") && row == report.text("row_sha256"),
        "quarantine proof mismatch",
    )
}

fn prepare(original: &[u8], line: usize) -> Result<Recovery> {
    let ledger = json::sha(original);
    let fp = format!("quarantine-{ledger}-{line}");
    let range = inspect(original, line, &fp)?;
    let row = json::sha(&original[range.clone()]);
    let name = format!("failures-quarantine-{ledger}.snapshot");
    let backup = format!(".oms/{name}");
    let report = object([
        ("outcome", string("preview")),
        ("line", number(line)),
        ("ledger_sha256", string(&ledger)),
        ("row_sha256", string(&row)),
        ("fingerprint", string(&fp)),
        ("backup", string(&backup)),
    ]);
    let marker = object([
        ("schema", number(2)),
        ("event", string("fail")),
        ("resolved", Value::Bool(false)),
        ("ts", string(timestamp(epoch())?)),
        ("agent", string("oms")),
        ("kind", string("recovery")),
        ("cmd", string("oms fail-ledger quarantine")),
        ("exit", number(1)),
        ("fingerprint", string(&fp)),
        (
            "summary",
            string("Malformed failure record quarantined; original outcome unknown"),
        ),
        ("line", number(line)),
        ("ledger_sha256", string(&ledger)),
        ("row_sha256", string(&row)),
    ]);
    require(complete_row(&marker), "invalid recovery marker")?;
    let marker = json::encoded(&marker)?;
    require(
        original.len() - range.len() + marker.len() <= storage::MAX_STREAM,
        "recovered stream exceeds limit",
    )?;
    let replacement = [&original[..range.start], &marker, &original[range.end..]].concat();
    Ok(Recovery {
        report,
        replacement,
        name,
    })
}

fn read(root: &Root, name: &str) -> Result<(Vec<u8>, Stat)> {
    let (bytes, stat) = root
        .read_no_follow_checked(Path::new(name), READ, |s| {
            if s.st_mode & 0o7777 != 0o600 {
                return Err(ByteError::Unsafe);
            }
            Ok(())
        })
        .map_err(|_| error(2, "missing, unsafe, changed or oversized quarantine input"))?;
    Ok((
        bytes,
        stat.ok_or_else(|| error(2, "missing quarantine input"))?,
    ))
}

fn same(a: &Stat, b: &Stat) -> bool {
    a.st_dev == b.st_dev
        && a.st_ino == b.st_ino
        && a.st_uid == b.st_uid
        && a.st_mode == b.st_mode
        && a.st_nlink == b.st_nlink
        && a.st_size == b.st_size
        && a.st_ctime == b.st_ctime
        && a.st_ctime_nsec == b.st_ctime_nsec
        && a.st_mtime == b.st_mtime
        && a.st_mtime_nsec == b.st_mtime_nsec
}

fn verify(root: &Root, name: &str, original: &[u8], before: &Stat) -> Result<()> {
    let (bytes, stat) = read(root, name)?;
    require(
        bytes == original && same(&stat, before),
        "quarantine input changed",
    )
}

fn ignored(repo: &Path, backup: &str) -> Result<()> {
    // Without --no-index, check-ignore also refuses an already tracked name.
    require(
        [STORE, backup].iter().all(|path| {
            std::process::Command::new("git")
                .current_dir(repo)
                .args([
                    "-c",
                    "core.fsmonitor=false",
                    "check-ignore",
                    "-q",
                    "--",
                    path,
                ])
                .stdin(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        }),
        "quarantine ledger and snapshot must be ignored by Git",
    )
}

fn stage(root: &Root, name: &str, original: &[u8]) -> Result<Stat> {
    let uncertain = || error(1, "snapshot publication uncertain; reconcile before retry");
    let dir = root
        .pinned_private_directory()
        .map_err(|_| error(2, "workspace changed"))?;
    if root
        .pinned_metadata(OsStr::new(name))
        .map_err(|_| error(2, "snapshot unavailable"))?
        .1
        .is_none()
    {
        root.create_private(Path::new(name), original, storage::MAX_STREAM)
            .map_err(|_| uncertain())?;
    }
    // An interrupted attempt may have staged the exact snapshot but missed
    // the directory sync. Re-establish both durability barriers on reuse.
    let (saved, stat) = read(root, name)?;
    require(saved == original, "conflicting quarantine snapshot")?;
    let fd = fs::openat(
        dir,
        name,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY,
        Mode::empty(),
    )
    .map_err(|_| uncertain())?;
    require(
        fs::fstat(&fd).is_ok_and(|s| same(&s, &stat)),
        "snapshot changed",
    )?;
    fs::fsync(&fd)
        .and_then(|()| fs::fsync(dir))
        .map_err(|_| uncertain())?;
    Ok(stat)
}

pub(super) fn run(args: &[OsString], ctx: &Context<'_>, host: &dyn HostServices) -> Result<Output> {
    let opts = controls(args, ctx)?;
    let line = opts.number("line", 0)?;
    let groups = host
        .group_resolver()
        .or_else(|| host.plan_services().group_membership_resolver());
    let uid = rustix::process::getuid().as_raw();
    let private = |gid| {
        groups
            .and_then(|resolve| resolve(gid).ok())
            .is_some_and(|proof| {
                proof.gid == gid
                    && proof.primary_member_uids == [uid]
                    && proof.explicit_member_uids.iter().all(|id| *id == uid)
            })
    };
    let unsafe_dir = || error(2, "unsafe or changed quarantine workspace");
    let root =
        Root::open_private_workspace(ctx.repo.join(".oms"), private).map_err(|_| unsafe_dir())?;
    let (dir, _) = root
        .pinned_metadata(OsStr::new(LEAF))
        .map_err(|_| unsafe_dir())?;
    require(
        dir.st_uid == uid && dir.st_mode & 0o7777 == 0o700,
        "private .oms required",
    )?;
    let (original, initial) = read(&root, LEAF)?;
    let Recovery {
        mut report,
        replacement,
        name,
    } = prepare(&original, line)?;
    ignored(&ctx.repo, report.text("backup"))?;
    if !opts.flag("apply") {
        return json_output(0, &report);
    }

    check_proof(&report, opts.get(LEDGER), opts.get(ROW))?;
    let guard = storage::failure_lock(&ctx.repo.join(STORE), ctx.interrupted)?;
    let check = |snapshot: Option<&Stat>| {
        // The exact bytes and inode observed before waiting must still
        // describe the same line and both hashes under the writer locks.
        check_proof(&report, opts.get(LEDGER), opts.get(ROW))?;
        root.recheck_private_workspace(private)
            .map_err(|_| unsafe_dir())?;
        ignored(&ctx.repo, report.text("backup"))?;
        if let Some(stat) = snapshot {
            verify(&root, &name, &original, stat)?;
        }
        verify(&root, LEAF, &original, &initial)?;
        guard.check()?;
        checkpoint(ctx.interrupted)
    };
    check(None)?;
    let snapshot = stage(&root, &name, &original)?;
    let digest = json::sha(&replacement);
    let publication = root.atomic_mutate_checked(
        Path::new(LEAF),
        MutationOptions {
            read: READ,
            expected_exists: Some(true),
            max_output: storage::MAX_STREAM,
            ..Default::default()
        },
        |bytes| {
            require(bytes == original, "ledger drift before replacement")?;
            Ok(replacement)
        },
        || check(Some(&snapshot)),
    );
    let verified = match publication {
        Err(MutationError::Transform(e)) => return Err(e),
        Err(MutationError::Storage {
            phase: MutationPhase::BeforePublication,
            ..
        }) => return Err(error(2, "ledger replacement refused; snapshot staged")),
        Err(_) => false,
        Ok(outcome) => {
            root.pinned_private_directory()
                .is_ok_and(|fd| fs::fsync(fd).is_ok())
                && read(&root, LEAF).is_ok_and(|(bytes, _)| bytes == outcome.bytes)
                && verify(&root, &name, &original, &snapshot).is_ok()
                && ignored(&ctx.repo, report.text("backup")).is_ok()
                && root.recheck_private_workspace(private).is_ok()
                && guard.check().is_ok()
                && checkpoint(ctx.interrupted).is_ok()
        }
    };
    if !verified {
        report.set("outcome", string("publication_uncertain"))?;
        report.set("intended_sha256", string(digest))?;
        let mut output = json_output(1, &report)?;
        output.2 = b"quarantine publication uncertain; reconcile before retry\n".to_vec();
        return Ok(output);
    }
    report.set("outcome", string("applied"))?;
    report.set("published_sha256", string(digest))?;
    json_output(0, &report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_redirect_and_child_marker_is_independently_disqualifying() {
        use std::os::unix::ffi::OsStringExt;
        let repo = Path::new("/synthetic");
        assert!(canonical_environment(repo, |_| None));
        for key in [
            "OMS_STATE_REPO",
            "OMS_FAIL_LEDGER",
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_COMMON_DIR",
            "OMS_HARNESS_CHILD",
            "OMS_HARNESS_DELEGATE_DEPTH",
        ] {
            for value in [OsString::from("1"), OsString::from_vec(vec![0xff])] {
                assert!(
                    !canonical_environment(repo, |k| (k == key).then(|| value.clone())),
                    "{key}"
                );
            }
        }
    }

    #[test]
    fn only_one_interior_syntax_error_is_recoverable() {
        let first =
            " { \"event\":\"fail\",\"fingerprint\":\"old\",\"cmd\":\"private-command\" }\r\n";
        let last = "{\"event\":\"resolved\",\"fingerprint\":\"old\",\"how\":\"private-note\"}\n";
        let bad = "{\"summary\":\"private-fragment\n";
        let bytes = format!("{first}{bad}{last}");
        let recovery = prepare(bytes.as_bytes(), 2).unwrap();
        let report = &recovery.report;
        assert_eq!(report.text("ledger_sha256"), json::sha(&bytes));
        assert_eq!(report.text("row_sha256"), json::sha(bad));
        let ledger = json::sha(&bytes);
        let row = json::sha(bad);
        check_proof(report, &ledger, &row).unwrap();
        assert!(check_proof(report, &ledger, &json::sha(bad.trim_end())).is_err());
        let appended = prepare(format!("{bytes}{last}").as_bytes(), 2).unwrap();
        assert!(check_proof(&appended.report, &ledger, &row).is_err());
        let changed = String::from_utf8(recovery.replacement).unwrap();
        let marker = changed
            .strip_prefix(first)
            .unwrap()
            .strip_suffix(last)
            .unwrap();
        assert!(!marker.contains("private-"));
        assert!(marker.ends_with('\n') && marker.lines().count() == 1);
        assert!(
            !String::from_utf8(json::canonical(report).unwrap())
                .unwrap()
                .contains("private-")
        );
        let (rows, bad_count) = storage::parse_rows(changed.as_bytes());
        assert_eq!((rows.len(), bad_count), (3, 0));
        assert!(rows.iter().all(complete_row));
        let projected = super::super::project(&rows, 0, "other-head", i64::MAX).unwrap();
        let entry = projected
            .get("failures")
            .array()
            .unwrap()
            .iter()
            .find(|r| r.text("fingerprint") == report.text("fingerprint"))
            .unwrap();
        assert_eq!(entry.text("attention"), "actionable");
        assert!(!entry.get("resolved").truth() && !entry.get("expired").truth());
        assert!(prepare(changed.as_bytes(), 2).is_err());
        assert!(inspect(bytes.as_bytes(), 2, "old").is_err());
        for body in [
            "".to_owned(),
            " \t".to_owned(),
            "null".to_owned(),
            "[]".to_owned(),
            r#"{"schema":3,"event":"fail","fingerprint":"new"}"#.to_owned(),
            r#"{"schema":1,"schema":2}"#.to_owned(),
            "1".repeat(4301),
            format!("{}0{}", "[".repeat(1025), "]".repeat(1025)),
            "x".repeat(storage::MAX_FILE + 1),
        ] {
            assert!(prepare(format!("{first}{body}\n{last}").as_bytes(), 2).is_err());
        }
        for (input, line) in [
            (String::new(), 2),
            (format!("{bad}{last}"), 1),
            (format!("{first}{bad}"), 2),
            (format!("{first}{bad}{bad}{last}"), 2),
            (format!("{first}{last}{last}"), 2),
            (format!("{first}{bad}{{}}\n"), 2),
            (format!("{first}{bad}\n{last}"), 2),
            (format!("{first}{bad}{}", last.trim_end()), 2),
            (format!("{first}{bad}{last}tail"), 2),
            (format!("{first}{bad}{last}"), 4),
        ] {
            assert!(prepare(input.as_bytes(), line).is_err());
        }
    }
}
