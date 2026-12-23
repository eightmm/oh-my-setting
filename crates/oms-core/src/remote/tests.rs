use super::records::outcome;
use super::*;
use crate::types::ProcessId;
use crate::types::{Happened, RunStatus};
use RunStatus::*;

fn store(name: &str) -> Store {
    let root = std::env::temp_dir().join(format!("oms-v2-remote-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    Store::open(&root).unwrap()
}
pub(super) fn job(id: &str, progress: Progress) -> Record {
    Record {
        id: id.into(),
        machine: "lab".into(),
        project: "p".into(),
        place: "p".into(),
        command: "train".into(),
        started_at: 1,
        seen_at: 1,
        progress,
        head: None,
        changed: 0,
        commit: None,
        changed_there: 0,
        directory: None,
        computer: None,
        slurm: None,
    }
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
        let (to, error) = outcome(said);
        assert_eq!((to, error.map(|e| e.kind)), (status, kind), "{said:?}");
    }
}

#[test]
fn a_requeued_job_runs_again_and_its_log_says_so() {
    let store = store("requeue");
    for said in [Progress::Running, Progress::Ended(0), Progress::Running] {
        save(&store, &job("m1", said)).unwrap();
    }
    let run = store.load("m1").unwrap();
    assert_eq!(
        (run.status, run.finished_at, run.exit_code),
        (Running, None, None)
    );
    assert_eq!(moves(&store, "m1"), [Running, Succeeded, Running]);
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
}

#[test]
fn a_look_under_way_does_not_bring_back_a_forgotten_job() {
    let store = store("gone");
    save(&store, &job("m1", Progress::Running)).unwrap();
    forget(&store, "m1").unwrap();
    save(&store, &job("m1", Progress::Ended(0))).unwrap();
    assert!(!store.dir("m1").exists());
    assert!(records(&store).is_empty());
}
