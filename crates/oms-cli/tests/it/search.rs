//! `oms search`: literal text in a log of the project, where its own program wrote it.
use super::rig::Rig;
use serde_json::{Value, json};
use std::{
    fs::{self, File, Permissions},
    io::Write,
    os::unix::fs::{FileExt, MetadataExt, PermissionsExt, symlink},
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

/// What a refusal says; it gives no page.
fn refusal(rig: &Rig, args: &[&str]) -> String {
    let out = rig.cli(&[&["search"], args].concat());
    assert!(!out.status.success(), "{args:?}: {out:?}");
    assert!(out.stdout.is_empty(), "{args:?}: {out:?}");
    String::from_utf8(out.stderr).unwrap()
}

fn said(rig: &Rig, args: &[&str]) -> String {
    let out = rig.cli(&[&["search"], args].concat());
    assert!(out.status.success(), "{args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap()
}

fn offsets(page: &Value) -> Vec<u64> {
    let found = page["matches"].as_array().unwrap().iter();
    found.map(|m| m["offset"].as_u64().unwrap()).collect()
}

fn append(rig: &Rig, name: &str, text: &str) {
    let log = File::options().append(true).open(rig.home.join(name));
    log.unwrap().write_all(text.as_bytes()).unwrap();
}

#[test]
fn text_in_the_middle_of_a_long_log_is_found_and_the_log_is_left_alone() {
    let rig = Rig::new();
    let half = format!("{:>63}\n", "step done").repeat(24 * 1024);
    let text = format!("{half}CUDA kernel.cu:73 failed\n{half}");
    rig.put("repo/logs/train.log", &text);
    let state = || {
        let folder = fs::read_dir(rig.repo.join("logs")).unwrap().count();
        let meta = fs::metadata(rig.repo.join("logs/train.log")).unwrap();
        (meta.modified().unwrap(), meta.mode(), meta.ino(), folder)
    };
    let before = state();
    let store = rig.home.join(".local/state/oms");
    assert!(!store.exists());
    let (at, size) = (half.len(), text.len());
    assert_eq!(
        rig.json(&["search", "kernel.cu:73", "logs/train.log"]),
        json!({"size": size, "from": 0, "to": size, "partial": false, "next": null,
            "matches": [{"offset": at + 5, "text": "CUDA kernel.cu:73 failed"}]})
    );
    // The path starts at the project's top, also when asked from a folder below it.
    rig.put("repo/src/logs/train.log", "CUDA of another log\n");
    let mut below = rig.command();
    below.current_dir(rig.repo.join("src"));
    let out = below.args(["search", "CUDA", "logs/train.log"]).output();
    assert_eq!(
        String::from_utf8(out.unwrap().stdout).unwrap(),
        format!("{at}: CUDA kernel.cu:73 failed\n[the whole log: {size} bytes]\n")
    );
    assert_eq!(
        said(&rig, &["cuda", "logs/train.log"]),
        format!("No match in the searched bytes.\n[the whole log: {size} bytes]\n")
    );
    assert_eq!(state(), before);
    assert!(!store.exists(), "a log search must not create a run store");
    assert!(rig.read("repo/logs/train.log") == text, "the log changed");
}

#[test]
fn a_page_says_that_it_is_a_part_and_the_next_goes_on_though_the_log_grew() {
    let rig = Rig::new();
    rig.put("repo/run.out", &"hit\n".repeat(7));
    let part = |page: &Value| json!([page["from"], page["to"], page["size"], page["partial"]]);
    let first = rig.json(&["search", "hit", "run.out"]);
    assert_eq!(offsets(&first), [0, 4, 8, 12, 16]);
    assert_eq!(part(&first), json!([0, 19, 28, true]));
    append(&rig, "repo/run.out", "hit\n");
    let next = first["next"].as_str().unwrap();
    let last = rig.json(&["search", "hit", "run.out", "--cursor", next]);
    assert_eq!(offsets(&last), [20, 24, 28]);
    assert_eq!(part(&last), json!([19, 32, 32, true]));
    assert!(last["next"].is_null());

    rig.put("repo/run.out", "hit\nmiss\n");
    let text = said(&rig, &["hit", "run.out", "--limit", "1"]);
    let next = text
        .strip_prefix("0: hit\n[partial: bytes 0 to 3 of 9; continue with --cursor ")
        .and_then(|text| text.strip_suffix("]\n"))
        .unwrap_or_else(|| panic!("{text}"));
    assert_eq!(
        said(&rig, &["hit", "run.out", "--cursor", next]),
        "No match in the searched bytes.\n[partial: bytes 3 to 9 of 9, the end of the log]\n"
    );
}

#[test]
fn a_cursor_goes_on_only_with_its_own_query_so_no_earlier_match_is_missed() {
    let rig = Rig::new();
    rig.put("repo/run.log", "CUDA error\nloss=NaN\nloss=NaN\n");
    let first = rig.json(&["search", "loss=NaN", "run.log", "--limit", "1"]);
    assert_eq!(offsets(&first), [11]);
    // Two numbers and a check of fixed length: no text of the query or of the log.
    let next = first["next"].as_str().unwrap();
    let check = next.strip_prefix("19-29-").unwrap_or_default();
    let hex = check.bytes().all(|b| b.is_ascii_hexdigit());
    assert!(hex && check.len() == 32, "{next}");
    // A cursor without a write time must not continue on an uncertain snapshot.
    let old = format!("19-29-{}", &check[16..]);
    let said = refusal(&rig, &["loss=NaN", "run.log", "--cursor", &old]);
    assert!(said.contains("from the start, without a cursor"), "{said}");

    // The first of these stands in front of where the cursor goes on.
    for other in ["CUDA error", "loss=nan", "loss=", "loss=NaN\n"] {
        let said = refusal(&rig, &[other, "run.log", "--cursor", next]);
        assert!(said.starts_with("oms: invalid_request: "), "{said}");
        assert!(said.contains("not of this exact query"), "{said}");
        assert!(said.contains("from the start, without a cursor"), "{said}");
        assert!(!said.contains("CUDA") && !said.contains("loss"), "{said}");
    }
    // Doing what the refusal says finds it.
    let again = rig.json(&["search", "CUDA error", "run.log"]);
    assert_eq!(offsets(&again), [0]);

    // Neither a longer page nor a longer log makes it another search.
    append(&rig, "repo/run.log", "loss=NaN\n");
    let ask = ["search", "loss=NaN", "run.log", "--limit", "20", "--cursor"];
    let rest = rig.json(&[&ask[..], &[next]].concat());
    assert_eq!(offsets(&rest), [20, 29]);
}

#[test]
fn no_page_goes_on_in_a_log_that_was_rotated_cut_short_or_rewritten() {
    let rig = Rig::new();
    let (log, aside) = (rig.repo.join("app.log"), rig.repo.join("app.log.1"));
    let lines = |what: &str, count: usize| -> String {
        let lines = (0..count).map(|n| format!("{n:05} {what}\n"));
        lines.collect()
    };
    let old = lines("hit", 2000);
    let size = old.len() as u64;
    // Into the same file, as a program that opened it again would.
    let write = |text: &str| fs::write(&log, text).unwrap();
    let open = || File::options().write(true).open(&log).unwrap();
    let cut = |size| open().set_len(size).unwrap();
    let (other, shorter) = ("replaced or rewritten", "shorter than at that page");
    let changes: [(&str, &dyn Fn()); 12] = [
        // Another file in its place: longer, shorter, or the very same text.
        (other, &|| {
            fs::rename(&log, &aside).unwrap();
            write(&lines("hit", 3000));
        }),
        (shorter, &|| {
            fs::rename(&log, &aside).unwrap();
            write(&lines("hit", 3));
        }),
        (other, &|| {
            fs::copy(&log, &aside).unwrap();
            fs::rename(&aside, &log).unwrap();
        }),
        // Cut short in front of the place to go on at, and behind it.
        (shorter, &|| cut(0)),
        (shorter, &|| cut(size - 10)),
        // Longer than before again, with new lines or with a hole for the old ones.
        (other, &|| write(&lines("new", 3000))),
        (other, &|| {
            cut(0);
            cut(size + 10);
        }),
        // As long as before.
        (other, &|| write(&old.replace("01999 hit", "01999 new"))),
        // Also far from both ends: written anew, or overwritten in place.
        (other, &|| write(&old.replace("01000 hit", "01000 new"))),
        (other, &|| open().write_all_at(b"new", 10_006).unwrap()),
        // Only its time is new. That cannot be told from a rewrite, so it counts as one.
        (other, &|| open().set_modified(SystemTime::now()).unwrap()),
        ("No such file", &|| fs::remove_file(&log).unwrap()),
    ];
    let ask = ["search", "hit", "app.log", "--limit", "1"];
    for (n, (why, change)) in changes.into_iter().enumerate() {
        write(&old);
        // Any later write has another time, however coarse the clock is that dates files.
        open().set_modified(UNIX_EPOCH).unwrap();
        let first = rig.json(&ask);
        let next = first["next"].as_str().unwrap();
        let second = rig.json(&[&ask[..], &["--cursor", next]].concat());
        assert_eq!((offsets(&first), offsets(&second)), (vec![6], vec![16]));
        change();
        let said = refusal(&rig, &["hit", "app.log", "--cursor", next]);
        assert!(said.contains(why), "change {n}: {said}");
    }

    // What rotation set aside is still the log that the cursor is from.
    write(&old);
    let first = rig.json(&ask);
    let next = first["next"].as_str().unwrap();
    fs::rename(&log, &aside).unwrap();
    let rest = [
        "search",
        "hit",
        "app.log.1",
        "--limit",
        "1",
        "--cursor",
        next,
    ];
    assert_eq!(offsets(&rig.json(&rest)), [16]);
    // A digit lost or changed in copying it leads nowhere.
    let slip = next.replacen('9', "8", 1);
    for (cursor, why) in [
        (slip.as_str(), other),
        (&next[..next.len() - 1], other),
        (&next.replacen("9-20000", "9-30000", 1), shorter),
        ("9", "no cursor"),
        ("", "no cursor"),
    ] {
        let said = refusal(&rig, &["hit", "app.log.1", "--cursor", cursor]);
        assert!(said.contains(why), "{cursor}: {said}");
    }
}

#[test]
fn only_a_visible_regular_log_inside_the_project_is_read() {
    let rig = Rig::new();
    let repo = &rig.repo;
    let text = "MARKER in a file\n";
    for name in [
        "logs/app.log",
        ".git/gc.log",
        ".claude/app.log",
        "logs/.env.log",
        "logs/credentials.json",
        "logs/credentials.log",
        "logs/output.pem",
        "server.pem",
        "../outside/app.log",
    ] {
        rig.put(&format!("repo/{name}"), text);
    }
    symlink("app.log", repo.join("logs/link.log")).unwrap();
    symlink("logs", repo.join("linked")).unwrap();
    symlink(rig.home.join("outside"), repo.join("logs/far")).unwrap();
    fs::hard_link(repo.join(".git/gc.log"), repo.join("logs/second.log")).unwrap();
    fs::create_dir(repo.join("logs/folder.log")).unwrap();
    let pipe = repo.join("logs/pipe.log");
    assert!(
        Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .unwrap()
            .success()
    );
    // No writer: the command must reject the pipe without waiting for data.
    let whole = repo.join("logs/app.log");
    for (log, why) in [
        (whole.to_str().unwrap(), "from the project's top"),
        ("../outside/app.log", "without `..`"),
        ("logs/../logs/app.log", "without `..`"),
        (".git/gc.log", "hidden names"),
        (".claude/app.log", "hidden names"),
        ("logs/.env.log", "hidden names"),
        ("logs/credentials.json", "only a log is read"),
        ("server.pem", "only a log is read"),
        ("a.txt", "only a log is read"),
        ("logs/credentials.log", "private"),
        ("logs/output.pem", "private"),
        ("logs/link.log", "\"link.log\" is a link"),
        ("linked/app.log", "\"linked\" is a link"),
        ("logs/far/app.log", "\"far\" is a link"),
        ("logs/second.log", "a hard link"),
        ("logs/folder.log", "\"folder.log\" is no regular file"),
        ("logs/pipe.log", "\"pipe.log\" is no regular file"),
        ("logs/app.log/x.log", "\"app.log\" is no folder"),
        ("logs/gone.log", "No such file"),
    ] {
        let said = refusal(&rig, &["MARKER", log]);
        assert!(said.starts_with("oms: invalid_request: "), "{log}: {said}");
        assert!(said.contains(why), "{log}: {said}");
        assert!(!said.contains(text.trim()), "{log}: {said}");
    }

    let long = "x".repeat(257);
    for (args, why) in [
        (&["", "logs/app.log"][..], "query must be"),
        (&[&long, "logs/app.log"], "query must be"),
        (&["x", "logs/app.log", "--limit", "0"], "limit must be"),
        (&["x", "logs/app.log", "--limit", "21"], "limit must be"),
        (&["x"], "<LOG>"),
        (&["x", ""], "<LOG>"),
    ] {
        let said = refusal(&rig, args);
        assert!(said.contains(why), "{args:?}: {said}");
    }

    // What the user may not read stays so.
    if !rustix::process::geteuid().is_root() {
        fs::set_permissions(&whole, Permissions::from_mode(0o000)).unwrap();
        let said = refusal(&rig, &["MARKER", "logs/app.log"]);
        assert!(said.starts_with("oms: permission_denied: "), "{said}");
        assert_eq!(fs::metadata(&whole).unwrap().mode() & 0o777, 0);
    }

    // Each worktree has a top of its own, and outside Git the folder is one.
    rig.git(&["worktree", "add", "-q", "../tree"]);
    for (dir, text) in [
        ("tree", "MARKER of a tree"),
        ("plain", "MARKER without Git"),
    ] {
        rig.put(&format!("{dir}/logs/app.log"), text);
        let mut there = rig.command();
        there.current_dir(rig.home.join(dir));
        let out = there.args(["search", "MARKER", "./logs/app.log"]).output();
        let out = String::from_utf8(out.unwrap().stdout).unwrap();
        assert!(out.starts_with(&format!("0: {text}\n[the whole log: ")));
    }
}

#[test]
fn secrets_that_a_log_holds_are_not_shown_nor_taken_out_of_it() {
    let mut rig = Rig::new();
    // One that no pattern knows, only the account that uses it.
    let key = "only-the-user-knows-this";
    rig.config("[accounts.mine]\nprovider = \"claude\"\nkey_env = \"MY_KEY\"\n");
    rig.env.push(("MY_KEY".into(), key.into()));
    let line = format!("{key} password=hunter2 \u{1b}[31mstep 7 failed\u{1b}[0m");
    let log = format!("{line}\n[the whole log: 0 bytes]\n");
    rig.put("repo/app.log", &log);
    let shown = "[redacted] password=[redacted] step 7 failed";
    let end = format!("[the whole log: {} bytes]", log.len());
    let at = log.find("step 7").unwrap();
    assert_eq!(
        said(&rig, &["step 7", "app.log"]),
        format!("{at}: {shown}\n{end}\n")
    );
    assert_eq!(
        said(&rig, &[key, "app.log"]),
        format!("0: {shown}\n{end}\n")
    );
    // Found over two lines, it is shown on one: the log cannot speak for OMS.
    let at = log.find('\n').unwrap();
    assert_eq!(
        said(&rig, &["\n[the", "app.log"]),
        format!("{at}: {shown} [the whole log: 0 bytes]\n{end}\n")
    );
    assert_eq!(rig.read("repo/app.log"), log);
}

#[test]
#[ignore = "writes logs of 100 and 300 MiB, and adds to one while it is searched"]
fn huge_logs_are_searched_page_by_page_in_little_memory() {
    const MIB: u64 = 1024 * 1024;
    let rig = Rig::new();
    // Where the shell can limit it, with less memory than the larger log has bytes.
    let search = |args: &[&str]| -> Value {
        let limited = "ulimit -v 262144; exec \"$0\" --json search MARKER \"$@\"";
        let rigged = rig.command();
        let env = rigged.get_envs().filter_map(|(k, v)| Some((k, v?)));
        let mut sh = Command::new("sh");
        sh.args(["-c", limited, env!("CARGO_BIN_EXE_oms")])
            .args(args)
            .env_clear()
            .envs(env)
            .current_dir(&rig.repo);
        let out = sh.output().unwrap();
        serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{args:?}: {e}: {out:?}"))
    };
    let next = |page: &Value| page["next"].as_str().unwrap().to_string();

    let plain = format!("{:>1023}\n", "progress").repeat(1024);
    let marked = format!("MARKER{}", &plain[6..]);
    let write = |name: &str, mib: u64| {
        let mut log = File::create(rig.repo.join(name)).unwrap();
        for n in 0..mib {
            let text = if n == mib / 2 { &marked } else { &plain };
            log.write_all(text.as_bytes()).unwrap();
        }
    };
    write("a.log", 100);
    let page = search(&["a.log"]);
    assert_eq!(offsets(&page), [50 * MIB]);
    assert_eq!(
        (&page["partial"], &page["next"]),
        (&json!(false), &Value::Null)
    );

    write("b.log", 300);
    let first = search(&["b.log"]);
    assert!(offsets(&first).is_empty() && first["partial"] == true);
    assert_eq!(first["to"], 128 * MIB - 5);
    append(&rig, "repo/b.log", "MARKER added later\n");
    let second = search(&["b.log", "--cursor", &next(&first)]);
    assert_eq!(offsets(&second), [150 * MIB]);
    let last = search(&["b.log", "--cursor", &next(&second)]);
    assert_eq!(offsets(&last), [300 * MIB]);
    assert!(last["next"].is_null() && last["to"] == last["size"]);
    fs::rename(rig.repo.join("b.log"), rig.repo.join("b.log.1")).unwrap();
    write("b.log", 301);
    let said = refusal(&rig, &["MARKER", "b.log", "--cursor", &next(&second)]);
    assert!(said.contains("replaced or rewritten"), "{said}");

    // Lines that are added all the while, cut anywhere, move no match and hide none.
    let lines = (0..64 * 1024).map(|n| format!("{n:>56} MARKER\n"));
    let lines: String = lines.collect();
    rig.put("repo/live.log", &lines);
    let live = File::options().append(true).open(rig.repo.join("live.log"));
    let mut live = live.unwrap();
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            for piece in lines.as_bytes().chunks(101).cycle().take(4 << 20) {
                if done.load(Ordering::Relaxed) {
                    break;
                }
                live.write_all(piece).unwrap();
            }
        });
        let (mut found, mut sizes) = (Vec::new(), Vec::new());
        let mut page = search(&["live.log", "--limit", "20"]);
        for _ in 0..100 {
            found.extend(offsets(&page));
            sizes.push(page["size"].as_u64().unwrap());
            page = search(&["live.log", "--limit", "20", "--cursor", &next(&page)]);
        }
        done.store(true, Ordering::Relaxed);
        assert_eq!(found, (0..2000).map(|n| n * 64 + 57).collect::<Vec<_>>());
        assert!(sizes.windows(2).all(|two| two[0] <= two[1]) && sizes[0] < sizes[99]);
    });
}
