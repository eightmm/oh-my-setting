//! One change taken back or put in again, next to everything else in the files.
use crate::rig::{Client, Rig};
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, path::Path};

/// A repository and a core that records turns in it.
struct Repo {
    core: Client,
    rig: Rig,
}

impl Repo {
    fn new(setup: &str) -> Self {
        let rig = Rig::new();
        rig.git(&["config", "user.name", "t"]);
        rig.git(&["config", "user.email", "t@example.invalid"]);
        let core = rig.serve();
        let repo = Self { core, rig };
        repo.sh(setup);
        repo
    }
    fn sh(&self, script: &str) -> String {
        let out = std::process::Command::new("sh")
            .args(["-ec", script])
            .current_dir(&self.rig.repo)
            .output()
            .unwrap();
        assert!(out.status.success(), "{script}: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    }
    fn call(&mut self, method: &str, extra: Value) -> Result<Value, Value> {
        let mut params = json!({"cwd": self.rig.repo});
        for (key, value) in extra.as_object().unwrap() {
            params[key] = value.clone();
        }
        self.core.call(method, params)
    }
    /// A turn that runs `script`; the files in `tools` count as edited by a tool.
    fn turn(&mut self, label: &str, tools: &[&str], script: &str) -> Value {
        let since = self.call("workspace.changes", json!({})).unwrap();
        self.sh(script);
        let tools: Vec<_> = tools.iter().map(|f| self.rig.repo.join(f)).collect();
        let turn = json!({"since": since["tree"], "label": label, "by_tool": tools});
        self.call("history.record", turn).unwrap()["entry"].take()
    }
    fn undo(&mut self, id: &Value, extra: Value) -> Value {
        self.try_undo(id, extra).unwrap()
    }
    fn try_undo(&mut self, id: &Value, mut extra: Value) -> Result<Value, Value> {
        extra["id"] = id.clone();
        self.call("history.undo", extra)
    }
    fn entries(&mut self) -> Vec<Value> {
        let list = self.call("history.list", json!({})).unwrap();
        list["entries"].as_array().unwrap().clone()
    }
    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.rig.repo.join(name)).unwrap()
    }
    /// Everything Git knows, which nothing here may touch.
    fn state(&self) -> (Vec<u8>, String) {
        let index = fs::read(self.rig.repo.join(".git/index")).unwrap();
        (
            index,
            self.sh("git for-each-ref; git rev-parse HEAD; git stash list; ls .git"),
        )
    }
}

fn names(list: &Value) -> Vec<&str> {
    let list = list.as_array().unwrap().iter();
    list.map(|f| f["path"].as_str().or(f.as_str()).unwrap())
        .collect()
}

#[test]
fn equal_fresh_trees_skip_diffs_but_not_omission_checks() {
    let mut r = Repo::new(
        "echo old > tracked; echo 1 > skip; git add tracked skip; git commit -qm start; git update-index --skip-worktree skip",
    );
    let git = r.sh("command -v git");
    r.rig.program(
        "bin/git",
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$HOME/trace\"\nexec '{}' \"$@\"\n",
            git.trim()
        ),
    );
    let before = r.call("workspace.changes", json!({"job": true})).unwrap();
    let after = r
        .call("workspace.changes", json!({"since": before["tree"]}))
        .unwrap();
    assert_eq!(before["tree"], after["tree"]);
    assert_eq!(after["files"], json!([]));
    assert!(r.turn("no change", &[], "true").is_null());
    let put_back = r.turn(
        "restored",
        &["tracked"],
        "echo new > tracked; echo old > tracked",
    );
    assert!(put_back.is_null(), "{put_back}");
    let omitted = r.turn("outside tree", &["skip"], "echo 2 > skip");
    assert_eq!(omitted["left_out"], json!(["skip"]));
    let log = r.rig.read("trace");
    assert!(log.contains("write-tree"), "{log}");
    assert!(
        !log.contains("diff-tree") && !log.contains("diff --numstat"),
        "{log}"
    );
    let changed = r.turn("changed", &["tracked"], "echo new > tracked");
    assert_eq!(changed["files"][0]["path"], "tracked");
    let log = r.rig.read("trace");
    assert!(
        log.contains("diff-tree") && log.contains("diff --numstat"),
        "{log}"
    );
}

#[test]
fn a_kept_turn_survives_gc_and_releases_only_its_own_trees() {
    let mut r = Repo::new("echo before > file; echo staged > scratch; git add scratch");
    let e = r.turn("protected", &["file"], "echo after > file");
    let id = &e["id"];
    let original = r.sh("git write-tree; git rev-parse HEAD; git branch");
    let keep = json!({"id": id, "release":false});
    for _ in 0..2 {
        assert!(r.call("history.keep", keep.clone()).unwrap()["kept_until"].is_number());
    }
    r.sh("git gc --prune=now");
    assert_eq!(r.entries()[0]["gone"], false);
    assert_eq!(r.sh("git for-each-ref refs/oms/undo").lines().count(), 2);
    r.undo(id, json!({}));
    assert_eq!(r.read("file"), "before\n");
    assert_eq!(
        r.sh("git write-tree; git rev-parse HEAD; git branch"),
        original
    );
    r.call("history.keep", json!({"id":id,"release":true}))
        .unwrap();
    assert!(r.sh("git for-each-ref refs/oms/undo").is_empty());
    assert!(
        r.call(
            "history.keep",
            json!({"id":"c001\ndelete refs/heads/main","release":false})
        )
        .is_err()
    );
    r.call("history.keep", keep).unwrap();
    let dir = r.rig.home.join(".local/state/oms/history");
    let path = fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|d| d.path())
        .find(|p| p.extension().is_some_and(|e| e == "json"))
        .unwrap();
    let mut data: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    data["entries"][0]["kept_until"] = json!(1);
    fs::write(path, data.to_string()).unwrap();
    assert!(r.entries().iter().all(|e| e["kept_until"].is_null()));
    assert!(r.sh("git for-each-ref refs/oms/undo").is_empty());
}

#[test]
fn one_turn_is_taken_back_and_the_rest_stays() {
    let mut r = Repo::new(
        "seq 1 30 > code; echo mine > other; git add .; git commit -qm c
        echo staged > new; git add new; echo more >> other",
    );
    let first = r.turn(
        "make line 5 fast",
        &["code"],
        "sed -i s/^5$/five/ code; echo x > made",
    );
    assert_eq!(first["label"], "make line 5 fast");
    assert_eq!(names(&first["files"]), ["code", "made"]);
    let marks: Vec<_> = (0..2)
        .map(|i| first["files"][i]["by_tool"].clone())
        .collect();
    assert_eq!(
        marks,
        [json!(true), json!(false)],
        "a tool made only the first"
    );
    let second = r.turn(
        "and line 25",
        &["code"],
        "sed -i s/^25$/twentyfive/ code; git add code",
    );
    // The user goes on in the same file and in others.
    r.sh("sed -i s/^15$/user/ code; echo user > notes; git rm -q --cached other");
    let before = r.state();

    let look = r.undo(&first["id"], json!({"dry_run": true}));
    assert_eq!(
        (&look["entry"], &look["conflicts"]),
        (&Value::Null, &json!([]))
    );
    assert!(r.read("code").contains("five\n"), "a look changes nothing");

    let done = r.undo(&first["id"], json!({}));
    assert_eq!(names(&done["files"]), ["code", "made"]);
    let code = r.read("code");
    assert!(code.contains("\n5\n") && code.contains("\nuser\n") && code.contains("twentyfive"));
    assert!(!r.rig.repo.join("made").exists());
    assert_eq!(
        (&*r.read("notes"), &*r.read("other")),
        ("user\n", "mine\nmore\n")
    );
    assert_eq!(r.state(), before, "index, commits, refs and stash");
    let staged = r.sh("git show :code");
    assert!(staged.contains("five\n") && staged.contains("twentyfive"));

    // The second time there is nothing left to take back.
    let again = r.undo(&first["id"], json!({}));
    assert_eq!(
        (&again["already"], &again["entry"]),
        (&json!(true), &Value::Null)
    );
    // An undo of the undo brings it back; so does putting the change in again.
    r.undo(&done["entry"]["id"], json!({}));
    assert!(r.read("code").contains("\nfive\n") && r.rig.repo.join("made").exists());
    r.undo(&first["id"], json!({"files": ["made"]}));
    assert!(r.read("code").contains("\nfive\n") && !r.rig.repo.join("made").exists());
    r.undo(&first["id"], json!({"files": ["made"], "forward": true}));
    assert_eq!(r.read("made"), "x\n");

    let list = r.entries();
    let kinds: Vec<_> = list.iter().map(|e| e["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["apply", "undo", "undo", "undo", "turn", "turn"]);
    assert_eq!(list[4]["id"], second["id"]);
    assert_eq!(list[3]["of"], first["id"]);
    let mode = |p: &str| {
        fs::metadata(r.rig.home.join(p))
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    };
    let dir = ".local/state/oms/history";
    assert_eq!(mode(dir), 0o700);
    for file in fs::read_dir(r.rig.home.join(dir)).unwrap().flatten() {
        let name = file.file_name().into_string().unwrap();
        assert_eq!(mode(&format!("{dir}/{name}")), 0o600, "{name}");
        assert!(!name.starts_with("tmp-"), "{name} was left behind");
    }
}

#[test]
fn a_conflict_changes_nothing_at_all() {
    let mut r = Repo::new("seq 1 9 > a; seq 1 9 > b; git add .; git commit -qm c");
    let turn = r.turn("both", &[], "sed -i s/5/five/ a b; echo t > c");
    r.sh("sed -i s/five/user/ b; echo user >> c");
    let files = |r: &Repo| r.sh("cat a b c; ls -la --time-style=full-iso a b c");
    let before = files(&r);
    for dry_run in [true, false] {
        let tried = r.undo(&turn["id"], json!({"dry_run": dry_run}));
        assert_eq!(names(&tried["conflicts"]), ["b", "c"]);
        assert_eq!(
            (&tried["entry"], &tried["already"]),
            (&Value::Null, &json!(false))
        );
    }
    assert_eq!(files(&r), before);
    assert_eq!(r.entries().len(), 1);
    r.undo(&turn["id"], json!({"files": ["a"]}));
    assert!(r.read("a").contains("\n5\n") && r.read("b").contains("user"));
}

#[test]
fn every_kind_of_file_comes_back_as_it_was() {
    // Settings of a user that would bend a patch.
    let mut r = Repo::new(
        "git config apply.whitespace fix; git config apply.ignoreWhitespace change
        git config diff.noprefix true; git config diff.renames copies; git config diff.context 0
        printf 'x\\r\\ny\\r\\n' > crlf; printf 'a\\0b' > bin; printf 'caf\\351' > latin1; echo g > gone
        echo t > tool; echo s > 'sp ace'; echo k > '한글 *?'; ln -s gone link; echo old > \"$(printf 'a\\tb')\"
        mkdir -p dir/sub; echo d > dir/sub/d; echo k > keep; echo moved > from; echo p > private; chmod 600 private
        git add .; git commit -qm c; echo u > untracked; echo k2 > private",
    );
    let all = "find . -path ./.git -prune -o -type f -printf '%p %m ' -exec sha1sum {} + -o -type l -printf '%p -> %l\\n' | sort";
    let before = r.sh(all);
    let turn = r.turn(
        "everything",
        &[],
        "printf 'x \\r\\nz\\t\\r\\n' > crlf; printf 'a\\0c' > bin; printf 'caf\\350 ' > latin1; rm gone
        chmod +x tool; echo S > 'sp ace'; echo K > '한글 *?'; ln -sf keep link; echo new > \"$(printf 'a\\tb')\"
        rm -r dir; echo file > dir; mv from to; cp keep copy; echo 2 > untracked; echo p3 > private
        mkdir -p n/m; echo n > n/m/n; printf '\\0\\1' > newbin; ln -s nowhere newlink; rm keep; mkdir keep; echo k > keep/k",
    );
    let after = r.sh(all);
    assert_ne!(before, after);
    let undo = r.undo(&turn["id"], json!({}));
    assert_eq!(undo["conflicts"], json!([]));
    assert_eq!(r.sh(all), before);
    assert!(!r.rig.repo.join("n").exists());
    r.undo(&undo["entry"]["id"], json!({}));
    assert_eq!(r.sh(all), after);
    // Names are told apart and accepted as they are listed.
    let odd = ["a\tb", "sp ace", "한글 *?"];
    let done = r.undo(&turn["id"], json!({"files": odd}));
    assert_eq!(names(&done["files"]), odd);
    assert_eq!(
        r.read("sp ace") + &r.read("한글 *?") + &r.read("a\tb"),
        "s\nk\nold\n"
    );
    let shown = json!({"id": turn["id"], "files": ["crlf"]});
    let shown = r.call("history.show", shown).unwrap();
    assert_eq!(names(&shown["files"]), ["crlf"]);
    assert!(
        shown["text"].as_str().unwrap().contains("-y\r\n"),
        "{shown}"
    );
}

#[test]
fn line_endings_git_converts_are_what_git_would_check_out() {
    let mut r = Repo::new("git config core.autocrlf true");
    let text = "1\r\n2\r\n3\r\n";
    fs::write(r.rig.repo.join("f"), text).unwrap();
    r.sh("git add f; git commit -qm c");
    let turn = r.turn("x", &[], "sed -i s/2/two/ f");
    r.undo(&turn["id"], json!({}));
    assert_eq!(r.read("f"), text);
}

#[test]
fn a_write_that_fails_midway_is_rolled_back() {
    if is_root() {
        return eprintln!("skipped: root writes everywhere");
    }
    let mut r =
        Repo::new("mkdir ro; for f in a ro/f z; do echo 1 > $f; done; git add .; git commit -qm c");
    let turn = r.turn(
        "all",
        &[],
        "for f in a ro/f z; do echo 2 > $f; done; echo n > made",
    );
    r.sh("chmod 600 a; chmod 500 ro");
    let error = r.try_undo(&turn["id"], json!({})).unwrap_err();
    r.sh("chmod 700 ro");
    let text = error["message"].as_str().unwrap();
    assert!(
        text.contains("Nothing was changed") && text.contains("ro/f"),
        "{text}"
    );
    assert_eq!(r.sh("cat a ro/f z made; stat -c %a a"), "2\n2\n2\nn\n600\n");
    assert_eq!(r.entries().len(), 1);
    r.undo(&turn["id"], json!({}));
    assert_eq!(r.sh("cat a ro/f z"), "1\n1\n1\n");
}

fn is_root() -> bool {
    fs::read_to_string("/proc/self/status").is_ok_and(|s| s.contains("\nUid:\t0\t"))
}

#[test]
fn a_look_alike_elsewhere_is_never_patched() {
    let block = |n: u32| format!("[srv]\na\nb\nc\ntimeout {n}\nd\ne\nf\n\n");
    let mut r = Repo::new("true");
    let write = |r: &Repo, one, two| fs::write(r.rig.repo.join("conf"), block(one) + &block(two));
    write(&r, 10, 20).unwrap();
    let turn = r.turn("x", &[], "sed -i '5s/10/20/' conf");
    write(&r, 30, 20).unwrap();
    for dry_run in [true, false] {
        let tried = r.undo(&turn["id"], json!({"dry_run": dry_run}));
        assert_eq!(names(&tried["conflicts"]), ["conf"]);
    }
    assert_eq!(r.read("conf"), block(30) + &block(20));
    write(&r, 20, 20).unwrap();
    r.undo(&turn["id"], json!({}));
    assert_eq!(r.undo(&turn["id"], json!({}))["already"], true);
    assert_eq!(r.read("conf"), block(10) + &block(20));
}

#[test]
fn a_directory_that_moved_behind_a_link_comes_back() {
    let mut r =
        Repo::new("mkdir config d; echo 1 > config/x; echo 2 > d/f; git add .; git commit -qm c");
    let moved = r.turn(
        "move",
        &[],
        "mkdir shared; git mv config shared/config; ln -s shared/config config; mv d ../out; ln -s ../out d",
    );
    assert_eq!(moved["left_out"], json!([]));
    let listed = ["config", "config/x", "d", "d/f", "shared/config/x"];
    assert_eq!(names(&moved["files"]), listed);
    let done = r.undo(&moved["id"], json!({}));
    assert_eq!(done["conflicts"], json!([]));
    assert_eq!(
        r.sh("cat config/x d/f ../out/f; ls; find . -type l"),
        "1\n2\n2\na.txt\nconfig\nd\n"
    );
    r.undo(&done["entry"]["id"], json!({}));
    assert_eq!(
        r.sh("cat config/x; readlink config d; find . -name '.oms-*'"),
        "1\nshared/config\n../out\n"
    );
}

#[test]
fn content_a_filter_hides_from_git_is_not_lost() {
    let mut r = Repo::new("git config filter.strip.clean 'grep -v OUTPUT'");
    // As Git LFS, without the content of the older version.
    r.rig
        .put("clean", "echo version https://git-lfs.example; wc -c");
    r.rig.put(
        "smudge",
        "t=$(cat); case $t in *7) echo longer ;; *) echo \"$t\" ;; esac",
    );
    r.sh(
        "git config filter.big.clean 'sh ../clean'; git config filter.big.smudge 'sh ../smudge'
        printf '*.nb filter=strip\\n*.big filter=big\\n' > .gitattributes
        printf 'a\\nb\\nOUTPUT mine\\nc\\n' > x.nb; echo one > m.big; git add .; git commit -qm c",
    );
    let turn = r.turn(
        "x",
        &[],
        "sed -i s/^a/A/ x.nb; echo longer > m.big; echo t > plain",
    );
    let before = r.sh("cat x.nb m.big");
    let tried = r.undo(&turn["id"], json!({}));
    assert_eq!(names(&tried["conflicts"]), ["m.big", "x.nb"]);
    assert_eq!(r.sh("cat x.nb m.big plain"), before + "t\n");
}

#[test]
fn the_right_to_run_goes_back_next_to_later_edits() {
    let mut r = Repo::new("seq 1 9 > f; chmod 600 f; git add .; git commit -qm c");
    let turn = r.turn("x", &[], "sed -i s/2/two/ f; chmod 700 f");
    r.sh("sed -i s/8/eight/ f");
    let undo = r.undo(&turn["id"], json!({}));
    let look = "stat -c %a f; grep -c 'two\\|eight' f";
    assert_eq!(r.sh(look), "600\n1\n");
    r.undo(&undo["entry"]["id"], json!({}));
    assert_eq!(r.sh(look), "700\n2\n");
}

#[test]
fn a_file_saved_during_an_undo_is_kept() {
    let mut r = Repo::new("echo 1 > a; echo 1 > b; echo 1 > gone; git add .; git commit -qm c");
    let turn = r.turn("x", &[], "echo 2 > a; echo 2 > b; rm gone");
    // The last command of Git before the files are written.
    r.rig.program(
        "bin/git",
        "#!/bin/sh\n/usr/bin/git \"$@\" || exit\ncase \"$*\" in *write-tree) [ ! -e \"$HOME/race\" ] || . \"$HOME/race\" ;; esac\n",
    );
    for (race, kept, hit) in [
        ("echo user > b", "2\nuser\n", "b"),
        ("echo user > gone", "2\n2\nuser\n", "gone"),
    ] {
        r.sh("echo 2 > b");
        r.rig.put("race", race);
        let tried = r.undo(&turn["id"], json!({}));
        assert_eq!(
            (names(&tried["conflicts"]), &tried["entry"]),
            (vec![hit], &Value::Null)
        );
        assert_eq!(r.sh("cat a b gone 2>/dev/null || :"), kept);
        assert_eq!(r.entries().len(), 1);
    }
}

#[test]
fn files_outside_a_sparse_checkout_and_vanishing_ones_are_no_trouble() {
    let mut r = Repo::new(
        "mkdir in out; echo 1 > in/f; echo 1 > out/f; git add .; git commit -qm c
        git sparse-checkout set --cone in",
    );
    let turn = r.turn("x", &[], "mkdir -p out; echo 2 > out/new; echo 2 > in/f");
    assert_eq!(names(&turn["files"]), ["in/f", "out/new"]);
    r.undo(&turn["id"], json!({}));
    assert_eq!(r.sh("cat in/f; ls"), "1\na.txt\nin\n");
    // A tracked file there counts as well, whoever wrote it.
    let turn = r.turn("y", &["out/f"], "mkdir out; echo 2 > out/f");
    assert_eq!(names(&turn["files"]), ["out/f"]);
    r.sh("echo 3 > out/f");
    let turn = r.turn("z", &[], "echo 4 > out/f");
    assert_eq!(names(&turn["files"]), ["out/f"]);
    r.undo(&turn["id"], json!({}));
    assert_eq!(r.sh("cat out/f"), "3\n");
    // Listed as untracked, and gone before Git reads it.
    r.rig.program(
        "bin/git",
        "#!/bin/sh\n/usr/bin/git \"$@\" || exit\ncase \"$*\" in *--others*) rm -f *.swp ;; esac\n",
    );
    r.sh("echo s > tmp.swp");
    assert!(r.call("workspace.changes", json!({})).unwrap()["tree"].is_string());
    assert!(!r.rig.repo.join("tmp.swp").exists());
}

#[test]
fn lost_hidden_and_marked_files_are_named() {
    let mut r = Repo::new(
        "printf 'data/\\n.env\\n' > .gitignore; mkdir data; echo d > data/d; echo s > .env
        echo 1 > skip; echo 1 > same; git add .; git commit -qm c
        git update-index --skip-worktree skip; git update-index --assume-unchanged same",
    );
    let big = fs::File::create(r.rig.repo.join("big")).unwrap();
    big.set_len((20 << 20) + 1).unwrap();
    let turn = r.turn("clean up", &[], "rm -r data big");
    assert_eq!(
        (turn["total"].as_u64(), names(&turn["left_out"])),
        (Some(0), vec!["big", "data/"])
    );
    let turn = r.turn(
        "edit",
        &["skip", "same"],
        "echo 2 > skip; echo 2 > same; echo 2 > a.txt",
    );
    let mut left = names(&turn["left_out"]);
    left.sort_unstable();
    assert_eq!(
        (names(&turn["files"]), left),
        (vec!["a.txt"], vec!["same", "skip"])
    );

    // Their content is in no commit, so a turn that takes it away says so.
    let turn = r.turn("drop", &[], "rm skip; mv same same.bak");
    assert_eq!(names(&turn["files"]), ["same.bak"]);
    let mut left = names(&turn["left_out"]);
    left.sort_unstable();
    assert_eq!(left, ["same", "skip"]);
    assert_eq!(r.turn("idle", &[], "true"), Value::Null);
    r.sh(
        "echo 3 > skip; mkdir d; echo 3 > d/f; git add d; git commit -qm d; echo 4 > d/f
        git update-index --skip-worktree d/f; echo 3 > same",
    );
    let turn = r.turn(
        "replace",
        &[],
        "rm skip; mkdir skip; echo n > skip/n; mv d e; ln -s e d; rm same; ln -s e same",
    );
    let mut left = names(&turn["left_out"]);
    left.sort_unstable();
    assert_eq!(left, ["d/f", "same", "skip", "skip/n"]);
    r.sh("rm d; mv e d; rm same; echo 3 > same; echo 1 > a.txt");
    // One that Git looks at again did not change by that.
    let turn = r.turn("unmark", &[], "git update-index --no-skip-worktree d/f");
    assert_eq!(
        (turn["total"].as_u64(), names(&turn["left_out"])),
        (Some(0), vec!["d/f"])
    );
    assert_eq!(r.entries().len(), 5);

    // The looks before background commands start no turn, so a turn with many is still recorded.
    let since = r.call("workspace.changes", json!({})).unwrap();
    for n in 0..20 {
        r.sh(&format!("echo {n} > jobs.txt"));
        r.call("workspace.changes", json!({"job": true})).unwrap();
    }
    let turn = json!({"since": since["tree"], "label": "many jobs"});
    let entry = r.call("history.record", turn).unwrap()["entry"].take();
    assert_eq!(names(&entry["files"]), ["jobs.txt"], "{entry}");
    // Turn starts are kept up to a number; one pushed out is not blamed on a restart.
    let since = r.call("workspace.changes", json!({})).unwrap();
    for n in 0..16 {
        r.sh(&format!("echo {n} > turns.txt"));
        r.call("workspace.changes", json!({})).unwrap();
    }
    let error = r
        .call("history.record", json!({"since": since["tree"]}))
        .unwrap_err();
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("no longer knows the start of this turn: 16 turns began since"),
        "{error}"
    );
    let entries = r.entries().len();

    // A core that did not see the start cannot tell hidden files from new ones.
    let since = r.call("workspace.changes", json!({})).unwrap();
    r.core = r.rig.serve();
    r.sh("echo data/ > .gitignore");
    let turn = json!({"since": since["tree"]});
    let error = r.call("history.record", turn).unwrap_err();
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("restarted during this turn")
    );
    assert_eq!(r.entries().len(), entries);
}

#[test]
fn a_look_at_another_worktree_with_the_same_files_is_not_the_start_of_a_turn_here() {
    let mut r = Repo::new(
        "echo '*.env' > .gitignore; git add .; git commit -qm c; git worktree add -q ../twin
        echo mine > kept.env",
    );
    let since = r.call("workspace.changes", json!({})).unwrap();
    let twin = json!({"cwd": r.rig.repo.join("../twin")});
    let there = r.call("workspace.changes", twin).unwrap();
    assert_eq!(since["tree"], there["tree"], "the case needs equal trees");
    r.sh(": > .gitignore");
    let turn = json!({"since": since["tree"], "label": "unignore"});
    let entry = r.call("history.record", turn).unwrap()["entry"].take();
    assert_eq!(names(&entry["files"]), [".gitignore"], "{entry}");
    assert_eq!(names(&entry["left_out"]), ["kept.env"], "{entry}");
}

#[test]
fn what_the_history_cannot_give_back_is_named_and_left_alone() {
    let mut r = Repo::new(
        "printf '*.log\\n/cache/\\n' > .gitignore; mkdir cache; echo data > run.log; echo c > cache/c; echo n > notes
        git add .gitignore; git commit -qm c; git init -q nested; echo n > nested/n
        git init -q sub; echo 1 > sub/f; git -C sub add .
        git -C sub -c user.name=t -c user.email=t@example.invalid commit -qm 1; git add sub 2>/dev/null; git commit -qm sub",
    );
    let big = fs::File::create(r.rig.repo.join("big")).unwrap();
    big.set_len((20 << 20) + 1).unwrap();
    // Files that only start or stop being seen were not made or deleted.
    let turn = r.turn(
        "ignore",
        &["run.log", "nested/n", "../home.txt"],
        "echo notes > .gitignore; echo x > big; echo more >> run.log; echo m >> nested/n; echo h > ../home.txt
        echo 2 > sub/f; git -C sub -c user.name=t -c user.email=t@example.invalid commit -qam 2",
    );
    assert_eq!(names(&turn["files"]), [".gitignore"]);
    let mut left = names(&turn["left_out"]);
    left.sort_unstable();
    let home = r.rig.repo.join("../home.txt").display().to_string();
    assert_eq!(
        left,
        [
            &*home, "big", "cache/c", "nested/n", "notes", "run.log", "sub"
        ]
    );
    let undo = r.undo(&turn["id"], json!({}));
    assert_eq!(undo["left_out"], turn["left_out"]);
    assert_eq!(
        r.sh("cat run.log notes cache/c big; git -C sub log --oneline | wc -l"),
        "data\nmore\nn\nc\nx\n2\n"
    );

    // A turn that touched nothing else is still in the list, or the turn before
    // it would be taken for the latest.
    let only = r.turn("log", &["run.log"], "echo again >> run.log");
    assert_eq!(
        (only["total"].as_u64(), names(&only["left_out"])),
        (Some(0), vec!["run.log"])
    );
    let error = r.try_undo(&only["id"], json!({})).unwrap_err();
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("not covered: run.log"),
        "{error}"
    );
    assert_eq!(r.turn("nothing", &[], "true"), Value::Null);
    // A repository in the place of a file, a new one, and a name Git refuses.
    let script = "rm a.txt; for d in a.txt made; do git init -q $d; echo 1 > $d/f; git -C $d add .
        git -C $d -c user.name=t -c user.email=t@example.invalid commit -qm 1; done
        ln -s notes .gitmodules; echo k > k";
    let moved = r.turn("replace", &[], script);
    assert_eq!(names(&moved["files"]), ["k"]);
    let mut left = names(&moved["left_out"]);
    left.sort_unstable();
    assert_eq!(left, [".gitmodules", "a.txt/", "made/"]);
    r.undo(&moved["id"], json!({}));
    assert_eq!(r.sh("cat a.txt/f; ls k 2>&1 || true").lines().count(), 2);
    assert_eq!(r.turn("nothing", &[], "true"), Value::Null);
    // A submodule that is not checked out, so nobody can resolve its conflict.
    let stages = |list: &str| {
        let line = "printf '160000 %040d %d\\tdeep\\n'";
        format!("{line} {list} | git update-index --force-remove deep --index-info")
    };
    r.sh(&format!("mkdir deep; {}", stages("2 0")));
    let turn = r.turn("merge", &[], &stages("1 1 2 2 3 3"));
    assert_eq!(
        (turn["total"].as_u64(), names(&turn["left_out"])),
        (Some(0), vec!["deep/"])
    );
    assert_eq!(r.turn("nothing", &[], "true"), Value::Null);

    for path in ["../home.txt", "/etc/passwd", "nested/n", "", "."] {
        let error = r
            .try_undo(&turn["id"], json!({"files": [path]}))
            .unwrap_err();
        assert!(
            error["message"]
                .as_str()
                .unwrap()
                .contains("not among the files"),
            "{error}"
        );
    }
}

#[test]
fn a_link_put_in_the_way_is_not_followed() {
    let mut r = Repo::new("mkdir dir; echo 1 > dir/f; git add .; git commit -qm c");
    let turn = r.turn("edit", &[], "echo 2 > dir/f; echo n > dir/new");
    r.sh("mv dir ../outside; ln -s ../outside dir");
    let tried = r.undo(&turn["id"], json!({}));
    assert_eq!(names(&tried["conflicts"]), ["dir/f", "dir/new"]);
    assert_eq!(r.sh("cat ../outside/f ../outside/new"), "2\nn\n");
}

#[test]
fn a_workers_patch_goes_in_and_out_again() {
    let mut r = Repo::new("seq 1 20 > b; git add .; git commit -qm c; echo dirty >> b");
    let run = r
        .core
        .finish("FAKE=edit", json!({"action": "delegate", "mode": "write"}));
    assert_eq!(run["status"], "succeeded");
    let old = r.read("a.txt");
    r.sh("echo mine >> b");
    let done = r.undo(&run["id"], json!({"forward": true}));
    assert_eq!(
        (&done["entry"]["kind"], &done["entry"]["of"]),
        (&json!("apply"), &run["id"])
    );
    assert_ne!(r.read("a.txt"), old);
    r.sh("echo later >> b");
    let shown = json!({"id": run["id"]});
    let shown = r.call("history.show", shown).unwrap();
    assert!(names(&shown["files"]).contains(&"a.txt"), "{shown}");
    r.undo(&run["id"], json!({}));
    assert_eq!(r.read("a.txt"), old);
    assert!(r.read("b").ends_with("dirty\nmine\nlater\n"));
    // What does not fit goes in nowhere.
    r.sh("echo other > a.txt");
    let tried = r.undo(&run["id"], json!({"forward": true}));
    assert!(names(&tried["conflicts"]).contains(&"a.txt"));
    assert_eq!(r.read("a.txt"), "other\n");
    let idle = r.core.finish("just look", json!({}));
    for (id, why) in [
        (&idle["id"], "no patch"),
        (&json!("c1"), "no change"),
        (&json!("r/../x"), "unknown run"),
    ] {
        let error = r.try_undo(id, json!({})).unwrap_err();
        assert!(error["message"].as_str().unwrap().contains(why), "{error}");
    }
}

#[test]
fn a_worker_outside_the_sparse_checkout_loses_nothing() {
    let mut r = Repo::new(
        "mkdir in; echo 1 > in/f; git add .; git commit -qm c
        git sparse-checkout set --no-cone /in/; ls | grep -qx in",
    );
    let run = r
        .core
        .finish("FAKE=edit", json!({"action": "delegate", "mode": "write"}));
    assert_eq!(run["status"], "succeeded", "{run}");
    let changed = run["changed_files"].as_array().unwrap();
    assert_eq!((changed.len(), &changed[0]), (2, &json!("M\ta.txt")));
    let patch = fs::read_to_string(run["patch"].as_str().unwrap()).unwrap();
    assert!(
        patch.contains("+changed") && patch.contains("made-by"),
        "{patch}"
    );
}

#[test]
fn names_that_are_not_utf8_are_told_apart_whatever_the_settings() {
    let mut r = Repo::new(
        "git config core.quotePath false
        echo mine > \"$(printf 'new\\351.txt')\"; mkdir d; echo mine > \"$(printf 'd/\\351')\"",
    );
    let turn = r.turn(
        "x",
        &[],
        "git add .; echo k >> a.txt; echo m > \"$(printf 'made\\351')\"; echo m > 한글",
    );
    let listed = ["a.txt", r#""made\351""#, "한글"];
    assert_eq!(names(&turn["files"]), listed);
    let shown = json!({"id": turn["id"], "files": listed});
    let shown = r.call("history.show", shown).unwrap();
    assert_eq!(names(&shown["files"]), listed);
    assert!(shown["text"].as_str().unwrap().contains("+++ b/한글"));
    r.undo(&turn["id"], json!({}));
    let left = r.sh("cat new*.txt d/*; ls | wc -l");
    assert_eq!(left, "mine\nmine\n3\n");
}

#[test]
fn permissions_git_does_not_know_are_kept_or_named() {
    let mut r = Repo::new(
        "echo z > z; git add .; git commit -qm c; mkdir -m 700 sec; echo k > sec/key; chmod 600 sec/key",
    );
    let turn = r.turn("x", &[], "rm -r sec; echo n > new");
    let done = r.undo(&turn["id"], json!({}));
    assert_eq!(names(&done["new_modes"]), ["sec/key"]);
    let turn = r.turn(
        "y",
        &[],
        "mkdir -m 700 d; mkdir -m 750 d/e; echo 1 > d/e/x; rm z; mkdir -p z/tmp",
    );
    let tried = r.undo(&turn["id"], json!({}));
    assert_eq!(names(&tried["conflicts"]), ["z"]);
    assert_eq!(r.sh("stat -c %a d d/e; cat d/e/x"), "700\n750\n1\n");
}

#[test]
fn what_git_converts_away_is_named() {
    let mut r =
        Repo::new("for f in a b c; do printf '1\\n2\\n' > $f; done; git add .; git commit -qm c");
    let crlf = "sed -i 's/$/\\r/' a b";
    let script = format!("echo '* text=auto eol=crlf' > .gitattributes; {crlf}; touch c");
    let turn = r.turn("crlf", &["a"], &format!("{script}; git status"));
    assert_eq!(names(&turn["files"]), [".gitattributes"]);
    let mut left = names(&turn["left_out"]);
    left.sort_unstable();
    assert_eq!(left, ["a", "b"]);
    assert_eq!(r.undo(&turn["id"], json!({}))["left_out"], turn["left_out"]);
    // Without any change Git sees, the turn is still in the list.
    r.sh("git config core.autocrlf input; git checkout -q -f .");
    let turn = r.turn("again", &[], crlf);
    let left = names(&turn["left_out"]);
    assert_eq!((turn["total"].as_u64(), left.len()), (Some(0), 2));
    assert_eq!(r.turn("idle", &["c"], "touch c"), Value::Null);
}

#[test]
fn a_name_with_two_meanings_is_refused() {
    let mut r = Repo::new("mkdir sub; echo 1 > p; echo 1 > sub/p; git add .; git commit -qm c");
    let turn = r.turn("x", &[], "echo 2 > p; echo 2 > sub/p; echo 2 > sub/q");
    let sub = r.rig.repo.join("sub");
    let ask = |file: &str| json!({"cwd": sub, "files": [file]});
    let error = r.try_undo(&turn["id"], ask("p")).unwrap_err();
    let text = error["message"].as_str().unwrap();
    let full = sub.join("p").display().to_string();
    assert!(
        text.contains(&full) && text.contains("give the full path"),
        "{text}"
    );
    for (name, meant, now) in [
        ("./p", "sub/p", "2\n1\n"),
        ("../sub/../p", "p", "1\n1\n"),
        ("q", "sub/q", "1\n1\n"),
    ] {
        let done = r.undo(&turn["id"], ask(name));
        assert_eq!(names(&done["files"]), [meant]);
        assert_eq!(r.sh("cat p sub/p"), now);
    }
    r.undo(&turn["id"], json!({"forward": true}));
    assert_eq!(names(&r.undo(&turn["id"], ask(&full))["files"]), ["sub/p"]);
    let error = r.try_undo(&turn["id"], ask("../../p")).unwrap_err();
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("not among the files")
    );
}

#[test]
fn the_list_is_bounded_and_says_what_git_dropped() {
    let mut r = Repo::new("true");
    let token = format!("ghp_{}", "a1".repeat(15));
    for i in 0..52 {
        let turn = r.turn(
            &format!("turn {i}\n {token}"),
            &[],
            &format!("echo {i} > f"),
        );
        assert!(!turn["label"].as_str().unwrap().contains(&token));
    }
    let list = r.entries();
    assert_eq!(list.len(), 50);
    assert_eq!(list[0]["label"], "turn 51 [redacted]");
    let ids: std::collections::BTreeSet<_> =
        list.iter().map(|e| e["id"].as_str().unwrap()).collect();
    assert_eq!(ids.len(), 50);
    assert_eq!(list[0]["gone"], false);
    r.sh("git prune --expire=now");
    assert_eq!(r.entries()[0]["gone"], true);
    for method in ["history.undo", "history.show"] {
        let error = r.call(method, json!({"id": list[0]["id"]})).unwrap_err();
        assert!(
            error["message"].as_str().unwrap().contains("cleaned up"),
            "{error}"
        );
    }
    assert_eq!(r.read("f"), "51\n");

    let outside = json!({"cwd": Path::new("/")});
    let none = r.core.call("history.list", outside).unwrap();
    assert_eq!(none, json!({"root": null, "entries": []}));
    let error = r
        .core
        .call("history.undo", json!({"cwd": "/", "id": "c1"}))
        .unwrap_err();
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("only inside a Git repository")
    );
}

#[test]
fn two_cores_take_turns() {
    let mut r = Repo::new("seq 1 90 > a; git add .; git commit -qm c");
    let turns: Vec<_> = (1..=6)
        .map(|i| r.turn("x", &[], &format!("sed -i 's/^{i}0$/{i}zero/' a"))["id"].clone())
        .collect();
    let mut other = r.rig.serve();
    let mut sent = Vec::new();
    for (i, id) in turns.iter().enumerate() {
        let core = if i % 2 == 0 { &mut r.core } else { &mut other };
        let ask = json!({"cwd": r.rig.repo, "id": id});
        sent.push((i, core.send("history.undo", ask)));
    }
    for (i, request) in sent {
        let core = if i % 2 == 0 { &mut r.core } else { &mut other };
        let reply = core.reply(request.into());
        assert!(reply["result"]["entry"].is_object(), "{reply}");
    }
    assert_eq!(
        r.read("a"),
        (1..=90).map(|n| format!("{n}\n")).collect::<String>()
    );
    assert_eq!(r.entries().len(), 12);
}

#[test]
fn an_edit_in_the_second_of_a_commit_is_seen() {
    let mut r = Repo::new("true");
    for i in 0..2 {
        // Same size, same second; Git compares no nanoseconds.
        let script = format!("echo y{i} > a.txt; git commit -qam c; echo x{i} > a.txt; sleep 1.1");
        let turn = r.turn("x", &[], &script);
        let seen = r.sh(&format!(
            "git show {}:a.txt",
            turn["after"].as_str().unwrap()
        ));
        assert_eq!(seen, format!("x{i}\n"));
    }
}
