#![forbid(unsafe_code)]
use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};
static SERIAL: AtomicU64 = AtomicU64::new(0);
fn clean_env_child(command: &mut Command) -> &mut Command {
    command.env_clear();
    for name in ["PATH", "TMPDIR", "LANG", "LC_ALL", "TZ"] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
}
const CHILD_ENV: &str = "CONTRACT_CHILD";
fn isolated(name: &str, body: impl FnOnce()) {
    isolated_env(name, &[], body);
}
fn isolated_env(name: &str, vars: &[(&str, &str)], body: impl FnOnce()) {
    if std::env::var(CHILD_ENV).as_deref() == Ok(name) {
        body();
        return;
    }
    let home = Repo::new();
    let mut command = Command::new(std::env::current_exe().unwrap());
    let output = clean_env_child(&mut command)
        .args(["--exact", name, "--nocapture"])
        .env("HOME", &home.0)
        .env(CHILD_ENV, name)
        .envs(vars.iter().copied())
        .output()
        .unwrap();
    let out = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.status.success(), "{out}");
    assert!(out.contains("1 passed;"), "child ran no test: {out}");
}
struct Repo(PathBuf);
impl Repo {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "oms-contract-{}-{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        let repo = Self(path.canonicalize().unwrap());
        repo.git(&["init", "-q"]);
        repo
    }
    fn git(&self, args: &[&str]) {
        let mut command = Command::new("git");
        let output = clean_env_child(&mut command)
            .arg("-C")
            .arg(&self.0)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    fn write(&self, name: &str, body: impl AsRef<[u8]>) {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
}
impl Drop for Repo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn args(values: &[&str]) -> Vec<OsString> {
    values.iter().map(OsString::from).collect()
}
static STOP: AtomicBool = AtomicBool::new(false);
use oms_command_room::{
    LocalServices, Services, run_with_services,
    value::{Value, parse},
};
struct FixtureOperations<'a>(&'a [oms_command_room::Attempt]);
impl oms_command_room::OperationsRead for FixtureOperations<'_> {
    fn attempts(&self) -> &[oms_command_room::Attempt] {
        self.0
    }
    fn check(&self) -> oms_command_room::Result<()> {
        Ok(())
    }
}
struct FixtureServices<'a>(&'a [oms_command_room::Attempt]);
const EMPTY: FixtureServices = FixtureServices(&[]);
impl Services for FixtureServices<'_> {
    fn state_repository(&self, path: &Path) -> oms_command_room::Result<PathBuf> {
        LocalServices.state_repository(path)
    }
    fn canonical_provider(&self, provider: &str) -> oms_command_room::Result<String> {
        LocalServices.canonical_provider(provider)
    }
    fn operations<'a>(
        &'a self,
        _: &Path,
    ) -> oms_command_room::Result<Box<dyn oms_command_room::OperationsRead + 'a>> {
        Ok(Box::new(FixtureOperations(self.0)))
    }
}
fn run(repo: &Repo, values: &[&str]) -> (i32, Vec<u8>, Vec<u8>) {
    run_with_services(&args(values), &repo.0, &STOP, &EMPTY)
}
fn success(output: (i32, Vec<u8>, Vec<u8>)) -> Value {
    assert_eq!(output.0, 0, "{}", String::from_utf8_lossy(&output.2));
    parse(&output.1, 1024 * 1024).unwrap()
}
#[test]
fn torn_room_tail_is_preserved_and_recovered() {
    isolated("torn_room_tail_is_preserved_and_recovered", || {
        use std::io::Write;
        let repo = Repo::new();
        success(run(
            &repo,
            &[
                "new",
                "--id",
                "torn-room",
                "--participant",
                "owner",
                "--json",
            ],
        ));
        success(run(
            &repo,
            &[
                "join",
                "--id",
                "torn-room",
                "--participant",
                "owner",
                "--role",
                "main",
                "--provider",
                "codex",
                "--json",
            ],
        ));
        let before_updates = success(run(
            &repo,
            &[
                "updates",
                "--id",
                "torn-room",
                "--participant",
                "owner",
                "--json",
            ],
        ));
        let cursor = before_updates["cursor"].as_str().unwrap();
        let path = repo.0.join(".oms/threads/torn-room.jsonl");
        let prefix = fs::read(&path).unwrap();
        let torn = b"{\"thread\":\"torn";
        fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(torn)
            .unwrap();
        std::thread::scope(|scope| {
            let a = scope.spawn(|| {
                run(
                    &repo,
                    &[
                        "send",
                        "--id",
                        "torn-room",
                        "--participant",
                        "owner",
                        "--to",
                        "all",
                        "--text",
                        "first",
                        "--kind",
                        "answer",
                        "--json",
                    ],
                )
            });
            let b = scope.spawn(|| {
                run(
                    &repo,
                    &[
                        "send",
                        "--id",
                        "torn-room",
                        "--participant",
                        "owner",
                        "--to",
                        "all",
                        "--text",
                        "second",
                        "--kind",
                        "answer",
                        "--json",
                    ],
                )
            });
            success(a.join().unwrap());
            success(b.join().unwrap());
        });
        let evidence: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| {
                p.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("torn-room.jsonl.torn-")
            })
            .collect();
        assert_eq!(evidence.len(), 1);
        assert_eq!(fs::read(&evidence[0]).unwrap(), torn);
        assert!(fs::read(&path).unwrap().starts_with(&prefix));
        let updates = success(run(
            &repo,
            &[
                "updates",
                "--id",
                "torn-room",
                "--participant",
                "owner",
                "--after",
                cursor,
                "--json",
            ],
        ));
        assert!(updates["turns"].as_array().is_some());
        success(run(
            &repo,
            &[
                "send",
                "--id",
                "torn-room",
                "--participant",
                "owner",
                "--to",
                "all",
                "--text",
                "third",
                "--json",
            ],
        ));
        assert_eq!(
            fs::read_dir(path.parent().unwrap())
                .unwrap()
                .filter_map(|e| e.ok())
                .filter(|e| e
                    .file_name()
                    .to_string_lossy()
                    .starts_with("torn-room.jsonl.torn-"))
                .count(),
            1
        );
        let healthy = fs::read(&path).unwrap();
        fs::write(&path, &healthy[..healthy.len() - 1]).unwrap();
        assert_ne!(
            run(
                &repo,
                &[
                    "send",
                    "--id",
                    "torn-room",
                    "--participant",
                    "owner",
                    "--to",
                    "all",
                    "--text",
                    "refused",
                    "--json"
                ]
            )
            .0,
            0
        );
        assert_eq!(fs::read(&path).unwrap(), healthy[..healthy.len() - 1]);
        let mut corrupt = healthy.clone();
        corrupt.extend_from_slice(b"{bad\n{}\n{partial");
        fs::write(&path, &corrupt).unwrap();
        assert_ne!(
            run(
                &repo,
                &[
                    "send",
                    "--id",
                    "torn-room",
                    "--participant",
                    "owner",
                    "--to",
                    "all",
                    "--text",
                    "refused",
                    "--json"
                ]
            )
            .0,
            0
        );
        assert_eq!(fs::read(&path).unwrap(), corrupt);
        assert_eq!(fs::read(&evidence[0]).unwrap(), torn);
    });
}
#[test]
fn ownership_help_and_resolution() {
    isolated("ownership_help_and_resolution", || {
        let repo = Repo::new();
        assert!(oms_command_room::owns(&args(&["--invalid"])));
        let help = run(&repo, &["--help"]);
        assert_eq!(help.0, 0);
        assert!(String::from_utf8_lossy(&help.1).contains("--after"));
        repo.write("nested/file", "fixture");
        assert_eq!(
            LocalServices
                .state_repository(&repo.0.join("nested"))
                .unwrap(),
            repo.0
        );
        assert!(
            LocalServices
                .state_repository(&repo.0.join("absent"))
                .is_err()
        );
        assert!(
            LocalServices
                .state_repository(&repo.0.join("nested/file"))
                .is_err()
        );
        let managed = repo.0.join("oh-my-setting-scratch.fixture/wt-fixture");
        fs::create_dir_all(&managed).unwrap();
        let mut command = Command::new("git");
        assert!(
            clean_env_child(&mut command)
                .arg("-C")
                .arg(&managed)
                .args(["init", "-q"])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            LocalServices
                .state_repository(&managed)
                .unwrap_err()
                .message
                .contains("managed scratch")
        );
    });
}
#[test]
fn desktop_participant_reader_pages_only_shared_messages() {
    isolated(
        "desktop_participant_reader_pages_only_shared_messages",
        || {
            let repo = Repo::new();
            success(run(
                &repo,
                &["new", "--id", "scope-room", "--participant", "owner"],
            ));
            let native = "01900000-0000-7000-8000-000000000002";
            for (id, provider, role) in [
                ("owner", "codex", "main"),
                ("agy-lead", "antigravity", "worker"),
                ("other", "claude", "worker"),
            ] {
                let mut argv = vec![
                    "join",
                    "--id",
                    "scope-room",
                    "--participant",
                    id,
                    "--provider",
                    provider,
                    "--role",
                    role,
                ];
                if id == "owner" {
                    argv.extend(["--native-session", native]);
                }
                success(run(&repo, &argv));
            }
            let post = |from: &str, to: &str, body: &str| {
                success(run(
                    &repo,
                    &[
                        "send",
                        "--id",
                        "scope-room",
                        "--participant",
                        from,
                        "--to",
                        to,
                        "--text",
                        body,
                    ],
                ))
            };
            post("other", "agy-lead", "private sibling text");
            post("owner", "other", "another participant only");
            for n in 1..=15 {
                post("agy-lead", "owner", &format!("answer {n}"));
            }
            use sha2::{Digest, Sha256};
            let hash = format!("{:x}", Sha256::digest(native.as_bytes()));
            let digest = &hash[..32];
            let room = oms_command_room::Room::open(
                &repo.0,
                Default::default(),
                &EMPTY,
                &STOP,
                false,
                false,
            )
            .unwrap();
            let latest = room
                .desktop_chat("scope-room", "agy-lead", digest, None)
                .unwrap();
            assert_eq!(latest.text("provider"), "antigravity");
            assert_eq!(latest.list("messages").len(), 12);
            assert_eq!(
                latest.list("messages").last().unwrap().text("text"),
                "answer 15"
            );
            let older = room
                .desktop_chat(
                    "scope-room",
                    "agy-lead",
                    digest,
                    latest["nextBefore"].as_u64(),
                )
                .unwrap();
            assert_eq!(older.list("messages").len(), 3);
            assert_eq!(older.list("messages")[0].text("text"), "answer 1");
            assert!(older["nextBefore"].is_null());
            for (id, who, selector) in [
                ("scope-room", "unknown", digest),
                ("unknown", "agy-lead", digest),
                ("scope-room", "agy-lead", "00000000000000000000000000000000"),
            ] {
                assert!(room.desktop_chat(id, who, selector, None).is_err());
            }
        },
    );
}

#[test]
fn explicit_main_resume_keeps_the_participant_and_its_mail() {
    isolated(
        "explicit_main_resume_keeps_the_participant_and_its_mail",
        || {
            let repo = Repo::new();
            resume_scenario(&repo, "resume-room");
            late_ack_scenario(&repo, "ack-retry");
        },
    );
}
#[test]
fn completion_notice_reaches_only_the_current_main_once() {
    isolated(
        "completion_notice_reaches_only_the_current_main_once",
        || {
            let repo = Repo::new();
            let log =
                |room_id: &str| fs::read(repo.0.join(format!(".oms/threads/{room_id}.jsonl")));
            let enroll = |id: &str| {
                success(run(&repo, &["new", "--id", id, "--json"]));
                for argv in [
                    &[
                        "--participant",
                        "main",
                        "--role",
                        "main",
                        "--native-session",
                        "notice-session-1",
                    ][..],
                    &[
                        "--participant",
                        "w1",
                        "--role",
                        "worker",
                        "--parent",
                        "main",
                    ],
                ] {
                    let base = ["join", "--id", id, "--provider", "codex", "--json"];
                    success(run(&repo, &[&base[..], argv].concat()));
                }
            };
            let (id, old, carried) = ("notice-resume", "notice-rollover", "notice-carry");
            enroll(id);
            enroll(old);
            enroll(carried);
            let room = oms_command_room::Room::open(
                &repo.0,
                Default::default(),
                &EMPTY,
                &STOP,
                false,
                false,
            )
            .unwrap();
            let event = parse(br#"{"kind":"call-result","event_id":"result-0123","task_id":"task-n","call_id":"w1","role":"worker","access":"write","exit":0,"verify_status":"passed","verify_exit":0,"artifact":".oms/artifacts/delegate/codex-delegate-20261211T071405Z-21820850.md","needs_review":true}"#, 4096).unwrap();
            // Replaying the sealed event appends the result and its notice once.
            let record = |id: &str| {
                let first = room.record_call_result(id, &event).unwrap();
                let written = log(&first).unwrap();
                assert_eq!(room.record_call_result(id, &event).unwrap(), first);
                assert_eq!(log(&first).unwrap(), written, "a replayed notice appended");
                first
            };
            let notice = |delta: &Value| {
                delta
                    .list("turns")
                    .iter()
                    .filter(|t| t["room_event"].text("id") == "result-w1")
                    .map(|t| t.text("text").to_owned())
                    .collect::<Vec<_>>()
            };
            let selected = |id: &str| {
                let (_, state) = room.selected(None, Some(id), Some("main")).unwrap();
                oms_command_room::participant(&state.unwrap(), "main")
                    .unwrap()
                    .clone()
            };
            // Resume: the notice waits for the bound attempt; the previous one gets nothing.
            assert_eq!(record(id), id);
            success(run(
                &repo,
                &["leave", "--id", id, "--participant", "w1", "--json"],
            ));
            let attempt = |name: &str, terminal: bool, native: &str| oms_command_room::Attempt {
                attempt_id: name.into(),
                tool: "panel-main".into(),
                provider: "codex".into(),
                state: if terminal { "done" } else { "working" }.into(),
                terminal,
                reason_code: None,
                created_at: String::new(),
                created_room: id.into(),
                refs: oms_command_room::value::obj([
                    ("panel_role", "main".into()),
                    ("panel_owner", "codex".into()),
                    ("panel_harness", "codex".into()),
                    ("panel_room_id", id.into()),
                    ("panel_room_participant", "main".into()),
                    ("panel_session_digest", session_digest(native).into()),
                ]),
            };
            let lifecycle = [
                attempt("main", true, "notice-session-1"),
                attempt("attempt-2", false, "notice-session-2"),
            ];
            success(run_with_services(
                &args(&[
                    "bind",
                    "--id",
                    id,
                    "--participant",
                    "main",
                    "--native-session",
                    "notice-session-2",
                    "--attempt",
                    "attempt-2",
                    "--json",
                ]),
                &repo.0,
                &STOP,
                &FixtureServices(&lifecycle),
            ));
            let bound = selected(id);
            for old in ["main", ""] {
                assert!(
                    room.deliver(id, "main", &bound, old, "", 65536, 50)
                        .unwrap()
                        .is_none(),
                    "previous attempt {old:?} received the notice"
                );
            }
            let (delta, state) = room
                .deliver(id, "main", &bound, "attempt-2", "", 65536, 50)
                .unwrap()
                .unwrap();
            assert_eq!(
                notice(&delta),
                [
                    "Call exit=0 task=task-n role=worker verify=passed verify_exit=0 needs_review artifact=.oms/artifacts/delegate/codex-delegate-20261211T071405Z-21820850.md"
                ]
            );
            let message = state
                .list("messages")
                .iter()
                .find(|m| m.text("id") == "result-w1")
                .unwrap()
                .clone();
            assert_eq!(message.text("message_kind"), "handoff");
            assert_eq!(message.list("targets"), [Value::from("main")]);
            let (again, _) = room
                .deliver(
                    id,
                    "main",
                    &bound,
                    "attempt-2",
                    delta.text("cursor"),
                    65536,
                    50,
                )
                .unwrap()
                .unwrap();
            assert!(notice(&again).is_empty(), "the notice was delivered twice");
            let status = room.status(id, false).unwrap();
            assert_eq!(status["call_results"]["w1"].text("kind"), "call-result");
            assert!(!status["call_results"]["w1"].flag("read"));
            let current = oms_command_room::Room::open(
                &repo.0,
                oms_command_room::Session {
                    main_attempt: Some("attempt-2".into()),
                    ..Default::default()
                },
                &EMPTY,
                &STOP,
                false,
                false,
            )
            .unwrap();
            current
                .acknowledge(id, "main", &["result-w1".into()])
                .unwrap();
            assert!(room.status(id, false).unwrap()["call_results"]["w1"].flag("read"));
            assert!(notice(&current.updates(id, "main", "", 65536, 50).unwrap()).is_empty());
            // Rollover: a result sealed before the rollover lands in the successor
            // and reaches the carried Main there; the sealed Room is left as found.
            let stale = selected(old);
            let next = room.rollover(old, None).unwrap();
            let sealed = log(old).unwrap();
            assert_eq!(record(old), next);
            assert_eq!(
                log(old).unwrap(),
                sealed,
                "a notice reached the sealed Room"
            );
            assert!(
                room.deliver(old, "main", &stale, "", "", 65536, 50)
                    .unwrap()
                    .is_none(),
                "the predecessor's Main received the notice"
            );
            let current = selected(&next);
            let (delta, _) = room
                .deliver(&next, "main", &current, "", "", 65536, 50)
                .unwrap()
                .unwrap();
            assert_eq!(notice(&delta).len(), 1);
            let (again, _) = room
                .deliver(&next, "main", &current, "", delta.text("cursor"), 65536, 50)
                .unwrap()
                .unwrap();
            assert!(notice(&again).is_empty(), "the notice was delivered twice");
            // An unread notice carried by a rollover absorbs a later replay.
            assert_eq!(record(carried), carried);
            let next = room.rollover(carried, None).unwrap();
            let (before_old, before_next) = (log(carried).unwrap(), log(&next).unwrap());
            assert_eq!(room.record_call_result(carried, &event).unwrap(), next);
            assert_eq!(log(carried).unwrap(), before_old);
            assert_eq!(
                log(&next).unwrap(),
                before_next,
                "a replay re-sent the notice"
            );
            let unread = room.updates(&next, "main", "", 65536, 50).unwrap();
            assert_eq!(notice(&unread).len(), 1);
        },
    );
}
/// A Room with a worker call `w1` under `main`, and its recorded completion notice.
fn notice_room(repo: &Repo, id: &str) -> oms_command_room::Room<'static> {
    success(run(repo, &["new", "--id", id, "--json"]));
    for argv in [
        &["--participant", "main", "--role", "main"][..],
        &[
            "--participant",
            "w1",
            "--role",
            "worker",
            "--parent",
            "main",
        ],
    ] {
        let base = ["join", "--id", id, "--provider", "codex", "--json"];
        success(run(repo, &[&base[..], argv].concat()));
    }
    let room =
        oms_command_room::Room::open(&repo.0, Default::default(), &EMPTY, &STOP, false, false)
            .unwrap();
    let event = parse(br#"{"kind":"call-result","event_id":"result-0456","task_id":"task-n","call_id":"w1","role":"worker","access":"read","exit":0,"verify_status":"passed","needs_review":false}"#, 4096).unwrap();
    assert_eq!(room.record_call_result(id, &event).unwrap(), id);
    room
}
fn notices(delta: &Value) -> usize {
    delta
        .list("turns")
        .iter()
        .filter(|t| t["room_event"].text("id") == "result-w1")
        .count()
}
#[test]
fn rollover_keeps_an_unread_notice_from_a_departed_call() {
    isolated(
        "rollover_keeps_an_unread_notice_from_a_departed_call",
        || {
            let repo = Repo::new();
            let room = notice_room(&repo, "departed-room");
            success(run(
                &repo,
                &[
                    "leave",
                    "--id",
                    "departed-room",
                    "--participant",
                    "w1",
                    "--json",
                ],
            ));
            let next = room.rollover("departed-room", None).unwrap();
            assert_ne!(next, "departed-room");
            assert!(!room.status(&next, false).unwrap()["call_results"]["w1"].flag("read"));
            let unread = room.updates(&next, "main", "", 65536, 50).unwrap();
            assert_eq!(
                notices(&unread),
                1,
                "rollover dropped the notice: {unread:?}"
            );
            assert!(
                room.status(&next, false).unwrap()["participants"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|p| p.text("participant") != "w1" || !p.flag("joined")),
                "the departed call rejoined"
            );
            room.acknowledge(&next, "main", &["result-w1".into()])
                .unwrap();
            assert!(room.status(&next, false).unwrap()["call_results"]["w1"].flag("read"));
        },
    );
}
#[test]
fn a_previous_main_attempt_cannot_read_or_ack_after_resume() {
    isolated_env(
        "a_previous_main_attempt_cannot_read_or_ack_after_resume",
        &[("OMS_PANEL_MAIN_ATTEMPT", "main")],
        || {
            let repo = Repo::new();
            let id = "fenced-room";
            resume_scenario_head(&repo, id);
            let attempt = |name: &str, terminal: bool, native: &str| oms_command_room::Attempt {
                attempt_id: name.into(),
                tool: "panel-main".into(),
                provider: "codex".into(),
                state: if terminal { "done" } else { "working" }.into(),
                terminal,
                reason_code: None,
                created_at: String::new(),
                created_room: id.into(),
                refs: oms_command_room::value::obj([
                    ("panel_role", "main".into()),
                    ("panel_owner", "codex".into()),
                    ("panel_harness", "codex".into()),
                    ("panel_room_id", id.into()),
                    ("panel_room_participant", "main".into()),
                    ("panel_session_digest", session_digest(native).into()),
                ]),
            };
            let lifecycle = [
                attempt("main", true, "resume-session-1"),
                attempt("attempt-2", false, "resume-session-2"),
            ];
            success(run_with_services(
                &args(&[
                    "bind",
                    "--id",
                    id,
                    "--participant",
                    "main",
                    "--native-session",
                    "resume-session-2",
                    "--attempt",
                    "attempt-2",
                    "--json",
                ]),
                &repo.0,
                &STOP,
                &FixtureServices(&lifecycle),
            ));
            // This process runs as the previous attempt `main`.
            let log = repo.0.join(format!(".oms/threads/{id}.jsonl"));
            let before = fs::read(&log).unwrap();
            for (argv, reason) in [
                (
                    &["updates", "--id", id, "--participant", "main", "--json"][..],
                    "room delivery withheld",
                ),
                (
                    &[
                        "ack",
                        "--id",
                        id,
                        "--participant",
                        "main",
                        "--message",
                        "m-unread",
                        "--json",
                    ],
                    "resumed by another Main attempt",
                ),
            ] {
                let refused = run(&repo, argv);
                assert_ne!(refused.0, 0, "{argv:?} served the previous attempt");
                assert!(
                    String::from_utf8_lossy(&refused.2).contains(reason),
                    "{}",
                    String::from_utf8_lossy(&refused.2)
                );
            }
            assert_eq!(fs::read(&log).unwrap(), before, "a refused ack wrote");
            let current = oms_command_room::Room::open(
                &repo.0,
                oms_command_room::Session {
                    main_attempt: Some("attempt-2".into()),
                    ..Default::default()
                },
                &EMPTY,
                &STOP,
                false,
                false,
            )
            .unwrap();
            assert_eq!(
                turn_ids(&current.updates(id, "main", "", 65536, 50).unwrap()),
                ["m-unread", "m-all"]
            );
            current
                .acknowledge(id, "main", &["m-unread".into()])
                .unwrap();
        },
    );
}
#[test]
fn rollover_does_not_redeliver_a_notice_the_reader_passed() {
    isolated(
        "rollover_does_not_redeliver_a_notice_the_reader_passed",
        || {
            let repo = Repo::new();
            let room = notice_room(&repo, "seen-room");
            let seen = room.updates("seen-room", "main", "", 65536, 50).unwrap();
            assert_eq!(notices(&seen), 1);
            let next = room.rollover("seen-room", None).unwrap();
            let again = room
                .updates(&next, "main", seen.text("cursor"), 65536, 50)
                .unwrap();
            assert_eq!(notices(&again), 0, "the notice was delivered twice");
            // A reader without that cursor still gets it once; it stays unread.
            assert_eq!(
                notices(&room.updates(&next, "main", "", 65536, 50).unwrap()),
                1
            );
            assert!(!room.status(&next, false).unwrap()["call_results"]["w1"].flag("read"));
        },
    );
}
fn turn_ids(delta: &Value) -> Vec<String> {
    delta
        .list("turns")
        .iter()
        .map(|t| t["room_event"].text("id").to_owned())
        .collect()
}
fn session_digest(native: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(native.as_bytes()))[..32].to_owned()
}
/// A Room whose `main` holds unread `m-unread` and `m-all` from `peer`.
fn resume_scenario_head(repo: &Repo, id: &str) {
    success(run(repo, &["new", "--id", id, "--json"]));
    for argv in [
        &[
            "--participant",
            "main",
            "--role",
            "main",
            "--native-session",
            "resume-session-1",
        ][..],
        &["--participant", "peer", "--role", "worker"],
    ] {
        let base = ["join", "--id", id, "--provider", "codex", "--json"];
        success(run(repo, &[&base[..], argv].concat()));
    }
    for (mid, to) in [("m-unread", "main"), ("m-acked", "main"), ("m-all", "all")] {
        success(run(
            repo,
            &[
                "send",
                "--id",
                id,
                "--participant",
                "peer",
                "--to",
                to,
                "--text",
                "before",
                "--message-id",
                mid,
                "--json",
            ],
        ));
    }
    let ack = |room: &str, mid: &str| {
        let argv = [
            "ack",
            "--id",
            room,
            "--participant",
            "main",
            "--message",
            mid,
            "--json",
        ];
        success(run(repo, &argv));
    };
    ack(id, "m-acked");
}
fn resume_scenario(repo: &Repo, id: &str) {
    resume_scenario_head(repo, id);
    let attempt = |name: &str, terminal: bool, native: &str| oms_command_room::Attempt {
        attempt_id: name.into(),
        tool: "panel-main".into(),
        provider: "codex".into(),
        state: if terminal { "done" } else { "working" }.into(),
        terminal,
        reason_code: None,
        created_at: String::new(),
        created_room: id.into(),
        refs: oms_command_room::value::obj([
            ("panel_role", "main".into()),
            ("panel_owner", "codex".into()),
            ("panel_harness", "codex".into()),
            ("panel_room_id", id.into()),
            ("panel_room_participant", "main".into()),
            ("panel_session_digest", session_digest(native).into()),
        ]),
    };
    let lifecycle = [
        attempt("main", true, "resume-session-1"),
        attempt("attempt-2", false, "resume-session-2"),
    ];
    let services = FixtureServices(&lifecycle);
    let resume = || {
        run_with_services(
            &args(&[
                "bind",
                "--id",
                id,
                "--participant",
                "main",
                "--native-session",
                "resume-session-2",
                "--attempt",
                "attempt-2",
                "--json",
            ]),
            &repo.0,
            &STOP,
            &services,
        )
    };
    let room =
        oms_command_room::Room::open(&repo.0, Default::default(), &EMPTY, &STOP, false, false)
            .unwrap();
    let log = |room_id: &str| fs::read(repo.0.join(format!(".oms/threads/{room_id}.jsonl")));
    // An interrupted rollover left a provisional copy naming the old binding.
    let successor = oms_command_room::successor_id(id);
    let state = oms_command_room::project(&room.records(id).unwrap()).unwrap();
    room.create(Some(&successor), "Shared work", None, None, Some(id))
        .unwrap();
    room.carry(&state, &successor, true).unwrap();
    // Selection happens before the resume; its delivery must not trust it.
    let (_, stale) = room.selected(None, Some(id), Some("main")).unwrap();
    let stale = oms_command_room::participant(&stale.unwrap(), "main")
        .unwrap()
        .clone();
    // A delivery holding the participant lock serializes the resume behind it.
    let before = log(id).unwrap();
    let held = room
        .delivery_lock("main", std::time::Duration::from_secs(5))
        .unwrap();
    let busy =
        oms_command_room::Room::open(&repo.0, Default::default(), &services, &STOP, false, false)
            .unwrap()
            .with_deadline(std::time::Instant::now() + std::time::Duration::from_millis(300));
    let refused = busy
        .bind(id, "main", "resume-session-2", Some("attempt-2"))
        .unwrap_err();
    assert!(
        refused.message.ends_with("file lock: Busy"),
        "{}",
        refused.message
    );
    assert_eq!(
        log(id).unwrap(),
        before,
        "a resume interleaved a held delivery"
    );
    drop(held);
    let resumed = success(resume());
    assert_eq!(resumed.text("kind"), "bind");
    assert_eq!(resumed.text("replaces"), "main");
    let after = log(id).unwrap();
    success(resume());
    assert_eq!(log(id).unwrap(), after, "a replayed resume appended");
    assert!(
        room.deliver(id, "main", &stale, "attempt-2", "", 65536, 50)
            .unwrap()
            .is_none(),
        "the old session's selection delivered after the resume"
    );
    let (_, fresh) = room.selected(None, Some(id), Some("main")).unwrap();
    let fresh = fresh.unwrap();
    let bound = oms_command_room::participant(&fresh, "main").unwrap();
    assert_eq!(bound.text("attempt"), "attempt-2");
    assert_eq!(bound["seq"], bound["initial_seq"], "the enrollment changed");
    // The previous attempt shares the participant and native session, yet a
    // selection made after the rebind still delivers nothing to it.
    for caller in ["main", ""] {
        assert!(
            room.deliver(id, "main", bound, caller, "", 65536, 50)
                .unwrap()
                .is_none(),
            "attempt {caller:?} received the resumed Main's mail"
        );
    }
    let (delta, state) = room
        .deliver(id, "main", bound, "attempt-2", "", 65536, 50)
        .unwrap()
        .unwrap();
    assert_eq!(turn_ids(&delta), ["m-unread", "m-all"]);
    assert_eq!(state.text("owner"), "main");
    let (again, _) = room
        .deliver(
            id,
            "main",
            bound,
            "attempt-2",
            delta.text("cursor"),
            65536,
            50,
        )
        .unwrap()
        .unwrap();
    assert!(again.list("turns").is_empty(), "delivered twice");
    // A second resume moves delivery from attempt-2 to attempt-3 only.
    success(run(
        repo,
        &[
            "send",
            "--id",
            id,
            "--participant",
            "peer",
            "--to",
            "main",
            "--text",
            "after",
            "--message-id",
            "m-late",
            "--json",
        ],
    ));
    let second = [
        attempt("main", true, "resume-session-1"),
        attempt("attempt-2", true, "resume-session-2"),
        attempt("attempt-3", false, "resume-session-3"),
    ];
    let shown = |native: &str, lifecycle: &[oms_command_room::Attempt]| {
        let mains = lifecycle
            .iter()
            .map(|a| oms_command_room::ConversationPanelAttempt {
                room: a.refs.text("panel_room_id"),
                participant: "main",
                attempt: &a.attempt_id,
                terminal: a.terminal,
            })
            .collect::<Vec<_>>();
        room.conversation_main(&session_digest(native), mains)
            .unwrap()
            .text("conversationBinding")
            .to_owned()
    };
    // Panel starts attempt-3 before the Room rebinds: the bound attempt-2 has
    // ended, so a live sibling under the same participant proves nothing.
    assert_eq!(shown("resume-session-2", &second), "unconfirmed");
    let rebind = |room_id: &str, attempt: &str, lifecycle: &[oms_command_room::Attempt]| {
        let native = format!("resume-session-{}", &attempt[8..]);
        run_with_services(
            &args(&[
                "bind",
                "--id",
                room_id,
                "--participant",
                "main",
                "--native-session",
                &native,
                "--attempt",
                attempt,
                "--json",
            ]),
            &repo.0,
            &STOP,
            &FixtureServices(lifecycle),
        )
    };
    // Operations reads `refs: null` and `refs: ""` on creation as no refs, so
    // such unrelated attempts name no Room and never void a resume.
    let roomless = [Value::Null, "".into()].map(|refs| {
        let created = oms_command_room::value::obj([
            ("event_type", "attempt.created".into()),
            ("attempt_id", "worker".into()),
            ("refs", refs),
        ]);
        let projected = oms_command_room::value::obj([
            ("attempt_id", "worker".into()),
            ("tool", "delegate".into()),
            ("provider", "codex".into()),
            ("state", "working".into()),
            ("terminal", false.into()),
            ("refs", oms_command_room::value::obj([])),
        ]);
        oms_command_room::Attempt::from_projection_row(&projected, &created).unwrap()
    });
    assert!(roomless.iter().all(|a| a.created_room.is_empty()));
    let with_roomless = second.iter().chain(&roomless).cloned().collect::<Vec<_>>();
    let rebound = success(rebind(id, "attempt-3", &with_roomless));
    assert_eq!(rebound.text("replaces"), "attempt-2");
    let (_, now) = room.selected(None, Some(id), Some("main")).unwrap();
    let now = now.unwrap();
    let bound = oms_command_room::participant(&now, "main").unwrap();
    assert_eq!(bound.text("attempt"), "attempt-3");
    for caller in ["main", "attempt-2"] {
        assert!(
            room.deliver(id, "main", bound, caller, "", 65536, 50)
                .unwrap()
                .is_none(),
            "superseded attempt {caller} received mail"
        );
    }
    let (late, _) = room
        .deliver(id, "main", bound, "attempt-3", "", 65536, 50)
        .unwrap()
        .unwrap();
    assert_eq!(turn_ids(&late), ["m-unread", "m-all", "m-late"]);
    let next = room.rollover(id, None).unwrap();
    assert_eq!(next, successor);
    let carried = room.status(&next, false).unwrap();
    assert_eq!(carried.text("owner"), "main");
    let member = oms_command_room::participant(&carried, "main").unwrap();
    assert_eq!(member.text("attempt"), "attempt-3");
    assert_eq!(member.text("consumer"), session_digest("resume-session-3"));
    // Reads and acks fence on the caller's own attempt, like delivery.
    let current = oms_command_room::Room::open(
        &repo.0,
        oms_command_room::Session {
            main_attempt: Some("attempt-3".into()),
            ..Default::default()
        },
        &EMPTY,
        &STOP,
        false,
        false,
    )
    .unwrap();
    let unread = current.updates(&next, "main", "", 65536, 50).unwrap();
    assert_eq!(
        turn_ids(&unread),
        ["m-unread", "m-all", "m-late"],
        "rollover lost mail"
    );
    let sealed = log(&next).unwrap();
    success(rebind(id, "attempt-3", &second));
    assert_eq!(
        log(&next).unwrap(),
        sealed,
        "a replay after rollover appended"
    );
    for mid in ["m-unread", "m-all", "m-late"] {
        current.acknowledge(&next, "main", &[mid.into()]).unwrap();
    }
    assert!(
        current
            .updates(&next, "main", "", 65536, 50)
            .unwrap()
            .list("turns")
            .is_empty()
    );
    // Plan proves a resume from the current Room alone, so a resume whose
    // predecessor attempt started before the rollover is refused unwritten.
    let mut fresh = attempt("attempt-4", false, "resume-session-4");
    fresh.refs.set("panel_room_id", next.as_str());
    fresh.created_room = next.clone();
    let third = [
        attempt("main", true, "resume-session-1"),
        attempt("attempt-2", true, "resume-session-2"),
        attempt("attempt-3", true, "resume-session-3"),
        fresh,
    ];
    // Plan reads each attempt's Room from its creation event, so a later
    // lifecycle event naming the current Room proves no current-Room start.
    let relabeled = third
        .iter()
        .map(|a| {
            let created = oms_command_room::value::obj([
                ("event_type", "attempt.created".into()),
                ("attempt_id", a.attempt_id.as_str().into()),
                ("refs", a.refs.clone()),
            ]);
            let mut refs = a.refs.clone();
            refs.set("panel_room_id", next.as_str());
            let projected = oms_command_room::value::obj([
                ("attempt_id", a.attempt_id.as_str().into()),
                ("tool", a.tool.as_str().into()),
                ("provider", a.provider.as_str().into()),
                ("state", a.state.as_str().into()),
                ("terminal", a.terminal.into()),
                ("refs", refs),
            ]);
            oms_command_room::Attempt::from_projection_row(&projected, &created).unwrap()
        })
        .collect::<Vec<_>>();
    assert_eq!(relabeled[0].created_room, id);
    assert_eq!(relabeled[3].created_room, next);
    for lifecycle in [&third[..], &relabeled] {
        let (before_next, before_old) = (log(&next).unwrap(), log(id).unwrap());
        let across = rebind(&next, "attempt-4", lifecycle);
        assert_ne!(across.0, 0, "a resume spanned a rollover");
        assert!(
            String::from_utf8_lossy(&across.2).contains("native resume crosses a Room rollover"),
            "{}",
            String::from_utf8_lossy(&across.2)
        );
        // The rollover above completed, so nothing was left to settle.
        assert_eq!(log(&next).unwrap(), before_next, "a refused resume wrote");
        assert_eq!(log(id).unwrap(), before_old, "a refused resume wrote");
        let kept = room.status(&next, false).unwrap();
        let kept = oms_command_room::participant(&kept, "main").unwrap();
        assert_eq!(kept.text("attempt"), "attempt-3");
        assert_eq!(kept.text("consumer"), session_digest("resume-session-3"));
    }
    // Desktop ownership follows the bound attempt: terminal predecessors under
    // the same participant veto neither the lookup nor the writer-side check,
    // while the bound attempt's own end still does.
    let assign = |lifecycle: &[oms_command_room::Attempt]| {
        run_with_services(
            &args(&[
                "desktop-assign",
                "--id",
                &next,
                "--conversation-digest",
                &session_digest("resume-session-3"),
                "--request",
                "4d6acd01-bd18-4567-bf69-ea05fb048b27",
                "--provider",
                "claude",
                "--label",
                "Find callers",
                "--text",
                "task",
            ]),
            &repo.0,
            &STOP,
            &FixtureServices(lifecycle),
        )
    };
    let ended = [
        attempt("main", true, "resume-session-1"),
        attempt("attempt-2", true, "resume-session-2"),
        attempt("attempt-3", true, "resume-session-3"),
    ];
    assert_eq!(shown("resume-session-3", &second), "matched");
    assert_eq!(shown("resume-session-3", &ended), "unconfirmed");
    assert_eq!(shown("resume-session-3", &second[..2]), "unconfirmed");
    assert_eq!(assign(&ended).0, 2, "an ended bound attempt kept ownership");
    assert_eq!(assign(&second[..2]).0, 2, "a missing bound attempt kept it");
    let assigned = success(assign(&second));
    assert_eq!(assigned.text("status"), "assigned");
    assert!(assigned.flag("fresh"));
}
/// A seal must refuse while the successor copy misses predecessor changes.
fn seal_refused(room: &oms_command_room::Room<'_>, repo: &Repo, id: &str, who: &str, next: &str) {
    let log = repo.0.join(format!(".oms/threads/{id}.jsonl"));
    let before = fs::read(&log).unwrap();
    let seal = oms_command_room::value::obj([
        ("kind", "successor".into()),
        ("participant", who.into()),
        ("target", next.into()),
    ]);
    assert!(
        room.append(id, &seal, "Room continues").is_err(),
        "seal accepted a stale successor copy"
    );
    assert_eq!(fs::read(&log).unwrap(), before);
}
/// An acknowledgment landing after a provisional successor copy survives the seal.
fn late_ack_scenario(repo: &Repo, id: &str) {
    success(run(repo, &["new", "--id", id, "--json"]));
    for argv in [
        &[
            "--participant",
            "main",
            "--role",
            "main",
            "--native-session",
            "ack-session",
        ][..],
        &["--participant", "peer", "--role", "worker"],
    ] {
        let base = ["join", "--id", id, "--provider", "codex", "--json"];
        success(run(repo, &[&base[..], argv].concat()));
    }
    for (mid, to) in [("m-unread", "main"), ("m-all", "all")] {
        success(run(
            repo,
            &[
                "send",
                "--id",
                id,
                "--participant",
                "peer",
                "--to",
                to,
                "--text",
                "before",
                "--message-id",
                mid,
                "--json",
            ],
        ));
    }
    let room =
        oms_command_room::Room::open(&repo.0, Default::default(), &EMPTY, &STOP, false, false)
            .unwrap();
    let successor = oms_command_room::successor_id(id);
    let state = oms_command_room::project(&room.records(id).unwrap()).unwrap();
    room.create(Some(&successor), "Shared work", None, None, Some(id))
        .unwrap();
    room.carry(&state, &successor, true).unwrap();
    let provisional = room.updates(&successor, "main", "", 65536, 50);
    assert!(
        provisional.is_err(),
        "an uncarried successor delivered mail: {provisional:?}"
    );
    success(run(
        repo,
        &[
            "ack",
            "--id",
            id,
            "--participant",
            "main",
            "--message",
            "m-unread",
            "--json",
        ],
    ));
    seal_refused(&room, repo, id, "main", &successor);
    let next = room.rollover(id, None).unwrap();
    let unread = room.updates(&next, "main", "", 65536, 50).unwrap();
    assert_eq!(
        turn_ids(&unread),
        ["m-all"],
        "an ack after the copy was lost"
    );
}
#[test]
fn room_lifecycle_and_cursor() {
    isolated("room_lifecycle_and_cursor", || {
        let repo = Repo::new();
        assert_eq!(
            success(run(&repo, &["new", "--id", "room-fixture", "--json"]))["id"].as_str(),
            Some("room-fixture")
        );
        let reserved_room = "oms-app-fixture";
        let status_args = args(&["desktop-start-status", "--id", reserved_room, "--json"]);
        let lookup = |attempts: &[oms_command_room::Attempt]| {
            success(run_with_services(
                &status_args,
                &repo.0,
                &STOP,
                &FixtureServices(attempts),
            ))
        };
        assert_eq!(lookup(&[]).text("status"), "not_found");
        success(run(&repo, &["new", "--id", reserved_room, "--json"]));
        let pending = lookup(&[]);
        assert_eq!(pending.text("status"), "reserved");
        assert!(pending["attempt"].is_null());
        let first = oms_command_room::Attempt {
            attempt_id: "first-attempt".into(),
            tool: "panel-main".into(),
            provider: "codex".into(),
            state: "done".into(),
            terminal: true,
            reason_code: None,
            created_at: String::new(),
            created_room: reserved_room.into(),
            refs: oms_command_room::value::obj([
                ("panel_harness", "pi".into()),
                ("panel_role", "main".into()),
                ("panel_room_id", reserved_room.into()),
            ]),
        };
        let mut later = first.clone();
        later.attempt_id = "replacement".into();
        later.terminal = false;
        later.state = "working".into();
        let mut unrelated = first.clone();
        unrelated.refs.set("panel_room_id", "different-room");
        let mut history = vec![unrelated.clone(); 16];
        history.push(first);
        history.push(later);
        history.extend(vec![unrelated; 16]);
        let recorded = lookup(&history);
        assert_eq!(recorded.text("room"), reserved_room);
        assert_eq!(recorded.text("attempt"), "first-attempt");
        assert_eq!(recorded.text("status"), "recorded");
        assert_eq!(recorded.text("provider"), "pi");
        assert!(recorded.flag("terminal"));
        for who in ["owner", "reader"] {
            success(run(
                &repo,
                &[
                    "join",
                    "--id",
                    "room-fixture",
                    "--participant",
                    who,
                    "--provider",
                    "codex",
                    "--role",
                    if who == "owner" { "main" } else { "worker" },
                    "--json",
                ],
            ));
        }
        let room =
            oms_command_room::Room::open(&repo.0, Default::default(), &EMPTY, &STOP, false, false)
                .unwrap();
        let event = oms_command_room::value::parse(br#"{"kind":"call-result","event_id":"result-fixture","task_id":"task-a","call_id":"reader","role":"worker","access":"write","exit":0,"verify_status":"not_run","needs_review":true}"#, 4096).unwrap();
        for attempt in ["null", "42", "true", "[]", "{}"] {
            let raw = format!(
                r#"{{"kind":"call-result","event_id":"result-fixture","task_id":"task-a","call_id":"reader","attempt_id":{attempt},"role":"worker","access":"write","exit":0,"verify_status":"not_run","needs_review":true}}"#
            );
            let candidate = parse(raw.as_bytes(), 4096).unwrap();
            assert_eq!(
                oms_command_room::event_shape(&candidate).is_ok(),
                attempt == "null"
            );
            let created = parse(br#"{"room_event":{"kind":"created"}}"#, 4096).unwrap();
            let row = parse(format!(r#"{{"room_event":{raw}}}"#).as_bytes(), 4096).unwrap();
            assert_eq!(
                oms_command_room::project(&[created, row]).is_ok(),
                attempt == "null"
            );
        }
        assert!(
            room.append("room-fixture", &event, "Call completed")
                .unwrap()
                .0
        );
        assert!(
            !room
                .append("room-fixture", &event, "Call completed")
                .unwrap()
                .0
        );
        let review = oms_command_room::value::parse(br#"{"kind":"review-dispatch","event_id":"review-a","task_id":"task-a","call_id":"reader","patch_sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","review_call_id":"reviewer-a","attempt":1}"#, 4096).unwrap();
        assert!(room.append("room-fixture", &review, "Review").is_err());
        use sha2::{Digest, Sha256};
        let synthetic_thread = "01900000-0000-7000-8000-000000000001";
        let consumer = format!("{:x}", Sha256::digest(synthetic_thread.as_bytes()));
        let consumer = &consumer[..32];
        let chat = |selector: &str, attempts: &[oms_command_room::Attempt]| {
            let room = oms_command_room::Room::open(
                &repo.0,
                Default::default(),
                &EMPTY,
                &STOP,
                false,
                false,
            )
            .unwrap();
            room.conversation_main(
                selector,
                attempts
                    .iter()
                    .map(|a| oms_command_room::ConversationPanelAttempt {
                        room: a.refs.text("panel_room_id"),
                        participant: a.refs.text("panel_room_participant"),
                        attempt: &a.attempt_id,
                        terminal: a.terminal,
                    }),
            )
            .unwrap()
        };
        assert!(chat(consumer, &[])["conversationMain"].is_null());
        success(run(
            &repo,
            &[
                "bind",
                "--id",
                "room-fixture",
                "--participant",
                "owner",
                "--native-session",
                synthetic_thread,
            ],
        ));
        let log = repo.0.join(".oms/threads/room-fixture.jsonl");
        let before = fs::read(&log).unwrap();
        let linked = chat(consumer, &[]);
        assert_eq!(linked["conversationMain"].text("room"), "room-fixture");
        assert_eq!(linked["conversationMain"].text("participant"), "owner");
        assert_eq!(linked["conversationMain"].text("state"), "joined");
        assert_eq!(
            linked["conversationMain"].get("harness"),
            Some(&Value::Null)
        );
        assert_eq!(fs::read(&log).unwrap(), before);
        assert!(chat(&"0".repeat(32), &[])["conversationMain"].is_null());
        let mut terminated = history[16].clone();
        terminated.refs.set("panel_room_participant", "owner");
        terminated.refs.set("panel_room_id", "room-fixture");
        let mut attempts = vec![terminated];
        attempts.extend(vec![history[0].clone(); 20]);
        assert!(chat(consumer, &attempts)["conversationMain"].is_null());
        // A damaged unrelated log makes discovery partial without withdrawing a proven membership.
        let bad_room = repo.0.join(".oms/threads/unrelated-fixture.jsonl");
        fs::write(&bad_room, b"bad\n").unwrap();
        assert!(chat(consumer, &[])["conversationMain"].flag("incomplete"));
        // An incomplete unrelated scan and a pointer to an unfinished rollover
        // must not publish a Room before its canonical predecessor does.
        let core =
            oms_command_room::Room::open(&repo.0, Default::default(), &EMPTY, &STOP, false, false)
                .unwrap();
        let unpublished = oms_command_room::successor_id("room-fixture");
        core.create(
            Some(&unpublished),
            "pending rollover",
            None,
            None,
            Some("room-fixture"),
        )
        .unwrap();
        let state = core.status("room-fixture", true).unwrap();
        core.carry(&state, &unpublished, false).unwrap();
        let current = fs::read_to_string(repo.0.join(".oms/threads/CURRENT")).unwrap();
        assert_eq!(
            current.split_whitespace().next(),
            Some(unpublished.as_str())
        );
        assert_eq!(
            chat(consumer, &[])["conversationMain"].text("room"),
            "room-fixture"
        );
        fs::remove_file(bad_room).unwrap();
        success(run(
            &repo,
            &[
                "join",
                "--id",
                reserved_room,
                "--participant",
                "other",
                "--role",
                "main",
                "--provider",
                "codex",
                "--native-session",
                synthetic_thread,
            ],
        ));
        assert_eq!(chat(consumer, &[]).text("conversationBinding"), "ambiguous");
        success(run(
            &repo,
            &["close", "--id", reserved_room, "--participant", "other"],
        ));
        assert_eq!(
            chat(consumer, &[])["conversationMain"].text("room"),
            "room-fixture"
        );
        let call = |action: &str, more: &[&str]| {
            let mut values = vec![
                action,
                "--id",
                "room-fixture",
                "--participant",
                "reader",
                "--json",
            ];
            values.extend_from_slice(more);
            run(&repo, &values)
        };
        success(call("show", &[]));
        success(call("scope", &["--owns", "src/**"]));
        assert_eq!(call("scope", &["--owns", "../escape"]).0, 2);
        let first = success(call("updates", &[]));
        let cursor = first["cursor"].as_str().unwrap();
        assert!(
            success(call("updates", &["--after", cursor]))["turns"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        let sent = success(run(
            &repo,
            &[
                "send",
                "--id",
                "room-fixture",
                "--participant",
                "owner",
                "--to",
                "reader",
                "--text",
                "Inspect this change",
                "--json",
            ],
        ));
        let log = repo.0.join(".oms/threads/room-fixture.jsonl");
        let before = fs::read(&log).unwrap();
        let updates = success(call("updates", &["--after", cursor]));
        assert_eq!(fs::read(&log).unwrap(), before);
        assert_eq!(success(call("updates", &["--after", cursor])), updates);
        let turns = updates["turns"].as_array().unwrap();
        assert_eq!(turns.len(), 1);
        let mid = turns[0]["room_event"]["id"].as_str().unwrap();
        assert!(!mid.is_empty(), "{sent:?}");
        let consumed = success(call("ack", &["--message", mid]));
        assert_eq!(consumed["approval"].as_bool(), Some(false));
        let acknowledged = fs::read(&log).unwrap();
        success(call("ack", &["--message", mid]));
        assert_eq!(fs::read(&log).unwrap(), acknowledged);
        assert_eq!(call("updates", &["--after", "malformed"]).0, 2);
        assert_eq!(call("ack", &[]).0, 2);
        success(run(
            &repo,
            &[
                "join",
                "--id",
                "room-fixture",
                "--participant",
                "oms-desktop",
                "--role",
                "advisor",
                "--provider",
                "codex",
            ],
        ));
        success(run(
            &repo,
            &[
                "send",
                "--id",
                "room-fixture",
                "--participant",
                "owner",
                "--to",
                "oms-desktop",
                "--kind",
                "question",
                "--message-id",
                "review-one",
                "--text",
                "Approve the next test run?",
            ],
        ));
        let listed = success(run(&repo, &["desktop-requests"]));
        let approval = &listed.list("approvals")[0];
        assert_eq!(approval.text("summary"), "Approve the next test run?");
        let version = approval.number("version").to_string();
        let decide = |ver: &str, digest: &str, choice: &str| {
            run(
                &repo,
                &[
                    "desktop-decide",
                    "--id",
                    "room-fixture",
                    "--message",
                    "review-one",
                    "--version",
                    ver,
                    "--digest",
                    digest,
                    "--decision",
                    choice,
                ],
            )
        };
        let digest = approval.text("digest");
        assert_eq!(decide("1", digest, "approve").0, 2);
        assert_eq!(decide(&version, &"0".repeat(64), "approve").0, 2);
        let (yes, no) = std::thread::scope(|scope| {
            let yes = scope.spawn(|| decide(&version, digest, "approve").0);
            let no = scope.spawn(|| decide(&version, digest, "deny").0);
            (yes.join().unwrap(), no.join().unwrap())
        });
        assert!(matches!((yes, no), (0, 2) | (2, 0)));
        let accepted = if yes == 0 { "approve" } else { "deny" };
        let decided = fs::read(&log).unwrap();
        success(decide(&version, digest, accepted));
        assert_eq!(fs::read(&log).unwrap(), decided);
        assert!(
            success(run(&repo, &["desktop-requests"]))
                .list("approvals")
                .is_empty()
        );
        success(call("scope", &["--clear"]));
        let core = oms_command_room::Room::open(
            &repo.0,
            oms_command_room::Session::default(),
            &EMPTY,
            &STOP,
            false,
            false,
        )
        .unwrap();
        let mut join = oms_command_room::Join::new("checked-reader", "codex");
        join.role = "advisor".into();
        join.parent = Some("owner".into());
        core.join("room-fixture", join).unwrap();
        let state = core.status("room-fixture", false).unwrap();
        let generation = state
            .list("participants")
            .iter()
            .find(|p| p.text("participant") == "checked-reader")
            .unwrap()
            .number("seq");
        let before = fs::read(&log).unwrap();
        assert!(
            core.leave_if_enrolled("room-fixture", "checked-reader", generation + 1, "owner")
                .is_err()
        );
        assert!(
            core.leave_if_enrolled("room-fixture", "checked-reader", generation, "owner")
                .is_err(),
            "missing native parent producer cannot grant checked leave"
        );
        assert_eq!(fs::read(&log).unwrap(), before);
        core.leave("room-fixture", "checked-reader").unwrap();
        assert!(
            !core
                .status("room-fixture", false)
                .unwrap()
                .list("participants")
                .iter()
                .find(|p| p.text("participant") == "checked-reader")
                .unwrap()
                .flag("joined"),
            "legacy leave remains available"
        );
    });
}
#[test]
fn missing_services_fail_closed() {
    isolated("missing_services_fail_closed", || {
        let repo = Repo::new();
        assert!(LocalServices.operations(&repo.0).is_err());
        assert!(LocalServices.current_claude_session().is_err());
        assert!(!LocalServices.delivery_available(oms_command_room::App::Codex));
        assert!(
            LocalServices
                .deliver(oms_command_room::DeliveryRequest {
                    repository: &repo.0,
                    app: oms_command_room::App::Codex,
                    text: "fixture",
                    consumer: None,
                    allow_wakeup: false
                })
                .is_err()
        );
    });
}
#[test]
fn desktop_assignment_rechecks_partial_membership_with_a_bounded_complete_inventory() {
    isolated(
        "desktop_assignment_rechecks_partial_membership_with_a_bounded_complete_inventory",
        || {
            use sha2::{Digest, Sha256};
            let repo = Repo::new();
            let thread = "01900000-0000-7000-8000-000000000022";
            let digest = format!("{:x}", Sha256::digest(thread.as_bytes()));
            let consumer = &digest[..32];
            let request = "aa000000-0000-4000-8000-000000000022";
            let log = |id: &str| repo.0.join(format!(".oms/threads/{id}.jsonl"));
            for id in ["big-history", "second-history", "ask-room"] {
                success(run(&repo, &["new", "--id", id, "--participant", "owner"]));
                success(run(
                    &repo,
                    &[
                        "join",
                        "--id",
                        id,
                        "--participant",
                        "owner",
                        "--provider",
                        "codex",
                        "--role",
                        "main",
                    ],
                ));
            }
            let bind = |id| {
                success(run(
                    &repo,
                    &[
                        "bind",
                        "--id",
                        id,
                        "--participant",
                        "owner",
                        "--native-session",
                        thread,
                    ],
                ))
            };
            bind("ask-room");
            let pad = |id| {
                // Valid whitespace between turns exceeds 8 MiB without synthesizing participants or messages.
                let path = log(id);
                let original = fs::read(&path).unwrap();
                let last = original[..original.len() - 1]
                    .iter()
                    .rposition(|&b| b == b'\n')
                    .unwrap()
                    + 1;
                let mut padded = original[..last].to_vec();
                let mut line = vec![b' '; 32 * 1024];
                *line.last_mut().unwrap() = b'\n';
                for _ in 0..288 {
                    padded.extend_from_slice(&line);
                }
                padded.extend_from_slice(&original[last..]);
                fs::write(path, padded).unwrap();
            };
            let snapshot = || {
                let room = oms_command_room::Room::open(
                    &repo.0,
                    Default::default(),
                    &EMPTY,
                    &STOP,
                    false,
                    false,
                )
                .unwrap();
                let seen = room.conversation_main(consumer, []).unwrap();
                assert_eq!(seen.text("conversationBinding"), "matched");
                assert_eq!(seen["conversationMain"].text("room"), "ask-room");
                assert!(seen["conversationMain"].flag("incomplete"));
            };
            let assign = |request| {
                run(
                    &repo,
                    &[
                        "desktop-assign",
                        "--id",
                        "ask-room",
                        "--conversation-digest",
                        consumer,
                        "--request",
                        request,
                        "--provider",
                        "claude",
                        "--label",
                        "Review",
                        "--text",
                        "Review the change",
                    ],
                )
            };
            let status = || {
                run(
                    &repo,
                    &[
                        "desktop-assign-status",
                        "--id",
                        "ask-room",
                        "--conversation-digest",
                        consumer,
                        "--request",
                        request,
                    ],
                )
            };
            pad("big-history");
            snapshot();
            assert!(success(assign(request)).flag("fresh"));
            assert_eq!(success(status()).text("status"), "assigned");
            let before = fs::read(log("ask-room")).unwrap();
            let refused = "aa000000-0000-4000-8000-000000000023";
            let assert_refused = |reason| {
                for err in [assign(refused), status()] {
                    assert_eq!(err.0, 2);
                    assert!(String::from_utf8_lossy(&err.2).contains(reason));
                }
                assert_eq!(fs::read(log("ask-room")).unwrap(), before);
            };
            let original = fs::read(log("second-history")).unwrap();
            pad("second-history");
            snapshot();
            assert_refused("room_inventory_incomplete");
            fs::write(log("second-history"), b"damaged\n").unwrap();
            assert_refused("room_inventory_incomplete");
            fs::write(log("second-history"), original).unwrap();
            // This second matching owner is invisible to the smaller display census regardless of enumeration order.
            bind("big-history");
            snapshot();
            assert_refused("conversation is not the owner");
        },
    );
}

#[test]
fn reviewed_issue_receipts_belong_to_one_main_and_never_dispatch() {
    isolated(
        "reviewed_issue_receipts_belong_to_one_main_and_never_dispatch",
        || {
            use sha2::{Digest, Sha256};
            use std::sync::{Mutex, atomic::AtomicUsize};
            type Swap = (u8, Box<dyn FnOnce() + Send>);
            struct Issued<'a> {
                repo: &'a Repo,
                reads: AtomicUsize,
                open: AtomicBool,
                terminal: AtomicBool,
                during: Mutex<Option<Box<dyn FnOnce() + Send + 'a>>>,
                before_receipt: &'a Mutex<Option<Swap>>,
                ended: Vec<oms_command_room::Attempt>,
            }
            struct IssueOperations<'a, 'b> {
                service: &'a Issued<'b>,
                checks: std::cell::Cell<u8>,
            }
            impl oms_command_room::OperationsRead for IssueOperations<'_, '_> {
                fn attempts(&self) -> &[oms_command_room::Attempt] {
                    if self.service.terminal.load(Ordering::SeqCst) {
                        &self.service.ended
                    } else {
                        &[]
                    }
                }
                fn check(&self) -> oms_command_room::Result<()> {
                    let count = self.checks.get() + 1;
                    self.checks.set(count);
                    let mut hook = self.service.before_receipt.lock().unwrap();
                    if hook.as_ref().is_some_and(|(when, _)| *when == count) {
                        hook.take().unwrap().1();
                    }
                    Ok(())
                }
            }
            impl Services for Issued<'_> {
                fn state_repository(&self, p: &Path) -> oms_command_room::Result<PathBuf> {
                    LocalServices.state_repository(p)
                }
                fn canonical_provider(&self, p: &str) -> oms_command_room::Result<String> {
                    LocalServices.canonical_provider(p)
                }
                fn operations<'a>(
                    &'a self,
                    _: &Path,
                ) -> oms_command_room::Result<Box<dyn oms_command_room::OperationsRead + 'a>>
                {
                    Ok(Box::new(IssueOperations {
                        service: self,
                        checks: 0.into(),
                    }))
                }
                fn check_reviewed_issue(
                    &self,
                    checkout: &Path,
                    state: &Path,
                    issue: &str,
                    pin: Option<&str>,
                ) -> oms_command_room::Result<()> {
                    assert_eq!(checkout, self.repo.0);
                    assert_eq!(state, self.repo.0);
                    if pin.is_some() {
                        self.reads.fetch_add(1, Ordering::SeqCst);
                        if let Some(f) = self.during.lock().unwrap().take() {
                            f();
                        }
                        if !self.open.load(Ordering::SeqCst)
                            || !["a".repeat(64), "b".repeat(64), "c".repeat(64)]
                                .iter()
                                .any(|p| Some(p.as_str()) == pin)
                        {
                            return Err(oms_command_room::Error::new("source closed or changed"));
                        }
                    }
                    if issue != "example-org/project#7" {
                        return Err(oms_command_room::Error::new("foreign issue"));
                    }
                    Ok(())
                }
            }
            let repo = Repo::new();
            let thread = "01900000-0000-7000-8000-0000000000aa";
            let digest = format!("{:x}", Sha256::digest(thread.as_bytes()))[..32].to_owned();
            let sha = "a".repeat(64);
            let reference = "example-org/project#7";
            let join = |room| {
                success(run(&repo, &["new", "--id", room, "--participant", "owner"]));
                success(run(
                    &repo,
                    &[
                        "join",
                        "--id",
                        room,
                        "--participant",
                        "owner",
                        "--provider",
                        "codex",
                        "--role",
                        "main",
                        "--native-session",
                        thread,
                    ],
                ));
            };
            join("issue-room");
            let ended = oms_command_room::Attempt {
                attempt_id: "stopped".into(),
                tool: "panel-main".into(),
                provider: "codex".into(),
                state: "failed".into(),
                terminal: true,
                reason_code: None,
                created_at: String::new(),
                created_room: "issue-room".into(),
                refs: oms_command_room::value::obj([
                    ("panel_room_id", "issue-room".into()),
                    ("panel_room_participant", "owner".into()),
                ]),
            };
            let before_receipt = Mutex::new(None);
            let svc = Issued {
                repo: &repo,
                reads: 0.into(),
                open: false.into(),
                terminal: false.into(),
                during: Mutex::new(None),
                before_receipt: &before_receipt,
                ended: vec![ended],
            };
            let call =
                |request: &str, owner: &str, consumer: &str, source: Option<(&str, &str)>| {
                    let mut argv = vec![
                        if source.is_some() {
                            "desktop-issue-record"
                        } else {
                            "desktop-issue-status"
                        },
                        "--id",
                        "issue-room",
                        "--owner",
                        owner,
                        "--conversation-digest",
                        consumer,
                        "--request",
                        request,
                    ];
                    if let Some((reference, pin)) = source {
                        argv.extend(["--issue", reference, "--digest", pin]);
                    }
                    run_with_services(&args(&argv), &repo.0, &STOP, &svc)
                };
            let lookup = |pin: &str| {
                success(run_with_services(
                    &args(&[
                        "desktop-issue-status",
                        "--id",
                        "issue-room",
                        "--owner",
                        "owner",
                        "--conversation-digest",
                        &digest,
                        "--issue",
                        reference,
                        "--digest",
                        pin,
                    ]),
                    &repo.0,
                    &STOP,
                    &svc,
                ))
            };
            let first = lookup(&sha);
            let req = first.text("requestId");
            assert_eq!(first.text("status"), "not_found");
            assert_eq!(lookup(&sha), first);
            assert_ne!(lookup(&"b".repeat(64)).text("requestId"), req);
            assert_ne!(
                call(
                    "4d6acd01-bd18-4567-bf69-ea05fb048b27",
                    "owner",
                    &digest,
                    Some((reference, &sha))
                )
                .0,
                0
            );
            let record = || call(req, "owner", &digest, Some((reference, &sha)));
            let status = || call(req, "owner", &digest, None);
            let room_log = repo.0.join(".oms/threads/issue-room.jsonl");
            let before = fs::read(&room_log).unwrap();
            assert_eq!(success(status()).text("status"), "not_found");
            assert_ne!(call(req, "another", &digest, Some((reference, &sha))).0, 0);
            assert_ne!(
                call(req, "owner", &"f".repeat(32), Some((reference, &sha))).0,
                0
            );
            assert_eq!(svc.reads.load(Ordering::SeqCst), 0);
            assert_ne!(record().0, 0);
            assert_eq!(success(status()).text("status"), "not_found");
            svc.open.store(true, Ordering::SeqCst);
            let delivered = success(record());
            assert_eq!(delivered.text("status"), "recorded");
            assert_eq!(delivered.text("sha256"), sha);
            assert_eq!(delivered.text("issue"), reference);
            assert!(delivered.get("binding").is_none() && delivered.get("body").is_none());
            assert_eq!(lookup(&sha), delivered);
            // A historical receipt can still be addressed and replayed by its original UUID.
            let legacy = "4d6acd01-bd18-4567-bf69-ea05fb048b28";
            let receipts = repo.0.join(".oms/reviewed-issue-receipts");
            // Replace only the named receipt directory while its original fd stays live.
            let detached = receipts.with_file_name("detached-receipts");
            let swap = || {
                let receipts = receipts.clone();
                let detached = detached.clone();
                Box::new(move || {
                    fs::rename(&receipts, detached).unwrap();
                    fs::create_dir(&receipts).unwrap();
                    fs::set_permissions(
                        &receipts,
                        std::os::unix::fs::PermissionsExt::from_mode(0o700),
                    )
                    .unwrap();
                })
            };
            let restore = || {
                fs::remove_dir(&receipts).unwrap();
                fs::rename(&detached, &receipts).unwrap();
            };
            *svc.before_receipt.lock().unwrap() = Some((2, swap()));
            assert_ne!(
                status().0,
                0,
                "returned a receipt from a detached directory"
            );
            assert_eq!(success(status()).text("status"), "not_found");
            restore();
            let next_pin = "c".repeat(64);
            let next = lookup(&next_pin);
            let next_id = next.text("requestId");
            let before_write = swap();
            let hook = &before_receipt;
            *svc.during.lock().unwrap() = Some(Box::new(move || {
                *hook.lock().unwrap() = Some((2, before_write));
            }));
            assert_ne!(
                call(next_id, "owner", &digest, Some((reference, &next_pin))).0,
                0,
                "acknowledged a write to a detached directory"
            );
            assert_eq!(lookup(&next_pin).text("status"), "not_found");
            restore();
            assert_eq!(lookup(&next_pin).text("status"), "not_found");
            assert_eq!(success(status()), delivered);
            // A change after the rename has an uncertain outcome until the exact
            // receipt is read again under its original directory generation.
            let after_write = swap();
            *svc.during.lock().unwrap() = Some(Box::new(move || {
                *hook.lock().unwrap() = Some((3, after_write));
            }));
            assert_ne!(
                call(next_id, "owner", &digest, Some((reference, &next_pin))).0,
                0,
                "confirmed a receipt after its published path was replaced"
            );
            assert_eq!(lookup(&next_pin).text("status"), "not_found");
            restore();
            assert_eq!(lookup(&next_pin).text("status"), "recorded");
            let old = receipts.join(format!("{legacy}.json"));
            let original = receipts.join(format!("{req}.json"));
            fs::copy(&original, &old).unwrap();
            let mut historical =
                oms_command_room::value::parse(&fs::read(&original).unwrap(), 2048).unwrap();
            historical.remove("boundAddress");
            historical.set("requestId", legacy);
            fs::write(
                &old,
                oms_command_room::value::encode(&historical, false, true).unwrap(),
            )
            .unwrap();
            assert_eq!(
                success(call(legacy, "owner", &digest, None)).text("requestId"),
                legacy
            );
            assert_eq!(
                success(call(legacy, "owner", &digest, Some((reference, &sha)))).text("status"),
                "recorded"
            );
            let reads = svc.reads.load(Ordering::SeqCst);
            svc.open.store(false, Ordering::SeqCst);
            assert_eq!(success(status()), delivered);
            assert_eq!(success(record()), delivered);
            assert_ne!(
                call(req, "owner", &digest, Some((reference, &"b".repeat(64)))).0,
                0
            );
            assert_ne!(
                call(req, "owner", &digest, Some(("example-org/project#8", &sha))).0,
                0
            );
            assert_eq!(svc.reads.load(Ordering::SeqCst), reads);
            assert_eq!(fs::read(&room_log).unwrap(), before);
            assert!(!repo.0.join(".oms/plan").exists());
            // The alias, Room log and receipt directory survive replacing the checkout itself.
            let staging = Repo::new();
            let original_root = staging.0.join("original");
            fs::rename(&repo.0, &original_root).unwrap();
            fs::create_dir(&repo.0).unwrap();
            for entry in [".git", ".oms"] {
                fs::rename(original_root.join(entry), repo.0.join(entry)).unwrap();
            }
            let replaced = lookup(&sha);
            assert_eq!(replaced.text("status"), "not_found");
            assert_ne!(replaced.text("requestId"), req);
            assert_ne!(status().0, 0);
            assert_ne!(record().0, 0);
            for entry in [".git", ".oms"] {
                fs::rename(repo.0.join(entry), original_root.join(entry)).unwrap();
            }
            fs::remove_dir_all(&repo.0).unwrap();
            fs::rename(original_root, &repo.0).unwrap();
            assert_eq!(lookup(&sha), delivered);
            svc.terminal.store(true, Ordering::SeqCst);
            assert_ne!(status().0, 0);
            svc.terminal.store(false, Ordering::SeqCst);
            join("duplicate-owner");
            assert_ne!(status().0, 0);
            success(run(
                &repo,
                &["close", "--id", "duplicate-owner", "--participant", "owner"],
            ));
            assert_eq!(success(status()), delivered);
            svc.open.store(true, Ordering::SeqCst);
            let next = lookup(&"b".repeat(64));
            let later = next.text("requestId");
            *svc.during.lock().unwrap() = Some(Box::new(|| {
                success(run(
                    &repo,
                    &["close", "--id", "issue-room", "--participant", "owner"],
                ));
            }));
            assert_ne!(
                call(later, "owner", &digest, Some((reference, &"b".repeat(64)))).0,
                0
            );
            assert!(
                !repo
                    .0
                    .join(format!(".oms/reviewed-issue-receipts/{later}.json"))
                    .exists()
            );
            assert_ne!(status().0, 0);
        },
    );
}

#[test]
fn desktop_assignment_is_owner_proofed_idempotent_and_unforgeable() {
    isolated(
        "desktop_assignment_is_owner_proofed_idempotent_and_unforgeable",
        || {
            use sha2::{Digest, Sha256};
            let repo = Repo::new();
            let thread = "01900000-0000-7000-8000-0000000000aa";
            let digest = format!("{:x}", Sha256::digest(thread.as_bytes()))[..32].to_owned();
            let other = "f".repeat(32);
            let req = "4d6acd01-bd18-4567-bf69-ea05fb048b27";
            success(run(
                &repo,
                &["new", "--id", "ask-room", "--participant", "owner"],
            ));
            success(run(
                &repo,
                &[
                    "join",
                    "--id",
                    "ask-room",
                    "--participant",
                    "owner",
                    "--provider",
                    "codex",
                    "--role",
                    "main",
                    "--native-session",
                    thread,
                ],
            ));
            let assign = |d: &str, provider: &str, text: &str| {
                run(
                    &repo,
                    &[
                        "desktop-assign",
                        "--id",
                        "ask-room",
                        "--conversation-digest",
                        d,
                        "--request",
                        req,
                        "--provider",
                        provider,
                        "--label",
                        "Find callers",
                        "--text",
                        text,
                    ],
                )
            };
            // Foreign or unbound conversations, unsupported providers: nothing is written.
            let log = repo.0.join(".oms/threads/ask-room.jsonl");
            let before = fs::read(&log).unwrap();
            assert_eq!(assign(&other, "codex", "task").0, 2);
            assert_eq!(assign(&digest, "pi", "task").0, 2);
            assert_eq!(assign(&digest, "codex", "task").0, 2);
            let (intent, simultaneous) = std::thread::scope(|scope| {
                let other = scope.spawn(|| success(assign(&digest, "claude", "task")));
                (
                    success(assign(&digest, "claude", "task")),
                    other.join().unwrap(),
                )
            });
            assert_ne!(
                intent.flag("fresh"),
                simultaneous.flag("fresh"),
                "exactly one dispatch permission"
            );
            assert_eq!(intent.text("assignedAt"), simultaneous.text("assignedAt"));
            let assigned_at = intent.text("assignedAt");
            assert!(!assigned_at.is_empty());
            let first = std::fs::read(&log).unwrap();
            assert_ne!(first, before);
            let again = success(assign(&digest, "claude", "task"));
            assert_eq!(
                fs::read(&log).unwrap(),
                first,
                "duplicate intent appends nothing"
            );
            assert_eq!(again.text("status"), "assigned");
            assert_eq!(again.text("assignedAt"), assigned_at);
            assert_eq!(again.text("role"), "researcher");
            assert!(again.flag("readOnly"));
            assert!(!again.flag("fresh"));
            assert_eq!(
                assign(&digest, "claude", "different task").0,
                2,
                "same request, other content"
            );
            let status = |d: &str| {
                run(
                    &repo,
                    &[
                        "desktop-assign-status",
                        "--id",
                        "ask-room",
                        "--conversation-digest",
                        d,
                        "--request",
                        req,
                    ],
                )
            };
            assert_eq!(status(&other).0, 2);
            let read = success(status(&digest));
            assert_eq!(read.text("assignedAt"), assigned_at);
            assert_eq!(read.text("operation"), "");
            assert_eq!(fs::read(&log).unwrap(), first);
            let terminal = oms_command_room::Attempt {
                attempt_id: "owner".into(),
                tool: "panel-main".into(),
                provider: "codex".into(),
                state: "done".into(),
                terminal: true,
                reason_code: None,
                created_at: String::new(),
                created_room: "ask-room".into(),
                refs: oms_command_room::value::obj([("panel_room_id", "ask-room".into())]),
            };
            assert_eq!(
                run_with_services(
                    &args(&[
                        "desktop-assign-status",
                        "--id",
                        "ask-room",
                        "--conversation-digest",
                        &digest,
                        "--request",
                        req
                    ]),
                    &repo.0,
                    &STOP,
                    &FixtureServices(std::slice::from_ref(&terminal))
                )
                .0,
                2
            );
            let receipt = |d: &str, op: &str| {
                run(
                    &repo,
                    &[
                        "desktop-assign-receipt",
                        "--id",
                        "ask-room",
                        "--conversation-digest",
                        d,
                        "--request",
                        req,
                        "--operation",
                        op,
                    ],
                )
            };
            assert_eq!(receipt(&other, "ask-1").0, 2);
            let started = success(receipt(&digest, "ask-20261124T000000Z-abcd"));
            assert_eq!(started.text("status"), "started");
            let linked = fs::read(&log).unwrap();
            assert_eq!(
                success(receipt(&digest, started.text("operation"))).text("assignedAt"),
                assigned_at
            );
            assert_eq!(fs::read(&log).unwrap(), linked);
            assert_eq!(started.text("operation"), "ask-20261124T000000Z-abcd");
            assert_eq!(started.text("thread"), "ask-20261124T000000Z-abcd");
            assert_eq!(receipt(&digest, "ask-other").0, 2, "receipt is write-once");
            // A participant or worker session cannot write the trusted association,
            // and a second bound conversation cannot claim the Room.
            let forged = |participant: Option<&str>, child: bool, id: &str, text: &str| {
                let session = oms_command_room::Session {
                    participant: participant.map(str::to_owned),
                    child,
                    ..Default::default()
                };
                let core =
                    oms_command_room::Room::open(&repo.0, session, &EMPTY, &STOP, false, false)
                        .unwrap();
                core.send(
                    "ask-room",
                    oms_command_room::Send {
                        sender: "owner",
                        recipient: &format!("ask-{req}"),
                        text,
                        kind: "status",
                        reply_to: None,
                        message_id: Some(id),
                        linked: true,
                        quiet: false,
                    },
                )
            };
            let foreign = "5d6acd01-bd18-4567-bf69-ea05fb048b27";
            let text = format!("operation foreign-op thread oms-assign-{foreign}");
            assert!(forged(Some("owner"), false, &format!("dispatch-{foreign}"), &text).is_err());
            assert!(forged(None, true, &format!("dispatch-{foreign}"), &text).is_err());
            assert!(
                forged(None, false, &format!("dispatch-{foreign}"), &text).is_err(),
                "no matching assignment"
            );
            assert!(forged(None, false, &format!("assign-{foreign}"), "task").is_err());
            let read = oms_command_room::Room::open(
                &repo.0,
                Default::default(),
                &EMPTY,
                &STOP,
                false,
                false,
            )
            .unwrap();
            let chat = read
                .desktop_chat("ask-room", &format!("ask-{req}"), &digest, None)
                .unwrap();
            let texts = chat
                .list("messages")
                .iter()
                .map(|m| m.text("kind").to_owned())
                .collect::<Vec<_>>();
            assert_eq!(
                texts,
                ["handoff", "status"],
                "assignment is readable through the Room reader"
            );
            assert_eq!(chat.text("provider"), "claude");
            assert!(again["purpose"].is_null());

            let lead_args = |action, digest: &str, provider: &str, extra: &[&str]| {
                let mut v = vec![
                    action,
                    "--id",
                    "ask-room",
                    "--conversation-digest",
                    digest,
                    "--provider",
                    provider,
                ];
                v.extend_from_slice(extra);
                args(&v)
            };
            let lead = |action, digest: &str, provider: &str, extra: &[&str]| {
                run_with_services(
                    &lead_args(action, digest, provider, extra),
                    &repo.0,
                    &STOP,
                    &EMPTY,
                )
            };
            let before = fs::read(&log).unwrap();
            for (d, p, extra) in [
                (other.as_str(), "claude", vec![]),
                (digest.as_str(), "pi", vec![]),
                (digest.as_str(), "codex", vec!["--label", "claim"]),
                (digest.as_str(), "codex", vec!["--text", "inspect"]),
                (digest.as_str(), "codex", vec!["--request", req]),
            ] {
                assert_ne!(lead("desktop-lead-open", d, p, &extra).0, 0);
            }
            assert_eq!(fs::read(&log).unwrap(), before);
            let closed_main = run_with_services(
                &lead_args("desktop-lead-open", &digest, "codex", &[]),
                &repo.0,
                &STOP,
                &FixtureServices(std::slice::from_ref(&terminal)),
            );
            assert_ne!(closed_main.0, 0);
            assert_eq!(fs::read(&log).unwrap(), before);

            let mut native_main = terminal.clone();
            native_main.attempt_id = "main-attempt".into();
            native_main.terminal = false;
            native_main.state = "working".into();
            for (key, value) in [
                ("panel_room_participant", "owner"),
                ("panel_role", "main"),
                ("panel_owner", "codex"),
                ("panel_harness", "codex"),
                ("panel_coordination", "lead-main"),
                ("panel_main_lead_provider", "codex"),
            ] {
                native_main.refs.set(key, value);
            }
            native_main
                .refs
                .set("panel_session_digest", digest.as_str());
            let native_lead =
                |action, provider, extra: &[&str], attempts: &[oms_command_room::Attempt]| {
                    run_with_services(
                        &lead_args(action, &digest, provider, extra),
                        &repo.0,
                        &STOP,
                        &FixtureServices(attempts),
                    )
                };
            let mut direct = native_main.clone();
            direct.refs.set("panel_coordination", "native-session");
            for action in ["desktop-lead-status", "desktop-lead-open"] {
                let snapshot = success(native_lead(
                    action,
                    "codex",
                    &[],
                    std::slice::from_ref(&direct),
                ));
                assert_eq!(snapshot.text("coordination"), "native-session");
                assert!(snapshot["request"].is_null());
                assert_eq!(fs::read(&log).unwrap(), before);
            }
            let current = std::slice::from_ref(&native_main);
            for action in ["desktop-lead-status", "desktop-lead-open"] {
                let main = success(native_lead(action, "codex", &[], current));
                assert_eq!(main.text("status"), "main");
                assert!(main["request"].is_null());
                assert_eq!(main.text("room"), "ask-room");
                assert_eq!(main.text("participant"), "owner");
                assert_eq!(main.text("attempt"), "main-attempt");
                assert_eq!(main.text("provider"), "codex");
                assert_eq!(main.text("harness"), "codex");
                assert_eq!(main.text("coordination"), "lead-main");
                assert_eq!(main.text("role"), "main");
                assert_eq!(
                    fs::read(&log).unwrap(),
                    before,
                    "Main does not reserve a peer"
                );
                let empty = success(lead("desktop-lead-status", &digest, "codex", &[]));
                assert_ne!(
                    native_lead(
                        action,
                        "codex",
                        &["--request", empty.text("request")],
                        current
                    )
                    .0,
                    0,
                    "a Main cannot be addressed as its previous child slot"
                );
            }
            assert_eq!(
                success(native_lead("desktop-lead-status", "claude", &[], current)).text("status"),
                "not_found",
                "another provider retains its own slot"
            );
            for (key, value) in [
                ("panel_room_participant", "foreign"),
                ("panel_role", "worker"),
                ("panel_owner", "claude"),
                ("panel_harness", "pi"),
                ("panel_coordination", "dedicated"),
                ("panel_main_lead_provider", "claude"),
                ("panel_room", "foreign-room"),
                ("panel_session_digest", "foreign-consumer"),
            ] {
                let mut invalid = native_main.clone();
                invalid.refs.set(key, value);
                assert_ne!(
                    native_lead("desktop-lead-open", "codex", &[], &[invalid]).0,
                    0,
                    "inconsistent Main lifecycle must not start a peer: {key}"
                );
            }
            for field in ["panel_coordination", "panel_main_lead_provider"] {
                let mut invalid = native_main.clone();
                invalid.refs.remove(field);
                assert_ne!(
                    native_lead("desktop-lead-open", "codex", &[], &[invalid]).0,
                    0
                );
            }
            let mut invalid = native_main.clone();
            invalid.provider = "claude".into();
            assert_ne!(
                native_lead("desktop-lead-open", "codex", &[], &[invalid]).0,
                0
            );
            let mut invalid = native_main.clone();
            invalid.state = "done".into();
            assert_ne!(
                native_lead("desktop-lead-open", "codex", &[], &[invalid]).0,
                0
            );
            let mut duplicate = native_main.clone();
            duplicate.attempt_id = "second-main".into();
            assert_ne!(
                native_lead(
                    "desktop-lead-open",
                    "codex",
                    &[],
                    &[native_main.clone(), duplicate]
                )
                .0,
                0
            );
            let mut legacy_duplicate = native_main.clone();
            legacy_duplicate.attempt_id = "legacy-main".into();
            legacy_duplicate.refs.remove("panel_room_id");
            legacy_duplicate.refs.set("panel_room", "ask-room");
            legacy_duplicate.refs.remove("panel_coordination");
            legacy_duplicate.refs.remove("panel_main_lead_provider");
            assert_ne!(
                native_lead(
                    "desktop-lead-open",
                    "codex",
                    &[],
                    &[native_main.clone(), legacy_duplicate]
                )
                .0,
                0,
                "legacy Room references cannot hide a competing Main"
            );
            for pi in [false, true] {
                let mut legacy = native_main.clone();
                legacy.refs.remove("panel_main_lead_provider");
                legacy.refs.remove("panel_coordination");
                if pi {
                    legacy.refs.set("panel_harness", "pi");
                    legacy.refs.set("panel_coordination", "dedicated");
                }
                assert_eq!(
                    success(native_lead("desktop-lead-status", "codex", &[], &[legacy]))
                        .text("status"),
                    "not_found",
                    "legacy and dedicated Pi owners keep separate provider slots"
                );
            }
            assert_eq!(
                fs::read(&log).unwrap(),
                before,
                "all role checks are read-only"
            );
            type Probes = Vec<Result<(), oms_lock::Error>>;
            struct LeadReads {
                writer: oms_lock::Lock,
                probes: std::sync::Mutex<Probes>,
            }
            struct LeadProof<'a> {
                writer: &'a oms_lock::Lock,
                probes: std::sync::MutexGuard<'a, Probes>,
            }
            impl oms_command_room::OperationsRead for LeadProof<'_> {
                fn attempts(&self) -> &[oms_command_room::Attempt] {
                    &[]
                }
                fn check(&self) -> oms_command_room::Result<()> {
                    assert_eq!(
                        self.probes.last(),
                        Some(&self.writer.try_acquire().map(drop))
                    );
                    Ok(())
                }
            }
            impl Services for LeadReads {
                fn state_repository(&self, path: &Path) -> oms_command_room::Result<PathBuf> {
                    LocalServices.state_repository(path)
                }
                fn canonical_provider(&self, provider: &str) -> oms_command_room::Result<String> {
                    LocalServices.canonical_provider(provider)
                }
                fn operations<'a>(
                    &'a self,
                    _: &Path,
                ) -> oms_command_room::Result<Box<dyn oms_command_room::OperationsRead + 'a>>
                {
                    let mut probes = self.probes.try_lock().expect("nested operations guard");
                    probes.push(self.writer.try_acquire().map(drop));
                    Ok(Box::new(LeadProof {
                        writer: &self.writer,
                        probes,
                    }))
                }
            }
            let mut requests = std::collections::BTreeSet::new();
            for (provider, canonical, title) in [
                ("codex", "codex", "OMS Lead · Codex"),
                ("claude", "claude", "OMS Lead · Claude"),
                ("agy", "antigravity", "OMS Lead · AGY"),
            ] {
                let before = fs::read(&log).unwrap();
                let empty = success(lead("desktop-lead-status", &digest, provider, &[]));
                let request = empty.text("request");
                assert_eq!(empty.text("status"), "not_found");
                assert_eq!(fs::read(&log).unwrap(), before);
                assert!(requests.insert(request.to_owned()));
                let open = || {
                    success(lead(
                        "desktop-lead-open",
                        &digest,
                        provider,
                        &["--request", request],
                    ))
                };
                let (first, second) = std::thread::scope(|scope| {
                    let other = scope.spawn(open);
                    (open(), other.join().unwrap())
                });
                assert_ne!(first.flag("fresh"), second.flag("fresh"));
                let mut expected = first.clone();
                expected.set("fresh", !first.flag("fresh"));
                assert_eq!(second, expected);
                let after = fs::read(&log).unwrap();
                let appended = after.strip_prefix(before.as_slice()).unwrap();
                assert_eq!(
                    appended.iter().filter(|&&b| b == b'\n').count(),
                    2,
                    "one join and assignment"
                );
                // Probe a solo replay so a competing writer cannot mask an unlocked read.
                let reads = LeadReads {
                    writer: oms_lock::Lock::for_file(&log, oms_lock::Settings::from_env().unwrap())
                        .unwrap(),
                    probes: Default::default(),
                };
                let inspect = |action| {
                    success(run_with_services(
                        &lead_args(action, &digest, provider, &["--request", request]),
                        &repo.0,
                        &STOP,
                        &reads,
                    ))
                };
                assert_eq!(inspect("desktop-lead-status").text("status"), "assigned");
                assert!(!inspect("desktop-lead-open").flag("fresh"));
                let busy = Err(oms_lock::Error::Busy);
                assert_eq!(
                    reads.probes.into_inner().unwrap(),
                    [Ok(()), busy, busy, Ok(())],
                    "only open preflight and append hold the writer lock, never status or receipt"
                );
                assert_eq!(fs::read(&log).unwrap(), after);
                assert_eq!(first.text("role"), "worker");
                assert_eq!(first.text("purpose"), "provider-lead");
                assert_eq!(first.text("title"), title);
                assert_eq!(first.text("provider"), canonical);
                assert_eq!(first.text("participant"), format!("ask-{request}"));
                assert_eq!(first.text("status"), "assigned");
                assert!(first["thread"].is_null() && first.flag("readOnly"));
                if provider == "claude" {
                    // Pre-upgrade joins remain bound to the same provider and replay byte-for-byte.
                    let current = fs::read_to_string(&log).unwrap();
                    let legacy = current.replace(title, "Claude Lead");
                    assert_ne!(current, legacy);
                    fs::write(&log, legacy.replace("Claude Lead", "Codex Lead")).unwrap();
                    assert_ne!(lead("desktop-lead-status", &digest, provider, &[]).0, 0);
                    fs::write(&log, &legacy).unwrap();
                    assert_eq!(open().text("title"), "Claude Lead");
                    assert_eq!(fs::read_to_string(&log).unwrap(), legacy);
                }
                let op = format!("fixture-{canonical}");
                let linked = success(run(
                    &repo,
                    &[
                        "desktop-assign-receipt",
                        "--id",
                        "ask-room",
                        "--conversation-digest",
                        &digest,
                        "--request",
                        request,
                        "--operation",
                        &op,
                    ],
                ));
                assert_eq!(linked.text("thread"), op);
                let bytes = fs::read(&log).unwrap();
                let recovered = success(lead("desktop-lead-status", &digest, canonical, &[]));
                assert_eq!(recovered, linked);
                if provider == "codex" {
                    let mut held = linked.clone();
                    held.set("mainLead", true);
                    assert_eq!(
                        success(native_lead("desktop-lead-status", provider, &[], current)),
                        held,
                        "an existing child receipt stays observable, marked read-only, after the Main changes role"
                    );
                    assert!(linked.get("mainLead").is_none());
                    let mut twin = native_main.clone();
                    twin.attempt_id = "twin-main".into();
                    let twins = [native_main.clone(), twin];
                    assert_ne!(
                        native_lead("desktop-lead-status", provider, &[], &twins).0,
                        0,
                        "duplicate live Mains never unlock a retained child"
                    );
                    assert!(
                        !success(native_lead(
                            "desktop-lead-open",
                            provider,
                            &["--request", request],
                            current
                        ))
                        .flag("fresh")
                    );
                }
                assert!(!open().flag("fresh"));
                let prior = success(run(
                    &repo,
                    &[
                        "desktop-assign-status",
                        "--id",
                        "ask-room",
                        "--conversation-digest",
                        &digest,
                        "--request",
                        request,
                    ],
                ));
                assert_eq!(prior, recovered);
                assert_eq!(fs::read(&log).unwrap(), bytes);
            }
        },
    );
}
