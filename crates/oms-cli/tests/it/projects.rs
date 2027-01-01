//! Which project a run belongs to, over moves, copies and removed directories.
use crate::rig::{Client, Rig};
use oms_core::{
    projects::registry::{self, Waiting},
    store::Store,
};
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::Output,
};

const DAY: i64 = 86_400;
const STATE: &str = ".local/state/oms";
const SAVED: &str = ".local/state/oms/projects.json";

/// With scratch space of its own: the rig is below the usual one, where a directory that
/// is gone is nobody's project.
fn scratch(mut rig: Rig) -> Rig {
    let tmp = rig.home.join("tmp");
    fs::create_dir_all(&tmp).unwrap();
    rig.env.push(("TMPDIR".into(), tmp.display().to_string()));
    rig
}

fn text(path: &Path) -> &str {
    path.to_str().unwrap()
}

fn git(rig: &Rig, dir: &Path, args: &[&str]) {
    rig.git(&[&["-C", text(dir)], args].concat());
}

/// A new directory with all that is in another, as `mv` makes it on another disk.
fn copy(from: &Path, to: &Path) {
    let mut cp = std::process::Command::new("cp");
    assert!(
        cp.args(["-a", text(from), text(to)])
            .status()
            .unwrap()
            .success()
    );
}

/// Changes the saved projects by hand.
fn edit(rig: &Rig, change: impl Fn(&mut Value)) {
    let mut saved: Value = serde_json::from_str(&rig.read(SAVED)).unwrap();
    change(&mut saved);
    rig.put(SAVED, &saved.to_string());
}

/// A clone of the rig's repository.
fn clone(rig: &Rig, name: &str) -> PathBuf {
    let to = rig.home.join(name);
    rig.git(&["clone", "-q", ".", text(&to)]);
    to
}

/// A run in `dir` that ended `ago` seconds ago.
fn run(rig: &Rig, c: &mut Client, dir: &Path, ago: i64) -> String {
    let run = c.finish("look", json!({"cwd": dir, "provider": "codex"}));
    assert_eq!(run["status"], "succeeded", "{run}");
    age(rig, run["id"].as_str().unwrap(), ago)
}

/// Makes a run that ended `ago` seconds ago of it, and returns its id, which has the
/// time in it too.
fn age(rig: &Rig, id: &str, ago: i64) -> String {
    let at = oms_core::now() - ago;
    let dir = |id: &str| rig.home.join(STATE).join("runs").join(id);
    let (time, serial) = id[1..].split_at(id.len() - 4);
    let part = i64::from_str_radix(time, 16).unwrap() % 1_000_000;
    let aged = format!("r{:x}{serial}", at * 1_000_000 + part);
    fs::rename(dir(id), dir(&aged)).unwrap();
    let file = dir(&aged).join("run.json");
    let text = fs::read_to_string(&file).unwrap().replace(id, &aged);
    let mut run: Value = serde_json::from_str(&text).unwrap();
    for time in ["created_at", "started_at", "finished_at"] {
        run[time] = json!(at);
    }
    fs::write(&file, run.to_string()).unwrap();
    let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(at as u64);
    fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(time)
        .unwrap();
    aged
}

fn list(rig: &Rig) -> Vec<Value> {
    let all = rig.json(&["projects", "list", "--all"]);
    all.as_array().unwrap().clone()
}

/// The id of the only project at `root`.
fn at(rows: &[Value], root: &Path) -> String {
    let mut all = rows.iter().filter(|r| r["root"] == text(root));
    let id = all.next().unwrap_or_else(|| panic!("{root:?}: {rows:#?}"))["id"].clone();
    assert!(all.next().is_none(), "{rows:#?}");
    id.as_str().unwrap().into()
}

fn row(rig: &Rig, id: &str) -> Value {
    let all = list(rig);
    let row = all.iter().find(|r| r["id"] == id);
    row.unwrap_or_else(|| panic!("{id}: {all:#?}")).clone()
}

fn store(rig: &Rig) -> Store {
    Store::open(&rig.home.join(STATE)).unwrap()
}

/// What the web shows of a project: its runs, newest first.
fn runs(rig: &Rig, id: &str) -> Vec<String> {
    let store = store(rig);
    let all = registry::load(&store).unwrap();
    let runs = registry::runs(&store, &all, id, None, 100).unwrap();
    runs.into_iter().map(|r| r.id).collect()
}

fn inbox(rig: &Rig) -> (Vec<Waiting>, usize) {
    let store = store(rig);
    let all = registry::discover(&store, &[], oms_core::now()).unwrap();
    let (items, total, _) = registry::inbox(&store, &all, oms_core::now());
    (items, total)
}

fn out(o: &Output) -> String {
    let (out, err) = (&o.stdout, &o.stderr);
    String::from_utf8_lossy(&[&out[..], err].concat()).into()
}

fn refused(rig: &Rig, args: &[&str], why: &str) {
    let done = rig.cli(args);
    assert!(!done.status.success(), "{args:?}: {done:?}");
    assert!(out(&done).contains(why), "{args:?}: {done:?}");
}

fn done(rig: &Rig, args: &[&str]) -> String {
    let done = rig.cli(args);
    assert!(done.status.success(), "{args:?}: {done:?}");
    out(&done)
}

#[test]
fn projects_of_one_name_and_origin_stay_apart_and_a_worktree_joins_its_own() {
    let rig = scratch(Rig::new());
    let mut c = rig.serve();
    let twins = [clone(&rig, "a/repo"), clone(&rig, "b/repo")];
    let linked = rig.home.join("linked");
    rig.git(&["worktree", "add", "-q", "--detach", text(&linked)]);
    let mine = [
        run(&rig, &mut c, &linked, 50),
        run(&rig, &mut c, &rig.repo, 60),
    ];
    // A copy that OMS made for a worker counts for the project, and is not kept.
    let copy = rig.home.join(STATE).join("worktrees/copy");
    rig.git(&["worktree", "add", "-q", "--detach", text(&copy)]);
    let mine = [&mine[..], &[run(&rig, &mut c, &copy, 65)]].concat();
    let theirs: Vec<_> = twins.iter().map(|t| run(&rig, &mut c, t, 70)).collect();
    // Newer runs in other projects must not displace this project's first page.
    let page = c
        .call("agent.list", json!({"cwd": twins[0], "limit": 1}))
        .unwrap();
    assert_eq!(page["runs"].as_array().unwrap().len(), 1);
    assert_eq!(page["runs"][0]["id"], theirs[0]);

    let rows = list(&rig);
    assert_eq!(rows.len(), 3, "{rows:#?}");
    assert!(
        rows.iter()
            .all(|r| r["name"] == "repo" && r["presence"] == "here")
    );
    let ids: Vec<_> = twins.iter().map(|t| at(&rows, t)).collect();
    let own = at(&rows, &rig.repo);
    assert_eq!(runs(&rig, &own), mine);
    for (id, run) in ids.iter().zip(&theirs) {
        assert_eq!(runs(&rig, id), std::slice::from_ref(run));
    }
    assert_eq!(row(&rig, &own)["linked"], 1);
    assert_eq!(row(&rig, &own)["now"]["counts"]["done"], 3);
    // A name does for a project only while no other has it.
    refused(&rig, &["projects", "pin", "repo"], &ids[1]);
    done(&rig, &["projects", "name", text(&twins[1]), "Second one"]);
    done(&rig, &["projects", "pin", "Second one"]);
    let first = &list(&rig)[0];
    assert_eq!(
        (&first["id"], &first["pinned"]),
        (&json!(ids[1]), &json!(true))
    );
    for name in ["two\nlines", " ", "", &"x".repeat(81), "\u{202e}txt"] {
        refused(
            &rig,
            &["projects", "name", &own, name],
            "one line of 1 to 80",
        );
    }

    // Nothing at the removed worktree tells whose it was, nor at the copy; the registry does.
    rig.git(&["worktree", "remove", text(&linked)]);
    rig.git(&["worktree", "remove", text(&copy)]);
    let rows = list(&rig);
    assert_eq!(rows.len(), 3, "{rows:#?}");
    assert_eq!(at(&rows, &rig.repo), own);
    assert_eq!(runs(&rig, &own), mine);
    refused(&rig, &["projects", "--with", "..", "list"], "--with");
    refused(
        &rig,
        &["projects", "pin", "/nowhere"],
        "no project `/nowhere`",
    );
}

#[test]
fn a_moved_project_keeps_its_id_runs_and_results_and_a_copy_is_another_one() {
    let rig = scratch(Rig::new());
    let mut c = rig.serve();
    let (old, new) = (clone(&rig, "old/api"), rig.home.join("new/api"));
    let tree = rig.home.join("api-fix");
    git(
        &rig,
        &old,
        &["worktree", "add", "-q", "--detach", text(&tree)],
    );
    let before = [run(&rig, &mut c, &tree, 800), run(&rig, &mut c, &old, 900)];
    let id = at(&list(&rig), &old);
    done(&rig, &["projects", "name", &id, "API"]);

    let twin = rig.home.join("copy");
    copy(&old, &twin);
    let to_twin = ["projects", "relink", "API", text(&twin)];
    refused(&rig, &to_twin, "a copy is a project of its own");
    refused(&rig, &["projects", "relink", "API", text(&old)], "already");

    fs::create_dir_all(new.parent().unwrap()).unwrap();
    fs::rename(&old, &new).unwrap();
    // Work goes on before anyone says that it moved.
    let after = run(&rig, &mut c, &new, 100);
    let rows = list(&rig);
    assert_eq!(rows.len(), 2, "its worktree is not one: {rows:#?}");
    assert_eq!(row(&rig, &id)["presence"], "gone");
    let stub = at(&rows, &new);
    assert_eq!(runs(&rig, &stub), [&*after]);
    let hidden = done(&rig, &["projects", "list"]);
    assert!(
        !hidden.contains(&id) && hidden.contains("1 whose directory is gone"),
        "{hidden}"
    );

    let said = done(&rig, &["projects", "relink", "API", "../new/api/."]);
    assert!(
        said.contains(&stub) && said.contains("not moved with it"),
        "{said}"
    );
    let rows = list(&rig);
    assert_eq!(rows.len(), 1, "{rows:#?}");
    assert_eq!(
        (at(&rows, &new), &rows[0]["name"]),
        (id.clone(), &json!("API"))
    );
    let all = [&*after, &before[0], &before[1]];
    assert_eq!(runs(&rig, &id), all);
    assert_eq!(rows[0]["now"]["counts"]["done"], 3);
    let report = done(&rig, &["result", &before[1]]);
    assert!(report.contains("The change is fine."), "{report}");
    // The id of the entry it stands for leads to it, and so does its old place.
    for which in [&*stub, text(&old), text(&tree)] {
        assert!(done(&rig, &["projects", "pin", which]).contains(&id));
    }
    // It is as much there as before the move, whatever else is known of that place.
    refused(&rig, &to_twin, "a copy is a project of its own");
    // The runs from before it was relinked come along on the next move too.
    let next = rig.home.join("next");
    fs::rename(&new, &next).unwrap();
    done(&rig, &["projects", "relink", "API", text(&next)]);
    assert_eq!(at(&list(&rig), &next), id);
    assert_eq!(runs(&rig, &id), all);
    // A page goes on after the last run of the one before.
    let store = store(&rig);
    let known = registry::load(&store).unwrap();
    let mut seen = Vec::new();
    let mut last = None;
    for _ in 0..4 {
        let page = registry::runs(&store, &known, &id, last.clone(), 1).unwrap();
        for run in page {
            last = Some((run.created_at, run.id.clone()));
            seen.push(run.id);
        }
    }
    assert_eq!(seen, all);
}

#[test]
fn a_mistaken_relink_can_be_put_right_and_changes_neither_project() {
    let rig = scratch(Rig::new());
    let mut c = rig.serve();
    let (a, b) = (clone(&rig, "a"), clone(&rig, "b"));
    let (of_a, of_b) = (run(&rig, &mut c, &a, 500), run(&rig, &mut c, &b, 900));
    let rows = list(&rig);
    let (ida, idb) = (at(&rows, &a), at(&rows, &b));
    done(&rig, &["projects", "name", &idb, "B"]);
    let moved = rig.home.join("moved");
    fs::rename(&a, &moved).unwrap();
    let said = done(&rig, &["projects", "relink", &ida, text(&b)]);
    assert!(
        said.contains(&idb) && said.contains("not listed while"),
        "{said}"
    );
    assert_eq!(
        at(&list(&rig), &b),
        ida,
        "the one the user put there, though B is older"
    );
    // What is done there meanwhile is B's.
    let meanwhile = run(&rig, &mut c, &b, 0);
    assert_eq!(runs(&rig, &ida)[0], meanwhile);
    list(&rig);

    let said = done(&rig, &["projects", "relink", &ida, text(&moved)]);
    assert!(
        said.contains("B") && said.contains("listed again"),
        "{said}"
    );
    let rows = list(&rig);
    assert_eq!(
        (at(&rows, &moved), at(&rows, &b)),
        (ida.clone(), idb.clone())
    );
    assert_eq!(row(&rig, &idb)["name"], "B");
    assert_eq!(
        (runs(&rig, &ida), runs(&rig, &idb)),
        (vec![of_a.clone()], vec![meanwhile, of_b])
    );

    // The same where no project was: nothing ran there since.
    let empty = clone(&rig, "empty");
    fs::rename(&moved, &a).unwrap();
    for to in [&empty, &a] {
        done(&rig, &["projects", "relink", &ida, text(to)]);
    }
    assert_eq!((list(&rig).len(), runs(&rig, &ida)), (2, vec![of_a]));
}

#[test]
fn an_old_place_belongs_to_whoever_was_there_at_the_time() {
    let rig = scratch(Rig::new());
    let mut c = rig.serve();
    // One is replaced by a new clone before anyone said that it moved.
    let (old, new) = (clone(&rig, "api"), rig.home.join("api2"));
    let before = run(&rig, &mut c, &old, 5 * DAY);
    let id = at(&list(&rig), &old);
    fs::rename(&old, &new).unwrap();
    clone(&rig, "api");
    let theirs = run(&rig, &mut c, &old, 0);
    assert_eq!(row(&rig, &id)["replaced"], true);
    let said = done(&rig, &["projects", "relink", &id, text(&new)]);
    assert!(said.contains("is another project now"), "{said}");
    let rows = list(&rig);
    assert_eq!(rows.len(), 2, "{rows:#?}");
    assert_eq!(
        (at(&rows, &new), row(&rig, &id)["replaced"].clone()),
        (id.clone(), json!(false))
    );
    assert_eq!(runs(&rig, &id), [before]);
    assert_eq!(runs(&rig, &at(&rows, &old)), [theirs]);

    // One is replaced by a repository that is older than its first run. What was seen
    // of each stays with it.
    let other = clone(&rig, "other");
    let (at_first, then) = (clone(&rig, "site"), rig.home.join("site2"));
    let mine = run(&rig, &mut c, &at_first, 0);
    let site = at(&list(&rig), &at_first);
    fs::rename(&at_first, &then).unwrap();
    fs::rename(&other, &at_first).unwrap();
    let its = run(&rig, &mut c, &at_first, 0);
    list(&rig);
    let said = done(&rig, &["projects", "relink", &site, text(&then)]);
    assert!(said.contains("not seen before"), "{said}");
    let rows = list(&rig);
    assert_eq!(runs(&rig, &site), [mine]);
    assert_eq!(runs(&rig, &at(&rows, &at_first)), [its]);

    // One leaves a link behind, which is not a second one.
    let (from, to) = (clone(&rig, "web"), rig.home.join("web2"));
    let early = run(&rig, &mut c, &from, 700);
    let web = at(&list(&rig), &from);
    fs::rename(&from, &to).unwrap();
    symlink(&to, &from).unwrap();
    let late = run(&rig, &mut c, &from, 0);
    assert_eq!(at(&list(&rig), &to), web);
    assert_eq!(runs(&rig, &web), [late, early]);
    // The same from another disk, where it is a new directory.
    let far = rig.home.join("web3");
    copy(&to, &far);
    fs::remove_dir_all(&to).unwrap();
    symlink(&far, &to).unwrap();
    assert_eq!(at(&list(&rig), &far), web);
    // A link to another project moves nothing onto that one.
    let spare = clone(&rig, "spare");
    let kept = run(&rig, &mut c, &spare, 800);
    let ids = at(&list(&rig), &spare);
    let theirs = run(&rig, &mut c, &rig.repo, 100);
    let own = at(&list(&rig), &rig.repo);
    fs::remove_dir_all(&spare).unwrap();
    symlink(&rig.repo, &spare).unwrap();
    let rows = list(&rig);
    assert_eq!(
        (at(&rows, &rig.repo), at(&rows, &spare)),
        (own.clone(), ids.clone())
    );
    assert_eq!(
        (runs(&rig, &ids), runs(&rig, &own)),
        (vec![kept], vec![theirs])
    );

    // One was in another repository, which has nothing to do with it.
    let outer = clone(&rig, "outer");
    let around = run(&rig, &mut c, &outer, 300);
    let (inner, apart) = (clone(&rig, "outer/inner"), rig.home.join("inner"));
    let own = run(&rig, &mut c, &inner, 400);
    let rows = list(&rig);
    let (ido, idi) = (at(&rows, &outer), at(&rows, &inner));
    fs::rename(&inner, &apart).unwrap();
    for plain in [false, true] {
        if plain {
            done(&rig, &["projects", "relink", &idi, text(&apart)]);
            fs::create_dir(&inner).unwrap();
        }
        assert_eq!(at(&list(&rig), &outer), ido);
        assert_eq!(runs(&rig, &idi), [&*own]);
        assert_eq!(runs(&rig, &ido), [&*around]);
    }
}

#[test]
fn a_run_stays_with_its_project_whoever_gets_its_directory() {
    let rig = scratch(Rig::new());
    let mut c = rig.serve();
    let (a, b, p) = (clone(&rig, "a"), clone(&rig, "b"), clone(&rig, "p"));
    let tree = |of: &Path, at: &Path| {
        git(&rig, of, &["worktree", "add", "-q", "--detach", text(at)]);
    };
    let (t1, t2, t3) = (
        rig.home.join("t1"),
        rig.home.join("t2"),
        rig.home.join("t3"),
    );
    for t in [&t1, &t2, &t3] {
        tree(&a, t);
    }
    let of_a: Vec<_> = [(&t1, 40), (&t2, 50), (&t3, 60), (&a, 70)]
        .map(|(dir, ago)| run(&rig, &mut c, dir, ago))
        .into();
    // The clock was ahead at that time.
    let of_p = vec![run(&rig, &mut c, &p, -3600)];
    let mut of_b = vec![run(&rig, &mut c, &b, 90)];
    let rows = list(&rig);
    let [ida, idb, idp] = [&a, &b, &p].map(|dir| at(&rows, dir));
    let whole = |of_b: &[String]| {
        assert_eq!(runs(&rig, &ida), of_a);
        assert_eq!(runs(&rig, &idb), of_b);
        assert_eq!(runs(&rig, &idp), of_p);
    };

    // Another clone is where a worktree was, a worktree of another where one was, and
    // one where a project was.
    for t in [&t1, &t2] {
        git(&rig, &a, &["worktree", "remove", text(t)]);
    }
    clone(&rig, "t1");
    tree(&b, &t2);
    fs::remove_dir_all(&p).unwrap();
    tree(&a, &p);
    of_b.insert(0, run(&rig, &mut c, &t2, 0));
    assert_eq!(list(&rig).len(), 3, "nothing ran in the clone yet");
    whole(&of_b);
    // Git at that worktree does not know that its repository moved.
    let b2 = rig.home.join("b2");
    fs::rename(&b, &b2).unwrap();
    done(&rig, &["projects", "relink", &idb, text(&b2)]);
    of_b.insert(0, run(&rig, &mut c, &t2, -20));
    list(&rig);
    whole(&of_b);

    // More worktrees than are kept, and one of the first of them is gone.
    let first = |s: &Value| {
        s["projects"]
            .as_array()
            .unwrap()
            .iter()
            .position(|e| e["id"] == *ida)
    };
    edit(&rig, |s| {
        let i = first(s).unwrap();
        s["projects"][i]["worktrees"] = (0..32).map(|i| format!("/nowhere/{i}")).collect();
    });
    git(&rig, &a, &["worktree", "remove", text(&t3)]);
    assert_eq!(list(&rig).len(), 3);
    whole(&of_b);
}

#[test]
fn a_project_that_comes_back_finds_its_runs_and_leaves_others_theirs() {
    let rig = scratch(Rig::new());
    let mut c = rig.serve();
    let [p, a2, c2] = ["p", "a2", "c2"].map(|n| rig.home.join(n));
    // Each has a worktree of the same name inside.
    let inside = p.join(".claude/worktrees/web");
    let mut stay = |ago: i64| {
        clone(&rig, "p");
        git(
            &rig,
            &p,
            &["worktree", "add", "-q", "--detach", text(&inside)],
        );
        let ran = [
            run(&rig, &mut c, &inside, ago),
            run(&rig, &mut c, &p, ago + 20),
        ];
        (at(&list(&rig), &p), ran)
    };
    let relink = |id: &str, from: &Path, to: &Path| {
        fs::rename(from, to).unwrap();
        done(&rig, &["projects", "relink", id, text(to)]);
    };
    let (ida, of_a) = stay(5000);
    relink(&ida, &p, &a2);
    // After the move, whatever second that was in.
    let (idc, of_c) = stay(-60);
    let whole = || {
        list(&rig);
        assert_eq!(
            (runs(&rig, &ida), runs(&rig, &idc)),
            (of_a.to_vec(), of_c.to_vec())
        );
    };
    whole();
    relink(&idc, &p, &c2);
    relink(&ida, &a2, &p);
    whole();
    // What is not a run goes by the times that are kept of the place.
    edit(&rig, |s| {
        let all = s["projects"].as_array_mut().unwrap();
        for e in all.iter_mut().filter(|e| e["id"] == *ida) {
            for f in e["former"].as_array_mut().unwrap() {
                f["until"] = json!(oms_core::now() - 300);
            }
        }
    });
    let store = store(&rig);
    let known = registry::load(&store).unwrap();
    let owner = |ago: i64| known.owner(&p, oms_core::now() - ago).map(|e| &*e.id);
    let owners = [400, 200, -600].map(owner);
    assert_eq!(owners, [&ida, &idc, &ida].map(|id| Some(&**id)));
}

#[test]
fn a_goal_goes_along_with_its_project_out_of_another_one() {
    let rig = scratch(Rig::new());
    let mut c = rig.serve();
    let (outer, inner) = (clone(&rig, "outer"), clone(&rig, "outer/inner"));
    run(&rig, &mut c, &outer, 500);
    run(&rig, &mut c, &inner, 500);
    let id = at(&list(&rig), &inner);
    let moved = rig.home.join("moved");
    fs::rename(&inner, &moved).unwrap();
    done(&rig, &["projects", "relink", &id, text(&moved)]);
    edit(&rig, |s| {
        let all = s["projects"].as_array_mut().unwrap();
        for f in all
            .iter_mut()
            .flat_map(|e| e["former"].as_array_mut().unwrap())
        {
            f["until"] = json!(oms_core::now() - 60);
        }
    });
    let goal = json!({"cwd": inner, "state": "paused", "until": null, "objective": "x",
        "id": "g", "ci": false, "items": [], "turns": 0, "max_turns": 9, "tokens": 0,
        "idle": 0, "same": 0, "check_secs": 1, "checks": [], "started_at": 1});
    rig.put(&format!("{STATE}/cache/goal-1"), &goal.to_string());
    let rows = list(&rig);
    for (dir, waiting) in [(&moved, 1), (&outer, 0)] {
        let row = rows.iter().find(|r| r["root"] == text(dir)).unwrap();
        assert_eq!(row["waiting"], waiting, "{rows:#?}");
    }
}

#[test]
fn a_repository_kept_apart_from_its_files_is_one_project_with_its_worktrees() {
    let rig = scratch(Rig::new());
    let mut c = rig.serve();
    let module = clone(&rig, "module");
    let allow = ["-c", "protocol.file.allow=always"];
    let add = ["submodule", "add", "-q", text(&module), "sub"];
    rig.git(&[&allow[..], &add].concat());
    let sub = rig.repo.join("sub");
    let (apart, bare) = (rig.home.join("apart"), rig.home.join("bare"));
    let away = rig.home.join("apart.git");
    rig.git(&[
        "clone",
        "-q",
        "--separate-git-dir",
        text(&away),
        ".",
        text(&apart),
    ]);
    fs::create_dir(&bare).unwrap();
    rig.git(&["clone", "-q", "--bare", ".", text(&bare.join(".bare"))]);
    fs::write(bare.join(".git"), "gitdir: ./.bare\n").unwrap();
    // One is known by its files first, one by a worktree, and one by both at once.
    let mains = [&sub, &apart, &bare];
    let trees = ["sub-fix", "apart-fix", "bare/fix"].map(|n| rig.home.join(n));
    let mut ran = [vec![], vec![], vec![]];
    for (i, (main, tree)) in mains.iter().zip(&trees).enumerate() {
        git(
            &rig,
            main,
            &["worktree", "add", "-q", "--detach", text(tree)],
        );
        let dirs = if i == 1 { [tree, main] } else { [main, tree] };
        for (n, dir) in dirs.into_iter().enumerate() {
            ran[i].insert(0, run(&rig, &mut c, dir, 500 - 20 * n as i64));
            if i < 2 {
                list(&rig);
            }
        }
    }
    let rows = list(&rig);
    assert_eq!(rows.len(), 3, "{rows:#?}");
    for (main, ran) in mains.iter().zip(&ran) {
        let id = at(&rows, main);
        assert_eq!(runs(&rig, &id), *ran);
        assert_eq!(row(&rig, &id)["linked"], 1);
    }
}

#[test]
fn a_directory_that_went_before_anyone_looked_still_leads_to_its_runs() {
    let rig = scratch(Rig::new());
    let mut c = rig.serve();
    let (lost, below) = (clone(&rig, "lost"), rig.home.join("lost/src"));
    fs::create_dir(&below).unwrap();
    let trial = clone(&rig, "tmp/trial");
    let ids = [run(&rig, &mut c, &below, 60), run(&rig, &mut c, &lost, 70)];
    run(&rig, &mut c, &trial, 80);
    for dir in [&lost, &trial] {
        fs::remove_dir_all(dir).unwrap();
    }
    // Scratch work is no project once its folder is gone.
    let rows = list(&rig);
    assert_eq!(rows.len(), 1, "{rows:#?}");
    assert_eq!(rows[0]["presence"], "gone");
    assert_eq!(runs(&rig, &at(&rows, &lost)), ids);

    // A worktree inside its project: the run names it as the checkout, as it would name
    // another repository there, and it is no project of its own.
    let own = run(&rig, &mut c, &rig.repo, 90);
    let tree = rig.repo.join(".claude/worktrees/fix");
    rig.git(&["worktree", "add", "-q", "--detach", text(&tree)]);
    let write = json!({"action": "delegate", "mode": "write", "provider": "codex", "cwd": tree});
    let patch = c.finish("FAKE=put PUT=new.txt", write);
    assert_eq!(patch["root"], text(&tree));
    let id = patch["id"].as_str().unwrap();
    rig.git(&["worktree", "remove", "--force", text(&tree)]);
    let rows = list(&rig);
    assert_eq!(rows.len(), 2, "{rows:#?}");
    assert_eq!(runs(&rig, &at(&rows, &rig.repo)), [id, &own]);
}

#[test]
fn unused_is_said_only_where_no_record_can_be_missing() {
    let rig = scratch(Rig::new());
    let mut c = rig.serve();
    let (old, busy) = (clone(&rig, "old"), clone(&rig, "busy"));
    run(&rig, &mut c, &old, 40 * DAY);
    let kept = run(&rig, &mut c, &busy, 35 * DAY);
    run(&rig, &mut c, &busy, 60);
    let unused = |args: &[&str]| {
        let all = rig.json(&[&["projects", "list", "--unused"], args].concat());
        let names = all.as_array().unwrap().iter().map(|r| r["name"].clone());
        names.collect::<Vec<_>>()
    };
    // Not in the view of the week, and still there.
    assert!(!rig.json(&["projects"]).to_string().contains("/old\""));
    let id = at(&list(&rig), &old);
    assert_eq!(runs(&rig, &id).len(), 1);
    assert_eq!(unused(&[]), ["old"]);
    assert_eq!(unused(&["41"]), [""; 0]);

    // Everything from before the last look is gone, and nobody knows what else was.
    edit(&rig, |s| s["read_at"] = json!(oms_core::now() - 38 * DAY));
    let gone = |id: &str| fs::remove_dir_all(rig.home.join(STATE).join("runs").join(id)).unwrap();
    gone(&runs(&rig, &id)[0]);
    age(&rig, &kept, 2 * DAY);
    assert_eq!(unused(&[]), [""; 0]);
    let said = done(&rig, &["projects", "list", "--unused"]);
    assert!(said.contains("1 more may have been used since"), "{said}");
    // It goes on being unsure, and the project outlives its last record.
    assert_eq!(unused(&[]), [""; 0]);
    let row = row(&rig, &id);
    assert!(
        row["used_at"].as_i64().unwrap() < oms_core::now() - 39 * DAY,
        "{row}"
    );
    assert!(
        row["last_possible_use"].as_i64().unwrap() > oms_core::now() - 3 * DAY,
        "{row}"
    );
}

#[test]
fn only_records_that_can_have_been_removed_make_a_use_unsure() {
    let unused = |rig: &Rig| done(rig, &["projects", "list", "--unused"]);
    let looked = |rig: &Rig, ago: i64| {
        list(rig);
        edit(rig, |s| s["read_at"] = json!(oms_core::now() - ago));
    };
    // The first command ever is no sign that older ones were removed, though a record of
    // an agent was.
    let rig = scratch(Rig::new());
    let mut c = rig.serve();
    let (old, busy) = (clone(&rig, "old"), clone(&rig, "busy"));
    run(&rig, &mut c, &old, 60 * DAY);
    let first = run(&rig, &mut c, &busy, 70 * DAY);
    looked(&rig, 59 * DAY);
    fs::remove_dir_all(rig.home.join(STATE).join("runs").join(first)).unwrap();
    let job = json!({"command": "true", "cwd": busy, "env": {"PATH": "/usr/bin:/bin"}});
    let job = c.call("job.start", job).unwrap();
    let id = job["run"]["id"].as_str().unwrap();
    c.wait(id);
    age(&rig, id, DAY);
    let said = unused(&rig);
    assert!(
        said.contains(text(&old)) && !said.contains("may have been used"),
        "{said}"
    );
    // While the settings cannot be read, nobody knows how many are kept.
    looked(&rig, 59 * DAY);
    rig.config("[limits]\nkeep_runs = \"many\"\n");
    let said = unused(&rig);
    assert!(said.contains("1 more may have been used since"), "{said}");

    // A record that was written again outlives younger ones.
    let rig = scratch(Rig::new());
    rig.config("[limits]\nkeep_runs = 3\n");
    let mut c = rig.serve();
    let (old, busy) = (clone(&rig, "old"), clone(&rig, "busy"));
    let judged = run(&rig, &mut c, &busy, 100 * DAY);
    run(&rig, &mut c, &old, 50 * DAY);
    looked(&rig, 50 * DAY);
    let file = rig
        .home
        .join(STATE)
        .join("runs")
        .join(&judged)
        .join("run.json");
    let time = std::time::SystemTime::now() - std::time::Duration::from_secs(8 * DAY as u64);
    let file = fs::File::options().write(true).open(file).unwrap();
    file.set_modified(time).unwrap();
    // Those of the old one are now the first to go: one from 10 days ago as well.
    let lost = run(&rig, &mut c, &old, 10 * DAY);
    for ago in [7, 6] {
        run(&rig, &mut c, &busy, ago * DAY);
    }
    let left = fs::read_dir(rig.home.join(STATE).join("runs")).unwrap();
    let left: Vec<_> = left.map(|e| e.unwrap().file_name()).collect();
    assert!(!left.contains(&(&*lost).into()) && left.contains(&(&*judged).into()));
    let said = unused(&rig);
    assert!(said.contains("1 more may have been used since"), "{said}");
}

#[test]
fn an_archived_project_is_only_out_of_the_list() {
    let rig = scratch(Rig::new());
    let mut c = rig.serve();
    let write = json!({"action": "delegate", "mode": "write", "provider": "codex"});
    let patch = c.finish("FAKE=put PUT=new.txt", write);
    let id = patch["id"].as_str().unwrap();
    let project = at(&list(&rig), &rig.repo);
    let state = rig.home.join(STATE);
    let all = || {
        let mut sh = std::process::Command::new("sh");
        sh.args([
            "-c",
            "find . -type f ! -name projects.json | sort | xargs sha256sum",
        ]);
        String::from_utf8(sh.current_dir(&state).output().unwrap().stdout).unwrap()
    };
    // The core is idle, so nothing else writes meanwhile.
    let before = all();
    done(&rig, &["projects", "archive", &project]);
    let shown = done(&rig, &["projects", "list"]);
    assert!(
        !shown.contains(&project) && shown.contains("1 of them with something"),
        "{shown}"
    );
    assert_eq!(all(), before);
    let row = row(&rig, &project);
    assert_eq!(
        (&row["archived"], &row["waiting"]),
        (&json!(true), &json!(1))
    );
    // It waits as before, and work there does not bring the project back by itself.
    let (waiting, total) = inbox(&rig);
    assert_eq!((waiting.len(), total), (1, 1));
    assert_eq!(
        (waiting[0].kind, waiting[0].run.as_deref()),
        ("patch_review", Some(id))
    );
    assert_eq!(waiting[0].project_id.as_ref(), Some(&project));
    run(&rig, &mut c, &rig.repo, 0);
    assert!(!done(&rig, &["projects", "list"]).contains(&project));
    done(&rig, &["projects", "unarchive", &project]);
    assert!(done(&rig, &["projects", "list"]).contains("1 patch waits"));
    // An older patch waits too, though the view of the week does not know it.
    age(&rig, id, 20 * DAY);
    let shown = done(&rig, &["projects", "list"]);
    assert!(shown.contains("1 to decide"), "{shown}");
}

#[test]
fn a_registry_of_a_later_oms_is_left_as_it_is() {
    let rig = scratch(Rig::new());
    let mut c = rig.serve();
    run(&rig, &mut c, &rig.repo, 10);
    for (text, why) in [
        (r#"{"schema":2,"projects":{"p1":"new"}}"#, "update OMS"),
        ("{\"schema\":1,\"proj", "cannot read the projects in"),
    ] {
        rig.put(SAVED, text);
        for args in [&["projects", "list"][..], &["projects", "pin", "repo"]] {
            refused(&rig, args, why);
        }
        assert_eq!(rig.read(SAVED), text);
        // The view of the week does not need it.
        assert_eq!(rig.json(&["projects"]).as_array().unwrap().len(), 1);
    }
}

#[test]
fn the_view_of_the_week_neither_makes_nor_heeds_a_registry() {
    let rig = scratch(Rig::new());
    let mut c = rig.serve();
    let other = clone(&rig, "other/repo");
    run(&rig, &mut c, &rig.repo, 9000);
    run(&rig, &mut c, &other, 9300);
    let write = json!({"action": "delegate", "mode": "write", "cwd": other});
    let patch = c.finish("FAKE=put PUT=new.txt", write);
    age(&rig, patch["id"].as_str().unwrap(), 9600);
    let look = |c: &mut Client| {
        let mut rows = c
            .call("projects.overview", json!({"cwd": rig.repo}))
            .unwrap();
        // Two hours and a half ago: the ages in it stay as they are.
        rows["text"] = json!(done(&rig, &["projects"]));
        rows["json"] = rig.json(&["projects"]);
        rows
    };
    let before = look(&mut c);
    assert!(
        before["text"]
            .as_str()
            .unwrap()
            .contains("review patch · 2h"),
        "{before}"
    );
    for file in ["projects.json", "projects.lock"] {
        assert!(!rig.home.join(STATE).join(file).exists(), "{file}");
    }
    let id = at(&list(&rig), &other);
    done(&rig, &["projects", "name", &id, "Named"]);
    done(&rig, &["projects", "archive", &id]);
    // Each write is a new file.
    let written = || {
        let file = fs::metadata(rig.home.join(SAVED)).unwrap();
        file.modified().unwrap()
    };
    let saved = written();
    assert_eq!(look(&mut c), before);
    assert_eq!(written(), saved);
    // Nor does another look write what it knows already.
    list(&rig);
    assert_eq!(written(), saved);
}

#[test]
fn a_project_known_by_its_remote_jobs_is_the_one_found_here_later() {
    let rig = scratch(Rig::new());
    let ssh = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fake/ssh.sh");
    symlink(fs::canonicalize(ssh).unwrap(), rig.home.join("bin/ssh")).unwrap();
    rig.config("[machines.lab]\nhost = \"lab.invalid\"");
    let module = rig.home.join("module");
    rig.git(&["clone", "-q", ".", text(&module)]);
    let allow = ["-c", "protocol.file.allow=always"];
    let add = ["submodule", "add", "-q", text(&module), "sub"];
    rig.git(&[&allow[..], &add].concat());
    rig.git(&["commit", "-qam", "sub"]);
    let sub = rig.repo.join("sub");
    let on = |dir: &Path| {
        let mut on = rig.command();
        let done = on
            .current_dir(dir)
            .args(["on", "lab", "--", "true"])
            .output();
        assert!(done.as_ref().unwrap().status.success(), "{done:?}");
    };
    on(&sub);
    on(&rig.repo);
    // A submodule's Git directory does not say where the submodule is.
    let rows = list(&rig);
    assert_eq!(rows.len(), 2, "{rows:#?}");
    let away = rows.iter().find(|r| r["root"].is_null()).unwrap();
    assert_eq!(
        (&away["name"], &away["presence"]),
        (&json!("sub"), &json!("unknown"))
    );
    let id = away["id"].as_str().unwrap();
    let own = at(&rows, &rig.repo);
    let mut c = rig.serve();
    let here = run(&rig, &mut c, &sub, 0);
    assert_eq!(at(&list(&rig), &sub), id);
    let all = runs(&rig, id);
    assert!(all.len() == 2 && all.contains(&here), "{all:?}");
    assert_eq!(runs(&rig, &own).len(), 1);

    // Remote jobs go along with a move.
    let moved = rig.home.join("moved");
    fs::rename(&rig.repo, &moved).unwrap();
    let relink = ["projects", "relink", &own, text(&moved)];
    let mut oms = rig.command();
    let relinked = oms.current_dir(&moved).args(relink).output().unwrap();
    assert!(relinked.status.success(), "{relinked:?}");
    assert_eq!(runs(&rig, &own).len(), 1);
}
