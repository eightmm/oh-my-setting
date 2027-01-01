use super::records::outcome;
use super::*;
use crate::types::ProcessId;
use crate::types::{Happened, RunStatus};
use RunStatus::*;

/// A store that goes with its test.
struct Own(Store, std::path::PathBuf);

impl std::ops::Deref for Own {
    type Target = Store;
    fn deref(&self) -> &Store {
        &self.0
    }
}

impl Drop for Own {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.1);
    }
}

fn store(name: &str) -> Own {
    let root = std::env::temp_dir().join(format!("oms-remote-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    Own(Store::open(&root).unwrap(), root)
}
pub(super) fn job(id: &str, progress: Progress) -> Record {
    Record {
        id: id.into(),
        machine: "lab".into(),
        project: "p".into(),
        place: "p".into(),
        checkout_place: None,
        command: "train".into(),
        started_at: 1,
        requested_ms: None,
        started_ms: None,
        seen_at: 1,
        progress,
        head: None,
        changed: 0,
        commit: None,
        changed_there: 0,
        directory: None,
        computer: None,
        device: None,
        slurm: None,
        left_out: 0,
        again_of: None,
        began_at: None,
        ended_at: None,
        why: None,
        within: None,
        inside: None,
        repository: None,
        dataset: None,
        results: Vec::new(),
        results_max_mb: 0,
        result_rules: None,
        cancelled: false,
        requirements: vec![],
        required: Vec::new(),
        tree: None,
        preparation_ms: None,
        transfer_ms: None,
        launcher: None,
        intent: None,
    }
}
/// Of the two that can tell a session the end of a run, only one does.
#[test]
fn an_end_that_a_client_shows_is_not_told_again() {
    let store = store("told");
    let mark = store.remote().join("m1.tell");
    let put = |session: &str| {
        std::fs::create_dir_all(store.remote()).unwrap();
        std::fs::write(&mark, format!("{session}\n")).unwrap();
    };
    let news = |session: &str| {
        let all = recover::news(&store, session).into_iter();
        all.map(|r| r.id).collect::<Vec<_>>()
    };
    let mut record = job("m1", Progress::Running);
    save(&store, &record).unwrap();
    put("s1");
    assert!(news("s1").is_empty());
    record.progress = Progress::Ended(0);
    save(&store, &record).unwrap();
    assert_eq!((news("s1"), news("s2")), (vec!["m1".into()], vec![]));
    // While a client is about to show it. One that then fails has not shown it.
    let client = std::fs::File::open(&mark).unwrap();
    client.lock_shared().unwrap();
    assert!(news("s1").is_empty());
    recover::shown(Some(&client), &store, &record, true);
    assert!(mark.exists());
    // Another session takes it over, also from a client that has not let go of it.
    recover::pass_on(&store, "m1", "s2").unwrap();
    // The core opened the mark, and only then the client was done with it.
    let core = std::fs::File::open(&mark).unwrap();
    recover::shown(Some(&client), &store, &record, false);
    drop(client);
    assert!(!mark.exists());
    assert!(recover::untold(&store, "m1", &core, "s2").is_none());
    drop(core);
    recover::pass_on(&store, "m1", "s3").unwrap();
    assert!(!mark.exists(), "what was told is not told anew");
    // One that is still there is told to the session that took it, by the same steps.
    put("a-session-with-a-longer-name");
    recover::pass_on(&store, "m1", "s2").unwrap();
    assert_eq!((news("s2"), news("s1")), (vec!["m1".into()], vec![]));
    assert!(recover::pass_on(&store, "m1", "s 3").is_err());
    let core = std::fs::File::open(&mark).unwrap();
    // A fork between open and close can keep this descriptor alive until exec.
    let inherited = core.try_clone().unwrap();
    assert!(recover::untold(&store, "m1", &core, "s2").is_some());
    drop(core);
    assert_eq!(news("s2"), ["m1"]);
    drop(inherited);
    // Many at once are told in parts.
    for n in 10..40 {
        save(&store, &job(&format!("m{n}"), Progress::Lost)).unwrap();
        std::fs::write(store.remote().join(format!("m{n}.tell")), "s4").unwrap();
    }
    let expected: Vec<_> = (10..40).map(|n| format!("m{n}")).collect();
    assert_eq!(news("s4"), expected[..20]);
    for id in &expected[..20] {
        recover::heard(&store, id);
    }
    assert_eq!(news("s4"), expected[20..]);
    std::fs::remove_dir_all(store.dir("").parent().unwrap()).unwrap();
}
fn moves(store: &Store, id: &str) -> Vec<RunStatus> {
    let events = store.events(id, 0, usize::MAX).unwrap().into_iter();
    let statuses = events.filter_map(|e| match e.what {
        Happened::Status { to, .. } => Some(to),
        _ => None,
    });
    statuses.collect()
}

#[test]
fn what_a_computer_says_is_a_status_of_the_table() {
    use FailureKind::*;
    for (said, status, kind) in [
        (Progress::Unknown, Starting, None),
        (Progress::Running, Running, None),
        (Progress::Ended(0), Succeeded, None),
        (Progress::Ended(3), Failed, Some(CommandFailed)),
        (
            Progress::Lost,
            RunStatus::Interrupted,
            Some(FailureKind::Interrupted),
        ),
        (Progress::Never, Failed, Some(Unknown)),
    ] {
        let mut record = job("m1", said);
        let (to, error) = outcome(&record);
        assert_eq!((to, error.map(|e| e.kind)), (status, kind), "{said:?}");
        // The real reason, where it is known, and only of a failure.
        record.because("no such partition");
        let error = outcome(&record).1.map(|e| (e.kind, e.message));
        assert_eq!(error, kind.map(|k| (k, "no such partition".into())));
    }
}

/// It names directories on every machine: another value would lose what is there.
#[test]
fn the_place_of_a_project_never_changes() {
    let at = |dir: &str| place("my repo", Path::new(dir));
    assert_eq!(at("/home/me/my repo/.git"), "my_repo-d34cf075");
    assert_ne!(at("/home/me/my repo/.git"), at("/srv/my repo/.git"));
}

#[test]
fn the_latest_project_example_is_not_chosen_by_directory_order() {
    let store = store("same-second");
    let mut first = job("m1", Progress::Ended(0));
    let mut next = job("m2", Progress::Ended(0));
    for (a, b, expected) in [(1010, 1200, "m2"), (1550, 1200, "m1")] {
        first.started_ms = Some(a);
        next.started_ms = Some(b);
        save(&store, &first).unwrap();
        save(&store, &next).unwrap();
        assert_eq!(records(&store)[0].id, expected);
    }
}

#[test]
fn a_run_took_as_long_as_one_clock_says() {
    let store = store("clock");
    let mut record = job("m1", Progress::Ended(0));
    record.seen_at = 900;
    let times = |record: &Record| {
        save(&store, record).unwrap();
        let run = store.load("m1").unwrap();
        (run.started_at, run.finished_at, record.secs())
    };
    // Nobody could read when: it was seen to have ended then.
    assert_eq!(times(&record), (Some(1), Some(900), 899));
    // That clock is ahead of this one.
    record.ran((Some(5000), Some(5005)));
    assert_eq!(times(&record), (Some(895), Some(900), 5));
    record.ran((Some(5000), Some(4000)));
    assert_eq!(record.ended_at, None);
    // Of an array from its first task to its last, else as long as Slurm says; what it last
    // said of a job that got lost, or that still runs, is no end.
    let elapsed = |text: &str| crate::slurm::Job {
        elapsed: text.into(),
        ..Default::default()
    };
    record.slurm = Some(Submitted {
        rows: vec![elapsed("0:05"), elapsed("0:07")],
        ..Submitted::default()
    });
    assert_eq!(record.ran_for(), Some(7));
    record.ran((Some(5000), Some(5060)));
    assert_eq!(record.ran_for(), Some(60));
    for open in [Progress::Lost, Progress::Running] {
        record.progress = open;
        assert_eq!(record.ran_for(), None);
    }
}

#[test]
fn an_empty_queue_counts_after_three_looks() {
    let mut record = job("m1", Progress::Running);
    record.slurm = Some(Submitted::default());
    record.started_at = crate::now();
    let look = |record: &mut Record, shown: &str| {
        let why = record.missing(shown).unwrap();
        (record.progress, why.contains("before you submit it again"))
    };
    let (unknown, lost) = ((Progress::Unknown, false), (Progress::Lost, true));
    // A queue that nobody could read or that cannot know does not count, nor one that
    // was asked too early.
    for shown in [
        "none", "early", "none", "early", "many", "none", "", "abroad", "none", "",
    ] {
        assert_eq!(look(&mut record, shown), unknown, "{shown}");
    }
    assert_eq!(look(&mut record, "none"), lost);
    assert_eq!(job("m2", Progress::Running).missing("none"), None);
}

#[test]
fn a_record_read_before_the_user_stopped_the_job_does_not_undo_that() {
    let store = store("stop");
    let mut before = job("m1", Progress::Running);
    before.slurm = Some(Submitted::default());
    let mut stopped = before.clone();
    stopped.slurm.as_mut().unwrap().stopping = true;
    for record in [&before, &stopped, &before] {
        save(&store, record).unwrap();
    }
    assert!(load(&store, "m1").unwrap().slurm.unwrap().stopping);
}

#[test]
fn a_requeued_job_runs_again_and_its_log_says_so() {
    let store = store("requeue");
    for said in [Progress::Running, Progress::Ended(0), Progress::Running] {
        let mut record = job("m1", said);
        record.slurm = Some(Submitted::default());
        save(&store, &record).unwrap();
    }
    let run = store.load("m1").unwrap();
    assert_eq!(
        (run.status, run.finished_at, run.exit_code),
        (Running, None, None)
    );
    assert_eq!(moves(&store, "m1"), [Running, Succeeded, Running]);
}

#[test]
fn the_exit_code_of_a_command_is_final() {
    let store = store("final");
    for said in [Progress::Running, Progress::Ended(3), Progress::Running] {
        save(&store, &job("m1", said)).unwrap();
    }
    assert_eq!(load(&store, "m1").unwrap().progress, Progress::Ended(3));
    assert_eq!(moves(&store, "m1"), [Running, Failed]);
}

#[test]
fn looks_at_once_and_a_look_that_died_log_each_change_once() {
    let store = store("once");
    save(&store, &job("m1", Progress::Running)).unwrap();
    let ended = job("m1", Progress::Ended(0));
    let looks: Vec<_> = (0..8)
        .map(|_| {
            let (store, ended) = (store.clone(), ended.clone());
            std::thread::spawn(move || save(&store, &ended).unwrap())
        })
        .collect();
    for look in looks {
        look.join().unwrap();
    }
    assert_eq!(moves(&store, "m1"), [Running, Succeeded]);
    // A look that logged the end and died before it saved the record.
    let mut run = store.load("m1").unwrap();
    run.status = Running;
    store.save(&run).unwrap();
    save(&store, &ended).unwrap();
    assert_eq!(moves(&store, "m1"), [Running, Succeeded]);
    let run = store.load("m1").unwrap();
    assert_eq!((run.status, run.seq), (Succeeded, 2));
}

#[test]
fn local_pruning_and_recovery_leave_remote_jobs_alone() {
    let store = store("alone");
    save(&store, &job("m1", Progress::Running)).unwrap();
    save(&store, &job("m2", Progress::Ended(0))).unwrap();
    // Even one that names an owner that died is nobody's orphan.
    let mut run = store.load("m1").unwrap();
    run.owner = Some(ProcessId {
        pid: i32::MAX,
        started: "never".into(),
    });
    store.save(&run).unwrap();
    assert!(store.scan_orphans(|_| {}).unwrap().is_empty());
    store.prune(0);
    assert!(store.load("m1").is_ok() && store.load("m2").is_ok());

    // Restoring only the embedded observation to a different run must
    // neither supply a foreign result nor let a refresh erase the conflict.
    run.remote = store.load("m2").unwrap().remote;
    let wrong = serde_json::to_string(&run).unwrap();
    store.put("m1", "run.json", &wrong).unwrap();
    assert!(load(&store, "m1").is_err());
    assert_eq!(records(&store).len(), 1);
    assert!(save(&store, &job("m1", Progress::Ended(1))).is_err());
    assert_eq!(
        std::fs::read_to_string(store.dir("m1").join("run.json")).unwrap(),
        wrong
    );
    assert_eq!(moves(&store, "m1"), [Running]);
    // Only a dropped record allows a read receipt to stand on its own.
    std::fs::write(store.remote().join("m1.read"), "lab p").unwrap();
    let done = || storage::done(&store, &records(&store), "lab", |p| p == "p");
    assert!(forget(&store, "m1").is_err());
    assert_eq!(
        std::fs::read_to_string(store.remote().join("m1.read")).unwrap(),
        "lab p"
    );
    assert!(done().is_empty());
    std::fs::remove_file(store.dir("m1").join("run.json")).unwrap();
    assert!(done().is_empty());
    // A stale refresh must not reinitialize a damaged directory without
    // the original request root, stop flag, or history of allocations.
    assert!(save(&store, &job("m1", Progress::Running)).is_err());
    assert!(!store.dir("m1").join("run.json").exists());
    assert!(records::scan(&store, true).is_err());
    std::fs::remove_dir_all(store.dir("m1")).unwrap();
    assert_eq!(done(), "m1");
}

#[test]
fn a_look_under_way_does_not_bring_back_a_forgotten_job() {
    let store = store("gone");
    save(&store, &job("m1", Progress::Running)).unwrap();
    // ENOENT opening the lock is not enough: the directory may still exist.
    let lock = store.dir("m1").join("remote.lock");
    std::os::unix::fs::symlink("missing/lock", &lock).unwrap();
    assert!(save(&store, &job("m1", Progress::Ended(0))).is_err());
    assert_eq!(moves(&store, "m1"), [Running]);
    std::fs::remove_file(lock).unwrap();
    forget(&store, "m1").unwrap();
    save(&store, &job("m1", Progress::Ended(0))).unwrap();
    assert!(!store.dir("m1").exists());
    assert!(records(&store).is_empty());
}

#[test]
fn only_stale_parts_and_week_old_tombstones_are_pruned() {
    let store = store("parts");
    std::fs::create_dir_all(store.remote()).unwrap();
    let cases = [
        ("m1.gone", 2, true),
        ("m2.gone", 8, false),
        ("m1.read", 10, true),
        ("m1.index.lock", 2, false),
        ("m1.tmp-1", 2, false),
        ("m2.tar", 0, true),
        ("m1.tar", 2, false),
    ];
    for (name, days, _) in cases {
        let file = std::fs::File::create(store.remote().join(name)).unwrap();
        let age = std::time::Duration::from_secs(days * 86_400);
        file.set_modified(std::time::SystemTime::now() - age)
            .unwrap();
    }
    records::prune(&store);
    for (name, _, keep) in cases {
        assert_eq!(store.remote().join(name).exists(), keep, "{name}");
    }
}

#[test]
fn a_pinned_run_is_not_held_when_tailscale_is_removed() {
    let store = store("holds");
    let unpinned_run = job("m1", Progress::Running);
    let mut pinned_run = job("m2", Progress::Running);
    pinned_run.device = Some("nLab".into());

    let plain = Machine::default();
    let plain_link = Link::new(&store, "lab", &plain);
    assert!(plain_link.holds(&unpinned_run));
    assert!(plain_link.held(&unpinned_run).is_ok());
    assert!(!plain_link.holds(&pinned_run));
    let err = plain_link.held(&pinned_run).unwrap_err();
    assert_eq!(err.kind, FailureKind::InvalidRequest);
    assert!(
        err.message.contains("no longer sets `tailscale`"),
        "{err:?}"
    );
    assert!(err.message.contains("tailscale = \"nLab\""), "{err:?}");
    assert!(err.message.contains("oms attach m2 --forget"), "{err:?}");

    // Authoritative stable ID in configuration still holds without a cached Tailscale lookup.
    let by_id = Machine {
        tailscale: Some("nLab".into()),
        ..Machine::default()
    };
    let id_link = Link::new(&store, "lab", &by_id);
    assert!(id_link.holds(&pinned_run));
    assert!(id_link.held(&pinned_run).is_ok());

    // A different configured name without a cached Tailscale lookup reports Tailscale unknown.
    let by_name = Machine {
        tailscale: Some("lab".into()),
        ..Machine::default()
    };
    let name_link = Link::new(&store, "lab", &by_name);
    assert!(!name_link.holds(&pinned_run));
    let err = name_link.held(&pinned_run).unwrap_err();
    assert!(err.message.contains("try again when it answers"), "{err:?}");
}

#[test]
fn each_answered_try_doubles_the_wait_for_results_until_the_ninth() {
    let store = store("tries");
    let mut run = job("m1", Progress::Ended(0));
    run.results = vec!["out/*".into()];
    run.seen_at = crate::now();
    let waits = (0..=10).map(|n| {
        std::fs::create_dir_all(store.remote().join("files")).unwrap();
        // With nothing here yet, the first failure leaves the manifest behind.
        match n {
            0 => assert_eq!(fetch::tries(&store, &run), 0),
            // A program that another test starts holds our lock for a moment, as its child has all
            // that is open here until it becomes that program.
            _ => {
                for _ in 0..1000 {
                    fetch::tried(&store, &run, n - 1);
                    if fetch::tries(&store, &run) >= n {
                        break;
                    }
                }
            }
        }
        // Counted already.
        fetch::tried(&store, &run, 77);
        let note = fetch::listing(&store, &run).1.unwrap();
        assert_eq!(note.contains("not all here yet"), n < 9);
        assert_eq!(note.contains("oms attach m1"), n >= 9);
        fetch::retry_in(&store, &run)
    });
    let waits: Vec<_> = waits.collect();
    let want = [60, 300, 600, 1200, 2400, 4800, 9600, 19_200, 38_400];
    for (got, want) in waits.iter().zip(want) {
        let got = got.unwrap();
        assert!((want - 2..=want).contains(&got), "{got}, not {want}");
    }
    assert_eq!(waits[9..], [None, None]);
    std::fs::write(store.remote().join("m1.read"), "").unwrap();
    assert!(fetch::listing(&store, &run).1.is_none());
}
