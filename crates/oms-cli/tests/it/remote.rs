//! Commands on another machine, which is a directory behind a stand-in for `ssh`.
use crate::{
    rig::{Rig, alive, eventually},
    workers::{contract, keys, names},
};
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::{fs::symlink, net::UnixListener},
    path::Path,
    process::Output,
};

pub(crate) fn rig() -> Rig {
    let rig = Rig::new();
    let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fake/ssh.sh");
    symlink(fs::canonicalize(fake).unwrap(), rig.home.join("bin/ssh")).unwrap();
    rig.config("[machines.lab]\nhost = \"lab.invalid\"\nsetup = \"export FROM_SETUP=yes\"");
    rig
}
fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into()
}
fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into()
}
fn connections(rig: &Rig) -> usize {
    rig.read("ssh-calls").lines().count()
}
/// The directory there, as the first line on stderr names it.
fn place(o: &Output) -> String {
    let text = err(o);
    let line = text.lines().find(|l| l.contains(", in ")).unwrap();
    line.rsplit_once(", in ")
        .unwrap()
        .1
        .trim_end_matches(']')
        .into()
}

/// What is kept of a run here.
fn run(rig: &Rig, id: &str) -> Value {
    let text = rig.read(&format!(".local/state/oms/runs/{id}/run.json"));
    serde_json::from_str(&text).unwrap()
}

#[test]
fn a_remote_failure_belongs_to_the_checkout_that_sent_the_snapshot() {
    let rig = rig();
    let tree = rig.home.join("linked");
    let path = tree.to_str().unwrap();
    rig.git(&["worktree", "add", "-q", "--detach", path, "HEAD"]);
    let done = rig
        .command()
        .current_dir(&tree)
        .args(["on", "lab", "--", "exit 23"])
        .output()
        .unwrap();
    assert_eq!(done.status.code(), Some(23), "{done:?}");
    let before = connections(&rig);
    let linked = rig.json(&["projects", "--with", path]);
    let rows = linked.as_array().unwrap();
    assert_eq!(rows.len(), 2, "{linked}");
    for row in rows {
        let count = usize::from(row["root"] == path);
        assert_eq!(
            row["ids"]["failed"].as_array().map_or(0, Vec::len),
            count,
            "{linked}"
        );
    }
    let together = rig.json(&["projects"]);
    assert_eq!(
        together[0]["ids"]["failed"].as_array().unwrap().len(),
        1,
        "{together}"
    );
    assert_eq!(connections(&rig), before);
}

#[test]
fn a_command_runs_on_the_files_as_they_are_here_and_leaves_them_alone() {
    let rig = rig();
    rig.git(&["config", "core.excludesFile", "/dev/null"]);
    fs::create_dir(rig.repo.join("sub")).unwrap();
    fs::write(rig.repo.join("sub/new.txt"), "new\n").unwrap();
    fs::write(rig.repo.join("a.txt"), "changed\n").unwrap();
    fs::write(rig.repo.join(".env"), "KEY=1\n").unwrap();
    let before = rig.git(&["status", "--porcelain"]);
    let script = r#"test "$PWD" = "$OMS_PROJECT_ROOT/sub" &&
        test "$OMS_ARTIFACTS" = "$OMS_PROJECT_ROOT/artifacts" &&
        test "$TMPDIR" = "$TMP" && test "$TMP" = "$TEMP" && test -d "$TMPDIR" || exit 8
        case "$TMPDIR" in */.oms/*/runs/"$OMS_RUN"/tmp) ;; *) exit 9 ;; esac
        cat ../a.txt new.txt; ls -A ..; echo $FROM_SETUP; echo bad >&2; exit 3"#;
    let run = |script: &str| {
        let mut on = rig.command();
        on.args(["on", "lab", "--", script]);
        on.current_dir(rig.repo.join("sub")).output().unwrap()
    };
    let first = run(script);
    assert_eq!(first.status.code(), Some(3), "{first:?}");
    assert_eq!(out(&first), "changed\nnew\n.git\na.txt\nsub\nyes\nbad\n");
    let said = err(&first);
    assert!(said.contains("[stays here: .env]"), "{said}");
    let code = "with your 2 changed files (1 file or submodule stayed here)";
    assert!(said.contains(code), "{said}");
    assert!(
        said.contains("ended after") && said.contains("exit code 3"),
        "{said}"
    );
    assert_eq!(rig.git(&["status", "--porcelain"]), before);
    let calls = rig.read("ssh-calls");
    assert_eq!(
        calls.lines().count(),
        3,
        "a look, the code, the command: {calls}"
    );
    for option in [
        "BatchMode=yes",
        "ControlPath=none",
        "RemoteCommand=none",
        "-- lab.invalid",
    ] {
        assert!(calls.contains(option), "{option}");
    }

    // The same files again: one connection, the same directory, and what the last
    // command left there.
    let again = run("touch made; echo two");
    assert_eq!((out(&again), connections(&rig)), ("two\n".into(), 4));
    assert_eq!(place(&again), place(&first));
    // A command changed a file of the project there: the next one gets a clean copy.
    run("echo spoilt > ../a.txt");
    let clean = run("cat ../a.txt");
    assert_eq!(out(&clean), "changed\n");
    assert_ne!(place(&clean), place(&first));

    // Nothing differs: the commit itself goes there.
    fs::remove_file(rig.repo.join("sub/new.txt")).unwrap();
    rig.git(&["checkout", "-q", "a.txt"]);
    let plain = run("git rev-parse HEAD; cat ../a.txt");
    assert_eq!(
        out(&plain),
        format!("{}hello\n", rig.git(&["rev-parse", "HEAD"]))
    );
    assert!(!err(&plain).contains("changed file"), "{plain:?}");
    // Several words are a program's own arguments.
    let words = rig.cli(&["on", "lab", "--", "printf", "%s|", "a b", "$HOME", "it's"]);
    assert_eq!(out(&words), "a b|$HOME|it's|");

    // Every kind of change arrives, and nothing here is touched by sending it.
    for name in ["moved", "removed", "deleted", "run.sh", "staged"] {
        fs::write(rig.repo.join(name), format!("{name}\n")).unwrap();
    }
    fs::write(rig.repo.join(".gitignore"), "ignored\n").unwrap();
    rig.git(&["add", "."]);
    rig.git(&["reset", "-q", "--", ".env"]);
    rig.git(&["commit", "-qm", "files"]);
    rig.git(&["mv", "moved", "moved to"]);
    rig.git(&["rm", "-q", "removed"]);
    fs::remove_file(rig.repo.join("deleted")).unwrap();
    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
    fs::set_permissions(rig.repo.join("run.sh"), mode).unwrap();
    symlink("a.txt", rig.repo.join("link")).unwrap();
    fs::write(rig.repo.join("새 파일.txt"), "new\n").unwrap();
    fs::write(rig.repo.join("staged"), "in the index\n").unwrap();
    rig.git(&["add", "staged"]);
    fs::write(rig.repo.join("staged"), "edited since\n").unwrap();
    fs::write(rig.repo.join("ignored"), "x\n").unwrap();
    let here = || {
        (
            fs::read(rig.repo.join(".git/index")).unwrap(),
            rig.git(&["branch", "--show-current"]),
            rig.git(&["--no-optional-locks", "status", "--porcelain"]),
        )
    };
    let before = here();
    let script = "find . ! -path './.git' \\( -type f -o -type l \\) | LC_ALL=C sort; \
                  test -x run.sh && readlink link && cat staged";
    let there = rig.cli(&["on", "lab", "--", script]);
    assert_eq!(
        out(&there),
        "./.gitignore\n./a.txt\n./link\n./moved to\n./run.sh\n./staged\n./새 파일.txt\n\
         a.txt\nedited since\n",
        "{there:?}"
    );
    assert_eq!(here(), before);
}

#[test]
fn the_code_goes_to_that_machine_only() {
    let rig = rig();
    // A submodule with a commit that its own origin does not have.
    let origin = rig.home.join("origin.git").display().to_string();
    rig.git(&["init", "-q", "--bare", &origin]);
    rig.git(&["clone", "-q", &origin, "sub"]);
    let inner = [
        "-C",
        "sub",
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@example.invalid",
    ];
    rig.git(
        &[
            &inner[..],
            &["commit", "-q", "--allow-empty", "-m", "private"],
        ]
        .concat(),
    );
    let url = [
        "-c",
        "protocol.file.allow=always",
        "submodule",
        "add",
        "-q",
        &origin,
        "sub",
    ];
    rig.git(&url);
    rig.git(&["config", "push.recurseSubmodules", "on-demand"]);
    rig.git(&["config", "push.gpgSign", "true"]);
    rig.git(&["config", "push.pushOption", "x"]);
    rig.put("repo/prod.env", "KEY=1");
    // Three starts at once need the same commit, and one sends it.
    let starts: Vec<_> = (0..3)
        .map(|_| {
            let mut on = rig.command();
            on.args(["on", "lab", "--", "ls"]);
            on.stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped());
            on.spawn().unwrap()
        })
        .collect();
    for start in starts {
        let done = start.wait_with_output().unwrap();
        assert!(done.status.success(), "{done:?}");
        assert!(!out(&done).contains("prod.env"), "{done:?}");
        assert!(
            err(&done).contains("submodules arrive empty: sub"),
            "{done:?}"
        );
    }
    assert_eq!(rig.git(&["-C", &origin, "for-each-ref"]), "");

    // An edit of a tracked private file stays here; source that only has such a
    // name goes.
    rig.put("repo/secrets.py", "old");
    rig.git(&["add", "prod.env", "secrets.py"]);
    rig.git(&["commit", "-qm", "tracked"]);
    rig.put("repo/prod.env", "KEY=2");
    rig.put("repo/secrets.py", "new");
    for i in 0..10 {
        rig.put(&format!("repo/.env.{i}"), "x");
    }
    let sent = rig.cli(&["on", "lab", "--", "cat prod.env secrets.py"]);
    assert_eq!(out(&sent), "KEY=1new", "{sent:?}");
    let said = err(&sent);
    let first = "[stays here: prod.env (your change to it), .env.0,";
    assert!(
        said.contains(first) && said.contains(" and 1 more]"),
        "{said}"
    );
    assert!(!said.contains("pointers"), "{said}");
    for i in 0..10 {
        fs::remove_file(rig.repo.join(format!(".env.{i}"))).unwrap();
    }
    rig.put("repo/.gitattributes", "*.bin filter=lfs\n");
    rig.git(&[
        "config",
        "filter.lfs.clean",
        "sed 's|^content|version https://git-lfs|'",
    ]);
    rig.put("repo/whole.bin", "stored as it is");
    rig.put("repo/big data.bin", "content");
    // Without the Git LFS that this computer may have for all its users.
    let git = std::process::Command::new("sh")
        .args(["-c", "command -v git"])
        .output();
    let git = out(&git.unwrap());
    let plain = "#!/bin/sh\nexport GIT_CONFIG_NOSYSTEM=1\nexec";
    rig.program("bin/git", &format!("{plain} '{}' \"$@\"\n", git.trim()));
    let large = rig.cli(&["on", "lab", "--", "cat 'big data.bin'"]);
    assert_eq!(out(&large), "version https://git-lfs", "{large:?}");
    let said = err(&large);
    assert!(
        said.contains("[stays here: prod.env (your change to it)]"),
        "{said}"
    );
    assert!(
        said.contains("[Git LFS files arrive as pointers: big data.bin]"),
        "{said}"
    );
}

#[test]
fn a_broken_connection_is_taken_up_again_and_nothing_runs_twice() {
    let rig = rig();
    rig.cli(&["on", "lab", "--", "true"]);
    // The connection breaks while the code is sent: said, and nothing runs.
    rig.put("repo/a.txt", "other");
    rig.program(
        "far/bin/git-receive-pack",
        "#!/bin/sh\nPATH=${PATH#*:}\n[ ! -e ~/broke ] || exec git-receive-pack \"$@\"\n\
         : >~/broke\nhead -c 100 | git-receive-pack \"$@\"\nexit 1\n",
    );
    let unsent = rig.cli(&["on", "lab", "--", "echo x >> ~/times"]);
    assert!(!unsent.status.success(), "{unsent:?}");
    assert!(
        err(&unsent).contains("could not send the code"),
        "{unsent:?}"
    );
    assert_eq!(rig.read("far/times"), "");
    let next = rig.cli(&["on", "lab", "--", "cat a.txt"]);
    assert_eq!(out(&next), "other", "{next:?}");
    // It goes away after the code came: the start was refused then, not when it began.
    rig.put("repo/a.txt", "third");
    let push = "PATH=${PATH#*:}\ngit-receive-pack \"$@\"\nsleep 2";
    let gone = format!("#!/bin/sh\n{push}\necho '{AWAY}' >~/../far.fail\n");
    rig.program("far/bin/git-receive-pack", &gone);
    let refused = rig.cli(&["on", "lab", "--", "echo x >> ~/times"]);
    assert!(err(&refused).contains("timed out"), "{refused:?}");
    let all = fs::read_dir(rig.home.join(".local/state/oms/runs")).unwrap();
    let mut all = all.map(|d| run(&rig, d.unwrap().file_name().to_str().unwrap()));
    let refused = all.find(|r| r["error"]["message"] == AWAY).unwrap();
    let at = |name: &str| refused[name].as_i64().unwrap();
    assert!(at("finished_at") >= at("started_at") + 2, "{refused}");
    fs::remove_file(rig.home.join("far.fail")).unwrap();
    fs::remove_file(rig.home.join("far/bin/git-receive-pack")).unwrap();
    rig.git(&["checkout", "-q", "a.txt"]);
    let script =
        "echo x >> ~/times; for i in $(seq 1 400); do echo line $i; done; sleep 1; echo last";
    let want: String = (1..=400).map(|i| format!("line {i}\n")).collect();
    // Cut before the first word, it may have started or not. It says which is true.
    rig.put("far.cut", "0");
    let maybe = rig.cli(&["on", "lab", "--", "echo x >> ~/times"]);
    let never = err(&maybe).contains("it never started there");
    assert_eq!(rig.read("far/times"), if never { "" } else { "x\n" });
    assert_ne!(maybe.status.success(), never, "{maybe:?}");
    // Before the first word about it, in the middle of one, and of the output.
    for cut in ["40", "90", "1500"] {
        let _ = fs::remove_file(rig.home.join("far/times"));
        rig.put("far.cut", cut);
        let got = rig.cli(&["on", "lab", "--", script]);
        assert!(got.status.success(), "{cut}: {got:?}");
        assert_eq!(out(&got), format!("{want}last\n"), "{cut}");
        assert!(err(&got).contains("looking again"), "{got:?}");
        assert_eq!(rig.read("far/times"), "x\n", "{cut}");
    }

    // This side ends; the command goes on, and can be found and followed again.
    let mut here = rig.command();
    let wait = "echo $$ > ~/pid; until [ -e ~/go ]; do sleep 0.1; done; echo done";
    here.args(["on", "lab", "--", wait]);
    let mut here = here.spawn().unwrap();
    eventually("it runs", || !rig.read("far/pid").is_empty());
    let live = || rig.json(&["machines"])["running"].clone();
    eventually("it is known", || {
        live()[0]["progress"]["state"] == "running"
    });
    let id = live()[0]["id"].as_str().unwrap().to_string();
    here.kill().unwrap();
    here.wait().unwrap();
    assert!(alive(rig.read("far/pid").trim()));
    // The same again starts, and hears that the first was not seen to end.
    let mut twin = rig.command();
    twin.args(["on", "lab", "--", wait]);
    let twin = twin.stderr(std::process::Stdio::piped()).spawn().unwrap();
    let two = || {
        let all = live().as_array().unwrap().clone();
        let running = |r: &Value| r["progress"]["state"] == "running";
        let other = all.iter().find(|r| r["id"] != *id && running(r))?;
        Some(other["id"].as_str().unwrap().to_string())
    };
    eventually("both run", || two().is_some());
    assert!(
        rig.cli(&["attach", &two().unwrap(), "--stop"])
            .status
            .success()
            || two().is_none()
    );
    let twin = twin.wait_with_output().unwrap();
    let said = format!("[{id} started the same there and was not seen to end; ");
    assert!(err(&twin).contains(&said), "{twin:?}");
    let place = live()[0]["place"].as_str().unwrap().to_string();
    // Another computer answers by its name: that one cannot say that it never ran.
    let [far, away] = ["far", "far.away"].map(|name| rig.home.join(name));
    fs::rename(&far, &away).unwrap();
    let other = rig.cli(&["attach", &id]);
    assert!(err(&other).contains("it ran on "), "{other:?}");
    assert_eq!(live()[0]["progress"]["state"], "running");
    assert_eq!(rig.read(&format!(".local/state/oms/remote/{id}.read")), "");
    fs::remove_dir_all(&far).unwrap();
    fs::rename(&away, &far).unwrap();
    rig.put("far/go", "");
    // It ended while nobody followed, by a clock that is far ahead of this one.
    let there = rig.home.join(format!("far/.oms/{place}/runs/{id}"));
    eventually("it ends there", || there.join("exit").exists());
    for (name, at) in [("began", 2_000_000_000), ("exit", 2_000_000_005)] {
        let file = fs::File::options().write(true).open(there.join(name));
        let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(at);
        file.unwrap().set_modified(at).unwrap();
    }
    let times = || {
        let run = run(&rig, &id);
        (
            run["started_at"].as_i64().unwrap(),
            run["finished_at"].as_i64().unwrap(),
        )
    };
    let mut server = rig.serve();
    // A look counts only when it is later than what the record last learned.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let look = json!({"cwd": rig.repo, "refresh": true});
    server.call("machines.status", look).unwrap();
    drop(server);
    let real = times();
    let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_secs() as i64;
    assert!(real.1 - real.0 == 5 && real.1 <= now, "{real:?}");
    let found = rig.cli(&["attach", &id]);
    assert_eq!(
        (out(&found), found.status.code()),
        ("done\n".into(), Some(0))
    );
    assert!(err(&found).contains("ended after 5s"), "{found:?}");
    assert_eq!(times(), real);
    assert_eq!(live(), serde_json::json!([]));
}

#[test]
fn a_command_is_ended_when_asked_and_its_files_are_brought() {
    let rig = rig();
    let script =
        "mkdir -p out/deep; echo 1 > 'out/a b.json'; echo 2 > out/deep/c.json; echo 3 > out/no.txt";
    let made = rig.cli(&["on", "lab", "--", script]);
    let text = err(&made);
    let id = text
        .lines()
        .find_map(|l| l.strip_prefix('[')?.split(' ').next());
    let id = id.unwrap();
    let got = rig.cli(&["attach", id, "--get", "out/**/*.json"]);
    assert!(got.status.success(), "{got:?}");
    let to = out(&got);
    let read = |name: &str| fs::read_to_string(Path::new(to.trim()).join(name));
    assert_eq!(read("out/a b.json").unwrap(), "1\n", "{got:?}");
    assert_eq!(read("out/deep/c.json").unwrap(), "2\n");
    assert!(read("out/no.txt").is_err());
    let none = rig.cli(&["attach", id, "--get", "nothing*"]);
    assert!(
        err(&none).contains("nothing there matches nothing*"),
        "{none:?}"
    );
    // Again, it is the same directory, and no file is sent.
    tool(&rig, "tail", TAIL);
    let twice = rig.cli(&["attach", id, "--get", "out/**/*.json"]);
    assert_eq!((out(&twice), rig.read("far/tails")), (to, String::new()));
    // Of a run from a subdirectory: from there or from the top, one and the same file.
    fs::create_dir(rig.repo.join("sub")).unwrap();
    let status = rig.git(&["status", "--porcelain"]);
    let mut below = rig.command();
    below.args(["on", "lab", "--", "mkdir out; echo 4 > out/d.json"]);
    let below = below.current_dir(rig.repo.join("sub")).output().unwrap();
    let below = crate::remote::id(&below);
    let to = out(&rig.cli(&["attach", &below, "--get", "out/d.json"]));
    let file = Path::new(to.trim()).join("sub/out/d.json");
    assert_eq!(fs::read_to_string(file).unwrap(), "4\n");
    assert_eq!(rig.read("far/tails").lines().count(), 1);
    let top = rig.cli(&["attach", &below, "--get", "sub/out/d.json", "--get", "out"]);
    assert_eq!((out(&top), rig.read("far/tails").lines().count()), (to, 1));
    assert_eq!(rig.git(&["status", "--porcelain"]), status);

    let mut waits = rig.command();
    // `timeout` takes its command into a process group of its own.
    let script = "echo $$ > ~/pid; timeout 600 sh -c 'echo $$ > ~/inner; sleep 600; true'";
    waits.args(["on", "lab", "--", script]);
    let mut waits = waits.spawn().unwrap();
    eventually("it runs", || !rig.read("far/inner").is_empty());
    let record = rig.json(&["machines"])["running"][0].clone();
    let id = record["id"].as_str().unwrap();
    let ended = rig.cli(&["attach", id, "--stop"]);
    assert_eq!(ended.status.code(), Some(143), "{ended:?}");
    assert_eq!(waits.wait().unwrap().code(), Some(143));
    for pid in ["far/pid", "far/inner"] {
        assert!(!alive(rig.read(pid).trim()), "{pid}");
    }

    // A number that now belongs to somebody else gets no signal.
    let mut other = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let place = record["place"].as_str().unwrap();
    let run = format!("far/.oms/{place}/runs/{id}");
    fs::remove_file(rig.home.join(&run).join("exit")).unwrap();
    fs::remove_file(rig.home.join(&run).join("stopped")).unwrap();
    rig.put(&format!("{run}/pid"), &format!("{} 1\n", other.id()));
    let gone = rig.cli(&["attach", id, "--stop"]);
    assert!(err(&gone).contains("left no exit code"), "{gone:?}");
    assert!(alive(&other.id().to_string()));
    other.kill().unwrap();
    other.wait().unwrap();

    // A file system without locks, and a login file that eats the start of the script.
    rig.program("far/bin/flock", "#!/bin/sh\nexit 69\n");
    assert!(rig.cli(&["on", "lab", "--", "true"]).status.success());
    rig.put("far.eats", "30");
    let eaten = rig.cli(&["on", "lab", "--", "echo x >> ~/eaten"]);
    assert!(
        err(&eaten).contains("reads what is meant for OMS"),
        "{eaten:?}"
    );
    assert_eq!(rig.read("far/eaten"), "");
    assert!(!err(&eaten).contains("nobody can tell"), "{eaten:?}");
    fs::remove_file(rig.home.join("far.eats")).unwrap();

    // Login files that end the shell, or start another one, are no success.
    rig.put("far/.bash_profile", "exit 0\n");
    let unreached = rig.cli(&["on", "lab", "--", "echo hi"]);
    assert_eq!(unreached.status.code(), Some(126));
    assert!(out(&unreached).contains("login files"), "{unreached:?}");
    fs::remove_file(rig.home.join("far/.bash_profile")).unwrap();

    // Killed from outside, it leaves no exit code, and nobody calls that a success.
    let gone = rig.cli(&[
        "on",
        "lab",
        "--",
        "kill -9 -- -$(ps -o pgid= $$ | tr -d ' ')",
    ]);
    assert!(!gone.status.success());
    assert!(err(&gone).contains("left no exit code"), "{gone:?}");
}

/// Notes what is read of a file there, and with ~/hang stops in the middle of it.
const TAIL: &str = "#!/bin/sh
echo \"$*\" >>\"$HOME/tails\"
[ ! -e \"$HOME/hang\" ] || {
  /usr/bin/tail \"$@\" | head -c 280003
  n=0
  while [ -e \"$HOME/hang\" ] && [ $n -lt 90 ]; do sleep 1; n=$((n+1)); done
  exit 1
}
exec /usr/bin/tail \"$@\"
";
fn fetched(rig: &Rig, id: &str, paths: &[&str]) -> (Output, Value) {
    let paths = paths.iter().flat_map(|p| ["--get", p]);
    let words: Vec<_> = ["--json", "attach", id].into_iter().chain(paths).collect();
    let got = rig.cli(&words);
    let all = serde_json::from_slice(&got.stdout).unwrap_or_default();
    (got, all)
}
/// What is said of one file of a fetch, by its path there.
fn file<'a>(all: &'a Value, from: &str) -> &'a Value {
    let mut files = all["files"].as_array().unwrap().iter();
    let found = files.find(|f| f["from"] == from);
    found.unwrap_or_else(|| panic!("{from}: {all:#}"))
}
/// The text of a file that came, by its name here.
fn came(all: &Value, name: &str) -> String {
    let path = Path::new(all["path"].as_str().unwrap()).join(name);
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"))
}

#[test]
fn a_fetch_goes_on_where_it_was_cut_and_checks_what_came() {
    let rig = rig();
    // A setting that gives lines of Windows another hash.
    rig.put(".gitconfig", "[core]\nautocrlf = input\n");
    let script = "seq 1 200000 > big; seq 7 200000 > other; printf 'a\\r\\n' > crlf; pwd -P > ~/at; \
                  truncate -s 8T huge; touch empty";
    let id = id(&rig.cli(&["on", "lab", "--", script]));
    let there = rig.read("far/at").trim().to_string();
    tool(&rig, "tail", TAIL);
    let tails = || rig.read("far/tails");
    let kept = |end: &str| {
        rig.home
            .join(format!(".local/state/oms/remote/files/{id}{end}"))
    };

    // More than the disk here holds: refused before anything is written.
    let (no, _) = fetched(&rig, &id, &["huge", "crlf"]);
    let said = err(&no) + &out(&no);
    assert!(
        said.contains("8388609 MB are to come") && said.contains("has room for"),
        "{no:?}"
    );
    assert!(!kept("").exists() && !kept(".part").exists() && !kept(".json").exists());

    // Trouble with the disk here is said as that, not as a broken connection.
    fs::write(kept(".part"), "").unwrap();
    let (no, _) = fetched(&rig, &id, &["crlf"]);
    let said = err(&no) + &out(&no);
    assert!(said.contains("cannot write what comes to"), "{no:?}");
    fs::remove_file(kept(".part")).unwrap();

    // The connection breaks inside a file, and the next one sends only the rest.
    rig.put("far.cut", "300000");
    let before = connections(&rig);
    let (got, all) = fetched(&rig, &id, &["big", "crlf", "empty"]);
    assert!(got.status.success(), "{got:?}");
    // Even a manual fetch without a results policy identifies the sent snapshot.
    assert_eq!(all["tree"], rig.git(&["rev-parse", "HEAD^{tree}"]).trim());
    assert!(err(&got).contains("connecting again"), "{got:?}");
    assert_eq!(connections(&rig), before + 2);
    let whole = fs::read_to_string(Path::new(&there).join("big")).unwrap();
    assert!(came(&all, "big") == whole);
    assert_eq!(
        (came(&all, "crlf"), came(&all, "empty")),
        ("a\r\n".into(), String::new())
    );
    let read = tails();
    let starts: Vec<_> = read.lines().filter(|l| l.ends_with(" big")).collect();
    assert!(
        starts.len() == 2 && starts[0].contains("+1 ") && !starts[1].contains("+1 "),
        "{read}"
    );
    for name in ["big", "crlf", "empty"] {
        let row = file(&all, name);
        assert_eq!(
            (&row["level"], &row["provisional"]),
            (&json!("checksum"), &json!(false)),
            "{row}"
        );
    }
    assert!(!kept(".part").exists());

    // This side is killed: nothing of the file has its name, and the next call goes on.
    rig.put("far/hang", "");
    let mut here = rig.command();
    here.args(["attach", &id, "--get", "other"]);
    let mut here = here.spawn().unwrap();
    let partial = kept(".part/1");
    // Pipes, head and the transport can all hold back bytes. Kill only
    // after a meaningful prefix arrived; the durable offset is checked below.
    eventually("some of it came", || {
        fs::metadata(&partial).is_ok_and(|m| m.len() >= 128 * 1024)
    });
    let second = rig.cli(&["attach", &id, "--get", "crlf"]);
    assert!(
        err(&second).contains("another fetch") && !second.status.success(),
        "{second:?}"
    );
    here.kill().unwrap();
    here.wait().unwrap();
    assert!(!kept("/other").exists());
    let prefix = fs::read(&partial).unwrap();
    assert!((128 * 1024..=280_003).contains(&prefix.len()));
    assert!(whole.as_bytes()[12..].starts_with(&prefix));
    fs::remove_file(rig.home.join("far/hang")).unwrap();
    let (got, all) = fetched(&rig, &id, &["other"]);
    assert!(got.status.success(), "{got:?}");
    let resume = format!("-c +{} -- other\n", prefix.len() + 1);
    assert!(tails().ends_with(&resume), "{}", tails());
    assert_eq!(file(&all, "other")["level"], "checksum");
    assert!(came(&all, "other") == whole[12..]);

    // What came is not what Git there names: once more, and then it is no file here.
    let git = |text: &str| {
        let rest = "*) PATH=/usr/bin:/bin exec git \"$@\" ;; esac\n";
        tool(
            &rig,
            "git",
            &format!("#!/bin/sh\ncase \"$*\" in *hash-object*) {text} ;; {rest}"),
        );
    };
    fs::remove_file(kept("/crlf")).unwrap();
    git("echo asked >>\"$HOME/hashes\"; sed \"s/.*/$(printf %040d 0)/\"");
    let (bad, all) = fetched(&rig, &id, &["crlf", "empty"]);
    assert_eq!(bad.status.code(), Some(1), "{bad:?}");
    assert_eq!(rig.read("far/hashes"), "asked\nasked\n");
    let said = err(&bad);
    assert!(
        said.contains("1 of 2 files are in") && said.contains("crlf: what came has another"),
        "{said}"
    );
    assert_eq!(file(&all, "crlf")["level"], "failed");
    assert!(!kept("/crlf").exists() && kept("/empty").exists());
    // Without Git there nobody says that it was checked.
    git("exit 127");
    let (got, all) = fetched(&rig, &id, &["crlf"]);
    assert!(got.status.success(), "{got:?}");
    let row = file(&all, "crlf");
    assert_eq!(
        (&row["level"], &row["checksum"]),
        (&json!("size"), &Value::Null)
    );
}

#[test]
fn a_fetch_writes_only_below_its_directory_and_brings_the_rest_of_it() {
    let rig = rig();
    let script = "mkdir -p out; cd out; echo at > @; echo star > '*'; echo two > 'a  b'; \
                  ln -s nowhere dangling; ln -s . loop; ln -s self self; ln -s a* link; \
                  echo x > \"$(printf 'new\\nline')\"; cd ..; echo in > up; echo out > ../up; echo abs > ~/abs";
    let id = id(&rig.cli(&["on", "lab", "--", script]));
    let abs = rig.home.join("far/abs").display().to_string();
    let (got, all) = fetched(&rig, &id, &["out", "up", "../up", &abs]);
    assert_eq!(got.status.code(), Some(1), "{got:?}");
    for (name, text) in [("out/@", "at\n"), ("out/*", "star\n"), ("up", "in\n")] {
        assert_eq!(came(&all, name), text);
    }
    for name in ["out/a  b", "out/link"] {
        assert_eq!(came(&all, name), "two\n");
    }
    assert_eq!(came(&all, abs.trim_start_matches('/')), "abs\n");
    let to = Path::new(all["path"].as_str().unwrap());
    let link = to.join("out/link").symlink_metadata().unwrap();
    assert!(link.is_file());
    assert_eq!(fs::read_dir(to.parent().unwrap()).unwrap().count(), 3);
    let said = err(&got);
    assert!(said.contains("6 of 10 files are in"), "{said}");
    for (name, why) in [
        ("../up", "it would have the same place here as up"),
        ("out/dangling", "a link that leads nowhere"),
        ("out/self", "it cannot be read there"),
        ("$'out/new\\nline'", "its name cannot be used here"),
    ] {
        let row = file(&all, name);
        assert_eq!(
            (&row["level"], &row["why"]),
            (&json!("failed"), &json!(why))
        );
        assert!(said.contains(&format!("{name}: {why}")), "{said}");
    }

    // A file that the user changed here is theirs, and one they removed comes again.
    let mine = to.join("up");
    fs::write(&mine, "mine\n").unwrap();
    let (got, all) = fetched(&rig, &id, &["up"]);
    assert_eq!(
        (got.status.code(), came(&all, "up")),
        (Some(1), "mine\n".into())
    );
    assert!(err(&got).contains("move it away"), "{got:?}");
    fs::remove_file(&mine).unwrap();
    let (got, all) = fetched(&rig, &id, &["up"]);
    assert!(
        got.status.success() && came(&all, "up") == "in\n",
        "{got:?}"
    );
}

#[test]
fn a_fetched_result_is_never_replaced_by_that_of_another_run() {
    let rig = rig();
    cluster(&rig);
    rig.put("repo/.gitignore", "out/\n");
    let submit = || {
        let words = ["on", "lab", "--submit", "--again", "--"];
        let sent = rig.cli(&[&words[..], &["--time=1:00:00", "job.sh"]].concat());
        assert!(sent.status.success(), "{sent:?}");
        id(&sent)
    };
    let first = submit();
    let there = rig.json(&["machines"])["running"][0]["directory"].clone();
    let there = Path::new(there.as_str().unwrap()).join("out");
    fs::create_dir(&there).unwrap();
    let write = |name: &str, text: &str| fs::write(there.join(name), text).unwrap();
    let get = |paths: &[&str]| {
        let (got, all) = fetched(&rig, &first, paths);
        assert!(got.status.success(), "{got:?}");
        (err(&got), all)
    };

    // While it lives, what comes may change, and comes again.
    set(&rig, "101", 1, "RUNNING");
    write("m.json", "half");
    let (said, all) = get(&["out"]);
    assert!(said.contains("may still write"), "{said}");
    assert_eq!(file(&all, "out/m.json")["provisional"], true);
    write("m.json", "of the first");
    assert_eq!(came(&get(&["out"]).1, "out/m.json"), "of the first");
    let result = "of its end";
    write("m.json", result);
    set(&rig, "101", 1, "COMPLETED");
    assert!(rig.cli(&["attach", &first]).status.success());
    let (_, all) = get(&["out"]);
    assert_eq!(file(&all, "out/m.json")["provisional"], false);

    // The next run of that code gets the copy and writes there.
    let second = submit();
    write("m.json", "of the second run");
    write("n.json", "new");
    let (said, all) = get(&["out"]);
    assert_eq!(came(&all, "out/m.json"), result);
    let why = format!("overwritten there by {second}; the file here stays");
    let row = file(&all, "out/m.json");
    assert_eq!(
        (&row["why"], &row["level"]),
        (&json!(why), &json!("checksum"))
    );
    assert_eq!(all["later_runs"], json!([second]));
    assert!(
        said.contains(&why) && said.contains("may be theirs"),
        "{said}"
    );

    // Nobody knows whether the job runs again: nothing that comes now is final.
    let squeue = "far/slurm/fail.squeue";
    rig.put(squeue, "Unable to contact slurm controller\n");
    write("o.json", "newer");
    let (_, all) = get(&["out"]);
    assert_eq!(file(&all, "out/o.json")["provisional"], true);
    assert_eq!(file(&all, "out/m.json")["provisional"], false);
    assert_eq!(came(&all, "out/m.json"), result);
    fs::remove_file(rig.home.join(squeue)).unwrap();

    // The first one had ended before the second one got the copy.
    let (_, own) = fetched(&rig, &second, &["out/n.json"]);
    assert_eq!(own["later_runs"], json!([]));

    // Slurm ran it again: those are the files of another attempt.
    let job = rig.read("far/slurm/101");
    let submitted: i64 = job.lines().nth(7).unwrap().parse().unwrap();
    set(&rig, "101", 8, &(submitted + 100).to_string());
    let (_, again) = get(&["out/m.json"]);
    assert_eq!(again["attempt"], submitted + 100);
    assert_ne!(again["path"], all["path"]);
    assert_eq!(came(&again, "out/m.json"), "of the second run");
    assert_eq!(came(&all, "out/m.json"), result);
}

#[test]
fn a_ping_tries_only_one_own_peer_and_keeps_addresses_to_itself() {
    let rig = Rig::new();
    rig.program(
        "bin/tailscale",
        "#!/bin/sh\n[ $1 = status ] && exec cat $HOME/net.json\necho \"$*\" >>$HOME/pings\ncat $HOME/pong\nexit 1",
    );
    let peer = |name: &str, user: u64| json!({"DNSName": name, "Online": false, "UserID": user, "Tags": [], "TailscaleIPs": ["100.64.0.2"]});
    let mut net = json!({"BackendState": "Running", "Self": peer("desk.t.example.", 1), "Peer": {
        "a": peer("lab.t.example.", 1), "b": peer("theirs.t.example.", 2),
        "c": peer("twin.one.example.", 1), "d": peer("twin.two.example.", 1)}});
    net["Peer"]["a"]["TailscaleIPs"] = json!(["100.64.0.3"]);
    rig.put("net.json", &net.to_string());
    rig.cli(&["machines", "--discover"]);
    assert!(!rig.home.join("pings").exists(), "nothing pings unasked");
    for refused in ["desk", "theirs", "twin", "other", "100.64.0.2"] {
        let out = rig.cli(&["machines", "--ping", refused]);
        assert!(!out.status.success(), "{refused}: {out:?}");
    }
    assert!(!rig.home.join("pings").exists());

    rig.put("pong", "pong from lab (100.64.0.3) via DERP(tok) in 37ms\n");
    for (path, value) in [
        ("/Peer/a/UserID", Value::Null),
        (
            "/Peer/b",
            json!({"ShareeNode": true, "TailscaleIPs": ["100.64.0.3"]}),
        ),
        (
            "/Peer/b",
            json!({"ShareeNode": true, "DNSName": "lab.hidden."}),
        ),
        (
            "/Peer/a",
            json!({"ShareeNode": true, "DNSName": "lab.t.example.", "UserID": 1, "TailscaleIPs": ["100.64.0.3"]}),
        ),
        ("/Peer/a/Tags", json!(["tag:server"])),
        ("/Self/Tags", json!(["tag:server"])),
        ("/Peer/a/TailscaleIPs", json!(["127.0.0.1"])),
        ("/Peer/a/TailscaleIPs", json!(["100.64.0.2"])),
    ] {
        let mut bad = net.clone();
        *bad.pointer_mut(path).unwrap() = value;
        rig.put("net.json", &bad.to_string());
        let out = rig.cli(&["machines", "--ping", "lab"]);
        assert!(
            !out.status.success() && !rig.home.join("pings").exists(),
            "{path}"
        );
    }
    rig.put("net.json", &net.to_string());
    let said = |pong: &str| {
        rig.put("pong", pong);
        let out = rig.cli(&["--json", "machines", "--ping", "lab"]);
        let all = format!("{}{}", self::out(&out), err(&out));
        assert!(!all.contains("100.64") && !all.contains("192.0.2"), "{all}");
        let json: Value = serde_json::from_slice(&out.stdout).unwrap();
        (out.status.success(), json)
    };
    let (ok, seen) = said(
        "pong from lab (100.64.0.3) via DERP(nyc) in 80ms\npong from lab (100.64.0.3) via 192.0.2.7:41641 in 4ms\n",
    );
    assert!(ok, "{seen}");
    assert_eq!(seen["result"], "pong");
    assert_eq!(seen["path"], "direct");
    assert_eq!(seen["latency_ms"], 4);
    assert_eq!(seen["online"], false);
    assert_eq!(rig.read("pings"), "ping --c=5 --timeout=2s 100.64.0.3\n");
    let (ok, seen) = said("pong from lab (100.64.0.2) via DERP(tok) in 4ms\n");
    assert!(!ok && seen["result"] == "error", "{seen}");
    let (ok, seen) = said("ping \"100.64.0.3\" timed out\n");
    assert!(!ok && seen["result"] == "timeout", "{seen}");
    let (ok, seen) = said("500 100.64.0.2 key refused\n");
    assert!(!ok && seen["result"] == "error", "{seen}");
}

#[test]
fn tailscale_names_devices_and_a_name_that_changed_hands_gets_no_work() {
    let rig = rig();
    let settings =
        "[machines.lab]\nhost = \"lab.invalid\"\ntailscale = \"lab\"\n[machines.plain]\n";
    rig.config(settings);
    let look = || rig.json(&["machines", "--discover"]);
    let said = || out(&rig.cli(&["machines", "--discover"]));
    // Not there, as on a computer without it: everything else goes on.
    let none = rig.cli(&["machines", "--discover"]);
    assert!(none.status.success(), "{none:?}");
    assert!(out(&none).contains("Tailscale does not answer"), "{none:?}");
    let old = rig.cli(&["on", "lab", "--", "true"]);
    assert!(old.status.success(), "{old:?}");

    rig.program(
        "bin/tailscale",
        "echo >>$HOME/tailscale-calls; cat $HOME/net.json",
    );
    let net = |peers: Value| {
        let me = json!({"ID": "nMe", "DNSName": "desk.t.example.", "OS": "linux", "Online": true, "UserID": 1});
        let all = json!({"BackendState": "Running", "Self": me, "Peer": peers, "AuthURL": "https://secret.invalid"});
        rig.put("net.json", &all.to_string());
    };
    let lab = |id: &str, name: &str| {
        json!({"ID": id, "DNSName": format!("{name}.t.example."), "HostName": "ubuntu", "OS": "linux",
               "Online": true, "UserID": 1, "TailscaleIPs": ["100.64.0.2"]})
    };
    let before = connections(&rig);
    rig.put("far.config", "plain.t.example");
    net(json!({
        "a": lab("nLab", "lab"),
        "b": {"ID": "nPhone", "DNSName": "phone.t.example.", "HostName": "ubuntu", "OS": "android",
              "Online": false, "LastSeen": "2026-01-02T00:00:00Z", "UserID": 1},
        "c": {"DNSName": "plain.t.example.", "NewField": {"x": [1]}, "UserID": 2},
        "d": {"ID": "nOther", "ShareeNode": true, "UserID": 3}
    }));
    let all = look();
    let device = |all: &Value, name: &str| -> Value {
        let mut found = all["devices"].as_array().unwrap().iter();
        found.find(|d| d["name"] == name).unwrap().clone()
    };
    assert_eq!(all["devices"].as_array().unwrap().len(), 4, "{all}");
    assert_eq!((&all["others"], &all["error"]), (&json!(1), &Value::Null));
    assert_eq!(device(&all, "desk")["local"], true);
    assert_eq!(device(&all, "lab")["machine"], "lab");
    assert_eq!(device(&all, "phone")["machine"], Value::Null);
    let plain = device(&all, "plain");
    assert_eq!(
        (&plain["online"], &plain["os"]),
        (&Value::Null, &Value::Null)
    );
    assert_eq!(
        (&plain["foreign"], &plain["looks_like"]),
        (&json!(true), &json!("plain"))
    );
    let text = said();
    assert!(
        text.contains("last seen 2026-01-02T00:00:00Z; android; not registered"),
        "{text}"
    );
    assert!(!all.to_string().contains("secret.invalid"));

    assert_eq!(connections(&rig), before);
    let old = id(&rig.cli(&["on", "lab", "--", "true"]));
    let before = connections(&rig);

    // Another name or address, the same device.
    let state = |name: &str| -> Value {
        let all = rig.json(&["machines"])["machines"].clone();
        let mut found = all.as_array().unwrap().iter();
        found.find(|m| m["name"] == name).unwrap()["network"].clone()
    };
    assert_eq!(state("lab"), json!({"state": "online"}));
    assert_eq!(state("plain"), json!({"state": "not_configured"}));
    net(json!({"a": lab("nLab", "lab-2")}));
    assert_eq!(device(&look(), "lab-2")["machine"], "lab");
    assert_eq!(state("lab"), json!({"state": "online"}));
    let calls = || rig.read("tailscale-calls").lines().count();
    let asked = calls();
    state("lab");
    assert_eq!((calls(), connections(&rig)), (asked, before));

    // The old name on a new device: nothing goes there until the user says so.
    net(json!({"a": lab("nLab", "lab-2"), "b": lab("nNew", "lab")}));
    assert_eq!(device(&look(), "lab")["machine"], Value::Null);
    assert_eq!(state("lab"), json!({"state": "replaced", "id": "nNew"}));
    let no = rig.cli(&["on", "lab", "--", "true"]);
    assert!(err(&no).contains("set tailscale = \"nNew\""), "{no:?}");
    // Neither a look nor a run that goes on there takes another device for it.
    for words in [
        &["machines", "lab"][..],
        &["machines", "lab", "--refresh"],
        &["attach", &old],
    ] {
        let no = rig.cli(words);
        assert!(err(&no).contains("another device has its name"), "{no:?}");
    }
    assert_eq!(connections(&rig), before);
    rig.config(&settings.replace("tailscale = \"lab\"", "tailscale = \"nNew\""));
    assert!(rig.cli(&["on", "lab", "--", "true"]).status.success());
    // What ran on the old one is not looked for on the new one.
    let before = connections(&rig);
    for words in [&["attach", &old][..], &["attach", &old, "--stop"]] {
        let no = rig.cli(words);
        assert!(err(&no).contains("was lab before (nLab)"), "{no:?}");
    }
    assert_eq!(connections(&rig), before);
    // Dropping `tailscale` from the machine must not let a pinned run act on an unverified host.
    rig.config(&settings.replace("tailscale = \"lab\"\n", ""));
    for words in [
        &["attach", &old][..],
        &["attach", &old, "--stop"],
        &["attach", &old, "--get", "a.txt"],
    ] {
        let no = rig.cli(words);
        let said = err(&no);
        assert!(!no.status.success(), "{words:?}: {no:?}");
        assert!(
            said.contains("nLab")
                && said.contains("tailscale = \"nLab\"")
                && said.contains(&format!("oms attach {old} --forget")),
            "{words:?}: {no:?}"
        );
    }
    assert_eq!(connections(&rig), before);
    // Starting a new server does not certify a missing pin. Show the saved
    // observation, with another opportunity to check local settings, but no SSH.
    let file = format!(".local/state/oms/runs/{old}/run.json");
    let original = rig.read(&file);
    let mut pending = run(&rig, &old);
    pending["remote"]["progress"] = json!({"state":"running"});
    rig.put(&file, &pending.to_string());
    let mut reloaded = rig.serve();
    let status = reloaded
        .call("machines.status", json!({"cwd":rig.repo,"refresh":true}))
        .unwrap();
    assert_eq!(status["work"][0]["id"], old);
    assert_eq!(status["work"][0]["saved_only"], true, "{status}");
    assert_eq!(status["again_secs"], 120);
    assert_eq!(connections(&rig), before);
    drop(reloaded);
    rig.put(&file, &original);
    // Restoring the authoritative stable ID lets the pinned run attach again, even offline.
    rig.program("bin/tailscale", "echo stopped >&2; exit 1");
    rig.config(&settings.replace("tailscale = \"lab\"", "tailscale = \"nLab\""));
    assert!(rig.cli(&["attach", &old]).status.success());
    rig.program(
        "bin/tailscale",
        "echo >>$HOME/tailscale-calls; cat $HOME/net.json",
    );
    rig.config(&settings.replace("tailscale = \"lab\"", "tailscale = \"nNew\""));
    assert!(rig.cli(&["attach", &old, "--forget"]).status.success());
    // With the id in the configuration, `ssh` still goes by the name.
    rig.put("far.config", "lab.t.example");
    net(json!({"a": lab("nNew", "lab-3"), "b": lab("nNext", "lab")}));
    look();
    let no = rig.cli(&["on", "lab", "--", "true"]);
    assert!(err(&no).contains("set tailscale = \"nNext\""), "{no:?}");
    net(json!({"b": lab("nNext", "lab")}));
    look();
    assert!(!rig.cli(&["on", "lab", "--", "true"]).status.success());
    net(json!({"a": lab("nNew", "lab")}));
    look();
    // One without `tailscale` never depends on it.
    rig.program("bin/tailscale", "echo stopped >&2; exit 1");
    let plain_run = rig.cli(&["on", "plain", "--", "true"]);
    assert!(plain_run.status.success(), "{plain_run:?}");
    let plain_id = id(&plain_run);
    assert!(rig.cli(&["attach", &plain_id]).status.success());
    assert!(said().contains("what it said"), "{}", said());
}

/// A stand-in for the client of Tailscale: a daemon answers with the file beside its
/// socket, the system's with net.json, and none answers without one.
const TAILSCALE: &str = r#"#!/bin/sh
echo "$*" >>"$HOME/tailscale-calls"
net=$HOME/net.json
case $1 in --socket=*)
	net=${1#--socket=}.json
	shift ;;
esac
[ "$1" = version ] && exec echo 1.2.3
[ -f "$net" ] || { echo 'failed to connect' >&2; exit 1; }
case $1 in
status) cat "$net" ;;
ping) echo 'pong from lab (100.64.0.2) via DERP(tok) in 37ms' ;;
esac
"#;
const OWN_SOCKET: &str = ".local/run/tailscale/tailscaled.sock";

/// A daemon listens there until this is dropped, and its socket stays. It is made at a
/// short path: a longer one may not fit.
fn socket(rig: &Rig, name: &str) -> UnixListener {
    let path = rig.home.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    assert!(
        path.as_os_str().len() < 108,
        "TMPDIR is too long for a socket: {}",
        path.display()
    );
    let daemon = UnixListener::bind(rig.home.join("s")).unwrap();
    fs::rename(rig.home.join("s"), path).unwrap();
    daemon
}

/// What a daemon says that knows `lab` as the device `id`.
fn knows(id: &str) -> Value {
    json!({"BackendState": "Running", "TUN": true, "Health": [],
        "Self": {"ID": format!("{id}Me"), "DNSName": "desk.t.example.", "UserID": 1},
        "User": {"1": {"LoginName": "someone@example.invalid"}},
        "Peer": {"a": {"ID": id, "DNSName": "lab.t.example.", "HostName": "ubuntu", "Online": true,
            "UserID": 1, "TailscaleIPs": ["100.64.0.2"]}}})
}

fn doctors(rig: &Rig) -> Value {
    let tools = rig.json(&["doctor"])["tools"].take();
    let mut tools = tools.as_array().unwrap().iter();
    tools.find(|t| t["name"] == "tailscale").unwrap().clone()
}

#[test]
fn every_reader_asks_one_daemon_and_no_other_stands_in_for_it() {
    let rig = rig();
    rig.program("bin/tailscale", TAILSCALE);
    let machines = "[machines.lab]\nhost = \"lab.invalid\"\ntailscale = \"lab\"\n";
    let set = format!("[network.tailscale]\nsocket = \"~/else/t.sock\"\n{machines}");
    let calls = || rig.read("tailscale-calls");
    let clear = || rig.put("tailscale-calls", "");
    let found = || {
        let all = rig.json(&["machines", "--discover"]);
        all["devices"][1]["id"].as_str().unwrap_or("-").to_string()
    };
    let line = || {
        let all = rig.json(&["machines"]);
        all["machines"][0]["line"].as_str().unwrap().to_string()
    };
    rig.config(machines);
    rig.put("net.json", &knows("nSystem").to_string());
    assert_eq!(found(), "nSystem");
    assert_eq!(calls(), "status --json\n", "as without any setting");
    let said = doctors(&rig);
    let note = said["note"].as_str().unwrap();
    assert!(
        said["state"] == "ready"
            && note.starts_with("Running; ")
            && note.ends_with("/bin/tailscale, its default socket, this device is nSystemMe"),
        "{said}"
    );

    // Another daemon, for all of them, and nothing kept of the first one serves it.
    let daemon = socket(&rig, "else/t.sock");
    rig.put("else/t.sock.json", &knows("nElse").to_string());
    assert!(line().contains("online in Tailscale"));
    rig.config(&set);
    clear();
    let state = rig.json(&["machines"])["machines"][0]["network"].clone();
    assert_eq!(state, json!({"state": "replaced", "id": "nElse"}));
    assert_eq!(calls().lines().count(), 1, "{}", calls());
    assert_eq!(found(), "nElse");
    let note = doctors(&rig)["note"].to_string();
    let path = rig.home.join("else/t.sock").display().to_string();
    assert!(
        note.contains(&format!("socket {path}, this device is nElseMe")),
        "{note}"
    );
    assert!(rig.cli(&["machines", "--ping", "lab"]).status.success());
    let asked = calls();
    let with = format!("--socket={path} ");
    let mut all = asked.lines().filter(|l| *l != "version");
    assert_eq!(all.clone().count(), 5, "{asked}");
    assert!(all.all(|l| l.starts_with(&with)), "{asked}");
    assert!(asked.contains(" ping --c=5 --timeout=2s 100.64.0.2\n"));
    rig.put(
        "else/t.sock.json",
        r#"{"BackendState":"NeedsLogin","AuthURL":"https://login.invalid/x"}"#,
    );
    let said = doctors(&rig).to_string();
    let how =
        format!("Tailscale is not connected: NeedsLogin; run: tailscale --socket={path} up; ");
    assert!(
        said.contains(&how) && !said.contains("login.invalid"),
        "{said}"
    );

    // It is gone, and neither the system's daemon beside it nor the user's own is asked.
    let _own = socket(&rig, OWN_SOCKET);
    rig.put(&format!("{OWN_SOCKET}.json"), &knows("nOwn").to_string());
    drop(daemon);
    for (left, why) in [(true, "Connection refused"), (false, "No such file")] {
        if !left {
            fs::remove_file(&path).unwrap();
        }
        clear();
        let why = format!("Tailscale does not answer: socket {path}: ") + why;
        let text = out(&rig.cli(&["machines", "--discover"]));
        assert!(text.contains(&why), "{text}");
        assert!(line().contains(&why), "{}", line());
        let said = doctors(&rig);
        assert!(said["note"].as_str().unwrap().starts_with(&why), "{said}");
        assert_eq!(said["state"], "not configured");
        let ping = rig.cli(&["machines", "--ping", "lab"]);
        assert!(!ping.status.success(), "{ping:?}");
        assert!(err(&ping).contains(&why), "{ping:?}");
        assert!(calls().lines().all(|l| l == "version"), "{}", calls());
        for text in [out(&rig.cli(&["doctor"])), text] {
            assert!(!text.contains("someone@"), "{text}");
        }
    }

    // However much the client says, a line has room for the rest of the machine.
    let wordy = "#!/bin/sh\nprintf '%0500d\\n' 7 >&2\nexit 1";
    rig.program("bin/tailscale", wordy);
    rig.config(&format!("{machines}notes = \"mine\""));
    rig.json(&["machines", "--discover"]);
    assert!(line().ends_with("0…; mine"), "{}", line());
}

#[test]
fn a_daemon_of_the_users_own_is_told_and_asked_only_once_it_is_set() {
    let rig = rig();
    rig.program("bin/tailscale", TAILSCALE);
    let machines = "[machines.lab]\nhost = \"lab.invalid\"\ntailscale = \"lab\"\n";
    rig.config(machines);
    let state = || {
        rig.json(&["machines", "--discover"]);
        rig.json(&["machines"])["machines"][0]["network"]["state"].take()
    };
    let _own = socket(&rig, OWN_SOCKET);
    rig.put(&format!("{OWN_SOCKET}.json"), &knows("nOwn").to_string());
    // The usual client reaches its daemon its own way, whatever socket its help names.
    rig.put("net.json", &knows("nSystem").to_string());
    let all = rig.json(&["machines", "--discover"]);
    assert_eq!(all["devices"][1]["id"], "nSystem");
    // While it is silent no other tailnet says which device the machine is.
    fs::remove_file(rig.home.join("net.json")).unwrap();
    fs::remove_dir_all(rig.home.join(".local/state/oms/machines")).unwrap();
    assert_eq!(state(), "unavailable");
    assert!(!rig.read("tailscale-calls").contains("--socket"));
    let note = doctors(&rig)["note"].to_string();
    let path = rig.home.join(OWN_SOCKET).display().to_string();
    let how = format!("yours at {path} is asked when network.tailscale.socket names it");
    assert!(note.contains(&how), "{note}");
    rig.put("net.json", &knows("nSystem").to_string());
    assert_eq!(state(), "online");
    // Set, it is the one.
    rig.config(&format!("[network.tailscale]\nsocket = \"~/{OWN_SOCKET}\""));
    let all = rig.json(&["machines", "--discover"]);
    assert_eq!(all["devices"][1]["id"], "nOwn");
}

#[test]
fn inventory_prints_disabled_toml_for_new_uniquely_owned_peers_only() {
    let rig = rig();
    rig.program("bin/tailscale", TAILSCALE);
    let config = "[machines.lab]\nhost = \"lab.invalid\"\ntailscale = \"lab\"\n";
    rig.config(config);
    let mut net = knows("nLab");
    net["Self"]["TailscaleIPs"] = json!(["100.64.0.1"]);
    let peers = net["Peer"].as_object_mut().unwrap();
    let mut add = |k: &str, id: &str, dns: &str, user: u64, ip: &str| {
        peers.insert(
            k.into(),
            json!({"ID": id, "DNSName": dns, "UserID": user, "Online": true,
                   "TailscaleIPs": [ip]}),
        );
    };
    add("b", "nGpu", "gpu.t.example.", 1, "100.64.0.9");
    add("c", "nFor", "foreign.t.example.", 2, "100.64.0.10");
    add("d", "nTag", "tagged.t.example.", 1, "100.64.0.11");
    add("e", "", "noid.t.example.", 1, "100.64.0.12");
    add("f", "nDup", "dup1.t.example.", 1, "100.64.0.13");
    add("g", "nDup", "dup2.t.example.", 1, "100.64.0.14");
    add("h", "nTw1", "twin.one.example.", 1, "100.64.0.15");
    add("i", "nTw2", "twin.two.example.", 1, "100.64.0.16");
    add("j", "nLoc", "local.t.example.", 1, "100.64.0.17");
    add("k", "nNon", "nonip.t.example.", 1, "192.0.2.5");
    add("l", "nHidden", "hidden.t.example.", 1, "100.64.0.18");
    add("m", "nSame", "same.t.example.", 1, "100.64.0.18");
    add("n", "nExpired", "expired.t.example.", 1, "100.64.0.19");
    peers["d"]["Tags"] = json!(["tag:s"]);
    peers["l"]["ShareeNode"] = json!(true);
    peers["n"]["Expired"] = json!(true);
    peers["b"]["Online"] = json!(false);
    peers["b"]["TailscaleIPs"] = json!(["fd7a:115c:a1e0::9", "100.64.0.9"]);
    rig.put("net.json", &net.to_string());

    let inv = rig.cli(&["machines", "--inventory"]);
    assert!(inv.status.success(), "{inv:?}");
    let snippet = out(&inv);
    assert_eq!(snippet.matches("[machines.").count(), 1, "{snippet}");
    for want in [
        "[machines.gpu]",
        "host = \"100.64.0.9\"",
        "tailscale = \"nGpu\"",
        "enabled = false",
        "network_policy = \"tailscale_required\"",
    ] {
        assert!(snippet.contains(want), "missing {want}:\n{snippet}");
    }
    let data = rig.json(&["machines", "--inventory"]);
    assert_eq!(data["toml"].as_str().unwrap().trim(), snippet.trim());
    for flag in ["--refresh", "--discover", "lab", "--ping=lab"] {
        let denied = rig.cli(&["machines", "--inventory", flag]);
        assert_eq!(denied.status.code(), Some(2), "{flag}");
    }
    rig.put("net.json", r#"{"BackendState":"Stopped"}"#);
    assert!(!rig.cli(&["machines", "--inventory"]).status.success());
    rig.put("net.json", &net.to_string());
    assert_eq!(connections(&rig), 0);
    assert_eq!(rig.read(".config/oms/config.toml"), config);

    let merged = format!("{config}\n{snippet}");
    rig.config(&merged);
    let rows = rig.json(&["machines"])["machines"].take();
    let gpu = rows.as_array().unwrap().iter().find(|m| m["name"] == "gpu");
    assert_eq!(gpu.unwrap()["state"], "disabled", "{rows}");
    let no = rig.cli(&["on", "gpu", "--", "true"]);
    assert!(!no.status.success() && err(&no).contains("switched off"));
    let again = rig.cli(&["machines", "--inventory"]);
    assert!(again.status.success() && !out(&again).contains("[machines."));
    assert_eq!(connections(&rig), 0);
    assert_eq!(rig.read(".config/oms/config.toml"), merged);
}

#[test]
fn a_computer_without_tailscale_still_reaches_its_machines() {
    let mut rig = rig();
    rig.uninstall("tailscale");
    // This computer's own one must not be found.
    let tools = rig.home.join("tools");
    fs::create_dir(&tools).unwrap();
    for tool in fs::read_dir("/usr/bin").unwrap().flatten() {
        if tool.file_name() != "tailscale" {
            symlink(tool.path(), tools.join(tool.file_name())).unwrap();
        }
    }
    let bin = rig.home.join("bin");
    let path = format!("{}:{}", bin.display(), tools.display());
    rig.env.push(("PATH".into(), path));
    let settings = "[machines.lab]\nhost = \"lab.invalid\"\n";
    for more in ["", "tailscale = \"lab\"\n"] {
        rig.config(&format!("{settings}{more}"));
        let done = rig.cli(&["on", "lab", "--", "echo", "there"]);
        assert_eq!(out(&done), "there\n", "{done:?}");
    }
    assert_eq!(doctors(&rig)["state"], "not installed");
    // A program that is in no PATH, by its place alone.
    rig.program("opt/ts", TAILSCALE);
    rig.put("net.json", &knows("nLab").to_string());
    let named = |file: &str| {
        rig.config(&format!(
            "[network.tailscale]\nbinary = \"~/opt/{file}\"\n{settings}"
        ));
        (rig.json(&["machines", "--discover"]), doctors(&rig))
    };
    let (all, said) = named("ts");
    assert_eq!(all["devices"][1]["id"], "nLab", "{all}");
    assert!(
        said["note"].to_string().contains("/opt/ts, its default"),
        "{said}"
    );
    let (all, said) = named("none");
    let why = all["error"].as_str().unwrap();
    assert!(why.contains("/opt/none"), "{all}");
    assert_eq!(
        said["note"],
        json!(format!("Tailscale does not answer: {why}"))
    );
}

#[test]
fn a_key_about_to_end_is_told_with_its_machine() {
    let rig = rig();
    rig.program("bin/tailscale", TAILSCALE);
    rig.config("[machines.lab]\nhost = \"lab.invalid\"\ntailscale = \"lab\"\n");
    let told = |days: &str| {
        let day = std::process::Command::new("date")
            .args(["-u", "+%FT%TZ", "-d", days])
            .output()
            .unwrap();
        let day = out(&day).trim().to_string();
        let mut net = knows("nLab");
        net["Peer"]["a"]["KeyExpiry"] = json!(day);
        rig.put("net.json", &net.to_string());
        rig.json(&["machines", "--discover"]);
        (rig.json(&["machines"])["machines"][0].take(), day)
    };
    let (lab, _) = told("8 days");
    assert_eq!(lab["key_notice"], Value::Null);
    let plain = "not tried yet; development; online in Tailscale";
    assert_eq!(lab["line"], plain);
    let (lab, day) = told("6 days");
    let line = format!("{plain}; its Tailscale key expires {day}");
    assert_eq!(lab["line"], json!(line));
    let (lab, _) = told("1 day ago");
    let line = format!("{plain}; its Tailscale key has expired");
    assert_eq!(lab["line"], json!(line));
}

#[test]
fn a_machine_that_requires_tailscale_gets_nothing_new_without_it() {
    let rig = rig();
    rig.program("bin/tailscale", TAILSCALE);
    let settings = "[machines.lab]\nhost = \"lab.invalid\"\ntailscale = \"lab\"\n";
    let required = format!(
        "{settings}network_policy = \"tailscale_required\"\nscheduler = \"slurm\"\n\
         [machines.lab.submit]\nmax_gpus = 1\nmax_hours = 1\n"
    );
    rig.config(&required);
    let lab = knows("nLab");
    let net = |net: &Value| rig.put("net.json", &net.to_string());
    net(&lab);
    rig.put("far.config", "100.64.0.2");
    let on = |words: &[&str]| rig.cli(&[&["on", "lab"], words, &["--", "echo", "there"]].concat());
    let first = on(&["--request-id", "one"]);
    assert_eq!(out(&first), "there\n", "{first:?}");
    let first = id(&first);
    let runs = || {
        fs::read_dir(rig.home.join(".local/state/oms/runs"))
            .unwrap()
            .count()
    };
    let (kept, before) = (runs(), connections(&rig));
    fs::write(rig.repo.join("a.txt"), "new\n").unwrap();
    let refused = |why: &str| {
        let no = on(&["--request-id", "two"]);
        assert!(
            !no.status.success() && err(&no).contains(why),
            "{why}: {no:?}"
        );
        assert!(err(&no).contains("tailscale_required"), "{no:?}");
        assert_eq!((connections(&rig), runs()), (before, kept), "{why}");
    };

    // Tailscale is asked now: that it answered a moment ago does not count.
    fs::remove_file(rig.home.join("net.json")).unwrap();
    refused("Tailscale does not answer: failed to connect");
    net(&json!({"BackendState": "Stopped"}));
    refused("Tailscale is not connected: Stopped");
    // What runs or ran there is still looked at, also by asking for it again.
    let seen = rig.cli(&["attach", &first]);
    assert_eq!(out(&seen), "there\n", "{seen:?}");
    assert!(rig.cli(&["machines", "lab", "--refresh"]).status.success());
    let same = rig.cli(&["attach", &first, "--get", "a.txt"]);
    assert!(same.status.success(), "{same:?}");
    let before = connections(&rig);
    let refused = |why: &str| {
        let no = on(&["--request-id", "two"]);
        assert!(
            !no.status.success() && err(&no).contains(why),
            "{why}: {no:?}"
        );
        assert_eq!((connections(&rig), runs()), (before, kept), "{why}");
    };
    let with = |path: &str, value: Value| {
        let mut other = lab.clone();
        *other.pointer_mut(path).unwrap() = value;
        net(&other);
    };
    with("/Peer", json!({}));
    refused("Tailscale does not know `lab`");
    with("/Peer/a/ID", json!("nNew"));
    refused("another device has its name in Tailscale now (nNew)");
    let job = ["on", "lab", "--submit", "--", "--gpus=0", "job.sh"];
    let no = rig.cli(&job);
    assert!(err(&no).contains("nothing new is sent there"), "{no:?}");
    assert_eq!((connections(&rig), runs()), (before, kept));
    // Hidden from every list, and still another one with that name.
    let mut twin = lab.clone();
    twin["Peer"]["b"] = json!({"ID": "nTheirs", "ShareeNode": true, "DNSName": "lab.t.example."});
    net(&twin);
    rig.put(
        "far.config",
        "lab.t.example\nproxycommand tailscale nc %h %p",
    );
    refused("`ssh` goes to lab.t.example, which is not that device");
    net(&lab);
    for (there, why) in [
        (
            "198.51.100.7",
            "`ssh` goes to 198.51.100.7, which is not that device (lab)",
        ),
        // Its id is no name that leads to it.
        (
            "nLab\nproxycommand tailscale nc %h %p",
            "`ssh` goes to nLab, which",
        ),
        // The same first part in another tailnet, which `nc` would look up elsewhere.
        (
            "lab.other.example\nproxycommand tailscale nc %h %p",
            "`ssh` goes to lab.other.example, which",
        ),
        (
            "lab.t.example\nproxyjump gate",
            "through another host or program",
        ),
        (
            "lab.t.example\nproxycommand nc %h %p",
            "through another host or program",
        ),
        (
            "lab.t.example\nproxycommand tailscale --socket=/other nc %h %p",
            "through another host or program",
        ),
        (
            "lab.t.example\nproxycommand /opt/tailscale nc %h %p",
            "through another host or program",
        ),
    ] {
        rig.put("far.config", there);
        refused(why);
    }
    let goes = |there: &str| {
        rig.put("far.config", there);
        let done = on(&[]);
        assert_eq!(out(&done), "there\n", "{there}: {done:?}");
    };
    goes("100.64.0.2\nproxyjump none");
    goes("LAB\nproxycommand tailscale nc %h %p");
    goes("lab.t.example\nproxycommand $HOME/bin/tailscale nc %h %p");
    let refused = |there: &str, why: &str| {
        let before = connections(&rig);
        rig.put("far.config", there);
        let no = on(&[]);
        assert!(!no.status.success() && err(&no).contains(why), "{no:?}");
        assert_eq!(connections(&rig), before, "{why}");
    };

    // Without `nc` a name leads where this computer finds it, whatever Tailscale calls it.
    with("/Peer/a/DNSName", json!("localhost.t.example."));
    refused("localhost", "`ssh` goes to localhost (");
    let mut near = lab.clone();
    near["Peer"]["a"]["TailscaleIPs"] = json!(["127.0.0.1", "::1"]);
    net(&near);
    goes("localhost");

    // A daemon in userspace carries only what goes through its `nc`.
    for tun in [json!(false), Value::Null] {
        with("/TUN", tun);
        refused("100.64.0.2", "needs `ProxyCommand tailscale nc %h %p`");
    }
    goes("100.64.0.2\nproxycommand tailscale nc %h %p");
    // And through the program that is asked, not another one that has the usual name.
    rig.program("own/ts", TAILSCALE);
    let named = format!("[network.tailscale]\nbinary = \"~/own/ts\"\n{required}");
    rig.config(&named);
    refused(
        "100.64.0.2\nproxycommand tailscale nc %h %p",
        "through another host or program",
    );
    goes("100.64.0.2\nproxycommand ~/own/ts nc %h %p");
    rig.config(&required);
    net(&lab);

    // Someone else's device that no list shows is not taken for a machine at first sight.
    rig.config(
        &required
            .replace("machines.lab", "machines.theirs")
            .replace("\"lab\"", "\"theirs\""),
    );
    let mut hidden = lab.clone();
    hidden["Peer"]["b"] =
        json!({"ID": "nTheirs", "ShareeNode": true, "DNSName": "theirs.x.example."});
    net(&hidden);
    rig.put("far.config", "100.64.0.2");
    let no = rig.cli(&["on", "theirs", "--", "true"]);
    assert!(
        err(&no).contains("Tailscale does not know `theirs`"),
        "{no:?}"
    );
    assert_eq!(rig.read(".local/state/oms/machines/theirs.device"), "");
    rig.config(&required);
    net(&lab);

    // It went while the code was on its way: the command does not start.
    fs::write(rig.repo.join("a.txt"), "newer\n").unwrap();
    rig.program(
        "bin/git",
        "#!/bin/sh\ncase \" $* \" in *' push --quiet '*) rm \"$HOME/net.json\" ;; esac\nexec /usr/bin/git \"$@\"\n",
    );
    let late = on(&["--request-id", "three"]);
    assert!(!late.status.success() && out(&late).is_empty(), "{late:?}");
    assert!(err(&late).contains("Tailscale does not answer"), "{late:?}");
    let last = rig.json(&["machines"])["ended"][0].take();
    assert_eq!(last["progress"], json!({"state": "never"}), "{last}");
    // Without the policy, `ssh` and its host keys decide, as before.
    rig.config(settings);
    rig.put("far.config", "198.51.100.7");
    assert_eq!(out(&on(&[])), "there\n");
}

#[test]
fn a_machine_says_what_it_has_once_and_what_nobody_could_read() {
    let rig = rig();
    rig.config(
        "[machines.lab]\ndata = \"~/data\"\nscratch = \"~/none\"\n\
         [machines.login]\nrole = \"slurm-login\"\nscheduler = \"slurm\"",
    );
    fs::create_dir_all(rig.home.join("far-login")).unwrap();
    rig.put("far/data/x", "1");
    let smi = |place: &str, text: &str| {
        rig.program(
            &format!("{place}/bin/nvidia-smi"),
            &format!("#!/bin/sh\n{text}"),
        );
    };
    // It may be there and say on its output that it does not work.
    smi("far", "echo 'cannot talk to the driver'; exit 9");
    let bad = rig.json(&["machines", "lab"]);
    let facts = &bad["facts"];
    assert_eq!(
        (&facts["gpu"], &facts["cards"]),
        (&json!("fails"), &json!([])),
        "{bad}"
    );
    assert_eq!(facts["gpu_detail"], "cannot talk to the driver");
    assert!(facts["cores"].as_u64() > Some(0) && facts["memory_kb"].as_u64() > Some(0));
    assert_eq!(facts["driver"], Value::Null);
    let rooms = facts["rooms"].as_array().unwrap();
    let rooms: Vec<_> = rooms
        .iter()
        .map(|r| (r["what"].as_str(), r["state"].as_str()))
        .collect();
    let want = [
        ("root", "missing"),
        ("data", "writable"),
        ("scratch", "missing"),
    ];
    assert_eq!(rooms, want.map(|(a, b)| (Some(a), Some(b))));
    // Looking made nothing, and still says what is free where the root would be.
    assert!(!rig.home.join("far/.oms").exists());
    assert!(facts["rooms"][0]["free_kb"].as_u64().is_some(), "{bad}");
    assert!(
        bad["description"].to_string().contains("not there yet"),
        "{bad}"
    );
    // Kept: no other connection, also for the list and for whoever asks at once.
    assert_eq!(connections(&rig), 1);
    assert!(out(&rig.cli(&["machines"])).contains("GPU unknown (nvidia-smi fails) (now)"));
    assert_eq!(
        (rig.json(&["machines", "lab"]) == bad, connections(&rig)),
        (true, 1)
    );

    smi(
        "far",
        "case $* in\n\
         *query-gpu*) printf 'G1, RTX 6000, 49152, 9000, 50, 550.1\\nG2, NVIDIA A100, 40960, 0, 0, 550.1\\n' ;;\n\
         *compute-apps*) echo G1 ;;\n*) echo '| CUDA UMD Version: 12.4 |' ;;\nesac",
    );
    rig.program(
        "far/bin/nvcc",
        "#!/bin/sh\necho 'Cuda compilation tools, release 12.1, V12.1.105'",
    );
    let both = rig.json(&["machines", "lab", "--refresh"]);
    let facts = &both["facts"];
    let free: Vec<_> = facts["cards"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["free"].clone())
        .collect();
    assert_eq!(free, [json!(false), json!(true)], "{both}");
    assert_eq!(
        (&facts["driver_cuda"], &facts["tools"]["nvcc"]),
        (&json!("12.4"), &json!("12.1"))
    );
    // Which card it is, as they are not all the same.
    let text = both["description"].to_string();
    let cards = "RTX 6000: in use, 8.8 GB used, 50% busy | NVIDIA A100: free, ";
    assert!(
        text.contains(cards) && !text.contains("newer than"),
        "{text}"
    );
    // A toolkit that the driver does not run builds kernels that it refuses, by default or
    // however they are built.
    for (kit, said) in [("12.9", "newer than this"), ("13.2", "for a newer driver")] {
        let nvcc = format!("#!/bin/sh\necho 'tools, release {kit}, V{kit}.1'");
        rig.program("far/bin/nvcc", &nvcc);
        let text = rig.json(&["machines", "lab", "--refresh"])["description"].to_string();
        let said = format!("CUDA toolkit {kit}, {said}");
        assert!(text.contains(&said), "{text}");
    }
    assert_eq!(connections(&rig), 4);
    // No tool there says so as well: it is unknown or none, and never a number.
    smi("far", "exit 127");
    let none = rig.json(&["machines", "lab", "--refresh"]);
    assert!(["none", "no_tool", "unknown"].contains(&none["facts"]["gpu"].as_str().unwrap()));

    // Unreachable, it shows what it was, and what is over by now as that.
    rig.put(
        "far.fail",
        "ssh: connect to host lab port 22: Connection timed out",
    );
    let old = rig.cli(&["machines", "lab", "--refresh"]);
    let text = out(&old);
    assert!(
        !old.status.success() && text.contains("lab does not answer now"),
        "{text}"
    );
    assert!(
        text.contains("CPU ") && text.contains("Connection timed out"),
        "{text}"
    );
    rig.put("far.fail", "");
    smi("far-login", "exit 127");
    for tool in ["sinfo", "squeue", "sacct", "sbatch"] {
        let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fake/slurm.sh");
        let to = rig.home.join("far-login/bin").join(tool);
        symlink(fs::canonicalize(fake).unwrap(), to).unwrap();
    }
    rig.put("far-login/slurm/account", "acct");
    // Many at once share one connection, and one that is slow holds up no other.
    rig.put("far-login.slow", "1");
    let before = connections(&rig);
    let ask = || {
        let mut ask = rig.command();
        ask.args(["--json", "machines", "login"])
            .stdout(std::process::Stdio::piped());
        ask.spawn().unwrap()
    };
    let asked: Vec<_> = (0..5).map(|_| ask()).collect();
    for one in asked {
        let one = one.wait_with_output().unwrap();
        let login: Value = serde_json::from_slice(&one.stdout).unwrap();
        let facts = &login["facts"];
        assert_eq!(facts["partitions"][1]["cpus_idle"], 2, "{login}");
        assert_eq!(
            (&facts["nodes"][1]["total"], &facts["cards"]),
            (&json!(8), &json!([]))
        );
        assert!(
            login["description"][0]
                .as_str()
                .unwrap()
                .contains("login node")
        );
    }
    assert_eq!(connections(&rig), before + 1);
    let all = rig.cli(&["machines", "--refresh"]);
    assert!(
        all.status.success() && out(&all).contains("cores"),
        "{all:?}"
    );
    assert_eq!(connections(&rig), before + 3);
    assert!(!rig.home.join("far-login/.oms").exists());

    // A root that is there, and one that a file stands in the way of.
    let root = |rig: &Rig| rig.json(&["machines", "lab", "--refresh"])["facts"]["rooms"][0].clone();
    fs::create_dir(rig.home.join("far/.oms")).unwrap();
    assert_eq!(root(&rig)["state"], "writable");
    fs::remove_dir(rig.home.join("far/.oms")).unwrap();
    rig.put("far/.oms", "");
    assert_eq!(root(&rig)["state"], "uncreatable");
}

#[test]
fn only_machines_that_may_be_used_are_reached() {
    let rig = rig();
    rig.config(
        "[machines.lab]\nrole = \"slurm-login\"\nscheduler = \"slurm\"\n[machines.off]\nenabled = false\n\
         [machines.old]\nuntil = \"2020-01-31\"\n[projects.repo]\nbenchmark = \"lab\"\ntrain = \"local\"",
    );
    for (name, why) in [
        ("off", "switched off"),
        ("old", "ended on 2020-01-31"),
        ("other", "no machine `other`; there are lab, off, old"),
    ] {
        let no = rig.cli(&["on", name, "--", "true"]);
        assert!(!no.status.success() && err(&no).contains(why), "{no:?}");
    }
    // Not even looked at once it is over.
    let look = rig.cli(&["machines", "old"]);
    assert!(err(&look).contains("ended on 2020-01-31"), "{look:?}");
    fs::write(rig.repo.join(".oms.toml"), "deny_machines = [\"*\"]").unwrap();
    let barred = rig.cli(&["on", "lab", "--", "true"]);
    assert!(err(&barred).contains("keeps its code off"), "{barred:?}");
    fs::remove_file(rig.repo.join(".oms.toml")).unwrap();
    assert_eq!(connections(&rig), 0);

    let state = |name: &str| -> Value {
        let all = rig.json(&["machines"])["machines"].clone();
        let found = all.as_array().unwrap().iter().find(|m| m["name"] == name);
        found.unwrap()["state"].clone()
    };
    assert_eq!(
        (state("lab"), state("off"), state("old")),
        ("registered".into(), "disabled".into(), "expired".into())
    );
    for (said, kind) in [
        ("me@lab: Permission denied (publickey).", "login_required"),
        (
            "ssh: connect to host lab port 22: Connection timed out",
            "unreachable",
        ),
        (
            "channel 0: open failed: connect failed: No route to host\nstdio forwarding failed",
            "unreachable",
        ),
        // Older clients say one more thing.
        (
            "stdio forwarding failed\nkex_exchange_identification: Connection closed by remote host",
            "unreachable",
        ),
    ] {
        rig.put("far.fail", said);
        let no = rig.cli(&["on", "lab", "--", "true"]);
        assert!(!no.status.success() && err(&no).contains(said), "{no:?}");
        assert_eq!(state("lab"), kind);
    }
    // Whatever keeps it from getting in is not tried for long.
    rig.put("far.fail", "Bad configuration option: foo");
    let before = connections(&rig);
    let no = rig.cli(&["on", "lab", "--", "true"]);
    assert!(
        err(&no).contains("nobody can tell whether it runs"),
        "{no:?}"
    );
    assert_eq!(connections(&rig) - before, 3);
    let id = rig.json(&["machines"])["running"][0]["id"].clone();
    assert!(
        rig.cli(&["attach", id.as_str().unwrap(), "--forget"])
            .status
            .success()
    );
    assert_eq!(rig.json(&["machines"])["running"], serde_json::json!([]));
    rig.put("far.fail", "");
    let look = rig.cli(&["machines", "lab"]);
    assert!(out(&look).contains(", git "), "{look:?}");
    let before = connections(&rig);
    let probe = rig.json(&["machines", "lab", "--refresh"]);
    assert_eq!(probe["name"], "lab");
    assert!(
        probe["description"]
            .as_array()
            .unwrap()
            .iter()
            .any(|line| { line.as_str().is_some_and(|s| s.contains(", git ")) }),
        "{probe}"
    );
    assert_eq!(connections(&rig), before + 1);
    assert_eq!(state("lab"), "available");
    let all = out(&rig.cli(&["machines"]));
    assert!(all.contains("for benchmark"), "{all}");
    assert!(
        all.contains("\nthis project's train: this computer\nEarlier runs"),
        "{all}"
    );

    // A directory of the user's there: said as what it is, and not touched.
    rig.put("far/mine/x", "1");
    let within = rig.cli(&["on", "lab", "--in", "~/mine", "--", "ls"]);
    assert_eq!(out(&within), "x\n", "{within:?}");
    assert!(
        err(&within).contains("no git repository there, in"),
        "{within:?}"
    );
    let nowhere = rig.cli(&["on", "lab", "--in", "/nowhere", "--", "ls"]);
    assert!(
        err(&nowhere).contains("no directory /nowhere"),
        "{nowhere:?}"
    );
    let login = "runs on the login node; --submit is for computation";
    assert!(err(&within).contains(login), "{within:?}");
    rig.config("[machines.lab]");
    let plain = rig.cli(&["on", "lab", "--", "true"]);
    assert!(
        plain.status.success() && !err(&plain).contains(login),
        "{plain:?}"
    );
}

pub(crate) fn cluster(rig: &Rig) {
    let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fake/slurm.sh");
    let fake = fs::canonicalize(fake).unwrap();
    // Only a login shell finds them, and its files say things too.
    let profile = "PATH=$HOME/modules:$PATH\nexport SQUEUE_FORMAT=%i\necho 101\n[ -n \"$OMS_RUN\" ] || exit\n";
    rig.put("far/.bash_profile", profile);
    fs::create_dir_all(rig.home.join("far/modules")).unwrap();
    fs::create_dir_all(rig.home.join("far/slurm")).unwrap();
    for name in ["sbatch", "squeue", "sacct", "scancel", "scontrol", "sinfo"] {
        symlink(&fake, rig.home.join("far/modules").join(name)).unwrap();
    }
    rig.config(
        "[machines.lab]\nscheduler = \"slurm\"\n[machines.lab.submit]\nmax_gpus = 2\nmax_hours = 4\n\
         [machines.watched]\nhost = \"lab\"\nscheduler = \"slurm\"",
    );
}
#[test]
fn a_job_number_that_came_round_again_is_the_newest_submission() {
    let rig = rig();
    cluster(&rig);
    let submit = || {
        let words = ["on", "lab", "--submit", "--again", "--"];
        let text = out(&rig.cli(&[&words[..], &["--time=1:00:00", "job.sh"]].concat()));
        assert!(text.contains("as job 101"), "{text}");
        let id = text.split("attach ").nth(1).unwrap().split('`').next();
        id.unwrap().to_string()
    };
    let first = submit();
    // The cluster was set up anew, a second later.
    fs::remove_file(rig.home.join("far/slurm/101")).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let second = submit();
    // An attempt of its own, which names the one before.
    assert_eq!(run(&rig, &first)["remote"]["again_of"], Value::Null);
    assert_eq!(run(&rig, &second)["remote"]["again_of"], first.as_str());
    let all = rig.json(&["jobs", "--machine", "lab"]);
    assert_eq!(all["jobs"][0]["oms"], second.as_str(), "{all:#}");
}

/// A power loss there can make Slurm forget a job and give its number to the next one.
#[test]
fn a_number_that_slurm_gave_again_brings_no_result_to_the_run_before() {
    let rig = rig();
    cluster(&rig);
    let kept = |id: &str| run(&rig, id)["remote"].take();
    let forgotten = |job: &str| fs::remove_file(rig.home.join("far/slurm").join(job)).unwrap();
    let ends = |id: &str| {
        ended_ago(&rig, id, 100);
        pause_over(&rig);
        tick(&rig);
        kept(id)
    };
    // The next submission of OMS has it, from a copy of its own.
    let (old, job, _) = on_hold(&rig, &rig.repo, &["a.sh"]);
    forgotten(&job);
    let next = rig.cli(&["on", "lab", "--submit", "--", "--time=1:00:00", "b.sh"]);
    assert!(out(&next).contains(&format!("as job {job}")), "{next:?}");
    set(&rig, &job, 1, "COMPLETED");
    let lost = ends(&old);
    assert_eq!(lost["progress"]["state"], "lost", "{lost}");
    let why = |job: &str, next: &str| format!("Slurm gave its number {job} to {next}");
    assert_eq!(lost["why"], why(&job, &id(&next)));
    assert_eq!(ends(&id(&next))["progress"]["code"], 0);
    // Or in the same directory, where nothing else tells the two apart.
    let words = ["on", "lab", "--submit", "--in", "~", "--", "--time=1:00:00"];
    let old = id(&rig.cli(&[&words[..], &["a.sh"]].concat()));
    let job = kept(&old)["slurm"]["job"].take();
    forgotten(job.as_str().unwrap());
    let (next, job, _) = on_hold(&rig, &rig.repo, &["--in", "~", "b.sh"]);
    let later = std::time::UNIX_EPOCH.elapsed().unwrap().as_secs() + 1;
    set(&rig, &job, 8, &later.to_string());
    let stop = rig.cli(&["attach", &old, "--stop"]);
    assert!(err(&stop).contains(&why(&job, &next)), "{stop:?}");
    assert!(!rig.read("far/slurm/calls").contains("scancel"));
    assert_eq!(ends(&next)["slurm"]["held"], false);
    set(&rig, &job, 1, "COMPLETED");
    assert_eq!(ends(&next)["progress"]["code"], 0);
    // Nor does the old one take that end when the user asks for it.
    rig.cli(&["attach", &old]);
    assert_eq!(kept(&old)["progress"]["state"], "lost");
    assert_eq!(kept(&old)["why"], why(&job, &next));
    // Or a job that the user submitted by hand, somewhere else.
    let (old, job, _) = on_hold(&rig, &rig.repo, &["c.sh"]);
    set(&rig, &job, 6, "/by/hand");
    set(&rig, &job, 1, "COMPLETED");
    let kept = ends(&old);
    assert_eq!(kept["progress"]["state"], "running", "{kept}");
    assert_eq!(kept["slurm"]["state"], "no longer known to Slurm");

    // One that leaves its copy with --chdir is known by what the first look showed: OMS does
    // not let it go, and still follows it once the user has.
    let words = ["on", "lab", "--submit", "--", "--chdir=/elsewhere"];
    let sent = rig.cli(&[&words[..], &["--time=1:00:00", "d.sh"]].concat());
    assert!(
        err(&sent).contains("cannot confirm that held job"),
        "{sent:?}"
    );
    let away = id(&sent);
    let job = run(&rig, &away)["remote"]["slurm"]["job"].take();
    let job = job.as_str().unwrap();
    set(&rig, job, 1, "RUNNING");
    set(&rig, job, 2, "None");
    assert_eq!(ends(&away)["slurm"]["state"], "RUNNING");
    set(&rig, job, 1, "COMPLETED");
    assert_eq!(ends(&away)["progress"]["code"], 0);
}

/// Slurm 19.05 has no `--me`, HetJobID or separator of fields in its lists.
#[test]
fn an_old_slurm_says_the_same_as_a_new_one() {
    let rig = rig();
    cluster(&rig);
    job(
        &rig,
        "far",
        "7",
        &["RUNNING", "None", "1", "1:00", "0:0", "/w", "other"],
    );
    let submit = |time: &str| {
        let words = ["on", "lab", "--submit", "--again", "--", time, "job.sh"];
        let text = out(&rig.cli(&words));
        let id = text
            .split("attach ")
            .nth(1)
            .unwrap_or_else(|| panic!("{text}"));
        id.split('`').next().unwrap().to_string()
    };
    // Its partition may be a hidden one.
    rig.put("far/slurm/102.hidden", "");
    rig.put("far/slurm/103.hidden", "");
    submit("--time=1:00:00");
    let seen = || {
        let facts = rig.json(&["machines", "lab", "--refresh"])["description"].take();
        // The load and the free memory of this computer move meanwhile.
        let facts = facts.as_array().unwrap().iter().map(Value::to_string);
        let facts: Vec<_> = facts
            .filter(|l| l.contains("Slurm") || l.contains("a100"))
            .collect();
        (
            rig.json(&["jobs", "--machine", "lab"])["jobs"].take(),
            facts,
        )
    };
    let new = seen();
    assert_eq!(new.0.as_array().unwrap().len(), 1, "{new:#?}");
    assert!(new.1.concat().contains("GPUs free"), "{new:#?}");
    rig.put("far/slurm/version", "slurm-wlm 19.05.5\n");
    assert_eq!(seen(), new);
    // What OMS submits there is found and followed to its end.
    let id = submit("--time=2:00:00");
    set(&rig, "103", 1, "COMPLETED");
    let end = rig.cli(&["attach", &id]);
    assert!(end.status.success(), "{end:?}");
    assert_eq!(run(&rig, &id)["status"], "succeeded");
}

/// Sets one line of a job: 1 its state, 2 the reason, 5 the exit code.
pub(crate) fn set(rig: &Rig, job: &str, line: usize, word: &str) {
    let file = rig.home.join("far/slurm").join(job);
    let text = fs::read_to_string(&file).unwrap();
    let mut lines: Vec<_> = text.lines().collect();
    lines[line - 1] = word;
    let new = file.with_extension("new");
    fs::write(&new, lines.join("\n") + "\n").unwrap();
    fs::rename(new, file).unwrap();
}

/// Notes each `sync` in the log of the fake Slurm, and which file of the run has nothing in it.
const SYNC: &str = "#!/bin/sh
[ \"$1\" != -f ] || [ ! -e ~/old ] || exit 1
mkdir -p ~/slurm
for name in host tree job; do
  [ \"$1\" != -f ] || [ -s \"$2/$name\" ] || echo \"no $name\"
done >>~/slurm/calls
echo \"sync $*\" | sed 's|/.*/||' >>~/slurm/calls
";

#[test]
fn what_a_run_needs_is_on_disk_before_it_begins() {
    let rig = rig();
    cluster(&rig);
    tool(&rig, "sync", SYNC);
    let calls = || rig.read("far/slurm/calls");
    let ran = rig.cli(&["on", "lab", "--", "echo runs >> ~/slurm/calls"]);
    assert!(ran.status.success(), "{ran:?}");
    let one = id(&ran);
    assert_eq!(
        calls().lines().collect::<Vec<_>>(),
        [&format!("sync -f {one}"), "runs"]
    );
    // An older `sync` takes no directory: then all is written.
    rig.put("far/old", "");
    rig.put("far/slurm/calls", "");
    let ran = rig.cli(&["on", "lab", "--", "echo runs >> ~/slurm/calls"]);
    assert!(ran.status.success(), "{ran:?}");
    assert_eq!(calls(), "sync \nruns\n");
    fs::remove_file(rig.home.join("far/old")).unwrap();

    // Slurm may begin a job as soon as it has it, and only its number stops it. That it is
    // let go is noted before Slurm does it.
    rig.put("far/slurm/calls", "");
    let words = ["--gpus=1", "--time=1:00:00", "job.sh"];
    let sent = rig.cli(&[&["on", "lab", "--submit", "--"][..], &words].concat());
    assert!(sent.status.success(), "{sent:?}");
    let kept = format!("sync -f {}", id(&sent));
    let calls = calls();
    let mut order = calls.lines().filter_map(|l| {
        let known = ["sbatch", "scontrol release"];
        (l == kept)
            .then_some("sync")
            .or_else(|| known.into_iter().find(|k| l.starts_with(k)))
    });
    assert_eq!(
        order.by_ref().collect::<Vec<_>>(),
        ["sync", "sbatch", "sync", "sync", "scontrol release"],
        "{calls}"
    );
    assert!(!calls.contains("no "), "{calls}");
}

#[test]
fn a_run_whose_files_a_power_loss_emptied_is_lost_and_not_running() {
    let rig = rig();
    let words = ["on", "lab", "--request-id", "key", "--", GO];
    let mut on = rig.command().args(words).spawn().unwrap();
    eventually("it runs", || !rig.read("far/starts").is_empty());
    let live = || rig.json(&["machines"])["running"][0].clone();
    eventually("it is known", || live()["progress"]["state"] == "running");
    let id = live()["id"].as_str().unwrap().to_string();
    on.kill().unwrap();
    on.wait().unwrap();
    let record = format!(".local/state/oms/runs/{id}/run.json");
    let mark = format!(".local/state/oms/remote/{id}.follow");
    let saved = [&record, &mark].map(|name| (name, rig.read(name)));
    let running = || saved.iter().for_each(|(name, text)| rig.put(name, text));
    let there = format!("far/.oms/{}/runs/{id}", live()["place"].as_str().unwrap());
    // The command itself ends; nothing may be read from what it leaves.
    rig.put("far/go", "");
    let file = |name: &str| rig.home.join(&there).join(name);
    eventually("it ends", || file("exit").exists());
    fs::remove_file(file("exit")).unwrap();
    let host = rig.read(&format!("{there}/host"));
    let (host, _) = host.split_once(' ').unwrap();
    let names = ["host", "tree", "code", "pid", "job", "out"];
    let kept = names.map(|name| rig.read(&format!("{there}/{name}")));
    let empty = |name: &str| rig.put(&format!("{there}/{name}"), "");
    names.iter().for_each(|name| empty(name));
    // That computer has not started anew since: who knows whether it goes on.
    let unsure = rig.cli(&["attach", &id, "--stop"]);
    assert!(
        err(&unsure).contains("is empty, as after a power loss"),
        "{unsure:?}"
    );
    assert_eq!(run(&rig, &id)["status"], "running");
    let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
    // All of it was still in memory only, one file was, or just what the command wrote.
    for shape in ["all", "host", "pid", "no pid"] {
        for (name, text) in names.iter().zip(&kept) {
            rig.put(&format!("{there}/{name}"), text);
        }
        rig.put(&format!("{there}/host"), &format!("{host} another-boot\n"));
        match shape {
            "all" => names.iter().for_each(|name| empty(name)),
            "no pid" => fs::remove_file(file("pid")).unwrap(),
            one => empty(one),
        }
        let at = fs::File::options().write(true).open(file("host"));
        at.unwrap().set_modified(old).unwrap();
        for words in [&["attach", &id][..], &["attach", &id, "--stop"]] {
            running();
            let gone = rig.cli(words);
            assert!(!gone.status.success(), "{shape}: {gone:?}");
            assert!(
                err(&gone).contains("left no exit code"),
                "{shape}: {gone:?}"
            );
            assert_eq!(run(&rig, &id)["status"], "interrupted", "{shape}");
        }
        // The same request again starts nothing.
        running();
        let again = rig.cli(&words);
        assert!(err(&again).contains("no confirmed outcome"), "{again:?}");
        // Nobody is there: the timer learns it as well.
        running();
        pause_over(&rig);
        std::thread::sleep(std::time::Duration::from_millis(1100));
        assert_eq!(tick(&rig), 1, "{shape}");
        assert_eq!(run(&rig, &id)["status"], "interrupted", "{shape}");
    }
    let place = &run(&rig, &id)["remote"]["directory"];
    assert!(place.as_str().unwrap().contains("trees"));
    assert_eq!(rig.read("far/starts"), "x\n");
    // Nor is it the end of the project there: what the push left empty comes again.
    let repo = file("../../repo.git");
    for from in ["HEAD", "objects", "refs"] {
        let found = std::process::Command::new("find")
            .args([from, "-type", "f"])
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(!found.stdout.is_empty(), "{found:?}");
        for name in out(&found).lines() {
            fs::remove_file(repo.join(name)).unwrap();
            fs::File::create(repo.join(name)).unwrap();
        }
    }
    rig.put("repo/a.txt", "other");
    let next = rig.cli(&["on", "lab", "--", "cat a.txt"]);
    assert_eq!(out(&next), "other", "{next:?}");
    assert!(rig.git(&["-C", repo.to_str().unwrap(), "config", "core.fsync"]) == "all\n");
    // One file of a commit that is whole itself: for that commit, and for the next.
    rig.git(&["add", "a.txt"]);
    rig.git(&["commit", "-qm", "other"]);
    assert_eq!(out(&rig.cli(&["on", "lab", "--", "cat a.txt"])), "other");
    let blob = rig.git(&["hash-object", "a.txt"]);
    let (dir, name) = blob.trim().split_at(2);
    let blob = repo.join("objects").join(dir).join(name);
    for commit in ["the same", "the next"] {
        fs::remove_file(&blob).unwrap();
        fs::File::create(&blob).unwrap();
        fs::remove_dir_all(file("../../trees")).unwrap();
        if commit == "the next" {
            rig.git(&["commit", "-q", "--allow-empty", "-m", commit]);
        }
        let on = rig.cli(&["on", "lab", "--", "cat a.txt"]);
        assert_eq!(out(&on), "other", "{commit}: {on:?}");
    }
    // The run of which nothing is left keeps no copy from the next one, nor from `cleanup`.
    empty("tree");
    let place = || {
        let on = rig.cli(&["on", "lab", "--", "pwd"]);
        assert!(on.status.success(), "{on:?}");
        out(&on).trim().to_string()
    };
    assert_eq!(place(), place());
}

#[test]
fn whoever_follows_a_run_is_noted_before_the_run_is() {
    use std::os::unix::fs::PermissionsExt;
    let mut rig = rig();
    in_session(&mut rig, "s1");
    assert!(rig.cli(&["on", "lab", "--", "true"]).status.success());
    let state = rig.home.join(".local/state/oms");
    let mode = |mode| {
        let mode = fs::Permissions::from_mode(mode);
        fs::set_permissions(state.join("runs"), mode).unwrap();
    };
    let marks = || {
        let all = fs::read_dir(state.join("remote")).unwrap();
        let all = all.map(|f| f.unwrap().path());
        let kind = |f: &std::path::PathBuf| f.extension().map(|e| e.to_owned());
        all.filter(|f| kind(f).is_some_and(|e| e == "follow" || e == "tell"))
            .collect::<Vec<_>>()
    };
    // As when the power goes between the two.
    mode(0o500);
    let cut = rig.cli(&["on", "lab", "--", "echo x >> ~/starts"]);
    mode(0o700);
    assert!(!cut.status.success(), "{cut:?}");
    assert_eq!(rig.read("far/starts"), "");
    // A record may come yet, and after a minute none will.
    rig.cli(&["schedule"]);
    // Which place follows it, and which session is told of its end.
    assert_eq!(marks().len(), 2, "{:?}", marks());
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(61);
    for mark in marks() {
        let file = fs::File::options().write(true).open(mark).unwrap();
        file.set_modified(old).unwrap();
    }
    rig.cli(&["schedule"]);
    assert!(marks().is_empty());
    // What a write left that was cut goes with a later start, one under way does not.
    let left = ["old", "new"].map(|name| state.join(format!("remote/{name}.tmp-1-0")));
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(90_000);
    for (file, at) in left.iter().zip([old, std::time::SystemTime::now()]) {
        fs::File::create(file).unwrap().set_modified(at).unwrap();
    }
    assert!(rig.cli(&["on", "lab", "--", "true"]).status.success());
    assert_eq!(left.map(|file| file.exists()), [false, true]);
}

#[test]
fn a_job_is_submitted_once_within_the_limits_of_the_user() {
    let rig = rig();
    cluster(&rig);
    let submit = |words: &[&str]| rig.cli(&[&["on", "lab", "--submit"], words].concat());
    let no = rig.cli(&["on", "watched", "--submit", "--", "job.sh"]);
    assert!(
        err(&no).contains("you have not allowed submitting there"),
        "{no:?}"
    );
    assert_eq!(connections(&rig), 0);

    let good = submit(&["--", "--gpus=1", "--time=2:00:00", "job.sh"]);
    assert!(
        out(&good).starts_with("submitted to lab as job 101; `oms attach m"),
        "{good:?}"
    );
    let calls = rig.read("far/slurm/calls");
    assert!(
        calls.contains("sbatch --parsable --hold --gpus=1"),
        "{calls}"
    );
    assert!(calls.contains("scontrol release 101"), "{calls}");

    let twin = submit(&["--", "--gpus=1", "--time=2:00:00", "job.sh"]);
    assert!(
        err(&twin).contains("the same job was submitted as m"),
        "{twin:?}"
    );
    // Losing the ability to account for a job must not make room for
    // another submission, even with explicit permission to repeat it.
    let first = id(&good);
    let file = rig
        .home
        .join(format!(".local/state/oms/runs/{first}/run.json"));
    let saved = fs::read(&file).unwrap();
    let mut wrong: Value = serde_json::from_slice(&saved).unwrap();
    wrong["id"] = json!("mwrong");
    for data in [serde_json::to_vec(&wrong).unwrap(), b"{".to_vec()] {
        fs::write(&file, &data).unwrap();
        for repeat in [false, true] {
            let mut args = vec!["--", "--gpus=1", "--time=2:00:00", "job.sh"];
            if repeat {
                args.insert(0, "--again");
            }
            let denied = submit(&args);
            assert!(
                !denied.status.success() && err(&denied).contains(&first),
                "{denied:?}"
            );
            assert_eq!(rig.read("far/slurm/calls").matches("sbatch").count(), 1);
            assert_eq!(fs::read(&file).unwrap(), data);
        }
    }
    fs::write(&file, saved).unwrap();
    // Too much together with the first one, too long, and without any limit.
    for (words, why) in [
        (
            &["--gpus=2", "--time=1:00:00"][..],
            "3 GPUs, and max_gpus = 2",
        ),
        (&["--time=1-00:00:00"], "over max_hours = 4"),
        (&["--gpus=1"], "over max_hours = 4"),
    ] {
        let over = submit(&[&["--"], words, &["big.sh"]].concat());
        assert!(
            !over.status.success() && err(&over).contains(why),
            "{over:?}"
        );
    }
    let states = ["102", "103", "104"].map(|id| rig.read(&format!("far/slurm/{id}")));
    assert!(
        states.iter().all(|s| s.starts_with("CANCELLED")),
        "{states:?}"
    );
    assert!(!rig.read("far/slurm/calls").contains("release 102"));
    let wrong = submit(&["--", "--broken", "job.sh"]);
    let text = err(&wrong);
    assert!(
        text.contains("no such partition") && !text.contains("looking again"),
        "{text}"
    );
    // What was said once stays with the run.
    let kept = |command: &str| {
        let all = fs::read_dir(rig.home.join(".local/state/oms/runs")).unwrap();
        let mut all = all.map(|d| run(&rig, d.unwrap().file_name().to_str().unwrap()));
        let found = all.find(|r| r["task"] == command).unwrap();
        found["error"]["message"].as_str().unwrap().to_string()
    };
    let refused = kept("--broken job.sh");
    assert!(refused.contains("no such partition"), "{refused}");
    let over = kept("--time=1-00:00:00 big.sh");
    assert!(over.contains("over max_hours = 4"), "{over}");
    // The number that the login files print is the first job, which nobody touched.
    assert!(!rig.read("far/slurm/calls").contains("scancel 101"));
    // The answer of sbatch never came. The queue shows the job: checked, let go, and
    // never sent again.
    let sent = || rig.read("far/slurm/calls").matches("sbatch").count();
    let before = sent();
    let late = submit(&["--", "--late", "--time=1:00:00", "job.sh"]);
    assert!(
        out(&late).starts_with("submitted to lab as job 105; `oms attach m"),
        "{late:?}"
    );
    let calls = rig.read("far/slurm/calls");
    assert!(calls.contains("scontrol release 105"), "{calls}");
    assert_eq!(sent(), before + 1);
    set(&rig, "105", 1, "COMPLETED");
    // It shows none: that is not certain yet, so the same job is not taken again.
    let slow = submit(&["--", "--slow", "job.sh"]);
    assert!(
        err(&slow).contains("Slurm shows none yet; `oms attach m"),
        "{slow:?}"
    );
    let twin = submit(&["--", "--slow", "job.sh"]);
    assert!(
        err(&twin).contains("the same job was submitted as m"),
        "{twin:?}"
    );
    assert_eq!(sent(), before + 2);
    let text = err(&slow);
    let lost = text.split("`oms attach ").nth(1).unwrap();
    let lost = lost.split('`').next().unwrap();
    // The controller may only be late: looks count once it had five minutes.
    let runs = fs::read_dir(rig.home.join("far/.oms")).unwrap();
    let trying = runs.map(|p| p.unwrap().path().join("runs").join(lost).join("trying"));
    let trying = trying.filter(|p| p.exists()).last().unwrap();
    let age = |secs| {
        let then = std::time::SystemTime::now() - std::time::Duration::from_secs(secs);
        let file = fs::File::options().append(true).open(&trying).unwrap();
        file.set_modified(then).unwrap();
    };
    // How it stands after another look: what was said, and the looks that count.
    let again = |why: &str, looks: u32| {
        let said = rig.cli(&["attach", lost]);
        assert!(err(&said).contains(why), "{said:?}");
        let kept = run(&rig, lost)["remote"].take();
        assert_eq!(kept["progress"]["state"], "unknown", "{kept}");
        assert_eq!(kept["slurm"]["unsure"], looks, "{kept}");
        assert_eq!(kept["slurm"]["job"], Value::Null, "{kept}");
    };
    again("Slurm shows none yet", 0);
    age(400);
    again("Slurm shows no job that may be it", 1);
    rig.put("far/slurm/fail.squeue", "no answer\n");
    again("nobody could read the queue", 1);
    fs::remove_file(rig.home.join("far/slurm/fail.squeue")).unwrap();
    again("Slurm shows no job that may be it", 2);
    // Any other new job of the user may be it, as with --chdir. In its own copy too: one
    // that is not on hold is not what OMS submitted, and of two nobody can tell.
    let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_secs();
    let dir = run(&rig, lost)["remote"]["directory"].take();
    let dir = dir.as_str().unwrap();
    let other = |id: &str, state: &str, dir: &str| {
        let job = format!("{state}\n0\n1:00:00\n0:0\n{dir}\n\n{now}\n");
        rig.put(&format!("far/slurm/{id}"), &job);
    };
    other("900", "PENDING\nJobHeldUser", "/elsewhere");
    again("shows jobs that may be it", 0);
    other("900", "RUNNING\nNone", dir);
    again("shows jobs that may be it", 0);
    other("900", "PENDING\nJobHeldUser", dir);
    other("901", "PENDING\nJobHeldUser", dir);
    again("shows jobs that may be it", 0);
    for id in ["900", "901"] {
        fs::remove_file(rig.home.join("far/slurm").join(id)).unwrap();
    }
    age(0);
    let away = submit(&["--", "--slow", "--clusters=other", "job.sh"]);
    assert!(
        err(&away).contains("it may be on another cluster"),
        "{away:?}"
    );
    let far = submit(&["--", "--clusters=other", "--time=1:00:00", "far.sh"]);
    assert!(
        err(&far).contains("went to another cluster, other, and was cancelled there\n"),
        "{far:?}"
    );

    // A power loss there before `trying` was on disk: Slurm was never asked, and the same job may
    // be sent.
    for name in ["host", "tree", "trying"] {
        fs::write(trying.with_file_name(name), "").unwrap();
    }
    let host = fs::File::options()
        .append(true)
        .open(trying.with_file_name("host"));
    let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
    host.unwrap().set_modified(old).unwrap();
    let never = rig.cli(&["attach", lost]);
    assert!(err(&never).contains("it was never submitted"), "{never:?}");
    assert_eq!(run(&rig, lost)["status"], "failed");

    // The answer is lost on the way: the job is looked up, not submitted again.
    let before = rig.read("far/slurm/calls").matches("sbatch").count();
    rig.put("far.cut", "60");
    let cut = submit(&["--again", "--", "--time=1:00:00", "job.sh"]);
    assert!(
        cut.status.success() && err(&cut).contains("looking again"),
        "{cut:?}"
    );
    assert_eq!(
        rig.read("far/slurm/calls").matches("sbatch").count(),
        before + 1
    );
    // Nobody can check it: it stays on hold, and is not sent a second time.
    rig.put(
        "far/slurm/fail.squeue",
        "slurm_load_jobs error: Unable to contact slurm controller\n",
    );
    let held = submit(&["--", "--time=3:00:00", "other.sh"]);
    assert!(
        err(&held).contains("is on hold, as nobody could check it"),
        "{held:?}"
    );
    let twin = submit(&["--", "--time=3:00:00", "other.sh"]);
    assert!(
        err(&twin).contains("the same job was submitted as m"),
        "{twin:?}"
    );
    fs::remove_file(rig.home.join("far/slurm/fail.squeue")).unwrap();
    let calls = rig.read("far/slurm/calls");
    assert_eq!(calls.matches("other.sh").count(), 1);
    // `attach` makes up for the check.
    let records = rig.json(&["machines"])["running"].clone();
    let mut records = records.as_array().unwrap().iter();
    let record = records.find(|r| r["slurm"]["held"] == true).unwrap();
    let job = record["slurm"]["job"].as_str().unwrap();
    assert!(!calls.contains(&format!("release {job}")));
    // A different held job with the same number must not be cancelled for
    // exceeding our limits. Restore the original job for the release below.
    let file = format!("far/slurm/{job}");
    let original = rig.read(&file);
    set(&rig, job, 8, "1700000000");
    set(&rig, job, 4, "5:00:00");
    let other = rig.cli(&["attach", record["id"].as_str().unwrap()]);
    let after = rig.read("far/slurm/calls");
    assert!(!after.contains(&format!("scancel {job}")), "{other:?}");
    assert!(!after.contains(&format!("release {job}")));
    assert!(err(&other).contains("cannot confirm"), "{other:?}");
    rig.put(&file, &original);
    let mut wait = rig.command();
    let mut wait = wait
        .args(["attach", record["id"].as_str().unwrap()])
        .spawn()
        .unwrap();
    eventually("it is released", || {
        rig.read("far/slurm/calls")
            .contains(&format!("release {job}"))
    });
    wait.kill().unwrap();
    wait.wait().unwrap();

    // Released meanwhile by the user, it runs. A check that comes late ends nothing.
    rig.put("far/slurm/fail.squeue", "no answer\n");
    let held = submit(&["--", "--time=3:59:00", "late.sh"]);
    assert!(err(&held).contains("is on hold"), "{held:?}");
    fs::remove_file(rig.home.join("far/slurm/fail.squeue")).unwrap();
    let records = rig.json(&["machines"])["running"].clone();
    let mut records = records.as_array().unwrap().iter();
    let record = records.find(|r| r["slurm"]["held"] == true).unwrap();
    let job = record["slurm"]["job"].as_str().unwrap();
    set(&rig, job, 1, "COMPLETED");
    let (text, strict) = (rig.read(".config/oms/config.toml"), "max_hours = 1");
    rig.config(&text.replace("max_hours = 4", strict));
    rig.put(&format!("far/slurm/{job}.gone"), "");
    let late = rig.cli(&["attach", record["id"].as_str().unwrap()]);
    assert_eq!(late.status.code(), Some(0), "{late:?}");
    assert!(
        !rig.read("far/slurm/calls")
            .contains(&format!("scancel {job}"))
    );

    // Another way to Slurm, another account, and a machine whose time is over.
    let words = ["on", "lab", "--", "cd x && sbatch job.sh"];
    assert!(err(&rig.cli(&words)).contains("jobs go there with --submit"));
    let limits = "scheduler = \"slurm\"\n[machines.lab.submit]\nmax_gpus = 2\nmax_hours = 4\n";
    rig.config(&format!("[machines.lab]\n{limits}account = \"mine\""));
    let other = submit(&["--", "--time=1:00:00", "third.sh"]);
    assert!(
        err(&other).contains("not charged to account mine"),
        "{other:?}"
    );
    let before = connections(&rig);
    rig.config(&format!("[machines.lab]\nuntil = \"2020-01-01\"\n{limits}"));
    let late = submit(&["--", "--time=1:00:00", "fourth.sh"]);
    assert!(
        err(&late).contains("its use ended on 2020-01-01"),
        "{late:?}"
    );
    assert_eq!(connections(&rig), before);
}

#[test]
fn the_next_oms_settles_what_a_dead_one_left() {
    let rig = rig();
    cluster(&rig);
    // `squeue` hangs there as long as somebody wants it to.
    fs::create_dir(rig.home.join("far/real")).unwrap();
    let real = rig.home.join("far/real/squeue");
    fs::rename(rig.home.join("far/modules/squeue"), real).unwrap();
    tool(
        &rig,
        "squeue",
        "#!/bin/sh\n[ ! -e ~/pause ] || { : >~/paused; n=200; while [ -e ~/pause ] && [ $n -gt 0 ]; do n=$((n-1)); sleep 0.05; done; }\nexec ~/real/squeue \"$@\"\n",
    );
    let config = rig.read(".config/oms/config.toml");
    // It read the configuration once, now.
    let mut server = rig.serve();
    let running = || rig.json(&["machines"])["running"].clone();
    let of = |command: &str| {
        let all = running();
        let mut all = all.as_array().unwrap().iter();
        all.find(|r| r["command"] == command).cloned()
    };
    // As if a record were some time older than it is, and nobody had looked since.
    let age = |id: &str, secs: i64| {
        for file in fs::read_dir(rig.home.join(".local/state/oms/cache")).unwrap() {
            let file = file.unwrap();
            if file.file_name().to_str().unwrap().starts_with("machine-") {
                fs::remove_file(file.path()).unwrap();
            }
        }
        let mut run = run(&rig, id);
        for name in ["started_at", "seen_at"] {
            let at = run["remote"][name].as_i64().unwrap();
            run["remote"][name] = json!(at - secs);
        }
        let file = format!(".local/state/oms/runs/{id}/run.json");
        rig.put(&file, &run.to_string());
    };
    let mut first_look = true;
    let mut look = |id: &str, secs: i64| {
        age(id, secs);
        let ask = json!({"cwd": rig.repo, "refresh": true});
        let message = server.call("machines.status", ask).unwrap();
        if first_look {
            assert!(
                message["text"]
                    .as_str()
                    .unwrap()
                    .contains("saved state only"),
                "{message}"
            );
            assert_eq!(message["work"][0]["saved_only"], true);
            assert!(
                message["again_secs"]
                    .as_i64()
                    .is_some_and(|s| s > 0 && s <= 120)
            );
            first_look = false;
        }
        run(&rig, id)["remote"].take()
    };
    let calls = |what: &str| rig.read("far/slurm/calls").matches(what).count();

    // OMS dies while the job it submitted is on hold.
    rig.put("far/pause", "");
    let mut dying = rig.command();
    dying.args(["on", "lab", "--submit", "--", "--time=1:00:00", "job.sh"]);
    let mut dying = dying.spawn().unwrap();
    eventually("it checks the job", || rig.home.join("far/paused").exists());
    dying.kill().unwrap();
    dying.wait().unwrap();
    fs::remove_file(rig.home.join("far/pause")).unwrap();
    let held = of("--time=1:00:00 job.sh").unwrap();
    let id = held["id"].as_str().unwrap().to_string();
    assert_eq!(held["slurm"]["held"], true);
    // A new grant can also arrive after status has read its settings, inside
    // the explicit detail probe and before the final recovery check.
    fs::rename(
        rig.home.join("far/modules/sinfo"),
        rig.home.join("far/real/sinfo"),
    )
    .unwrap();
    tool(
        &rig,
        "sinfo",
        "#!/bin/sh\n[ ! -e ~/gate ] || { : >~/reached; n=100; while [ -e ~/gate ] && [ $n -gt 0 ]; do n=$((n-1)); sleep 0.05; done; [ ! -e ~/gate ] || : >~/gave-up; }\nexec ~/real/sinfo \"$@\"\n",
    );
    rig.config("[machines.lab]\nscheduler = 'slurm'");
    let mut restricted = rig.serve();
    age(&id, 100);
    rig.put("far/gate", "");
    let status = restricted.send(
        "machines.status",
        json!({"cwd":rig.repo,"machine":"lab","refresh":true}),
    );
    eventually("status looks at the machine", || {
        rig.home.join("far/reached").exists()
    });
    rig.config(&format!("{config}\n[accounts.extra]\nprovider = 'codex'\n"));
    fs::remove_file(rig.home.join("far/gate")).unwrap();
    let reply = restricted.reply(status.into());
    assert!(reply.get("result").is_some(), "{reply}");
    assert!(!rig.home.join("far/gave-up").exists(), "barrier timed out");
    assert_eq!(
        (
            calls("scontrol release"),
            rig.home.join(".local/state/oms/accounts/extra").exists()
        ),
        (0, false)
    );
    assert_eq!(run(&rig, &id)["remote"]["slurm"]["held"], true);
    drop(restricted);
    // Merely observing a new grant must not release the job via the old controller.
    rig.config(&config.replace("max_gpus = 2", "max_gpus = 8"));
    assert_eq!(look(&id, 100)["slurm"]["held"], true);
    assert_eq!(calls("scontrol release"), 0);
    rig.config(&format!(
        "{config}\n[projects.repo.results]\nfiles = ['out/*']\nmax_mb = 1\n"
    ));
    assert_eq!(look(&id, 100)["slurm"]["held"], true);
    assert_eq!(calls("scontrol release"), 0);
    // Even a look authorized when it began may lose that authority while
    // squeue is answering. Do not release or cancel on the old grant.
    rig.config(&config);
    let mut revoking = rig.serve();
    age(&id, 100);
    fs::remove_file(rig.home.join("far/paused")).unwrap();
    rig.put("far/pause", "");
    let status = revoking.send("machines.status", json!({"cwd":rig.repo,"refresh":true}));
    eventually("recovery checks the queue", || {
        rig.home.join("far/paused").exists()
    });
    rig.config("[machines.lab]\nenabled = false");
    fs::remove_file(rig.home.join("far/pause")).unwrap();
    let reply = revoking.reply(status.into());
    assert!(reply.get("result").is_some(), "{reply}");
    assert_eq!((calls("scontrol release"), calls("scancel")), (0, 0));
    assert_eq!(run(&rig, &id)["remote"]["slurm"]["held"], true);
    drop(revoking);
    // What the files say now counts, not what this process knew when it began.
    let limits = config.replace("[machines.lab]", "[machines.lab]\nuntil = \"2020-01-01\"");
    rig.config(&limits);
    assert_eq!(look(&id, 100)["slurm"]["held"], true);
    let mine = rig.cli(&["attach", &id]);
    assert!(err(&mine).contains("its use ended on"), "{mine:?}");
    rig.config(&config);
    rig.put("repo/.oms.toml", "deny_machines = [\"lab\"]\n");
    assert_eq!(look(&id, 100)["slurm"]["held"], true);
    assert_eq!(calls("scontrol release"), 0);
    fs::remove_file(rig.repo.join(".oms.toml")).unwrap();
    // While another start is under way, nothing is settled.
    let lock = fs::File::create(rig.home.join(".local/state/oms/remote/submit-lab.lock")).unwrap();
    lock.lock().unwrap();
    assert_eq!(look(&id, 100)["slurm"]["held"], true);
    drop(lock);
    // An unaccounted job blocks a release after restart, even when the
    // submission was recorded before the other file was damaged.
    let misplaced = ".local/state/oms/runs/mother";
    let file = format!("{misplaced}/run.json");
    rig.put(&file, &run(&rig, &id).to_string());
    assert_eq!(look(&id, 100)["slurm"]["held"], true);
    assert_eq!((calls("scontrol release"), calls("scancel")), (0, 0));
    // A damaged local record is not a machine outage. An unrelated attach
    // must not inherit a failed scheduler reading from this attempt.
    for entry in fs::read_dir(rig.home.join(".local/state/oms/cache")).unwrap() {
        let path = entry.unwrap().path();
        if path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("machine-")
            && path.extension().is_some_and(|x| x == "json")
        {
            let reading: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
            assert!(reading["error"].is_null(), "{}", reading["error"]);
        }
    }
    fs::remove_dir_all(rig.home.join(misplaced)).unwrap();
    assert_eq!(look(&id, 100)["slurm"]["held"], false);
    look(&id, 100);
    assert_eq!((calls("sbatch"), calls("scontrol release 101")), (1, 1));

    // Its number is unknown, and the user stops it while the queue cannot be read. Then no
    // look lets it go.
    rig.put("far/slurm/fail.squeue", "no answer\n");
    let words = ["on", "lab", "--submit", "--", "--late", "--time=1:00:00"];
    let lost = rig.cli(&[&words[..], &["b.sh"]].concat());
    assert!(err(&lost).contains("could read the queue"), "{lost:?}");
    let lost = of("--late --time=1:00:00 b.sh").unwrap();
    let lost = lost["id"].as_str().unwrap();
    let stop = rig.cli(&["attach", lost, "--stop"]);
    let said = err(&stop);
    assert!(
        said.contains("could read the queue") && said.contains("it is cancelled as soon as"),
        "{said}"
    );
    fs::remove_file(rig.home.join("far/slurm/fail.squeue")).unwrap();
    // The same damage must not prevent a confirmed stop.
    rig.put(&file, "{");
    let kept = look(lost, 100);
    fs::remove_dir_all(rig.home.join(misplaced)).unwrap();
    assert_eq!(kept["progress"]["state"], "never", "{kept}");
    let why = kept["why"].as_str().unwrap();
    assert!(why.ends_with("before it started: you stopped it"), "{why}");
    assert_eq!((calls("scancel 102"), calls("release 102")), (1, 0));
    // With the queue there, a stop finds the number and cancels at once.
    rig.put("far/slurm/fail.squeue", "no answer\n");
    rig.cli(&[&words[..], &["c.sh"]].concat());
    fs::remove_file(rig.home.join("far/slurm/fail.squeue")).unwrap();
    let lost = of("--late --time=1:00:00 c.sh").unwrap();
    let stop = rig.cli(&["attach", lost["id"].as_str().unwrap(), "--stop"]);
    assert!(out(&stop).contains("job 103 on lab"), "{stop:?}");
    assert_eq!((calls("scancel 103"), calls("release 103")), (1, 0));

    // Two tasks of one array are one job, by the number of the whole.
    let words = ["on", "lab", "--submit", "--", "--slow", "d.sh"];
    rig.cli(&words);
    let lost = of("--slow d.sh").unwrap();
    let lost = lost["id"].as_str().unwrap();
    let dir = run(&rig, lost)["remote"]["directory"].take();
    let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_secs();
    let task = ["PENDING", "JobHeldUser", "0", "1:00:00", "0:0"].join("\n");
    let task = format!("{task}\n{}\n\n{now}\n", dir.as_str().unwrap());
    for file in ["900_0", "900_1"] {
        rig.put(&format!("far/slurm/{file}"), &task);
    }
    rig.cli(&["attach", lost]);
    assert_eq!(run(&rig, lost)["remote"]["slurm"]["job"], "900");

    // A command whose start nobody heard of: it lives.
    let start = |command: &str| {
        let mut on = rig.command();
        on.args(["on", "lab", "--", command]);
        on.spawn().unwrap()
    };
    let script = "echo x >>~/times; until [ -e ~/go ]; do sleep 0.1; done";
    rig.put("far.cut", "40");
    let mut dying = start(script);
    eventually("it runs", || rig.read("far/times") == "x\n");
    dying.kill().unwrap();
    dying.wait().unwrap();
    let plain = of(script).unwrap();
    assert_eq!(plain["progress"]["state"], "unknown");
    let plain = plain["id"].as_str().unwrap();
    assert_eq!(look(plain, 100)["progress"]["state"], "running");
    rig.put("far/go", "");
    // Or it is still on its way after hours: then it does not begin any more.
    rig.put("far.slow", "4");
    let before = connections(&rig);
    let mut dying = start("echo y >>~/times");
    eventually("it connects", || connections(&rig) > before);
    dying.kill().unwrap();
    dying.wait().unwrap();
    fs::remove_file(rig.home.join("far.slow")).unwrap();
    let plain = of("echo y >>~/times").unwrap();
    let plain = plain["id"].as_str().unwrap();
    assert_eq!(look(plain, 3600)["progress"]["state"], "unknown");
    assert_eq!(look(plain, 7200)["progress"]["state"], "never");
    std::thread::sleep(std::time::Duration::from_secs(5));
    assert_eq!(rig.read("far/times"), "x\n");
}

#[test]
fn waiting_for_a_remote_change_neither_cancels_nor_duplicates_the_job() {
    let rig = rig();
    cluster(&rig);
    let sent = rig.cli(&["on", "lab", "--submit", "--", "--time=1:00:00", "job.sh"]);
    let id = id(&sent);
    let (mut a, mut b) = (rig.serve(), rig.serve());
    let ask = json!({"id":id,"timeout_secs":1,"until":"change"});
    let original = a.call("agent.wait", json!({"id":id})).unwrap();
    assert!(original.get("wait").is_none());
    assert!(
        a.call("agent.wait", json!({"id":id,"timeout_secs":301}))
            .is_err()
    );
    let timed = a.call("agent.wait", ask.clone()).unwrap();
    assert_eq!(timed["wait"], "timeout", "{timed}");
    let fresh = || {
        std::thread::sleep(std::time::Duration::from_millis(1100));
        for kept in fs::read_dir(rig.home.join(".local/state/oms/cache"))
            .unwrap()
            .flatten()
        {
            if kept.path().extension().is_some_and(|s| s == "json") {
                fs::remove_file(kept.path()).unwrap();
            }
        }
    };
    set(&rig, "101", 1, "RUNNING");
    fresh();
    let read = a
        .call("agent.wait", json!({"id":id,"timeout_secs":4}))
        .unwrap();
    assert_eq!(read["wait"], "changed", "{read}");
    set(&rig, "101", 1, "COMPLETED");
    fresh();
    let before = connections(&rig);
    let ask = json!({"id":id,"until":"end","timeout_secs":6});
    let one = a.send("agent.wait", ask.clone());
    let two = b.call("agent.wait", ask).unwrap();
    assert_eq!(a.reply(one.into())["result"]["wait"], "ended");
    assert_eq!(two["wait"], "ended");
    assert_eq!(two["run"]["status"], "succeeded");
    assert_eq!(connections(&rig), before + 1);
    assert!(!rig.read("far/slurm/calls").contains("scancel"));
}

#[test]
fn waiting_for_a_remote_change_rechecks_machine_access_without_stale_ssh() {
    let rig = rig();
    cluster(&rig);
    let saved = rig.read(".config/oms/config.toml");
    let sent = rig.cli(&["on", "lab", "--submit", "--", "--time=1:00:00", "job.sh"]);
    let id = id(&sent);
    let mut server = rig.serve();
    let ask = json!({"id": id, "timeout_secs": 2, "until": "change"});
    for changed in [
        "[machines.lab]\nenabled = false\nscheduler = \"slurm\"\n",
        "[machines.lab]\nhost = \"other.invalid\"\nscheduler = \"slurm\"\n",
        "",
    ] {
        rig.config(changed);
        let before = connections(&rig);
        let denied = server.call("agent.wait", ask.clone()).unwrap_err();
        assert!(
            denied
                .to_string()
                .contains("original machine is no longer available"),
            "{denied}"
        );
        assert_eq!(connections(&rig), before, "{changed}");
    }
    // A date that has passed prevents starts, not observing an existing job.
    rig.config(&saved.replace("[machines.lab]", "[machines.lab]\nuntil = '2020-01-01'"));
    let result = rig
        .serve()
        .call("agent.wait", json!({"id":id,"timeout_secs":1}))
        .unwrap();
    assert_eq!(result["wait"], "timeout", "{result}");
    rig.config(&saved);
    set(&rig, "101", 1, "COMPLETED");
    assert!(rig.cli(&["attach", &id]).status.success());
    rig.config("");
    let before = connections(&rig);
    let ended = server
        .call(
            "agent.wait",
            json!({"id": id, "timeout_secs": 2, "until": "end"}),
        )
        .unwrap();
    assert_eq!(ended["wait"], "ended", "{ended}");
    assert_eq!(connections(&rig), before);
}

#[test]
#[ignore = "real 15-second first wait against fake Slurm"]
fn a_short_job_is_seen_before_the_next_minute_without_bypassing_the_shared_cache() {
    let rig = rig();
    cluster(&rig);
    let sent = rig.cli(&["on", "lab", "--submit", "--", "--time=1:00:00", "job.sh"]);
    let run_id = id(&sent);
    set(&rig, "101", 1, "RUNNING");
    let start = std::time::Instant::now();
    let mut wait = rig.command();
    wait.args(["attach", &run_id]);
    wait.stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    let mut wait = wait.spawn().unwrap();
    eventually("first look", || {
        rig.json(&["machines"])["running"][0]["slurm"]["state"] == "RUNNING"
    });
    set(&rig, "101", 1, "COMPLETED");
    eventually("the first follow-up finds the result", || {
        wait.try_wait().unwrap().is_some()
    });
    let result = wait.wait_with_output().unwrap();
    assert!(result.status.success(), "{result:?}");
    assert!((15..45).contains(&start.elapsed().as_secs()));
}

#[test]
fn a_job_is_followed_to_its_end_and_a_silent_cluster_is_no_failure() {
    let rig = rig();
    cluster(&rig);
    let sent = rig.cli(&[
        "on",
        "lab",
        "--submit",
        "--",
        "--gpus=1",
        "--time=1:00:00",
        "job.sh",
    ]);
    let text = out(&sent);
    let id = text
        .split("attach ")
        .nth(1)
        .unwrap()
        .split('`')
        .next()
        .unwrap();
    for invalid in ["0", "3601"] {
        assert_eq!(
            rig.cli(&["attach", id, "--every", invalid]).status.code(),
            Some(2)
        );
    }
    let job = || rig.json(&["machines"])["running"][0]["slurm"].clone();
    let attach = || {
        let mut wait = rig.command();
        wait.args(["attach", id, "--every", "1"]);
        wait.stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        wait
    };
    let wait = || attach().spawn().unwrap();
    // By the clock of that cluster, or what it expects as long as the job waits or runs.
    rig.put("far/slurm/101.start", "2000000000");
    rig.put("far/slurm/101.end", "2000000700");
    let times = || {
        let row = &job()["rows"][0];
        [row["started_at"].clone(), row["ended_at"].clone()]
    };
    let tree = rig.json(&["machines"])["running"][0]["directory"].clone();
    let own = Path::new(tree.as_str().unwrap()).join("e-%j.err");
    rig.put("far/slurm/101.errors", own.to_str().unwrap());
    let mut first = wait();
    eventually("it waits", || job()["rows"][0]["reason"] == "Priority");
    assert_eq!(times(), [Value::Null, Value::Null]);
    set(&rig, "101", 1, "RUNNING");
    eventually("it runs", || job()["state"] == "RUNNING");
    assert_eq!(times(), [json!(2_000_000_000), Value::Null]);
    assert_eq!(job()["rows"][0]["gpus"], 1);
    // The kind too.
    assert_eq!(job()["rows"][0]["gpu_type"], "a100");
    let mut server = rig.serve();
    let shown = json!({"cwd": rig.repo, "refresh": true});
    let shown = server.call("machines.status", shown).unwrap();
    let work = &shown["work"][0];
    for (name, part) in [
        ("machine", &shown["machines"][0]),
        ("job", &work["slurm"]["rows"][0]),
    ] {
        assert_eq!(keys(part), names(&contract()[name]), "{name}");
    }
    let mut row = names(&contract()["work"]);
    row.extend(names(&contract()["work_row"]));
    assert_eq!(keys(work), row);
    assert_eq!(work["phase"], "running");
    let text = shown["text"].as_str().unwrap();
    assert!(
        text.starts_with("  lab: worked now; ")
            && text.contains("\nStarted there, what lives first:\n  m"),
        "{text}"
    );
    assert_eq!(shown["again_secs"], 120);
    // One machine, with what a look at it finds; asked again, the reading is kept.
    // Whoever follows the job connects each second: not while connections are counted.
    first.kill().unwrap();
    first.wait().unwrap();
    let one = json!({"cwd": rig.repo, "machine": "lab"});
    let looked = server.call("machines.status", one.clone()).unwrap();
    let text = looked["text"].as_str().unwrap();
    assert!(text.contains("\n    looked at now:\n    "), "{text}");
    let before = connections(&rig);
    server.call("machines.status", one.clone()).unwrap();
    assert_eq!(connections(&rig), before);
    let unknown = json!({"cwd": rig.repo, "machine": "nope"});
    let unknown = server.call("machines.status", unknown).unwrap_err();
    assert!(
        unknown.to_string().contains("no machine `nope`"),
        "{unknown}"
    );
    // A project that keeps off it gets no look either.
    fs::write(rig.repo.join(".oms.toml"), "deny_machines = [\"lab\"]").unwrap();
    let barred = server.call("machines.status", one).unwrap_err();
    assert!(
        barred.to_string().contains("keeps its code off"),
        "{barred}"
    );
    fs::remove_file(rig.repo.join(".oms.toml")).unwrap();
    assert_eq!(connections(&rig), before);
    // Another repository of the same name has nothing to do with it.
    let twin = rig.home.join("other/repo");
    rig.git(&["init", "-q", twin.to_str().unwrap()]);
    let shown = json!({"cwd": twin, "refresh": true});
    let shown = server.call("machines.status", shown).unwrap();
    assert_eq!(shown["work"], json!([]));
    drop(server);
    // The cluster does not answer, and later has forgotten the job.
    rig.put(
        "far/slurm/fail.squeue",
        "slurm_load_jobs error: Unable to contact slurm controller\n",
    );
    let looks = || rig.read("far/slurm/calls").matches("squeue").count();
    // The first failed poll starts a minute of backoff. Count from before
    // attach starts, and wait until it has processed the failed response.
    let before = looks();
    let mut offline = attach()
        .stderr(fs::File::create(rig.home.join("attach.err")).unwrap())
        .spawn()
        .unwrap();
    eventually("attach reports that it will retry", || {
        let note = rig.read("attach.err");
        assert!(offline.try_wait().unwrap().is_none(), "{note}");
        looks() > before && note.contains("it is asked again")
    });
    assert_eq!(job()["state"], "RUNNING");
    offline.kill().unwrap();
    offline.wait().unwrap();
    fs::write(own.with_file_name("slurm-101.out"), "epoch 1\n").unwrap();
    fs::write(own.with_file_name("e-101.err"), "out of memory\n").unwrap();
    set(&rig, "101", 1, "FAILED");
    set(&rig, "101", 5, "3:0");
    rig.put("far/slurm/101.gone", "");
    fs::remove_file(rig.home.join("far/slurm/fail.squeue")).unwrap();
    // Gone from the queue while the accounting is down: nobody knows how it ended.
    rig.put("far/slurm/fail.sacct", "sacct: error: Connection refused\n");
    let before = looks();
    let mut blind = wait();
    eventually("it looks often", || looks() > before + 4);
    blind.kill().unwrap();
    blind.wait().unwrap();
    let state = job()["state"].clone();
    assert!(state.as_str().unwrap().contains("accounting"), "{state}");
    fs::remove_file(rig.home.join("far/slurm/fail.sacct")).unwrap();
    // The accounting names no kind of GPU: the one the queue named stays.
    rig.put("far/slurm/101.bare", "");
    let done = wait().wait_with_output().unwrap();
    assert_eq!(done.status.code(), Some(3), "{done:?}");
    // What it said, and why it failed in the file of its own.
    assert!(
        out(&done).contains("epoch 1\n") && out(&done).contains("out of memory\n"),
        "{done:?}"
    );
    assert!(
        out(&done).ends_with(&format!("[{id}: job 101 on lab: FAILED]\n")),
        "{done:?}"
    );
    let kept = run(&rig, id);
    let at = |name: &str| kept[name].as_i64().unwrap();
    assert_eq!(at("finished_at") - at("started_at"), 700);
    assert_eq!(kept["error"]["message"], "FAILED with exit code 3");
    assert_eq!(
        kept["remote"]["slurm"]["rows"][0]["gpu_type"], "a100",
        "{kept}"
    );
    assert_eq!(
        (&kept["status"], &kept["exit_code"]),
        (&json!("failed"), &json!(3))
    );
    assert_eq!(rig.json(&["machines"])["running"], serde_json::json!([]));
    // Once more: whether it ran again, and its output. It has ended, so no look.
    let before = connections(&rig);
    let more = rig.cli(&["attach", id]);
    assert!(out(&more).contains("out of memory\n"), "{more:?}");
    assert_eq!(connections(&rig), before + 3);
    // Different templates for stdout and stderr can resolve to one file.
    let record = format!(".local/state/oms/runs/{id}/run.json");
    let mut unnamed = kept.clone();
    let row = &mut unnamed["remote"]["slurm"]["rows"][0];
    row["output"] = row["errors"].clone();
    rig.put(&record, &unnamed.to_string());
    let before = connections(&rig);
    let shared = rig.cli(&["attach", id]);
    assert_eq!(shared.status.code(), Some(3));
    assert_eq!(out(&shared).matches("out of memory\n").count(), 1);
    assert_eq!(connections(&rig), before + 2, "one check and one tail");
    // Also where nobody can tell the file of its output.
    unnamed["remote"]["slurm"]["rows"][0]["output"] = Value::Null;
    rig.put(&record, &unnamed.to_string());
    let more = rig.cli(&["attach", id]);
    let note = "Slurm names the file of its output no more";
    assert!(
        out(&more).contains("out of memory\n") && err(&more).contains(note),
        "{more:?}"
    );

    // Accounting finally settles the same submission after three unknown
    // readings. Attaching must not resubmit it or mistake it for a rerun.
    let sent = rig.cli(&["on", "lab", "--submit", "--", "--time=1:00:00", "c.sh"]);
    let text = out(&sent);
    let id = text
        .split("attach ")
        .nth(1)
        .unwrap()
        .split('`')
        .next()
        .unwrap();
    let file = format!(".local/state/oms/runs/{id}/run.json");
    let kept = || serde_json::from_str::<Value>(&rig.read(&file)).unwrap();
    let calls = |what: &str| rig.read("far/slurm/calls").matches(what).count();
    // Its node is lost: the queue has forgotten it, and the accounting says for ever that it
    // runs. A job submitted meanwhile is neither let go for that nor cancelled.
    set(&rig, "102", 1, "RUNNING");
    rig.put("far/slurm/102.gone", "");
    rig.put("far/slurm/102.bare", "");
    let next = rig.cli(&["on", "lab", "--submit", "--", "--time=1:00:00", "d.sh"]);
    let said = err(&next);
    assert!(
        !next.status.success()
            && said.contains("stays on hold: job 102 is RUNNING only in the accounting, and may"),
        "{said}"
    );
    assert_eq!((calls("release 103"), calls("scancel 103")), (0, 0));
    // Looks a moment apart are one.
    let unsure = || kept()["remote"]["slurm"]["unsure"].take();
    assert_eq!(unsure(), 1);
    for n in ["e.sh", "f.sh"] {
        let more = rig.cli(&["on", "lab", "--submit", "--", "--time=1:00:00", n]);
        assert!(err(&more).contains("stays on hold: job 102 is"), "{more:?}");
        rig.cli(&["attach", &self::id(&more), "--stop"]);
    }
    assert_eq!(
        (unsure(), &kept()["remote"]["progress"]["state"]),
        (json!(1), &json!("running"))
    );
    // The clock there goes on by a minute at each look.
    tool(
        &rig,
        "date",
        "#!/bin/sh\necho x >>~/minutes\necho $(($(/bin/date \"$@\") + 60 * $(wc -l <~/minutes)))\n",
    );
    let lost = rig.cli(&["attach", id, "--every", "1"]);
    fs::remove_file(rig.home.join("far/bin/date")).unwrap();
    assert!(!lost.status.success(), "{lost:?}");
    assert_eq!(kept()["remote"]["progress"]["state"], "lost");
    let why = kept()["remote"]["why"].take();
    let why = why.as_str().unwrap();
    assert!(why.starts_with("RUNNING only in the accounting"), "{why}");
    let more = rig.cli(&["attach", id]);
    assert_eq!(kept()["remote"]["progress"]["state"], "lost", "{more:?}");
    assert!(!err(&more).contains("ran this job again"), "{more:?}");
    // It counts no more, so there is room.
    let next = said.split("`oms attach ").nth(1).unwrap();
    let mut wait = rig.command();
    let wait = wait.args(["attach", next.split('`').next().unwrap(), "--every", "1"]);
    let mut wait = wait.spawn().unwrap();
    // The call is noted before it has done its work on the file that is set next.
    let reason = || rig.read("far/slurm/103").lines().nth(1).map(String::from);
    eventually("it is released", || reason().as_deref() == Some("Priority"));
    assert_eq!(calls("release 103"), 1);
    set(&rig, "103", 1, "COMPLETED");
    assert!(wait.wait().unwrap().success());
    let submissions = || calls("sbatch");
    let before = submissions();
    let job = rig.read("far/slurm/102");
    let submitted = job.lines().nth(7).unwrap();
    set(&rig, "102", 1, "FAILED");
    set(&rig, "102", 5, "3:0");
    set(
        &rig,
        "102",
        8,
        &(submitted.parse::<i64>().unwrap() - 1).to_string(),
    );
    let old = rig.cli(&["attach", id]);
    assert_eq!(kept()["remote"]["progress"]["state"], "lost", "{old:?}");
    set(&rig, "102", 8, "Unknown");
    let unknown = rig.cli(&["attach", id]);
    assert_eq!(kept()["remote"]["progress"]["state"], "lost", "{unknown:?}");
    set(&rig, "102", 8, submitted);
    set(&rig, "102", 6, "/another/job");
    let other = rig.cli(&["attach", id]);
    assert_eq!(kept()["remote"]["progress"]["state"], "lost", "{other:?}");
    set(&rig, "102", 6, job.lines().nth(5).unwrap());
    let found = rig.cli(&["attach", id]);
    assert_eq!(found.status.code(), Some(3), "{found:?}");
    assert!(
        out(&found).ends_with(&format!("[{id}: job 102 on lab: FAILED]\n")),
        "{found:?}"
    );
    assert!(err(&found).contains("now reports the missing result"));
    assert!(!err(&found).contains("ran this job again"));
    assert_eq!(kept()["status"], "failed");
    assert_eq!(kept()["exit_code"], 3);
    assert_eq!(submissions(), before);

    let look = rig.cli(&["machines", "lab"]);
    assert!(
        out(&look)
            .contains("gpu: 3 of 8 a100 GPUs free on 2 nodes, at most 3 on one, limit 1-00:00:00"),
        "{look:?}"
    );
    let off = "out of service: n2 is down (gpu, 4 GPUs)";
    assert!(out(&look).contains(off), "{look:?}");
}

/// A program there that comes before the real one.
fn tool(rig: &Rig, name: &str, text: &str) {
    rig.program(&format!("far/bin/{name}"), text);
}
pub(crate) fn id(o: &Output) -> String {
    let text = err(o);
    // Notes come before the line that names the run.
    let mut words = text
        .lines()
        .filter_map(|l| l.strip_prefix('[')?.split(' ').next());
    let id = words.find(|w| w.starts_with('m') && w.len() > 8);
    id.unwrap().into()
}
fn copies(rig: &Rig, words: &[&str]) -> Vec<Value> {
    let all = rig.json(&[words, &["--machine", "lab"]].concat());
    all["machines"][0]["copies"].as_array().unwrap().clone()
}
/// The copy that a run used.
fn used_by<'a>(copies: &'a [Value], id: &str) -> &'a Value {
    let runs = |c: &&Value| c["runs"].as_array().unwrap().iter().any(|r| r["id"] == id);
    copies
        .iter()
        .find(runs)
        .unwrap_or_else(|| panic!("{id}: {copies:?}"))
}
fn there(copy: &Value) -> bool {
    Path::new(copy["path"].as_str().unwrap()).exists()
}
/// Adds what comes back by itself to the settings.
pub(crate) fn results(rig: &Rig, files: &[&str]) {
    let text = rig.read(".config/oms/config.toml");
    let files = json!(files);
    rig.config(&format!(
        "{text}\n[projects.repo.results]\nfiles = {files}\nmax_mb = 1"
    ));
    rig.put("repo/.gitignore", "out/\n");
}
/// What is known here of the files of a run, by the name of their directory.
fn manifest(rig: &Rig, name: &str) -> Value {
    let text = rig.read(&format!(".local/state/oms/remote/files/{name}.json"));
    let mut all: Value = serde_json::from_str(&text).unwrap();
    all["path"] = json!(rig.home.join(".local/state/oms/remote/files").join(name));
    all
}

#[test]
#[ignore = "moves 800 MiB over fake SSH and verifies all bytes with Git"]
fn checksums_cover_both_sides_of_the_old_limit_and_a_large_resume() {
    let rig = rig();
    let script = "truncate -s 209715199 left; truncate -s 209715201 right; truncate -s 400M large";
    let id = id(&rig.cli(&["on", "lab", "--", script]));
    for name in ["left", "right", "large"] {
        if name == "large" {
            rig.put("far.cut", "10000000");
        }
        let (got, all) = fetched(&rig, &id, &[name]);
        assert!(got.status.success(), "{got:?}");
        assert_eq!(file(&all, name)["level"], "checksum");
        assert_eq!(err(&got).contains("connecting again"), name == "large");
    }
}

#[test]
fn looking_during_collection_backoff_preserves_the_retry_and_honours_a_later_ack() {
    let rig = rig();
    let text = rig.read(".config/oms/config.toml");
    rig.config(&format!(
        "{text}\n[projects.repo.results]\nrequired = ['out/$OMS_RUN/report']"
    ));
    let run = rig.cli(&[
        "on",
        "lab",
        "--",
        "mkdir -p out/$OMS_RUN; echo ok > out/$OMS_RUN/report",
    ]);
    assert!(run.status.success());
    let id = id(&run);
    let receipt = manifest(&rig, &id);
    let path = Path::new(receipt["path"].as_str().unwrap()).join(format!("out/{id}/report"));
    fs::remove_file(&path).unwrap();
    let read = format!(".local/state/oms/remote/{id}.read");
    fs::remove_file(rig.home.join(&read)).unwrap();
    let before = connections(&rig);
    let mut server = rig.serve();
    let mut ask = || {
        server
            .call("machines.status", json!({"cwd": rig.repo}))
            .unwrap()
    };
    let waiting = ask();
    assert_eq!(waiting["work"][0]["id"], id);
    assert!(waiting["again_secs"].as_i64().unwrap() > 0);
    rig.put(&read, "");
    let seen = ask();
    assert_eq!(seen["work"][0]["id"], id);
    assert!(seen["again_secs"].is_null());
    assert!(!path.exists());
    assert_eq!(connections(&rig), before);

    // An overdue SSH retry must not contact the host when an earlier
    // attempt of this project fills the allowance. Its own directory is
    // excluded, but not that of another attempt or its partial download.
    fs::remove_file(rig.home.join(&read)).unwrap();
    let dest = Path::new(receipt["path"].as_str().unwrap());
    let old = dest.with_file_name(format!("{id}-1.part"));
    fs::create_dir(&old).unwrap();
    let fill = old.join("1");
    fs::File::create(&fill).unwrap().set_len(10 << 30).unwrap();
    fs::File::open(dest.with_extension("json"))
        .unwrap()
        .set_modified(std::time::SystemTime::UNIX_EPOCH)
        .unwrap();
    assert!(ask()["again_secs"].is_null());
    assert_eq!(connections(&rig), before);
    assert!(!path.exists());
    fs::remove_file(&fill).unwrap();
    // A due retry is not authority for an artifacts_verified schedule to
    // download the old report after just this project's rules changed.
    let original = rig.read(".config/oms/config.toml");
    let mut watcher = rig.serve();
    for p in [
        json!({"session":"s","cwd":rig.repo,"after_run":id,"after_condition":"artifacts_verified","remind":"read"}),
        json!({"session":"s","cwd":rig.repo,"watch":"quota:codex","remind":"quota"}),
    ] {
        watcher.call("schedule.set", p).unwrap();
    }
    rig.config(&original.replace("/report", "/another"));
    watcher
        .call("schedule.list", json!({"session":"s","cwd":rig.repo}))
        .unwrap();
    eventually("the same pass checked its local watch", || {
        rig.schedules()[1]["sample"]["checked"].is_number()
    });
    assert_eq!(rig.schedules()[0]["fires"], 0);
    assert_eq!(connections(&rig), before);
    assert!(!path.exists());
    drop(watcher);
    rig.config(&original);

    // Revoke the results rule while another core has the run lock but
    // cannot yet acquire the project lock. Do not log a transfer attempt.
    let key = oms_core::cache::name("project", &[receipt["project"].as_str().unwrap()]);
    let lock = fs::File::open(dest.with_file_name(format!("{key}.lock"))).unwrap();
    lock.lock().unwrap();
    let mut blocked = rig.serve();
    let request = blocked.send("machines.status", json!({"cwd":rig.repo}));
    eventually("collection waits for the project lock", || {
        fs::File::open(dest.with_extension("lock"))
            .is_ok_and(|f| matches!(f.try_lock(), Err(fs::TryLockError::WouldBlock)))
    });
    rig.config(&text);
    drop(lock);
    assert!(blocked.reply(request.into()).get("result").is_some());
    assert_eq!(connections(&rig), before);
    assert!(!path.exists());
    rig.config(&original);
    let _ = ask();
    assert_eq!(fs::read_to_string(&path).unwrap(), "ok\n");
    assert_eq!(connections(&rig), before + 1);
    let done = connections(&rig);
    assert!(ask()["again_secs"].is_null());
    assert_eq!(connections(&rig), done);
}

const AWAY: &str = "ssh: connect to host lab.invalid port 22: Connection timed out";

const REPORT: &str = "mkdir -p out/$OMS_RUN; echo ok > out/$OMS_RUN/report";
/// Has each run bring a report, and what else is in `out`.
fn reports(rig: &Rig) {
    let text = rig.read(".config/oms/config.toml");
    rig.config(&format!(
        "{text}\n[projects.repo.results]\nfiles = ['out/*.json']\nrequired = ['out/$OMS_RUN/report']"
    ));
}
/// Runs a script whose results do not come, as its machine goes away right after it.
fn owing(rig: &Rig, script: &str) -> String {
    let script = format!("{script}; echo '{AWAY}' > ~/../far.fail");
    let done = rig.cli(&["on", "lab", "--", &script]);
    assert!(done.status.success(), "{done:?}");
    fs::remove_file(rig.home.join("far.fail")).unwrap();
    id(&done)
}
/// When the results of a run were last tried.
fn tried(rig: &Rig, id: &str) -> std::time::SystemTime {
    let file = format!(".local/state/oms/remote/files/{id}.json");
    fs::metadata(rig.home.join(file))
        .unwrap()
        .modified()
        .unwrap()
}
/// As if that were so many seconds ago.
fn tried_ago(rig: &Rig, id: &str, secs: u64) {
    let file = format!(".local/state/oms/remote/files/{id}.json");
    let at = std::time::SystemTime::now() - std::time::Duration::from_secs(secs);
    let file = fs::File::open(rig.home.join(file)).unwrap();
    file.set_modified(at).unwrap();
}
/// As if a run had been seen to end so many seconds earlier.
fn ended_ago(rig: &Rig, id: &str, secs: i64) {
    let mut run = run(rig, id);
    let at = run["remote"]["seen_at"].as_i64().unwrap();
    run["remote"]["seen_at"] = json!(at - secs);
    rig.put(
        &format!(".local/state/oms/runs/{id}/run.json"),
        &run.to_string(),
    );
}
/// Ends the pause after a machine did not answer.
fn pause_over(rig: &Rig) {
    let _ = fs::remove_dir_all(rig.home.join(".local/state/oms/cache"));
}

#[test]
fn a_machine_that_is_away_is_asked_once_for_all_that_it_owes() {
    let rig = rig();
    reports(&rig);
    let owed =
        [1, 2, 3].map(|n| owing(&rig, &format!("{REPORT}; echo {n} >> out/$OMS_RUN/report")));
    let overdue = || owed.iter().for_each(|id| tried_ago(&rig, id, 900));
    let status = |server: &mut crate::rig::Client| {
        let ask = json!({"cwd": rig.repo, "refresh": true});
        server.call("machines.status", ask).unwrap()["again_secs"].as_i64()
    };
    overdue();
    let times = || [0, 1, 2].map(|i| tried(&rig, &owed[i]));
    let before = (connections(&rig), times());
    rig.put("far.fail", AWAY);
    let mut server = rig.serve();
    // One of them learns that nobody answers, and that is no try of any.
    for _ in 0..2 {
        let again = status(&mut server).unwrap();
        assert!((1..=72).contains(&again), "{again}");
        assert_eq!((connections(&rig), times()), (before.0 + 1, before.1));
    }
    for id in &owed {
        assert_eq!(run(&rig, id)["status"], "succeeded");
        assert_eq!(manifest(&rig, id)["collected"], "partial");
    }
    // What a schedule waits for keeps to the same pause.
    let after = json!({"session": "s", "cwd": rig.repo, "after_run": owed[0],
        "after_condition": "artifacts_verified", "remind": "read"});
    server.call("schedule.set", after).unwrap();
    drop(server);
    for _ in 0..3 {
        assert!(rig.cli(&["schedule", "tick"]).status.success());
    }
    assert_eq!(connections(&rig), before.0 + 1);
    // Once the pause is over it is asked, and only once again.
    pause_over(&rig);
    for _ in 0..3 {
        assert!(rig.cli(&["schedule", "tick"]).status.success());
    }
    assert_eq!((connections(&rig), times()), (before.0 + 2, before.1));

    // A login that was refused is tried again after an hour, whatever the pause.
    pause_over(&rig);
    rig.put("far.fail", "me@lab.invalid: Permission denied (publickey).");
    let mut server = rig.serve();
    status(&mut server);
    assert_eq!(connections(&rig), before.0 + 3);
    pause_over(&rig);
    let again = status(&mut server).unwrap();
    assert!((3500..=3600).contains(&again), "{again}");
    assert_eq!(connections(&rig), before.0 + 3);
    let last = ".local/state/oms/machines/lab";
    let mut met: Value = serde_json::from_str(&rig.read(last)).unwrap();
    met["at"] = json!(met["at"].as_i64().unwrap() - 3600);
    rig.put(last, &met.to_string());
    status(&mut server);
    assert_eq!((connections(&rig), times()), (before.0 + 4, before.1));

    // It is back. What cannot be written here says nothing about the machine: the
    // others come, and that try counts, once.
    fs::remove_file(rig.home.join("far.fail")).unwrap();
    fs::remove_file(rig.home.join(last)).unwrap();
    pause_over(&rig);
    let files = rig.home.join(".local/state/oms/remote/files");
    let blocked = files.join(format!("{}.part", owed[1]));
    fs::write(&blocked, "").unwrap();
    status(&mut server);
    for (id, state) in owed.iter().zip(["complete", "partial", "complete"]) {
        let all = manifest(&rig, id);
        assert_eq!(
            (&all["collected"], &all["tries"]),
            (&json!(state), &json!(1))
        );
    }
    assert_eq!(connections(&rig), before.0 + 7);
    fs::remove_file(&blocked).unwrap();
    tried_ago(&rig, &owed[1], 301);
    status(&mut server);
    assert_eq!(
        came(
            &manifest(&rig, &owed[1]),
            &format!("out/{}/report", owed[1])
        ),
        "ok\n2\n"
    );
    drop(server);
    assert!(rig.cli(&["schedule", "tick"]).status.success());
    assert_eq!(rig.schedules()[0]["fires"], 1);
}

#[test]
fn results_are_tried_for_a_month_and_given_up_after_nine_answers() {
    let rig = rig();
    reports(&rig);
    const DAY: i64 = 86_400;
    let mut server = rig.serve();
    let mut status = || {
        let ask = json!({"cwd": rig.repo});
        server.call("machines.status", ask).unwrap()["again_secs"].as_i64()
    };
    let state = |id: &str| {
        let all = manifest(&rig, id);
        (all["collected"].clone(), all["tries"].clone())
    };
    let file = |id: &str| format!(".local/state/oms/remote/files/{id}.json");
    let edit = |id: &str, name: &str, value: Value| {
        let mut all: Value = serde_json::from_str(&rig.read(&file(id))).unwrap();
        all[name] = value;
        if all[name].is_null() {
            all.as_object_mut().unwrap().remove(name);
        }
        rig.put(&file(id), &all.to_string());
    };

    // This computer was off for days: what was never tried comes, and what nobody
    // answered is due five minutes after that, however long ago the run ended.
    let one = owing(&rig, REPORT);
    ended_ago(&rig, &one, 3 * DAY);
    fs::remove_file(rig.home.join(file(&one))).unwrap();
    status();
    assert_eq!(state(&one), (json!("complete"), json!(1)));
    let two = owing(&rig, REPORT);
    assert_eq!(state(&two), (json!("partial"), json!(0)));
    ended_ago(&rig, &two, 3 * DAY);
    tried_ago(&rig, &two, 200);
    let before = connections(&rig);
    assert!(status().is_some_and(|s| (1..=100).contains(&s)));
    assert_eq!(connections(&rig), before);
    tried_ago(&rig, &two, 301);
    status();
    assert_eq!(state(&two), (json!("complete"), json!(1)));

    // One whose report is not there: each answer counts, and each wait is twice the last.
    // A connection that breaks and is taken up again is one try.
    let three = "mkdir out; echo 1 > out/r.json; echo 1500 > ~/../far.cut";
    let three = id(&rig.cli(&["on", "lab", "--", three]));
    assert!(!rig.home.join("far.cut").exists());
    assert_eq!(state(&three), (json!("partial"), json!(1)));
    for (wait, tries) in [(300, 1), (600, 2), (1200, 3)] {
        let before = connections(&rig);
        tried_ago(&rig, &three, wait - 20);
        assert!(status().is_some_and(|s| (1..=21).contains(&s)));
        assert_eq!(connections(&rig), before);
        tried_ago(&rig, &three, wait + 1);
        status();
        assert_eq!(connections(&rig), before + 1);
        assert_eq!(state(&three), (json!("partial"), json!(tries + 1)));
    }
    // What fails here, before anybody was asked, counts too.
    let key = oms_core::cache::name(
        "project",
        &[manifest(&rig, &three)["project"].as_str().unwrap()],
    );
    let lock = rig.home.join(".local/state/oms/remote/files");
    let lock = fs::File::open(lock.join(format!("{key}.lock"))).unwrap();
    lock.lock().unwrap();
    tried_ago(&rig, &three, 2401);
    let before = connections(&rig);
    status();
    eventually("the try was counted", || state(&three).1 == 5);
    drop(lock);
    assert_eq!(connections(&rig), before);

    // After the ninth nobody tries by himself, until the user follows it again.
    let quiet = |status: &mut dyn FnMut() -> Option<i64>, id: &str| {
        tried_ago(&rig, id, 40 * DAY as u64);
        let before = (connections(&rig), rig.read(&file(id)));
        assert_eq!(status(), None);
        assert_eq!((connections(&rig), rig.read(&file(id))), before);
    };
    edit(&three, "tries", json!(9));
    quiet(&mut status, &three);
    rig.cli(&["attach", &three]);
    assert_eq!(state(&three), (json!("partial"), json!(1)));
    // An earlier version counted nothing, and gave up after a day.
    edit(&three, "tries", Value::Null);
    ended_ago(&rig, &three, 2 * DAY);
    quiet(&mut status, &three);
    edit(&three, "tries", json!(1));
    ended_ago(&rig, &three, 29 * DAY);
    quiet(&mut status, &three);
    // What lies there is of another run, and stays as it is.
    ended_ago(&rig, &three, -29 * DAY);
    edit(&three, "run", json!("m0"));
    quiet(&mut status, &three);

    let path = format!("out/{one}/report");
    let (got, all) = fetched(&rig, &one, &[&path]);
    assert!(got.status.success() && all["tries"].is_null(), "{all}");
}

/// What a run was started for: its host, its root, and a digest of the rules.
fn grant(rig: &Rig, id: &str) -> Value {
    serde_json::from_str(&rig.read(&format!(".local/state/oms/remote/{id}.follow"))).unwrap()
}

#[test]
fn a_machine_name_that_means_another_place_settles_no_run() {
    let rig = rig();
    let plain = rig.read(".config/oms/config.toml");
    cluster(&rig);
    let config = rig.read(".config/oms/config.toml");
    slurm_in(&rig, "far-new");
    let sent = rig.cli(&["on", "lab", "--submit", "--", "--time=1:00:00", "job.sh"]);
    let job = id(&sent);
    set(&rig, "101", 1, "RUNNING");
    let kept = rig.read(&format!(".local/state/oms/remote/{job}.follow"));
    let state = |id: &str| run(&rig, id)["status"].clone();
    // Each refuses before it connects, and says what to restore.
    let refused = |id: &str, words: &[&str], text: &str| {
        let before = connections(&rig);
        let no = rig.cli(&[&["attach", id], words].concat());
        assert!(!no.status.success() && err(&no).contains(text), "{no:?}");
        assert_eq!(connections(&rig), before);
    };
    for (line, text) in [
        (
            "host = 'new'",
            "started on lab (root ~), and lab means new (root ~) now",
        ),
        (
            "root = '/else'",
            "started on lab (root ~), and lab means lab (root /else) now",
        ),
    ] {
        rig.config(&config.replacen("[machines.lab]", &format!("[machines.lab]\n{line}"), 1));
        // Another core, which knows no other settings. The new cluster does not have the
        // job, and would say so as often as it takes to believe it.
        let before = connections(&rig);
        let mut server = rig.serve();
        for _ in 0..3 {
            pause_over(&rig);
            let ask = json!({"cwd": rig.repo, "refresh": true});
            let shown = server.call("machines.status", ask).unwrap();
            assert_eq!(shown["work"][0]["saved_only"], true, "{shown}");
        }
        let wait = json!({"id": job, "timeout_secs": 1, "until": "change"});
        let no = server.call("agent.wait", wait).unwrap_err();
        assert!(no.to_string().contains(text), "{no}");
        assert_eq!(connections(&rig), before);
        for words in [&["--every", "1"][..], &["--stop"], &["--get", "x"]] {
            refused(&job, words, text);
        }
        assert_eq!(state(&job), "running");
    }
    assert_eq!(
        rig.read(&format!(".local/state/oms/remote/{job}.follow")),
        kept
    );
    rig.config(&config);
    set(&rig, "101", 1, "COMPLETED");
    let done = rig.cli(&["attach", &job, "--every", "1"]);
    assert!(done.status.success(), "{done:?}");
    assert_eq!(state(&job), "succeeded");

    // A command whose start nobody heard of: elsewhere it would be made to be one that
    // never began.
    rig.config(&plain);
    rig.put("far.cut", "40");
    let mut dying = rig.command();
    dying.args([
        "on",
        "lab",
        "--",
        "echo x >>~/times; until [ -e ~/go ]; do sleep 0.1; done",
    ]);
    let mut dying = dying.spawn().unwrap();
    eventually("it runs", || rig.read("far/times") == "x\n");
    dying.kill().unwrap();
    dying.wait().unwrap();
    let all = rig.json(&["machines"]);
    let command = all["running"][0]["id"].as_str().unwrap();
    assert_eq!(state(command), "starting");
    rig.config(&plain.replace("lab.invalid", "new"));
    let text = "started on lab.invalid (root ~), and lab means new (root ~) now";
    refused(command, &[], text);
    assert_eq!(state(command), "starting");
    assert!(!rig.home.join("far-new/.oms").exists());
    rig.config(&plain);
    rig.put("far/go", "");
    assert!(rig.cli(&["attach", command]).status.success());
    assert_eq!(rig.read("far/times"), "x\n");
}

#[test]
fn what_a_run_was_started_for_is_kept_until_the_user_follows_it_elsewhere() {
    let rig = rig();
    reports(&rig);
    let config = rig.read(".config/oms/config.toml");
    let two = "echo 1 > ~/two; until [ -e ~/go ]; do sleep 0.1; done";
    let mut on = rig.command();
    on.args(["on", "lab", "--", two]);
    let mut on = on.spawn().unwrap();
    eventually("it runs", || rig.home.join("far/two").exists());
    let live = rig.json(&["machines"])["running"][0]["id"].clone();
    let live = live.as_str().unwrap();
    let mut first = grant(&rig, live);
    assert_eq!(
        (&first["host"], &first["root"]),
        (&json!("lab.invalid"), &json!("~"))
    );
    let path = rig
        .home
        .join(format!(".local/state/oms/remote/{live}.follow"));
    let meta = || {
        use std::os::unix::fs::MetadataExt;
        let meta = path.metadata().unwrap();
        (meta.mode() & 0o777, meta.ino())
    };
    let made = meta();
    assert_eq!(made.0, 0o600);
    on.kill().unwrap();
    on.wait().unwrap();
    // What changes nothing about following it leaves the file as it is. Other rules are
    // taken over by whoever follows the run under them.
    let attach = |id: &str| {
        let mut attach = rig.command();
        attach.args(["attach", id]);
        let before = connections(&rig);
        let mut attach = attach.spawn().unwrap();
        eventually("it connects", || connections(&rig) > before);
        attach.kill().unwrap();
        attach.wait().unwrap();
    };
    rig.config(&config.replace("setup =", "notes = 'new'\nuntil = '2020-01-01'\nsetup ="));
    attach(live);
    assert_eq!(meta(), made);
    rig.config(&config.replace("*.json", "*.csv"));
    attach(live);
    let second = grant(&rig, live);
    assert_eq!(
        (&second["host"], &second["root"]),
        (&first["host"], &first["root"])
    );
    assert_ne!(second["policy"], first["policy"]);
    assert_ne!(meta().1, made.1);
    // One of an earlier version has none, and is followed as before.
    fs::remove_file(&path).unwrap();
    rig.config(&config);
    attach(live);
    // Where it was started nobody can say any more.
    let cwd = first.as_object_mut().unwrap().remove("cwd");
    assert_eq!(cwd, Some(json!(rig.repo)));
    assert_eq!(grant(&rig, live), first);
    rig.put("far/go", "");

    // One that has ended and owes something is not asked for at the new place, until the
    // user follows it there. It is the same machine by another name.
    let ended = id(&rig.cli(&["on", "lab", "--", "true"]));
    assert_eq!(manifest(&rig, &ended)["collected"], "partial");
    let whole = id(&rig.cli(&["on", "lab", "--", REPORT]));
    assert_eq!(manifest(&rig, &whole)["collected"], "complete");
    assert!(rig.cli(&["attach", live]).status.code().is_some());
    symlink(rig.home.join("far"), rig.home.join("far-new")).unwrap();
    rig.config(&config.replace("lab.invalid", "new"));
    let mut server = rig.serve();
    let mut status = || {
        tried_ago(&rig, &ended, 301);
        let before = connections(&rig);
        let shown = server
            .call("machines.status", json!({"cwd": rig.repo}))
            .unwrap();
        let saved = |id: &str| {
            let work = shown["work"].as_array().unwrap();
            let row = work.iter().find(|r| r["id"] == id).unwrap();
            row["saved_only"] == true
        };
        (connections(&rig) - before, saved(&ended), saved(&whole))
    };
    // One that owes nothing is not asked for, so its place no longer matters.
    assert_eq!(status(), (0, true, false));
    let followed = rig.cli(&["attach", &ended]);
    assert!(followed.status.success(), "{followed:?}");
    assert_eq!(grant(&rig, &ended)["host"], "new");
    assert_eq!(status(), (1, false, false));

    // It goes with the record. Where it cannot be written, the run goes on all the same.
    assert!(rig.cli(&["attach", &ended, "--forget"]).status.success());
    let file = |id: &str| format!(".local/state/oms/remote/{id}.follow");
    assert!(!rig.home.join(file(&ended)).exists());
    let digest = oms_core::types::Instruction::digest("remote/request/key");
    let next = format!("m{digest}");
    fs::create_dir(rig.home.join(file(&next))).unwrap();
    let words = ["on", "lab", "--request-id", "key", "--", REPORT];
    let done = rig.cli(&words);
    assert!(done.status.success(), "{done:?}");
    let note = format!("nobody follows {next} once OMS ends: ");
    assert!(err(&done).contains(&note), "{done:?}");
}

/// One tick of the timer, and how many connections it made.
fn tick(rig: &Rig) -> usize {
    let before = connections(rig);
    let done = rig.cli(&["schedule", "tick"]);
    assert!(done.status.success(), "{done:?}");
    connections(rig) - before
}
/// What `oms schedule` says is followed: in how many seconds it is asked for, and why not.
fn followed(rig: &Rig, id: &str) -> Option<(Option<i64>, String)> {
    let all = rig.json(&["schedule"])["remote"].take();
    let one = all.as_array().unwrap().iter().find(|f| f["id"] == id)?;
    let why = one["why"].as_str().unwrap_or_default().to_string();
    Some((one["next_secs"].as_i64(), why))
}
/// How often a timer was asked for, and whether it runs.
fn timer(rig: &Rig) -> (usize, bool) {
    let asked = rig.read("calls").matches("systemd-run ").count();
    (asked, rig.home.join("timer.active").exists())
}
/// Starts a command there whose client is still following it.
fn following(rig: &Rig, script: &str) -> (std::process::Child, String) {
    let known = |all: &Value| {
        let mut all = all["running"].as_array().unwrap().clone();
        all.retain(|r| r["progress"]["state"] == "running" && r["command"] == script);
        all.first().map(|r| r["id"].as_str().unwrap().to_string())
    };
    let mut on = rig.command();
    let on = on.args(["on", "lab", "--", script]).spawn().unwrap();
    let mut id = None;
    eventually("it runs", || {
        id = known(&rig.json(&["machines"]));
        id.is_some()
    });
    (on, id.unwrap())
}
/// The same, and the client is killed.
fn left(rig: &Rig, script: &str) -> String {
    let (mut on, id) = following(rig, script);
    on.kill().unwrap();
    on.wait().unwrap();
    id
}
const GO: &str = "echo x >> ~/starts; until [ -e ~/go ]; do sleep 0.1; done";

/// As if a Pi session ran every command from here on.
fn in_session(rig: &mut Rig, session: &str) {
    rig.env.push(("PI_SESSION_ID".into(), session.into()));
    let file = format!("/sessions/{session}.jsonl");
    rig.env.push(("PI_SESSION_FILE".into(), file));
}
/// What a core of that session tells it now of a remote run, if anything new.
fn told(rig: &Rig, core: &mut crate::rig::Client, session: &str) -> Option<Value> {
    told_in(&rig.repo, core, session)
}
fn told_in(cwd: &Path, core: &mut crate::rig::Client, session: &str) -> Option<Value> {
    core.notices.clear();
    let here = json!({"session": session, "cwd": cwd});
    core.call("schedule.list", here).unwrap();
    core.drain(std::time::Duration::from_millis(700));
    let mut all = core.notices.iter();
    let one = all.find(|n| n["method"] == "schedule.fired")?;
    assert!(
        all.all(|n| n["method"] != "schedule.fired"),
        "one at a time"
    );
    Some(one["params"].clone())
}

#[test]
fn the_session_that_submitted_a_job_is_told_once_how_it_ended() {
    let mut rig = rig();
    cluster(&rig);
    in_session(&mut rig, "s1");
    let rig = rig;
    let submit = |change: &dyn Fn(&mut std::process::Command)| {
        let mut on = rig.command();
        on.args(["on", "lab", "--submit", "--again", "--request-id"]);
        let key = connections(&rig).to_string();
        on.args([&key, "--", "--time=1:00:00", "job.sh"]);
        change(&mut on);
        let sent = on.output().unwrap();
        assert!(sent.status.success(), "{sent:?}");
        (id(&sent), out(&sent), on)
    };
    let mark = |id: &str| rig.home.join(format!(".local/state/oms/remote/{id}.tell"));
    let see = |id: &str| {
        eventually("a tick sees its end", || {
            pause_over(&rig);
            tick(&rig);
            run(&rig, id)["status"] != "running"
        })
    };
    let read = |core: &mut crate::rig::Client, news: &Value| {
        let fire = &news["fire"];
        let done = json!({"id": fire["run"], "op": "delivered", "due": fire["due"]});
        core.call("schedule.set", done).unwrap();
    };
    let mut core = rig.serve();

    // From a terminal, or in a session that Pi does not save, there is nobody to tell.
    let same = |_: &mut std::process::Command| {};
    let (first, text, _) = submit(&same);
    assert!(
        text.contains("this Pi session is told of its end"),
        "{text}"
    );
    for name in ["PI_SESSION_ID", "PI_SESSION_FILE"] {
        let (other, text, _) = submit(&|on| _ = on.env_remove(name));
        assert!(text.contains("` waits for its end"), "{text}");
        assert_eq!(
            (mark(&first).exists(), mark(&other).exists()),
            (true, false)
        );
    }
    assert!(told(&rig, &mut core, "s1").is_none());
    // Who waits elsewhere does not take the news away, nor who was killed as he waited.
    let mut wait = rig.command();
    wait.args(["attach", &first, "--every", "1"]);
    let mut killed = wait.spawn().unwrap();
    let queue = || run(&rig, &first)["remote"]["slurm"]["rows"][0]["reason"] == "Priority";
    eventually("it waits", queue);
    killed.kill().unwrap();
    killed.wait().unwrap();
    set(&rig, "101", 1, "COMPLETED");
    let seen = wait.env_remove("PI_SESSION_ID").output().unwrap();
    assert!(out(&seen).contains("COMPLETED"), "{seen:?}");
    let news = told(&rig, &mut core, "s1").unwrap();
    assert_eq!(
        (&news["fire"]["run"], &news["fire"]["status"]),
        (&json!(first), &json!("succeeded"))
    );
    assert_eq!(news["schedule"]["do"]["text"], "lab: --time=1:00:00 job.sh");
    read(&mut core, &news);
    assert!(!mark(&first).exists());

    // One that a client of this session saw end, or its repeated request, is no news.
    let (second, _, mut again) = submit(&same);
    let (third, ..) = submit(&same);
    set(&rig, "104", 1, "COMPLETED");
    set(&rig, "105", 1, "FAILED");
    assert_eq!(
        (mark(&second).exists(), mark(&third).exists()),
        (true, true)
    );
    see(&second);
    assert!(again.output().unwrap().status.success());
    let seen = rig.cli(&["attach", &third]);
    assert!(out(&seen).contains("FAILED"), "{seen:?}");
    assert_eq!(
        (mark(&second).exists(), mark(&third).exists()),
        (false, false)
    );
    assert!(told(&rig, &mut core, "s1").is_none());

    // A cancel that nobody here asked for is as unexpected as a failure.
    let (by_admin, ..) = submit(&same);
    set(&rig, "106", 1, "CANCELLED");
    see(&by_admin);
    let news = told(&rig, &mut core, "s1").unwrap();
    assert_eq!(
        (&news["fire"]["run"], &news["fire"]["status"]),
        (&json!(by_admin), &json!("failed"))
    );
    read(&mut core, &news);
    assert_eq!(
        news["fire"]["note"],
        "CANCELLED, and OMS knows of no stop by its user\nIt ran for 5 s."
    );
    // Also when the connection broke before Slurm could say that it took the user's own.
    for cut in [false, true] {
        let (by_user, ..) = submit(&same);
        if cut {
            rig.put("far.cut", "5 1");
        }
        let stop = rig.cli(&["attach", &by_user, "--stop"]);
        assert_eq!(
            err(&stop).contains("may have been stopped"),
            cut,
            "{stop:?}"
        );
        see(&by_user);
        let news = told(&rig, &mut core, "s1").unwrap();
        assert_eq!(
            (&news["fire"]["run"], &news["fire"]["status"]),
            (&json!(by_user), &json!("cancelled"))
        );
        // Its ID alone is no receipt.
        let bare = json!({"id": by_user, "op": "delivered"});
        assert!(core.call("schedule.set", bare).is_err());
        assert!(mark(&by_user).exists());
        read(&mut core, &news);
    }

    // The session that goes on with the work is told instead.
    let (taken, ..) = submit(&same);
    let take = json!({"id": taken, "op": {"take": "s2"}});
    core.call("schedule.set", take).unwrap();
    set(&rig, "109", 1, "TIMEOUT");
    see(&taken);
    assert!(told(&rig, &mut core, "s1").is_none());
    let news = told(&rig, &mut core, "s2").unwrap();
    assert_eq!(
        (&news["fire"]["run"], &news["fire"]["status"]),
        (&json!(taken), &json!("failed"))
    );
    // A client of the session that waits for the end tells it, and nobody else beside it.
    let (last, ..) = submit(&same);
    let mut wait = rig.command();
    wait.args(["attach", &last, "--every", "1"]);
    let wait = wait.stdout(std::process::Stdio::piped());
    let wait = wait.stderr(std::process::Stdio::null()).spawn().unwrap();
    eventually("it waits", || {
        run(&rig, &last)["remote"]["slurm"]["rows"][0]["reason"] == "Priority"
    });
    assert!(mark(&last).exists());
    set(&rig, "110", 1, "COMPLETED");
    let seen = wait.wait_with_output().unwrap();
    assert!(out(&seen).contains("COMPLETED"), "{seen:?}");
    assert!(!mark(&last).exists());
    assert!(told(&rig, &mut core, "s1").is_none());
    // The same of a command, whose first client was killed.
    let (mut on, command) = following(&rig, GO);
    on.kill().unwrap();
    on.wait().unwrap();
    assert!(mark(&command).exists());
    rig.put("far/go", "");
    assert!(rig.cli(&["attach", &command]).status.success());
    assert!(!mark(&command).exists());
    // Nothing is promised of one that nobody asks for.
    let (_, text, mut again) = submit(&same);
    assert!(text.contains("is told of its end"), "{text}");
    let follow = mark(&id(&again.output().unwrap())).with_extension("follow");
    fs::remove_file(follow).unwrap();
    let text = out(&again.output().unwrap());
    assert!(text.contains("` waits for its end"), "{text}");
    // Nor is anybody told of one that is given up.
    assert!(mark(&taken).exists());
    assert!(rig.cli(&["attach", &taken, "--forget"]).status.success());
    assert!(!mark(&taken).exists());
    assert!(rig.model_calls().is_empty());
}

#[test]
fn a_run_settles_and_its_results_come_with_nobody_there() {
    let mut rig = rig();
    in_session(&mut rig, "s1");
    reports(&rig);
    let (mut on, id) = following(&rig, &format!("{GO}; {REPORT}"));
    let state = || run(&rig, &id)["status"].clone();
    // A client that is still there arms the timer, as it may be killed later.
    assert_eq!(timer(&rig), (0, false));
    eventually("the timer is armed", || timer(&rig).1);
    // While it follows the run nobody else need look, and the timer stays.
    pause_over(&rig);
    assert_eq!((tick(&rig), tick(&rig)), (0, 0));
    assert_eq!(
        followed(&rig, &id).unwrap(),
        (Some(120), "a client follows it".into())
    );
    on.kill().unwrap();
    on.wait().unwrap();
    assert_eq!((tick(&rig), state()), (1, json!("running")));
    // The same answer does for two minutes.
    assert_eq!(tick(&rig), 0);
    assert!(followed(&rig, &id).unwrap().0.unwrap() > 60);
    // Where no answer can be kept, as on a full disk, each tick would ask anew.
    let cache = rig.home.join(".local/state/oms/cache");
    for file in fs::read_dir(&cache).unwrap().map(|f| f.unwrap().path()) {
        if file.extension().is_some_and(|e| e == "json") {
            fs::remove_file(file).unwrap();
        }
    }
    let mode = |mode| {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&cache, fs::Permissions::from_mode(mode)).unwrap();
    };
    mode(0o500);
    assert_eq!((tick(&rig), tick(&rig)), (0, 0));
    mode(0o700);
    assert_eq!((tick(&rig), tick(&rig)), (1, 0));
    rig.put("far/go", "");
    eventually("a tick sees its end", || {
        pause_over(&rig);
        assert_eq!(tick(&rig), 1);
        state() == "succeeded"
    });
    // Its own client may be just fetching what it left, for a minute.
    assert_eq!(tick(&rig), 0);
    assert_eq!(timer(&rig), (1, true));
    // Its session is told once they are here: only that one, by one core of the two, also
    // where it is open in two directories. Those that never come do not keep it for ever.
    let mark = rig.home.join(format!(".local/state/oms/remote/{id}.tell"));
    ended_ago(&rig, &id, 601);
    let mut late = rig.serve();
    let news = told(&rig, &mut late, "s1").unwrap();
    let note = news["fire"]["note"].as_str().unwrap();
    assert!(
        note.starts_with("It ran for ") && note.ends_with(" s."),
        "{note}"
    );
    // That core has gone over to another session.
    assert!(told(&rig, &mut late, "s2").is_none());
    ended_ago(&rig, &id, -601);
    let (mut second, mut first) = (rig.serve(), rig.serve());
    assert!(told(&rig, &mut second, "s1").is_none());
    assert!(mark.exists());
    ended_ago(&rig, &id, 61);
    assert_eq!(tick(&rig), 1);
    let all = manifest(&rig, &id);
    let path = format!("out/{id}/report");
    assert_eq!(
        (&all["collected"], &all["tries"]),
        (&json!("complete"), &json!(1))
    );
    assert_eq!(file(&all, &path)["level"], "checksum");
    assert_eq!(came(&all, &path), "ok\n");
    assert_eq!(run(&rig, &id)["exit_code"], 0);
    let next = told(&rig, &mut second, "s1").unwrap();
    assert!(told_in(&rig.home, &mut first, "s1").is_none());
    let (schedule, fire) = (&next["schedule"], &next["fire"]);
    assert_eq!((&schedule["id"], &fire["run"]), (&json!(id), &json!(id)));
    assert_eq!(fire["status"], "succeeded");
    let note = fire["note"].as_str().unwrap();
    assert!(note.contains("\nresults: in "), "{note}");
    assert!(told(&rig, &mut second, "s1").is_none(), "once");
    // Pi died before it kept that, so the next one is told.
    drop(second);
    let again = told_in(&rig.home, &mut first, "s1").unwrap();
    assert_eq!(&again["fire"], fire);
    let read = json!({"id": id, "op": "delivered", "due": fire["due"]});
    first.call("schedule.set", read).unwrap();
    drop(first);
    assert!(told(&rig, &mut rig.serve(), "s1").is_none());
    assert!(!mark.exists());
    // Nothing is left to do, so nothing stays behind.
    assert_eq!(timer(&rig), (1, false));
    assert_eq!(followed(&rig, &id), None);
    assert!(
        !rig.home
            .join(format!(".local/state/oms/remote/{id}.follow"))
            .exists()
    );
    assert_eq!(tick(&rig), 0);
    assert_eq!(rig.read("far/starts"), "x\n");
    assert!(rig.model_calls().is_empty());
}

#[test]
fn one_look_serves_every_project_and_each_gets_its_own_results() {
    let rig = rig();
    cluster(&rig);
    results(&rig, &["out/*.json"]);
    // Another repository of the same name.
    let other = rig.home.join("other/repo");
    fs::create_dir_all(rig.home.join("other")).unwrap();
    let mut copy = std::process::Command::new("cp");
    let copy = copy.arg("-r").arg(&rig.repo).arg(&other).status();
    assert!(copy.unwrap().success());
    let sent = [&rig.repo, &other].map(|dir| {
        let mut on = rig.command();
        on.args(["on", "lab", "--submit", "--", "--time=1:00:00", "job.sh"]);
        let sent = on.current_dir(dir).output().unwrap();
        assert!(sent.status.success(), "{sent:?}");
        id(&sent)
    });
    // A submission arms the timer as its client ends, once for both.
    assert_eq!(timer(&rig), (1, true));
    let kept = [0, 1].map(|n| {
        let run = run(&rig, &sent[n]);
        let dir = Path::new(run["remote"]["directory"].as_str().unwrap()).join("out");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("r.json"), format!("{n}")).unwrap();
        let job = run["remote"]["slurm"]["job"].as_str().unwrap();
        set(&rig, job, 1, "COMPLETED");
        let at = rig.read(&format!("far/slurm/{job}"));
        format!("{}-{}", sent[n], at.lines().nth(7).unwrap())
    });
    assert_ne!(
        run(&rig, &sent[0])["remote"]["place"],
        run(&rig, &sent[1])["remote"]["place"]
    );
    // They are away: that is one connection and says nothing about the jobs.
    let later = || {
        pause_over(&rig);
        std::thread::sleep(std::time::Duration::from_millis(1100));
    };
    later();
    rig.put("far.fail", AWAY);
    assert_eq!((tick(&rig), tick(&rig)), (1, 0));
    for id in &sent {
        assert_eq!(run(&rig, id)["status"], "running");
        let (next, why) = followed(&rig, id).unwrap();
        assert!(
            (1..=72).contains(&next.unwrap()) && why.contains("timed out"),
            "{why}"
        );
    }
    assert!(timer(&rig).1);
    fs::remove_file(rig.home.join("far.fail")).unwrap();
    later();
    // One look for both, then of each whether Slurm ran it again, and its files.
    assert_eq!(tick(&rig), 5);
    for (n, kept) in kept.iter().enumerate() {
        let all = manifest(&rig, kept);
        assert_eq!(all["collected"], "complete", "{all}");
        assert_eq!(came(&all, "out/r.json"), n.to_string());
        assert_eq!(run(&rig, &sent[n])["status"], "succeeded");
    }
    assert_eq!(timer(&rig), (1, false));

    // A schedule that asks Slurm once more about one that ended keeps to the same pause.
    let mut server = rig.serve();
    let after = json!({"session": "s", "cwd": rig.repo, "after_run": sent[0],
        "after_condition": "succeeded", "remind": "read"});
    rig.put("far.fail", AWAY);
    pause_over(&rig);
    let before = connections(&rig);
    server.call("schedule.set", after).unwrap();
    drop(server);
    for _ in 0..2 {
        tick(&rig);
    }
    // Once, by the Pi that set it or by a tick.
    assert_eq!(connections(&rig), before + 1);
    assert_eq!(rig.schedules()[0]["fires"], 0);
    fs::remove_file(rig.home.join("far.fail")).unwrap();
    pause_over(&rig);
    assert_eq!(tick(&rig), 1);
    assert_eq!(rig.schedules()[0]["fires"], 1);
}

#[test]
fn a_job_that_owes_results_is_asked_about_only_while_its_machine_may_be() {
    let rig = rig();
    cluster(&rig);
    results(&rig, &["out/*.json"]);
    // Each submission sees that the one before has ended, and fetches nothing.
    let [one, two, last] = ["a.sh", "b.sh", "c.sh"].map(|name| {
        let sent = rig.cli(&["on", "lab", "--submit", "--", "--time=1:00:00", name]);
        let id = id(&sent);
        let run = run(&rig, &id);
        let dir = Path::new(run["remote"]["directory"].as_str().unwrap()).join("out");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("r.json"), name).unwrap();
        let job = run["remote"]["slurm"]["job"].as_str().unwrap();
        set(&rig, job, 1, "COMPLETED");
        std::thread::sleep(std::time::Duration::from_millis(1100));
        id
    });
    assert!(rig.cli(&["attach", &last, "--forget"]).status.success());
    let here = |id: &str| {
        let run = run(&rig, id);
        assert_eq!(run["status"], "succeeded");
        let at = &run["remote"]["slurm"]["rows"][0]["submitted_at"];
        let file = format!(".local/state/oms/remote/files/{id}-{at}.json");
        rig.home.join(&file).exists() && rig.read(&file).contains("\"complete\"")
    };
    // Whether Slurm ran one again is asked first. Where that is not answered, a second
    // login would tell no more.
    pause_over(&rig);
    rig.put("far.fail", AWAY);
    assert_eq!((tick(&rig), tick(&rig)), (1, 0));
    let (next, why) = followed(&rig, &one).unwrap();
    assert!((1..=72).contains(&next.unwrap()) && why.contains("timed out"));
    fs::remove_file(rig.home.join("far.fail")).unwrap();
    // The user turns the machine off while the results of the first one come.
    pause_over(&rig);
    rig.put("far.slow", "2");
    let config = rig.read(".config/oms/config.toml");
    let before = connections(&rig);
    let mut slow = rig.command().args(["schedule", "tick"]).spawn().unwrap();
    eventually("it fetches", || connections(&rig) == before + 2);
    rig.config(&config.replacen("[machines.lab]", "[machines.lab]\nenabled = false", 1));
    assert!(slow.wait().unwrap().success());
    assert_eq!(connections(&rig), before + 2);
    assert_eq!(here(&one) as u8 + here(&two) as u8, 1);
    fs::remove_file(rig.home.join("far.slow")).unwrap();
    rig.config(&config);
    assert_eq!(tick(&rig), 2);
    assert!(here(&one) && here(&two) && !timer(&rig).1);
}

#[test]
fn nobody_asks_for_a_run_under_other_settings_until_they_are_restored() {
    let rig = rig();
    reports(&rig);
    let config = rig.read(".config/oms/config.toml");
    let live = left(&rig, GO);
    let again = format!("`oms attach {live}` follows it again");
    let line = |line: &str| config.replacen("setup =", &format!("{line}\nsetup ="), 1);
    let changed = format!("the settings of lab or the results it names changed since; {again}");
    for (text, why) in [
        (line("enabled = false"), "lab is disabled"),
        (
            config.replace("lab.invalid", "new"),
            "lab meant lab.invalid (root ~) when it was started; restore that",
        ),
        (
            line("root = '/else'"),
            "lab meant lab.invalid (root ~) when it was started; restore that",
        ),
        (config.replace("FROM_SETUP", "OTHER"), &changed),
        (config.replace("*.json", "*.csv"), &changed),
        (
            config.replace("machines.lab", "machines.den"),
            "lab is not in the settings any more",
        ),
    ] {
        rig.put("timer.active", "");
        pause_over(&rig);
        rig.config(&text);
        assert_eq!(tick(&rig), 0, "{why}");
        assert_eq!(followed(&rig, &live).unwrap(), (None, why.into()));
        // It would only find the same every 30 seconds.
        assert!(!timer(&rig).1);
        // What was only undone counts again.
        rig.config(&config);
        assert_eq!(followed(&rig, &live).unwrap(), (Some(0), String::new()));
        assert_eq!(tick(&rig), 1, "{why}");
        assert_eq!(run(&rig, &live)["status"], "running");
    }
    // Settings that say nothing about following it stop nothing. What cannot be read is
    // tried again.
    pause_over(&rig);
    rig.config("[machines");
    let (next, why) = followed(&rig, &live).unwrap();
    assert!(next == Some(120) && why.contains("cannot be read"), "{why}");
    rig.config(&line("notes = 'new'\nuntil = '2020-01-01'"));
    assert_eq!(tick(&rig), 1);
    // Whoever follows it under other rules takes these over.
    rig.config(&config.replace("*.json", "*.csv"));
    let before = connections(&rig);
    let mut attach = rig.command();
    let mut attach = attach.args(["attach", &live]).spawn().unwrap();
    eventually("the rules are taken over", || {
        followed(&rig, &live).unwrap().1 == "a client follows it"
    });
    // Its `ssh` outlives it, and must not be counted as one of the next tick.
    eventually("it has connected", || connections(&rig) > before);
    attach.kill().unwrap();
    attach.wait().unwrap();
    pause_over(&rig);
    assert_eq!(tick(&rig), 1);
    // One of an earlier version, that nobody has attached since, is left alone.
    pause_over(&rig);
    let mark = format!(".local/state/oms/remote/{live}.follow");
    let kept = rig.read(&mark);
    fs::remove_file(rig.home.join(&mark)).unwrap();
    assert_eq!((tick(&rig), followed(&rig, &live)), (0, None));
    // As is what the user gives up.
    rig.put(&mark, &kept);
    assert!(followed(&rig, &live).is_some());
    assert!(rig.cli(&["attach", &live, "--forget"]).status.success());
    assert_eq!((tick(&rig), followed(&rig, &live)), (0, None));
    // It goes on there all the same, until its own end.
    rig.put("far/go", "");
    eventually("nothing is left", || rig.quiet());
}

#[test]
fn a_tick_lets_a_job_go_that_oms_left_on_hold_and_cancels_none() {
    let rig = rig();
    cluster(&rig);
    // Its partition is hidden, which keeps nobody from finding its number.
    rig.put("far/slurm/101.hidden", "");
    rig.put("far/slurm/fail.squeue", "no answer\n");
    let words = [
        "on",
        "lab",
        "--submit",
        "--",
        "--late",
        "--time=1:00:00",
        "job.sh",
    ];
    let sent = rig.cli(&words);
    assert!(err(&sent).contains("could read the queue"), "{sent:?}");
    assert_eq!(timer(&rig), (1, true));
    fs::remove_file(rig.home.join("far/slurm/fail.squeue")).unwrap();
    let lost = rig.json(&["machines"])["running"][0]["id"].take();
    let lost = lost.as_str().unwrap();
    let calls = |what: &str| rig.read("far/slurm/calls").matches(what).count();
    // A machine that is away is asked less and less often for it: nothing else is, whose
    // answer would end the pause.
    let looks = || {
        let mut all = fs::read_dir(rig.home.join(".local/state/oms/cache")).unwrap();
        let named = |f: &fs::DirEntry| {
            let name = f.file_name().into_string().unwrap();
            name.starts_with("machine-") && name.ends_with(".json")
        };
        let file = all.find_map(|f| f.ok().filter(named)).unwrap().path();
        let kept: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        (file, kept)
    };
    let later = |secs: i64| {
        let (file, mut kept) = looks();
        kept["tried_at"] = json!(kept["tried_at"].as_i64().unwrap() - secs * 1000);
        fs::write(file, kept.to_string()).unwrap();
    };
    pause_over(&rig);
    fs::create_dir(rig.home.join(".local/state/oms/cache")).unwrap();
    ended_ago(&rig, lost, 200);
    rig.put("far.fail", AWAY);
    let seen = || run(&rig, lost)["remote"]["seen_at"].take();
    let before = seen();
    assert_eq!((tick(&rig), looks().1["failures"].take()), (1, json!(1)));
    // Nobody has seen it by that: only the pause of its machine holds the next look.
    assert_eq!(seen(), before);
    later(30);
    assert_eq!((tick(&rig), looks().1["failures"].take()), (0, json!(1)));
    later(60);
    assert_eq!((tick(&rig), looks().1["failures"].take()), (1, json!(2)));
    assert_eq!(tick(&rig), 0);
    assert!(followed(&rig, lost).unwrap().0.unwrap() > 72);
    // It answers: its number is known. The project keeps off the machine now, so that is all.
    fs::remove_file(rig.home.join("far.fail")).unwrap();
    rig.put("repo/.oms.toml", "deny_machines = ['lab']\n");
    later(200);
    assert!(tick(&rig) > 0);
    let found = run(&rig, lost)["remote"]["slurm"].take();
    assert_eq!(
        (&found["job"], &found["held"]),
        (&json!("101"), &json!(true))
    );
    let why = format!("on hold; `oms attach {lost}` checks and releases it");
    assert_eq!(followed(&rig, lost).unwrap(), (None, why));
    pause_over(&rig);
    assert_eq!(tick(&rig), 0);
    assert_eq!(
        (calls("sbatch"), calls("release"), calls("scancel")),
        (1, 0, 0)
    );
    assert!(!timer(&rig).1);
    // Not any more: it goes, once.
    fs::remove_file(rig.repo.join(".oms.toml")).unwrap();
    pause_over(&rig);
    assert!(tick(&rig) > 0);
    assert_eq!(run(&rig, lost)["remote"]["slurm"]["held"], false);
    pause_over(&rig);
    assert_eq!(tick(&rig), 1);
    assert_eq!(calls("release 101"), 1);
    set(&rig, "101", 1, "COMPLETED");
    rig.cli(&["attach", lost, "--every", "1"]);
    assert_eq!(run(&rig, lost)["status"], "succeeded");
    // Nor is one stopped that the user stops: a tick is not who does it.
    rig.put("far/slurm/fail.squeue", "no answer\n");
    let words = [
        "on",
        "lab",
        "--submit",
        "--",
        "--late",
        "--time=1:00:00",
        "b.sh",
    ];
    rig.cli(&words);
    let lost = rig.json(&["machines"])["running"][0]["id"].take();
    let lost = lost.as_str().unwrap();
    assert!(err(&rig.cli(&["attach", lost, "--stop"])).contains("cancelled as soon as"));
    fs::remove_file(rig.home.join("far/slurm/fail.squeue")).unwrap();
    pause_over(&rig);
    ended_ago(&rig, lost, 200);
    tick(&rig);
    assert_eq!(run(&rig, lost)["remote"]["slurm"]["held"], true);
    let why = format!("on hold; `oms attach {lost}` cancels it, as you stopped it");
    assert_eq!(followed(&rig, lost).unwrap(), (None, why));
    assert_eq!(
        (calls("sbatch"), calls("release"), calls("scancel")),
        (2, 1, 0)
    );
    rig.cli(&["attach", lost]);
    assert_eq!((calls("release"), calls("scancel 102")), (1, 1));
}

/// Submits a job that nobody can check, so that it stays on hold: its run, its number and
/// what was started there for it.
fn on_hold(rig: &Rig, from: &Path, words: &[&str]) -> (String, String, String) {
    rig.put("far/slurm/fail.squeue", "no answer\n");
    let mut on = rig.command();
    on.args(["on", "lab", "--submit"]);
    let options = ["--in", "--request-id"].contains(&words[0]);
    let (options, words) = words.split_at(if options { 2 } else { 0 });
    let on = on.args(options).args(["--", "--time=1:00:00"]).args(words);
    let sent = on.current_dir(from).output().unwrap();
    fs::remove_file(rig.home.join("far/slurm/fail.squeue")).unwrap();
    assert!(err(&sent).contains("nobody could check it"), "{sent:?}");
    let run = run(rig, &id(&sent))["remote"].take();
    let word = |of: &Value| of.as_str().unwrap().to_string();
    let there = format!("far/.oms/{}/runs/{}", word(&run["place"]), id(&sent));
    (id(&sent), word(&run["slurm"]["job"]), there)
}

#[test]
fn a_client_killed_before_it_lets_its_job_go_leaves_a_timer_that_does() {
    let rig = rig();
    cluster(&rig);
    fs::create_dir(rig.home.join("far/real")).unwrap();
    for (name, first) in [
        ("sbatch", "[ ! -e ~/../timer.active ] || : >~/armed"),
        // The client is killed while this waits, as nobody has let the job go then.
        (
            "squeue",
            "[ ! -e ~/pause ] || { : >~/paused; n=200; while [ -e ~/pause ] && [ $n -gt 0 ]; do n=$((n-1)); sleep 0.05; done; }",
        ),
    ] {
        let real = rig.home.join("far/real").join(name);
        fs::rename(rig.home.join("far/modules").join(name), real).unwrap();
        let text = format!("#!/bin/sh\n{first}\nexec ~/real/{name} \"$@\"\n");
        tool(&rig, name, &text);
    }
    rig.put("far/pause", "");
    let mut on = rig.command();
    on.args(["on", "lab", "--submit", "--", "--time=1:00:00", "job.sh"]);
    let mut on = on.spawn().unwrap();
    eventually("it checks the job", || rig.home.join("far/paused").exists());
    on.kill().unwrap();
    on.wait().unwrap();
    fs::remove_file(rig.home.join("far/pause")).unwrap();
    // Slurm had the job only once there was a timer.
    assert!(rig.home.join("far/armed").exists());
    assert_eq!(timer(&rig), (1, true));
    let held = rig.json(&["machines"])["running"][0].take();
    assert_eq!(held["slurm"]["held"], true, "{held}");
    ended_ago(&rig, held["id"].as_str().unwrap(), 100);
    pause_over(&rig);
    tick(&rig);
    let calls = rig.read("far/slurm/calls");
    assert_eq!(calls.matches("release 101").count(), 1, "{calls}");
    assert!(timer(&rig).1);
}

#[test]
fn whatever_stands_against_a_job_on_hold_keeps_a_tick_from_letting_it_go() {
    let rig = rig();
    cluster(&rig);
    let config = rig.read(".config/oms/config.toml");
    let calls = |what: &str| rig.read("far/slurm/calls").matches(what).count();
    let held = |id: &str| run(&rig, id)["remote"]["slurm"]["held"] == true;
    let round = || {
        pause_over(&rig);
        tick(&rig)
    };
    // Another job runs all the time, so that each look also learns about the one on hold.
    let sent = rig.cli(&["on", "lab", "--submit", "--", "--time=1:00:00", "base.sh"]);
    assert!(sent.status.success(), "{sent:?}");
    set(&rig, "101", 1, "RUNNING");
    let project = rig.repo.join(".oms.toml");
    let lock = rig.home.join(".local/state/oms/remote/submit-lab.lock");
    let other = rig.home.join(".local/state/oms/runs/mother");
    let submit = "[machines.lab.submit]\nmax_gpus = 2\nmax_hours = 4\n";
    assert!(config.contains(submit), "{config}");
    let with = |from: &str, to: &str| rig.config(&config.replacen(from, to, 1));
    // What it says then, and whether it is tried again by itself.
    for (n, (what, why, again)) in [
        ("off", "lab is disabled", false),
        ("over", "on hold; `oms attach", false),
        ("unsubmitted", "on hold; `oms attach", false),
        ("barred", "on hold; `oms attach", false),
        ("unread", ".oms.toml", true),
        ("locked", "", true),
        ("damaged", "mother", true),
        ("crowded", "3 GPUs, and max_gpus = 2", true),
        (
            "long",
            "on hold: its time limit is over max_hours = 4; `oms attach",
            false,
        ),
        (
            "another time",
            "on hold: cannot confirm that held job",
            false,
        ),
        (
            "another place",
            "on hold: cannot confirm that held job",
            false,
        ),
        ("by an operator", "on hold: somebody else holds job", false),
        ("free before", "on hold: job ", false),
        ("old mark", "on hold; `oms attach", false),
    ]
    .into_iter()
    .enumerate()
    {
        let name = format!("{n}.sh");
        let words = ["--gpus=1", &name];
        let (id, job, _) = on_hold(&rig, &rig.repo, &words[usize::from(what != "crowded")..]);
        let mark = format!(".local/state/oms/remote/{id}.follow");
        let file = format!("far/slurm/{job}");
        let record = format!(".local/state/oms/runs/{id}/run.json");
        let kept = [&mark, &file, &record].map(|name| (name, rig.read(name)));
        let turn = fs::File::create(&lock).unwrap();
        match what {
            "off" => with("scheduler =", "enabled = false\nscheduler ="),
            "over" => with("scheduler =", "until = '2020-01-01'\nscheduler ="),
            "unsubmitted" => with(submit, ""),
            "barred" => rig.put("repo/.oms.toml", "deny_machines = ['*']\n"),
            "unread" => rig.put("repo/.oms.toml", "deny_machines = ["),
            "locked" => turn.lock().unwrap(),
            "damaged" => rig.put(".local/state/oms/runs/mother/run.json", "{"),
            "crowded" => set(&rig, "101", 3, "2"),
            "long" => set(&rig, &job, 4, "5:00:00"),
            "another time" => set(&rig, &job, 8, "1700000000"),
            "another place" => set(&rig, &job, 6, "/another"),
            "by an operator" => set(&rig, &job, 2, "JobHeldAdmin"),
            // Its wait counted from some time after it was submitted, so it was free then.
            "free before" => {
                let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_secs();
                set(&rig, &job, 8, &(now - 10).to_string());
                rig.put(&format!("{file}.accrued"), &(now - 5).to_string());
            }
            "old mark" => {
                let mut old: Value = serde_json::from_str(&kept[0].1).unwrap();
                old.as_object_mut().unwrap().remove("cwd").unwrap();
                rig.put(&mark, &old.to_string());
            }
            _ => unreachable!(),
        }
        round();
        let (release, cancel) = (format!("release {job}"), format!("scancel {job}"));
        assert_eq!((calls(&release), calls(&cancel)), (0, 0), "{what}");
        assert!(held(&id), "{what}");
        let says = || {
            let (next, said) = followed(&rig, &id).unwrap();
            assert!(said.contains(why), "{what}: {said}");
            assert_eq!(next.is_some(), again, "{what}: {said}");
        };
        says();
        if !again {
            // One look, for the job that runs. It says no more of this one than before.
            assert_eq!(round(), usize::from(what != "off"), "{what}");
            says();
        }
        // Without that, and with nothing else changed, it goes.
        rig.config(&config);
        let _ = fs::remove_file(&project);
        let _ = fs::remove_dir_all(&other);
        turn.unlock().unwrap();
        set(&rig, "101", 3, "0");
        kept.iter().for_each(|(name, text)| rig.put(name, text));
        // Some clusters count the wait of every job from when it was submitted, or from the
        // `--begin` that is still to come.
        let at: i64 = kept[1].1.lines().nth(7).unwrap().parse().unwrap();
        let since = if n % 2 == 0 { at } else { at + 86_400 };
        rig.put(&format!("{file}.accrued"), &since.to_string());
        round();
        assert_eq!((calls(&release), calls(&cancel)), (1, 0), "{what}");
        assert!(!held(&id), "{what}");
        set(&rig, &job, 1, "COMPLETED");
    }
    assert_eq!(calls("scancel"), 0);

    // One that the user let go meanwhile is his: also when he holds it again after a look.
    let (id, job, _) = on_hold(&rig, &rig.repo, &["user.sh"]);
    rig.put("repo/.oms.toml", "deny_machines = ['lab']\n");
    set(&rig, &job, 2, "Priority");
    ended_ago(&rig, &id, 100);
    round();
    fs::remove_file(&project).unwrap();
    set(&rig, &job, 2, "JobHeldUser");
    ended_ago(&rig, &id, 100);
    round();
    assert_eq!((held(&id), calls(&format!("release {job}"))), (false, 0));
    // `attach` says who can let it go, which the user cannot where an operator holds it.
    let hint = format!("`scontrol release {job}` on lab lets it go");
    // So does the schedule, and one that finds no room for that.
    let (next, why) = followed(&rig, &id).unwrap();
    assert!(next.is_some() && why.contains(&hint), "{why}");
    let hours = "max_hours = 4";
    rig.config(&config.replacen(hours, &format!("{hours}\nmax_jobs = 2"), 1));
    let full = rig.cli(&["on", "lab", "--submit", "--", "--time=1:00:00", "full.sh"]);
    let full = err(&full);
    let why = format!("max_jobs = 2; job {job} is on hold: `oms attach {id}`");
    assert!(full.contains(&why), "{full}");
    rig.config(&config);
    for (reason, last, his) in [
        ("JobHeldAdmin", "(JobHeldAdmin)", false),
        ("JobHeldUser", &*hint, true),
    ] {
        set(&rig, &job, 2, reason);
        let mut attach = rig.command();
        let said = fs::File::create(rig.home.join("attach.err")).unwrap();
        let mut attach = attach.args(["attach", &id]).stderr(said).spawn().unwrap();
        eventually("it is told", || rig.read("attach.err").contains(last));
        // Both notes are written in one go.
        std::thread::sleep(std::time::Duration::from_millis(200));
        attach.kill().unwrap();
        attach.wait().unwrap();
        assert_eq!(rig.read("attach.err").contains(&hint), his, "{reason}");
    }
    set(&rig, &job, 1, "COMPLETED");

    // Started outside a repository, no project's rules can be read: only the user lets it go.
    let (id, job, _) = on_hold(&rig, &rig.home, &["--in", "~", "bare.sh"]);
    round();
    assert!(held(&id) && calls(&format!("release {job}")) == 0);
    let (next, why) = followed(&rig, &id).unwrap();
    assert!(
        next.is_none() && why.starts_with("on hold; `oms attach"),
        "{why}"
    );
    assert!(rig.cli(&["attach", &id, "--forget"]).status.success());

    // From a linked worktree the rules there count, and no other's.
    let tree = rig.home.join("linked");
    rig.git(&["worktree", "add", "-q", tree.to_str().unwrap()]);
    let (id, job, _) = on_hold(&rig, &tree, &["linked.sh"]);
    let release = format!("release {job}");
    rig.put("linked/.oms.toml", "deny_machines = ['lab']\n");
    round();
    assert!(held(&id) && calls(&release) == 0);
    fs::remove_file(tree.join(".oms.toml")).unwrap();
    // Nobody knows them while it is not there, as before its disk is.
    let away = rig.home.join("away");
    fs::rename(&tree, &away).unwrap();
    round();
    assert!(held(&id) && calls(&release) == 0);
    let gone = "the directory it was started in is not there";
    assert_eq!(followed(&rig, &id).unwrap(), (Some(120), gone.into()));
    // Another repository in its place is not the project it was started for.
    rig.git(&["init", "-q", tree.to_str().unwrap()]);
    round();
    assert!(held(&id) && calls(&release) == 0);
    assert_eq!(followed(&rig, &id).unwrap().0, None);
    fs::remove_dir_all(&tree).unwrap();
    fs::rename(&away, &tree).unwrap();
    // Nor is one tried for ever that waits for something.
    let file = format!(".local/state/oms/runs/{id}/run.json");
    let kept = rig.read(&file);
    let mut old: Value = serde_json::from_str(&kept).unwrap();
    let at = old["remote"]["started_at"].as_i64().unwrap();
    old["remote"]["started_at"] = json!(at - 8 * 86_400);
    rig.put(&file, &old.to_string());
    pause_over(&rig);
    let (next, why) = followed(&rig, &id).unwrap();
    assert!(next.is_none() && why.contains("checks it again"), "{why}");
    rig.put(&file, &kept);
    round();
    assert!(!held(&id) && calls(&release) == 1);
}

#[test]
fn a_release_that_was_tried_is_repeated_only_for_the_user() {
    let rig = rig();
    cluster(&rig);
    let calls = |what: &str| rig.read("far/slurm/calls").matches(what).count();
    let held = |id: &str| run(&rig, id)["remote"]["slurm"]["held"] == true;
    let round = || {
        pause_over(&rig);
        tick(&rig)
    };
    let sent = rig.cli(&["on", "lab", "--submit", "--", "--time=1:00:00", "base.sh"]);
    assert!(sent.status.success(), "{sent:?}");
    set(&rig, "101", 1, "RUNNING");
    let attached = |id: &str, job: &str, releases: usize| {
        let mut attach = rig.command();
        let mut attach = attach.args(["attach", id]).spawn().unwrap();
        eventually("it goes", || !held(id));
        attach.kill().unwrap();
        attach.wait().unwrap();
        assert_eq!(calls(&format!("release {job}")), releases);
        set(&rig, job, 1, "COMPLETED");
    };

    // It was let go, the answer to that was lost on the way, and it is on hold again: the user
    // did that, or Slurm did after a power loss there. Nobody can tell which.
    let (id, job, there) = on_hold(&rig, &rig.repo, &["--request-id", "a", "a.sh"]);
    let before = rig.read(&format!(".local/state/oms/runs/{id}/run.json"));
    round();
    assert_eq!(calls(&format!("release {job}")), 1);
    assert!(!held(&id) && rig.home.join(&there).join("released").exists());
    rig.put(&format!(".local/state/oms/runs/{id}/run.json"), &before);
    set(&rig, &job, 2, "JobHeldUser");
    let says = || {
        let (next, why) = followed(&rig, &id).unwrap();
        assert!(
            next.is_none() && why.starts_with("on hold: a release was tried before, "),
            "{why}"
        );
        assert!(why.contains(&format!("`oms attach {id}`")), "{why}");
    };
    for _ in 0..3 {
        round();
        assert!(held(&id));
        assert_eq!(calls(&format!("release {job}")), 1);
        says();
    }
    // Nor does a session that is open, which does not even ask.
    let mut server = rig.serve();
    let ask = json!({"cwd": rig.repo, "refresh": true});
    let kept = rig.read(&format!(".local/state/oms/remote/{id}.follow"));
    for fresh in [false, true] {
        if fresh {
            // As if no tick had tried it before.
            let mut mark: Value = serde_json::from_str(&kept).unwrap();
            mark.as_object_mut().unwrap().remove("refused").unwrap();
            let file = format!(".local/state/oms/remote/{id}.follow");
            rig.put(&file, &mark.to_string());
        }
        pause_over(&rig);
        fs::create_dir(rig.home.join(".local/state/oms/cache")).unwrap();
        ended_ago(&rig, &id, 100);
        server.call("machines.status", ask.clone()).unwrap();
        assert!(held(&id));
        assert_eq!(calls(&format!("release {job}")), 1);
        says();
    }
    drop(server);
    // Nor does the same request once more, whoever repeats it: it is no new wish.
    let words = [
        "on",
        "lab",
        "--submit",
        "--request-id",
        "a",
        "--",
        "--time=1:00:00",
        "a.sh",
    ];
    let same = err(&rig.cli(&words));
    assert!(same.contains(&format!("oms attach {id}")), "{same}");
    assert!(held(&id));
    assert_eq!(calls(&format!("release {job}")), 1);
    // The user asks for it: it goes.
    attached(&id, &job, 2);

    // Slurm refuses: its words are kept, and the user can have it tried again.
    let (id, job, _) = on_hold(&rig, &rig.repo, &["b.sh"]);
    rig.put("far/slurm/fail.scontrol", "slurm_update error: Busy\n");
    round();
    fs::remove_file(rig.home.join("far/slurm/fail.scontrol")).unwrap();
    let (next, why) = followed(&rig, &id).unwrap();
    assert!(
        next.is_none() && why.starts_with("on hold: slurm_update error: Busy"),
        "{why}"
    );
    round();
    assert!(held(&id));
    assert_eq!((calls(&format!("release {job}")), calls("scancel")), (1, 0));
    attached(&id, &job, 2);
}

#[test]
fn a_slow_slurm_keeps_back_neither_a_job_on_hold_nor_the_news_of_others() {
    let rig = rig();
    cluster(&rig);
    fs::create_dir(rig.home.join("far/real")).unwrap();
    // The first answers at once, each one after that not for a while.
    for name in ["squeue", "scontrol"] {
        let real = rig.home.join("far/real").join(name);
        fs::rename(rig.home.join("far/modules").join(name), real).unwrap();
        let wait = "n=600; while [ -e $slow.er ] && [ $n -gt 0 ]; do n=$((n-1)); sleep 0.05; done";
        let first = "[ ! -e $slow ] || { mv $slow $slow.er; exec ~/real/${0##*/} \"$@\"; }";
        let first = if name == "squeue" { first } else { "" };
        let text = format!(
            "#!/bin/sh\nslow=~/slow.${{0##*/}}\n{first}\n{wait}\nexec ~/real/${{0##*/}} \"$@\"\n"
        );
        tool(&rig, name, &text);
    }
    let calls = |what: &str| rig.read("far/slurm/calls").matches(what).count();
    let submit =
        |name: &str| id(&rig.cli(&["on", "lab", "--submit", "--", "--time=1:00:00", name]));
    let held = |id: &str| run(&rig, id)["remote"]["slurm"]["held"] == true;
    let (first, second) = (submit("a.sh"), submit("b.sh"));
    // The look that the tick makes for all is also the check of the job on hold.
    let (one, job, _) = on_hold(&rig, &rig.repo, &["c.sh"]);
    set(&rig, "101", 1, "COMPLETED");
    // A look counts only when it is later than what the record last learned.
    ended_ago(&rig, &first, 100);
    rig.put("far/slow.squeue", "");
    pause_over(&rig);
    let before = calls("squeue");
    tick(&rig);
    assert!(rig.home.join("far/slow.squeue.er").exists());
    assert_eq!(run(&rig, &first)["status"], "succeeded");
    assert_eq!((calls("squeue") - before, held(&one)), (1, false));
    assert_eq!(calls(&format!("release {job}")), 1);
    fs::remove_file(rig.home.join("far/slow.squeue.er")).unwrap();

    // Its release takes long: what the others came to is known by then.
    let (two, job, _) = on_hold(&rig, &rig.repo, &["d.sh"]);
    set(&rig, "102", 1, "COMPLETED");
    ended_ago(&rig, &second, 100);
    rig.put("far/slow.scontrol.er", "");
    pause_over(&rig);
    tick(&rig);
    assert_eq!(run(&rig, &second)["status"], "succeeded");
    assert!(held(&two));
    // Its machine did answer: no pause for that, and it is looked at again with the others.
    let (next, why) = followed(&rig, &two).unwrap();
    assert_eq!(why, "its check took more than 20 s");
    assert!((1..=120).contains(&next.unwrap()), "{next:?}");
    let cache = fs::read_dir(rig.home.join(".local/state/oms/cache")).unwrap();
    let mut cache = cache.map(|f| f.unwrap().file_name().into_string().unwrap());
    let look = cache.find(|f| f.starts_with("machine-") && f.ends_with(".json"));
    let look = rig.read(&format!(".local/state/oms/cache/{}", look.unwrap()));
    let look: Value = serde_json::from_str(&look).unwrap();
    assert_eq!(
        (&look["failures"], &look["error"]),
        (&json!(0), &Value::Null)
    );
    // The script there went on, and the next look finds the job free.
    fs::remove_file(rig.home.join("far/slow.scontrol.er")).unwrap();
    let file = format!("far/slurm/{job}");
    eventually("it is let go", || rig.read(&file).contains("Priority"));
    ended_ago(&rig, &two, 100);
    pause_over(&rig);
    tick(&rig);
    assert!(!held(&two));
    let release = format!("release {job}");
    assert_eq!((calls(&release), calls("scancel")), (1, 0));
}

#[test]
fn a_refused_login_is_tried_hourly_and_a_cut_transfer_goes_on() {
    let rig = rig();
    reports(&rig);
    let big = "mkdir -p out/$OMS_RUN; head -c 3000000 /dev/urandom > out/$OMS_RUN/report; \
               cp out/$OMS_RUN/report ~/sent";
    let owed = owing(&rig, big);
    let overdue = || {
        pause_over(&rig);
        tried_ago(&rig, &owed, 900);
    };
    overdue();
    rig.put("far.fail", "me@lab.invalid: Permission denied (publickey).");
    assert_eq!(tick(&rig), 1);
    // Also without the pause that every failure brings.
    overdue();
    assert_eq!(tick(&rig), 0);
    let next = followed(&rig, &owed).unwrap().0.unwrap();
    assert!((3500..=3600).contains(&next), "{next}");
    let last = ".local/state/oms/machines/lab";
    let mut met: Value = serde_json::from_str(&rig.read(last)).unwrap();
    met["at"] = json!(met["at"].as_i64().unwrap() - 3600);
    rig.put(last, &met.to_string());
    assert_eq!(tick(&rig), 1);
    // The login works again, and the connection breaks in the middle of the file.
    fs::remove_file(rig.home.join("far.fail")).unwrap();
    fs::remove_file(rig.home.join(last)).unwrap();
    overdue();
    rig.put("far.cut", "1000000");
    let mut cut = rig.command().args(["schedule", "tick"]).spawn().unwrap();
    eventually("it breaks", || !rig.home.join("far.cut").exists());
    rig.put("far.fail", AWAY);
    assert!(cut.wait().unwrap().success());
    let all = manifest(&rig, &owed);
    let to = Path::new(all["path"].as_str().unwrap()).to_path_buf();
    let name = format!("out/{owed}/report");
    assert_eq!(
        (&all["collected"], &all["tries"]),
        (&json!("partial"), &json!(1))
    );
    assert!(!to.join(&name).exists());
    let part = fs::metadata(to.with_extension("part").join("1"))
        .unwrap()
        .len();
    assert!((1..3_000_000).contains(&part), "{part}");
    fs::remove_file(rig.home.join("far.fail")).unwrap();
    overdue();
    assert_eq!(tick(&rig), 1);
    let all = manifest(&rig, &owed);
    assert_eq!(
        (&all["collected"], &all["tries"]),
        (&json!("complete"), &json!(2))
    );
    assert_eq!(file(&all, &name)["level"], "checksum");
    assert_eq!(
        fs::read(to.join(&name)).unwrap(),
        fs::read(rig.home.join("far/sent")).unwrap()
    );
    assert!(!timer(&rig).1);

    // Where the project has no room for more nobody is asked, and that counts as a try: it
    // is not looked for again in 30 seconds.
    let owed = owing(&rig, REPORT);
    pause_over(&rig);
    tried_ago(&rig, &owed, 900);
    let fill = to.with_file_name(format!("{owed}-1.part"));
    fs::create_dir(&fill).unwrap();
    let full = fs::File::create(fill.join("1")).unwrap();
    full.set_len(10 << 30).unwrap();
    assert_eq!((tick(&rig), tick(&rig)), (0, 0));
    assert_eq!(manifest(&rig, &owed)["tries"], 1);
    assert!((200..=300).contains(&followed(&rig, &owed).unwrap().0.unwrap()));
    fs::remove_dir_all(&fill).unwrap();
    tried_ago(&rig, &owed, 301);
    assert_eq!(tick(&rig), 1);
    assert_eq!(manifest(&rig, &owed)["collected"], "complete");
}

#[test]
fn what_a_machine_answers_without_is_given_up_after_a_week() {
    let rig = rig();
    const DAY: i64 = 86_400;
    let week = |id: &str| {
        format!("lab answers and has not known it for 7 days; `oms attach {id}` follows it again")
    };
    let live = left(&rig, GO);
    // Nobody looked for eight days, as this computer was off: that alone gives up nothing.
    ended_ago(&rig, &live, 8 * DAY);
    assert_eq!(followed(&rig, &live).unwrap().0, Some(0));
    assert_eq!(tick(&rig), 1);
    assert!(followed(&rig, &live).unwrap().0.unwrap() > 0);
    // What is there of it is gone, or another login node answers.
    let gone = |id: &str| {
        let mut all = fs::read_dir(rig.home.join("far/.oms")).unwrap();
        let dir =
            all.find_map(|d| Some(d.ok()?.path().join("runs").join(id)).filter(|d| d.exists()));
        fs::remove_dir_all(dir.unwrap()).unwrap();
    };
    gone(&live);
    pause_over(&rig);
    assert_eq!(tick(&rig), 1);
    assert!(followed(&rig, &live).unwrap().0.is_some(), "not at once");
    pause_over(&rig);
    ended_ago(&rig, &live, 8 * DAY);
    rig.put("timer.active", "");
    assert_eq!(tick(&rig), 1);
    assert_eq!(followed(&rig, &live).unwrap(), (None, week(&live)));
    assert_eq!((tick(&rig), timer(&rig).1), (0, false));
    assert_eq!(run(&rig, &live)["status"], "running");
    rig.put("far/go", "");
    assert!(rig.cli(&["attach", &live, "--forget"]).status.success());

    // A job that left the queue where nobody can ask the accounting, and one that waits.
    cluster(&rig);
    let submit =
        |name: &str| id(&rig.cli(&["on", "lab", "--submit", "--", "--time=1:00:00", name]));
    let (lost, waits) = (submit("a.sh"), submit("b.sh"));
    rig.put("far/slurm/fail.sacct", "no accounting\n");
    rig.put("far/slurm/101.gone", "");
    pause_over(&rig);
    for id in [&lost, &waits] {
        ended_ago(&rig, id, 8 * DAY);
    }
    let seen = |id: &str| run(&rig, id)["remote"]["seen_at"].as_i64().unwrap();
    let before = (seen(&lost), seen(&waits));
    assert_eq!(tick(&rig), 1);
    assert_eq!(followed(&rig, &lost).unwrap(), (None, week(&lost)));
    assert!(followed(&rig, &waits).unwrap().0.unwrap() > 0);
    // What did not see it does not count as having seen it.
    assert_eq!(seen(&lost), before.0);
    assert!(seen(&waits) > before.1 + 7 * DAY);
    let shown = run(&rig, &lost)["remote"].take();
    assert_eq!(shown["progress"]["state"], "running");
    assert!(
        shown["slurm"]["state"]
            .as_str()
            .unwrap()
            .contains("accounting does not answer")
    );

    // Nor is a machine asked for ever that never answers.
    let cache = rig.home.join(".local/state/oms/cache");
    rig.put("far.fail", AWAY);
    pause_over(&rig);
    assert_eq!(tick(&rig), 1);
    let named = |f: &std::path::PathBuf| {
        let name = f.file_name().unwrap().to_str().unwrap();
        name.starts_with("machine-") && name.ends_with(".json")
    };
    let kept = fs::read_dir(cache).unwrap().map(|f| f.unwrap().path());
    let kept = kept
        .filter(named)
        .max_by_key(|f| f.metadata().unwrap().modified().unwrap());
    let kept = kept.unwrap();
    let mut all: Value = serde_json::from_slice(&fs::read(&kept).unwrap()).unwrap();
    all["failures"] = json!(700);
    fs::write(&kept, all.to_string()).unwrap();
    let why =
        format!("lab did not answer 700 times in a row; `oms attach {waits}` follows it again");
    assert_eq!(followed(&rig, &waits).unwrap(), (None, why));
}

#[test]
fn a_transfer_holds_up_no_schedule() {
    let rig = rig();
    reports(&rig);
    let owed = owing(&rig, REPORT);
    tried_ago(&rig, &owed, 900);
    let mut server = rig.serve();
    let agent = json!({"session": "s1", "cwd": rig.repo, "in_minutes": 30,
        "task": "FAKE=gate check this", "provider": "codex"});
    server.approved(&agent);
    server.call("shutdown", json!({})).unwrap();
    pause_over(&rig);
    rig.put("far.slow", "20");
    let before = connections(&rig);
    let mut slow = rig.command().args(["schedule", "tick"]).spawn().unwrap();
    eventually("it connects", || connections(&rig) > before);
    assert!(rig.model_calls().is_empty());
    // What falls due now is started by the tick that is at work.
    rig.due(1);
    assert!(rig.cli(&["schedule", "tick"]).status.success());
    eventually("the worker starts", || rig.model_calls().len() == 1);
    assert_eq!(manifest(&rig, &owed)["collected"], "partial");
    assert!(slow.try_wait().unwrap().is_none());
    rig.put("open", "");
    assert!(slow.wait().unwrap().success());
    assert_eq!(manifest(&rig, &owed)["collected"], "complete");
    assert_eq!(rig.schedules()[0]["history"][0]["status"], "succeeded");
    assert_eq!(connections(&rig), before + 1);
}

#[test]
fn a_command_says_when_no_timer_follows_what_it_leaves_and_waits_for_no_systemd() {
    let rig = rig();
    cluster(&rig);
    // One that has ended and brought everything leaves nothing.
    assert!(rig.cli(&["on", "lab", "--", "true"]).status.success());
    assert_eq!(timer(&rig), (0, false));
    rig.put("no-systemd", "");
    let sent = rig.cli(&["on", "lab", "--submit", "--", "--time=1:00:00", "a.sh"]);
    assert_eq!(sent.status.code(), Some(0));
    let job = id(&sent);
    let note = format!(
        "[no timer follows what runs there (Failed to connect to bus: No medium found); an open \
         Pi or `oms attach {job}` does]"
    );
    assert_eq!(err(&sent).lines().last(), Some(note.as_str()), "{sent:?}");
    assert!(!out(&sent).contains("timer"));
    // At a login the user manager arms it, for a remote run alone.
    fs::remove_file(rig.home.join("no-systemd")).unwrap();
    let unit = rig.json(&["schedule"])["timer"]["unit"].take();
    let restore = ["schedule", "restore", unit.as_str().unwrap()];
    assert!(rig.cli(&restore).status.success() && timer(&rig).1);
    // One that settled, and that Slurm runs again, is followed anew by whoever attaches it.
    set(&rig, "101", 1, "COMPLETED");
    assert!(rig.cli(&["attach", &job]).status.success());
    assert_eq!((tick(&rig), followed(&rig, &job)), (0, None));
    let at = rig
        .read("far/slurm/101")
        .lines()
        .nth(7)
        .unwrap()
        .to_string();
    set(
        &rig,
        "101",
        8,
        &(at.parse::<i64>().unwrap() + 1).to_string(),
    );
    set(&rig, "101", 1, "RUNNING");
    let mut attach = rig.command();
    let mut attach = attach.args(["attach", &job]).spawn().unwrap();
    eventually("it is followed", || followed(&rig, &job).is_some());
    attach.kill().unwrap();
    attach.wait().unwrap();
    // The tick that stopped the timer may have its name for a moment longer.
    let _ = fs::remove_file(rig.home.join("timer.active"));
    let fake = fs::read_link(rig.home.join("bin/systemd-run")).unwrap();
    fs::remove_file(rig.home.join("bin/systemd-run")).unwrap();
    let busy = "Unit x.service was already loaded or has a fragment file.";
    rig.program(
        "bin/systemd-run",
        &format!(
            "#!/bin/sh\n[ -e $HOME/busy ] || {{ : >$HOME/busy; (sleep 0.5; : >$HOME/free) >/dev/null 2>&1 & }}\n\
             [ -e $HOME/free ] || {{ echo '{busy}' >&2; exit 1; }}\n: >$HOME/timer.active\n"
        ),
    );
    let quiet = rig.cli(&["attach", &job, "--get", "x"]);
    assert!(
        !err(&quiet).contains("no timer") && timer(&rig).1,
        "{quiet:?}"
    );
    fs::remove_file(rig.home.join("bin/systemd-run")).unwrap();
    symlink(fake, rig.home.join("bin/systemd-run")).unwrap();
    // So does an open Pi.
    fs::remove_file(rig.home.join("timer.active")).unwrap();
    let mut server = rig.serve();
    server
        .call("schedule.list", json!({"session": "s", "cwd": rig.repo}))
        .unwrap();
    eventually("an open Pi arms it", || timer(&rig).1);
    fs::remove_file(rig.home.join("timer.active")).unwrap();
    server
        .call("schedule.list", json!({"session": "s", "cwd": rig.repo}))
        .unwrap();
    eventually("and again at its next look", || timer(&rig).1);
    drop(server);

    // A user manager that hangs holds up neither the output nor the end.
    fs::remove_file(rig.home.join("timer.active")).unwrap();
    fs::remove_file(rig.home.join("bin/systemd-run")).unwrap();
    rig.program(
        "bin/systemd-run",
        "#!/bin/sh\n: >$HOME/asked\nexec sleep 60\n",
    );
    let words = ["on", "lab", "--", "while :; do echo x; sleep 0.1; done"];
    let mut on = rig.command();
    let text = fs::File::create(rig.home.join("text")).unwrap();
    let mut on = on.args(words).stdout(text).spawn().unwrap();
    eventually("the timer is asked for", || rig.home.join("asked").exists());
    let sofar = rig.read("text").len();
    eventually("its output goes on", || rig.read("text").len() > sofar + 10);
    let pid = rustix::process::Pid::from_raw(on.id() as i32).unwrap();
    let began = std::time::Instant::now();
    rustix::process::kill_process(pid, rustix::process::Signal::INT).unwrap();
    assert_eq!(on.wait().unwrap().code(), Some(130));
    assert!(began.elapsed().as_secs() < 3, "{:?}", began.elapsed());
    // The command there goes on until the user stops it.
    let id = rig.json(&["machines"])["running"][0]["id"].clone();
    let stop = rig.cli(&["attach", id.as_str().unwrap(), "--stop"]);
    assert_eq!(stop.status.code(), Some(143), "{stop:?}");
}

#[test]
fn results_say_what_they_are_of_when_the_record_is_gone() {
    let rig = rig();
    cluster(&rig);
    results(&rig, &["out/*.json"]);
    let config = rig.read(".config/oms/config.toml");
    let data = "[machines.lab]\ndatasets = { \"casf@2016\" = \"~/casf\" }\n";
    rig.config(&config.replacen("[machines.lab]\n", data, 1));
    rig.put("far/casf/VERSION", "2016\n");
    rig.put("repo/job.sh", "#!/bin/sh\ntrue\n");
    let words = [
        "on",
        "lab",
        "--submit",
        "--data",
        "casf@2016",
        "--",
        "--time=1:00:00",
    ];
    let sent = rig.cli(&[&words[..], &["job.sh"]].concat());
    assert!(sent.status.success(), "{sent:?}");
    let job = id(&sent);
    set(&rig, "101", 1, "COMPLETED");
    let line = || out(&rig.cli(&["machines"]));
    assert!(!line().contains("results"), "{}", line());
    // What it named is not there: more tries follow, and then none.
    assert!(rig.cli(&["attach", &job]).status.success());
    assert!(
        line().contains("; results not all here yet: "),
        "{}",
        line()
    );
    let at = rig
        .read("far/slurm/101")
        .lines()
        .nth(7)
        .unwrap()
        .to_string();
    let name = format!("{job}-{at}");
    let kept = format!(".local/state/oms/remote/files/{name}.json");
    let mut all: Value = serde_json::from_str(&rig.read(&kept)).unwrap();
    // One of an earlier version, without what this one adds.
    let own = all["provenance"].take();
    all.as_object_mut().unwrap().remove("provenance");
    all["tries"] = json!(9);
    rig.put(&kept, &all.to_string());
    let gone = format!("; results did not all come; `oms attach {job}` tries again or says why: ");
    assert!(line().contains(&gone), "{}", line());
    let record = run(&rig, &job)["remote"].take();
    let dir = Path::new(record["directory"].as_str().unwrap());
    fs::create_dir_all(dir.join("out")).unwrap();
    fs::write(dir.join("out/r.json"), "1").unwrap();
    // A fetch of one file adds it too, and an agent gets the same words as before.
    let (got, told) = fetched(&rig, &job, &["out/r.json"]);
    assert!(got.status.success(), "{got:?}");
    let keys = |all: &Value| all.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
    let mut before = keys(&all);
    before.retain(|k| k != "tries");
    let mut told = keys(&told);
    told.retain(|k| k != "path");
    assert_eq!(told, before);
    assert_eq!(manifest(&rig, &name)["provenance"], own);
    assert!(rig.cli(&["attach", &job]).status.success());
    assert!(
        !line().contains("results not") && !line().contains("results did"),
        "{}",
        line()
    );
    assert!(rig.cli(&["attach", &job, "--forget"]).status.success());
    let kept = manifest(&rig, &name)["provenance"].take();
    assert_eq!(kept["job"], "101");
    assert_eq!(kept["dataset"]["id"], "casf@2016");
    assert_eq!(kept["exit_code"], 0);
    for field in ["commit", "command", "intent", "began_at", "ended_at"] {
        assert_eq!(kept[field], record[field], "{field}");
    }
    assert!(kept["commit"].is_string());
}
#[test]
fn a_schedule_needs_the_requested_outcome_and_a_current_verified_artifact() {
    let rig = rig();
    let text = rig.read(".config/oms/config.toml");
    rig.config(&format!(
        "{text}\n[projects.repo.results]\nrequired = [\"out/$OMS_RUN/result.json\"]"
    ));
    let start = |script: &str| id(&rig.cli(&["on", "lab", "--", script]));
    let good = start("mkdir -p out/$OMS_RUN; echo ok > out/$OMS_RUN/result.json");
    let missing = start("true");
    let failed = start("exit 8");
    let edited = start("mkdir -p out/$OMS_RUN; echo ok > out/$OMS_RUN/result.json");
    let all = manifest(&rig, &edited);
    let file = Path::new(all["path"].as_str().unwrap()).join(format!("out/{edited}/result.json"));
    fs::write(file, "no\n").unwrap();
    let mixed = start("mkdir -p out/$OMS_RUN; echo ok > out/$OMS_RUN/result.json");
    let manifest_name = format!(".local/state/oms/remote/files/{mixed}.json");
    let mut wrong: Value = serde_json::from_str(&rig.read(&manifest_name)).unwrap();
    wrong["project"] = json!("another checkout");
    rig.put(&manifest_name, &wrong.to_string());
    let mut server = rig.serve();
    for (id, on) in [
        (&good, "artifacts_verified"),
        (&missing, "artifacts_verified"),
        (&failed, "failed"),
        (&failed, "completed"),
        (&failed, "succeeded"),
        (&good, "cancelled"),
        (&edited, "artifacts_verified"),
        (&mixed, "artifacts_verified"),
    ] {
        let ask = json!({"session":"s1","cwd":rig.repo,"after_run":id,"after_condition":on,"remind":"read the report"});
        server.call("schedule.set", ask).unwrap();
    }
    drop(server);
    for _ in 0..2 {
        assert!(rig.cli(&["schedule", "tick"]).status.success());
    }
    let rows = rig.schedules();
    assert_eq!(rows.len(), 8);
    for (row, times) in rows.iter().zip([1, 0, 1, 1, 0, 0, 0, 0]) {
        assert_eq!(row["fires"], times, "{row}");
    }
    assert_eq!(rows[1]["state"], "active");
    assert_eq!(rows[4]["history"][0]["outcome"], "not_needed");
    let refused = rig.cli(&[
        "attach",
        &mixed,
        "--get",
        &format!("out/{mixed}/result.json"),
    ]);
    assert!(!refused.status.success(), "{refused:?}");
    assert_eq!(rig.read(&manifest_name), wrong.to_string());
    assert!(rig.model_calls().is_empty());
}

#[test]
fn a_strict_schedule_rechecks_slurm_before_accepting_previous_success() {
    let rig = rig();
    cluster(&rig);
    let sent = rig.cli(&["on", "lab", "--submit", "--", "--time=1:00:00", "job.sh"]);
    let run_id = id(&sent);
    set(&rig, "101", 1, "COMPLETED");
    assert!(rig.cli(&["attach", &run_id]).status.success());
    let first = rig.read("far/slurm/101");
    let submit = first.lines().nth(7).unwrap().parse::<i64>().unwrap();
    set(&rig, "101", 1, "RUNNING");
    let mut server = rig.serve();
    for condition in ["succeeded", "cancelled"] {
        let ask = json!({"session":"s1","cwd":rig.repo,"after_run":run_id,"after_condition":condition,"remind":"look"});
        server.call("schedule.set", ask).unwrap();
    }
    drop(server);
    // The queue has forgotten it and the accounting lags behind: that undoes no known end.
    rig.put("far/slurm/101.gone", "");
    for _ in 0..4 {
        ended_ago(&rig, &run_id, 200);
        pause_over(&rig);
        assert!(rig.cli(&["schedule", "tick"]).status.success());
        assert_eq!(run(&rig, &run_id)["status"], "succeeded");
    }
    // A later run of it does, also where only the accounting knows it.
    set(&rig, "101", 8, &(submit + 1).to_string());
    assert!(rig.cli(&["schedule", "tick"]).status.success());
    assert_eq!(run(&rig, &run_id)["status"], "running");
    assert!(rig.schedules().iter().all(|s| s["fires"] == 0));
    fs::remove_file(rig.home.join("far/slurm/101.gone")).unwrap();
    set(&rig, "101", 1, "CANCELLED");
    let done = rig.cli(&["attach", &run_id, "--every", "1"]);
    assert!(!done.status.success(), "{done:?}");
    for _ in 0..2 {
        assert!(rig.cli(&["schedule", "tick"]).status.success());
    }
    let rows = rig.schedules();
    assert_eq!(rows[0]["fires"], 0);
    assert_eq!(rows[1]["fires"], 1);
    let note = rows[1]["history"][0]["note"].as_str().unwrap();
    assert!(note.contains(&(submit + 1).to_string()), "{note}");
    assert_eq!(rig.read("far/slurm/calls").matches("sbatch").count(), 1);
}

#[test]
fn a_required_result_has_to_be_here_from_this_run_with_its_original_content() {
    let rig = rig();
    let text = rig.read(".config/oms/config.toml");
    rig.config(&format!(
        "{text}\n[projects.repo.results]\nrequired = [\"out/$OMS_RUN/result.json\"]\nmax_mb = 1"
    ));
    let start = |script: &str| {
        let done = rig.cli(&["on", "lab", "--", script]);
        assert!(done.status.success(), "{done:?}");
        (id(&done), err(&done))
    };
    let (absent, note) = start("true");
    assert!(
        note.contains("required results missing or unverified"),
        "{note}"
    );
    assert_eq!(manifest(&rig, &absent)["collected"], "partial");
    let (large, _) = start("mkdir -p out/$OMS_RUN; truncate -s 2M out/$OMS_RUN/result.json");
    assert_eq!(manifest(&rig, &large)["collected"], "partial");
    let (one, _) = start("mkdir -p out/$OMS_RUN; echo 123 > out/$OMS_RUN/result.json");
    let all = manifest(&rig, &one);
    assert_eq!(all["collected"], "complete", "{all}");
    assert!(all["tree"].is_string());
    let path = format!("out/{one}/result.json");
    let kept = Path::new(all["path"].as_str().unwrap()).join(&path);
    let date = kept.metadata().unwrap().modified().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(10));
    fs::write(&kept, "456\n").unwrap();
    fs::File::options()
        .write(true)
        .open(&kept)
        .unwrap()
        .set_modified(date)
        .unwrap();
    let (bad, all) = fetched(&rig, &one, &[&path]);
    assert!(!bad.status.success(), "{bad:?}");
    assert_eq!(file(&all, &path)["level"], "failed");
    assert_eq!(came(&all, &path), "456\n");
}

#[test]
fn a_lost_required_result_holds_its_copy_from_the_next_run() {
    let rig = rig();
    let text = rig.read(".config/oms/config.toml");
    rig.config(&format!(
        "{text}\n[projects.repo.results]\nrequired = [\"out/$OMS_RUN/result.json\"]\nmax_mb = 1"
    ));
    // Git would otherwise keep this copy anyway, for its untracked files.
    rig.put("repo/.gitignore", "out/\n");
    let script = "mkdir -p out/$OMS_RUN; echo 123 > out/$OMS_RUN/result.json";
    let first = rig.cli(&["on", "lab", "--", script]);
    assert!(first.status.success(), "{first:?}");
    let one = id(&first);
    // The ignored result came by itself, whole, and its output was read here.
    let all = manifest(&rig, &one);
    assert_eq!(all["collected"], "complete", "{all}");
    let path = format!("out/{one}/result.json");
    assert_eq!(came(&all, &path), "123\n");
    let completed = all["completed_ms"].as_i64().unwrap();
    // The user loses that local copy; the receipt remains.
    fs::remove_file(Path::new(all["path"].as_str().unwrap()).join(&path)).unwrap();
    assert!(
        rig.home
            .join(format!(".local/state/oms/remote/{one}.read"))
            .exists()
    );
    // The next run must leave the only remaining copy alone.
    let second = rig.cli(&["on", "lab", "--", script]);
    assert!(second.status.success(), "{second:?}");
    assert_eq!(manifest(&rig, &id(&second))["collected"], "complete");
    assert_ne!(
        place(&second),
        place(&first),
        "the unverified result of {one} is still on that copy: {second:?}"
    );
    // Attaching the first run verifies its output again, and then the copy is free.
    let again = rig.cli(&["attach", &one]);
    assert!(again.status.success(), "{again:?}");
    let all = manifest(&rig, &one);
    assert_eq!(all["collected"], "complete", "{all}");
    assert_eq!(came(&all, &path), "123\n");
    assert_eq!(
        all["completed_ms"], completed,
        "repair is not the first collection"
    );
    let third = rig.cli(&["on", "lab", "--", script]);
    assert!(third.status.success(), "{third:?}");
    assert_eq!(place(&third), place(&first), "{third:?}");
}

#[test]
fn clean_history_checks_head_again_without_an_extra_tree_lookup() {
    let rig = rig();
    assert!(rig.cli(&["on", "lab", "--", "true"]).status.success());
    let current = || out(&rig.cli(&["machines"])).contains("(the files here now)");
    rig.program(
        "bin/git",
        "#!/bin/sh\nPATH=${PATH#*:}\necho \"$*\" >> ~/history-git\n\
         case \" $* \" in *' status '*) if [ -e ~/move-head ]; then\n\
           git \"$@\" && git -c user.name=test -c user.email=test@example.invalid commit --allow-empty -qm moved && git rev-parse HEAD >> ~/moved-to; exit $?\n\
         fi;; esac\nexec git \"$@\"\n",
    );
    assert!(current());
    let calls = rig.read("history-git");
    assert!(calls.lines().count() <= 3, "{calls}");
    rig.put("history-git", "");
    rig.put("repo/ordinary", "new\n");
    assert!(!current());
    let calls = rig.read("history-git");
    assert!(calls.lines().count() <= 2, "{calls}");
    fs::remove_file(rig.repo.join("ordinary")).unwrap();
    let path = rig.repo.join("a.txt");
    let original = fs::read(&path).unwrap();
    fs::write(&path, "staged").unwrap();
    rig.git(&["add", "a.txt"]);
    let index = rig.git(&["write-tree"]);
    fs::write(&path, "another edit").unwrap();
    assert!(!current());
    fs::write(&path, &original).unwrap();
    rig.put("history-git", "");
    assert!(current(), "unstaged edit undid the staged edit");
    let calls = rig.read("history-git");
    assert!(calls.lines().count() <= 4, "{calls}");
    assert_eq!(rig.git(&["write-tree"]), index);
    rig.put("move-head", "yes");
    assert!(!current(), "HEAD moved after mixed status");
    rig.git(&["update-ref", "HEAD", "HEAD^"]);
    rig.git(&["add", "a.txt"]);
    assert!(!current(), "HEAD moved after status");
    assert_eq!(rig.read("moved-to").lines().count(), 2);
    // Same tree, changed commit. The dirty path used to forget which HEAD
    // it saw before building the filtered snapshot and silently accept it.
    rig.put("repo/.env", "not shared\n");
    let moved = rig.cli(&["jobs", "--machine", "lab", "--command", "true"]);
    assert!(!moved.status.success(), "{moved:?}");
    assert!(
        String::from_utf8_lossy(&moved.stderr).contains("HEAD changed"),
        "{moved:?}"
    );
    assert!(!current(), "same problem in the history");
    assert_eq!(rig.read("moved-to").lines().count(), 4);
    // Another commit has the same tree. Do not let a late HEAD change
    // during the object lookup confirm either the projected or clean view.
    rig.program(
        "bin/git",
        "#!/bin/sh\nPATH=${PATH#*:}\ncase \" $* \" in *' cat-file '*)\n\
           git \"$@\" && git -c user.name=test -c user.email=test@example.invalid commit --allow-empty -qm later && git rev-parse HEAD >> ~/moved-to; exit $?;;\n\
         esac\nexec git \"$@\"\n",
    );
    assert!(!current(), "HEAD moved during dirty history lookup");
    fs::remove_file(rig.repo.join(".env")).unwrap();
    assert!(!current(), "HEAD moved during clean history lookup");
    assert_eq!(rig.read("moved-to").lines().count(), 6);

    // The recorded commit is unavailable (for example after pruning). The
    // dirty checkout cannot match anything; don't materialize a snapshot.
    rig.program(
        "bin/git",
        "#!/bin/sh\nPATH=${PATH#*:}\necho \"$*\" >> ~/unavailable-git\n\
         case \" $* \" in *' cat-file '*) while read -r object; do echo \"$object missing\"; done; exit 0;; esac\nexec git \"$@\"\n",
    );
    rig.put("repo/a.txt", "changed again\n");
    assert!(!current());
    let calls = rig.read("unavailable-git");
    assert!(calls.contains("cat-file"), "{calls}");
    assert!(calls.lines().count() <= 3, "{calls}");
    fs::remove_file(rig.home.join("bin/git")).unwrap();
    fs::write(&path, original).unwrap();
    assert!(current(), "a different commit but the same tree");
}

#[test]
fn named_results_come_back_and_their_copy_waits() {
    let rig = rig();
    let run_file = rig.home.join("far/scratch/$OMS_RUN.json");
    results(&rig, &["out", "!out/*.ckpt", run_file.to_str().unwrap()]);
    let script = |more: &str| {
        format!(
            "mkdir -p out/deep ~/scratch; echo 1 > out/deep/r.json; echo x > out/a.ckpt; \
             echo x > out/deep/b.ckpt; truncate -s 5M out/big; echo $OMS_RUN > ~/scratch/$OMS_RUN.json; \
             echo $OMS_RUN >> ~/starts; echo said; {more}"
        )
    };
    let first = rig.cli(&["on", "lab", "--", &script("exit 3")]);
    let one = id(&first);
    assert_eq!((first.status.code(), &*out(&first)), (Some(3), "said\n"));
    let all = manifest(&rig, &one);
    assert_eq!(all["collected"], "complete", "{all:#}");
    assert_eq!(all["files"].as_array().unwrap().len(), 4, "{all:#}");
    assert_eq!(came(&all, "out/deep/r.json"), "1\n");
    assert_eq!(came(&all, &format!("oms/{one}.out")), "said\n");
    let scratch = rig.home.join(format!("far/scratch/{one}.json"));
    let scratch = scratch.to_str().unwrap().trim_start_matches('/');
    assert_eq!(came(&all, scratch), format!("{one}\n"));
    let big = file(&all, "out/big");
    assert_eq!(
        (&big["level"], &big["size"], &big["name"]),
        (&json!("remote_only"), &json!(5 << 20), &Value::Null)
    );
    let said = err(&first);
    let big = format!("{}/out/big (5 MB)", place(&first));
    assert!(
        said.contains("results: 3 files in") && said.contains(&big),
        "{said}"
    );
    // All of it is settled: following it again fetches nothing, and its copy is free.
    let before = connections(&rig);
    let again = rig.cli(&["attach", &one]);
    let here = rig.home.join(".local/state/oms/remote/files").join(&one);
    let here = format!("results: in {}", here.display());
    assert_eq!(again.status.code(), Some(3));
    assert_eq!(err(&again).matches(&here).count(), 1, "{again:?}");
    assert_eq!(connections(&rig), before + 1);
    // The list of runs says so too, and shows none of another project.
    let list = out(&rig.cli(&["machines"]));
    let (_, earlier) = list.split_once("Earlier runs of this project").unwrap();
    assert!(
        earlier.contains(&format!("{one} on lab: ended, exit 3, "))
            && earlier.contains(&here.replace("results:", "results")),
        "{list}"
    );
    // And which of them had the files that are here now.
    let current = || out(&rig.cli(&["machines"])).contains("(the files here now)");
    assert!(current());
    fs::write(rig.repo.join("edited"), "since\n").unwrap();
    assert!(!current());
    fs::remove_file(rig.repo.join("edited")).unwrap();
    fs::write(rig.repo.join(".env"), "private\n").unwrap();
    assert!(current(), "a new private file is not sent");
    fs::remove_file(rig.repo.join(".env")).unwrap();
    let name = rig.repo.join("a.txt");
    let original = fs::read(&name).unwrap();
    fs::write(&name, "edited\n").unwrap();
    assert!(!current());
    rig.git(&["add", "a.txt"]);
    assert!(!current());
    fs::write(&name, &original).unwrap();
    let index = rig.git(&["write-tree"]);
    assert!(current(), "an edit undid the staged change");
    assert_eq!(rig.git(&["write-tree"]), index);
    rig.git(&["add", "a.txt"]);
    rig.git(&["rm", "--cached", "a.txt"]);
    assert!(current(), "removed from the index but still on disk");
    rig.git(&["add", "a.txt"]);
    let linked = rig.home.join("linked");
    rig.git(&[
        "worktree",
        "add",
        "-q",
        "--detach",
        linked.to_str().unwrap(),
        "HEAD",
    ]);
    fs::copy(rig.repo.join(".gitignore"), linked.join(".gitignore")).unwrap();
    let nested = linked.join("nested\nfolder/sub");
    fs::create_dir_all(&nested).unwrap();
    let sees = |from: &std::path::Path| {
        out(&rig
            .command()
            .current_dir(from)
            .arg("machines")
            .output()
            .unwrap())
        .contains("(the files here now)")
    };
    assert!(sees(&linked) && sees(&nested));
    fs::write(linked.join("extra"), "new\n").unwrap();
    assert!(!sees(&nested) && current());
    fs::remove_file(linked.join("extra")).unwrap();
    fs::write(linked.join("a.txt"), "linked edit\n").unwrap();
    assert!(!sees(&linked) && !sees(&nested));
    assert!(current());
    let other = rig.home.join("other");
    rig.git(&["init", "-q", other.to_str().unwrap()]);
    let list = rig.command().arg("machines").current_dir(&other).output();
    assert!(!out(&list.unwrap()).contains("Earlier"));
    // Without its machine what came is still found.
    let config = rig.read(".config/oms/config.toml");
    rig.config("");
    for words in [&["attach", &one][..], &["attach", &one, "--get", "x"]] {
        let away = rig.cli(words);
        assert!(
            !away.status.success() && err(&away).contains(&here),
            "{away:?}"
        );
    }
    rig.config(&config);

    // The machine goes away before the results came. The run is what it was.
    let away = "echo 'ssh: connect to host lab.invalid port 22: Connection timed out' > ~/../far.fail; exit 3";
    let second = rig.cli(&["on", "lab", "--", &script(away)]);
    assert_eq!(place(&second), place(&first));
    assert_eq!((second.status.code(), &*out(&second)), (Some(3), "said\n"));
    let two = id(&second);
    let said = err(&second);
    assert!(said.contains("results not fetched yet: ssh:"), "{said}");
    assert_eq!(run(&rig, &two)["exit_code"], 3);
    fs::remove_file(rig.home.join("far.fail")).unwrap();
    let state = |id: &str| {
        let all = copies(&rig, &["storage"]);
        let runs = used_by(&all, id)["runs"].as_array().unwrap().clone();
        let run = runs.into_iter().find(|r| r["id"] == id).unwrap();
        (run["stage"].clone(), run["results"].clone())
    };
    assert_eq!(state(&one), (json!("read"), json!("complete")));
    assert_eq!(state(&two), (json!("unread"), json!("partial")));

    // Its copy waits: the next run gets another one, and no cleanup takes it.
    let third = rig.cli(&["on", "lab", "--", &script(away)]);
    let three = id(&third);
    assert_ne!(place(&third), place(&second));
    fs::remove_file(rig.home.join("far.fail")).unwrap();
    // The connection breaks inside the log, and the results still come once.
    rig.put("far.cut", "700");
    let more = rig.cli(&["attach", &two]);
    assert_eq!(more.status.code(), Some(3), "{more:?}");
    assert_eq!(came(&manifest(&rig, &two), "out/deep/r.json"), "1\n");
    assert_eq!(state(&two), (json!("read"), json!("complete")));
    let starts = rig.read("far/starts");
    assert_eq!(starts.lines().filter(|l| *l == two).count(), 1);

    // The user gives up what did not come of the third: its copy is free again.
    fs::remove_dir_all(Path::new(&place(&third)).join("out")).unwrap();
    let keep = copies(&rig, &["cleanup", "--yes"]);
    let kept = used_by(&keep, &three);
    assert!(there(kept), "{kept}");
    let why = kept["keep"].as_str().unwrap();
    assert!(why.contains("were not all fetched"), "{why}");
    assert!(rig.cli(&["attach", &three, "--forget"]).status.success());
    let gone = copies(&rig, &["cleanup", "--yes"]);
    assert!(!there(used_by(&gone, &three)), "{gone:?}");
    let shown = out(&rig.cli(&["storage", "--machine", "lab"]));
    assert!(shown.contains("output read, results fetched"), "{shown}");
    assert!(shown.contains("here: 6 fetched files"), "{shown}");
    // The user can still have the large file, and that settles nothing anew.
    let (got, all) = fetched(&rig, &one, &["out/big"]);
    assert!(got.status.success(), "{got:?}");
    assert_eq!(all["collected"], "complete");
    fs::remove_dir_all(rig.home.join(".local/state/oms/remote/files").join(&one)).unwrap();
    let gone = rig.cli(&["attach", &one]);
    assert!(
        err(&gone).contains("are not there any more; `oms attach"),
        "{gone:?}"
    );
}

#[test]
fn a_pattern_that_nothing_matches_is_named_and_holds_no_copy() {
    let rig = rig();
    results(&rig, &["out/*.json", "out/*.jsn"]);
    // One that failed need not have written any.
    let failed = rig.cli(&["on", "lab", "--", "exit 4"]);
    assert_eq!(manifest(&rig, &id(&failed))["collected"], "complete");
    let good = rig.cli(&["on", "lab", "--", "mkdir out; echo 1 > out/r.json"]);
    assert!(good.status.success(), "{good:?}");
    assert_eq!(place(&good), place(&failed));
    let said = err(&good);
    assert!(
        said.contains("results: 2 files in")
            && said.contains("nothing there matches out/*.jsn")
            && !said.contains("--forget"),
        "{said}"
    );
    let all = manifest(&rig, &id(&good));
    assert_eq!(all["collected"], "complete", "{all:#}");
    assert_eq!(all["files"].as_array().unwrap().len(), 2, "{all:#}");
    // The next one goes on in the same copy, with what was built there.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let next = rig.cli(&["on", "lab", "--", "echo 2 > out/s.json"]);
    assert_eq!(place(&next), place(&good));
    // What the one before wrote is not its result.
    let all = manifest(&rig, &id(&next));
    assert_eq!(came(&all, "out/s.json"), "2\n");
    assert!(!all.to_string().contains("out/r.json"), "{all:#}");
}

#[test]
fn a_job_brings_its_log_and_results_for_each_time_it_ran() {
    let rig = rig();
    cluster(&rig);
    results(&rig, &["out", "!out/*.log"]);
    let sent = rig.cli(&["on", "lab", "--submit", "--", "--time=1:00:00", "job.sh"]);
    let job = id(&sent);
    let dir = rig.json(&["machines"])["running"][0]["directory"].clone();
    let dir = Path::new(dir.as_str().unwrap());
    fs::create_dir(dir.join("out")).unwrap();
    // It is new and left out, so it is no result that came.
    fs::write(dir.join("out/run.log"), "x").unwrap();
    let write = |text: &str| fs::write(dir.join("out/r.json"), text).unwrap();
    fs::write(dir.join("slurm-101.out"), "the log\n").unwrap();
    set(&rig, "101", 1, "COMPLETED");
    let text = rig.read("far/slurm/101");
    let submitted: i64 = text.lines().nth(7).unwrap().parse().unwrap();
    let read = rig.home.join(format!(".local/state/oms/remote/{job}.read"));
    let attach = |at: i64| {
        let done = rig.cli(&["attach", &job, "--every", "1"]);
        assert!(done.status.success(), "{done:?}");
        let all = manifest(&rig, &format!("{job}-{at}"));
        (all["collected"].clone(), read.exists(), all)
    };
    // Its results are not there yet, so nothing of it counts as read.
    let (state, read, all) = attach(submitted);
    assert_eq!((state, read), (json!("partial"), false));
    assert_eq!(came(&all, "slurm-101.out"), "the log\n");
    let line = || out(&rig.cli(&["machines"]));
    assert!(line().contains("; some results in "), "{}", line());

    // Nobody knows whether it runs again: what comes may change, and comes again.
    let squeue = "far/slurm/fail.squeue";
    rig.put(squeue, "Unable to contact slurm controller\n");
    write("half");
    let (state, read, all) = attach(submitted);
    assert_eq!((state, read), (json!("partial"), false));
    assert_eq!(file(&all, "out/r.json")["provisional"], true);
    assert!(all["completed_ms"].is_null());
    fs::remove_file(rig.home.join(squeue)).unwrap();
    write("one");
    let (state, read, all) = attach(submitted);
    assert_eq!((state, read), (json!("complete"), true));
    assert_eq!(came(&all, "out/r.json"), "one");
    assert!(line().contains("; results in "), "{}", line());

    // Slurm ran it again: that is another attempt, with results of its own.
    set(&rig, "101", 8, &(submitted + 100).to_string());
    write("two");
    let (state, read, next) = attach(submitted + 100);
    assert_eq!((state, read), (json!("complete"), true));
    assert_eq!(came(&next, "out/r.json"), "two");
    assert_eq!(came(&all, "out/r.json"), "one");
    let completed = next["completed_ms"].as_i64().unwrap();
    assert!(completed > all["completed_ms"].as_i64().unwrap());
    let saved: Value =
        serde_json::from_str(&rig.read(&format!(".local/state/oms/runs/{job}/run.json"))).unwrap();
    let requested = saved["remote"]["requested_ms"].as_i64().unwrap();
    let fits = rig.json(&["jobs", "--machine", "lab", "--cpus", "1"]);
    let timing = &fits["machines"][0]["timing"];
    assert_eq!(timing["example"], job);
    assert_eq!(timing["through_collection_ms"], completed - requested);
}

/// Slurm names the directory of a job without the links on the way to it, and nobody
/// follows the job: a display that looks brings its results, also when something else
/// had learned that it ended.
#[test]
fn a_look_brings_the_results_of_a_job_that_nobody_followed() {
    let rig = rig();
    cluster(&rig);
    results(&rig, &["out/*.json"]);
    fs::create_dir_all(rig.repo.join("exp")).unwrap();
    fs::create_dir_all(rig.home.join("far/disk")).unwrap();
    symlink(rig.home.join("far/disk"), rig.home.join("far/.oms")).unwrap();
    // The answer of sbatch is lost: only its directory tells which job it is.
    let late = ["--", "--late", "--time=1:00:00", "job.sh"];
    let sent = rig.cli(&[&["on", "lab", "--submit"], &late[..]].concat());
    assert!(out(&sent).contains("as job 101"), "{sent:?}");
    let job = id(&sent);
    let submitted = rig.read("far/slurm/101");
    let submitted = submitted.lines().nth(7).unwrap().to_string();
    let dir = rig.json(&["machines"])["running"][0]["directory"].clone();
    let dir = Path::new(dir.as_str().unwrap());
    assert!(dir.starts_with(fs::canonicalize(rig.home.join("far/disk")).unwrap()));
    fs::create_dir(dir.join("out")).unwrap();
    fs::write(dir.join("out/r.json"), "one").unwrap();
    fs::write(dir.join("slurm-101.out"), "the log\n").unwrap();
    set(&rig, "101", 1, "COMPLETED");
    // The same words from another directory are another job, and its check sees that the
    // first one ended.
    let mut next = rig.command();
    let next = next.args(["on", "lab", "--submit", "--", "--time=1:00:00", "job.sh"]);
    let next = next.current_dir(rig.repo.join("exp")).output().unwrap();
    assert!(next.status.success(), "{next:?}");
    assert_eq!(run(&rig, &job)["status"], "succeeded");
    let mut server = rig.serve();
    let kept = format!(".local/state/oms/remote/files/{job}-{submitted}.json");
    eventually("its results are here", || {
        let ask = json!({"cwd": rig.repo, "refresh": true});
        server.call("machines.status", ask).unwrap();
        rig.home.join(&kept).exists() && rig.read(&kept).contains("\"complete\"")
    });
    let all = manifest(&rig, &format!("{job}-{submitted}"));
    assert_eq!(came(&all, "out/r.json"), "one");
    // Nobody has seen its output, so its copy stays.
    let read = rig.home.join(format!(".local/state/oms/remote/{job}.read"));
    assert!(!read.exists());
    // Once somebody has, what the user removes here does not come back by itself.
    assert!(rig.cli(&["attach", &job]).status.success() && read.exists());
    fs::remove_dir_all(rig.home.join(".local/state/oms/remote/files")).unwrap();
    let ask = json!({"cwd": rig.repo, "refresh": true});
    server.call("machines.status", ask).unwrap();
    // What waits for a job looks at it: with Pi closed nobody else does, and seldom.
    let after = json!({"session": "s1", "cwd": rig.repo, "after_run": id(&next), "remind": "x"});
    server.call("schedule.set", after).unwrap();
    let dir = run(&rig, &id(&next))["remote"]["directory"].take();
    let dir = Path::new(dir.as_str().unwrap());
    fs::create_dir(dir.join("out")).unwrap();
    fs::write(dir.join("out/r.json"), "two").unwrap();
    fs::write(dir.join("slurm-102.out"), "the log\n").unwrap();
    set(&rig, "102", 1, "COMPLETED");
    let before = connections(&rig);
    assert!(rig.cli(&["schedule", "tick"]).status.success());
    assert_eq!(connections(&rig), before);
    assert_eq!(rig.schedules()[0]["state"], "active");
    fs::remove_dir_all(rig.home.join(".local/state/oms/cache")).unwrap();
    // A look counts only when it is later than what the record last learned.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    assert!(!rig.home.join(&kept).exists());
    assert!(rig.cli(&["schedule", "tick"]).status.success());
    // The look, then whether Slurm ran it again, and its files.
    assert_eq!(connections(&rig), before + 3);
    let next = run(&rig, &id(&next));
    assert_eq!(next["status"], "succeeded");
    let at = rig
        .read("far/slurm/102")
        .lines()
        .nth(7)
        .unwrap()
        .to_string();
    let all = manifest(&rig, &format!("{}-{at}", next["id"].as_str().unwrap()));
    assert_eq!(all["collected"], "complete");
    // A machine that hangs does not hold what waits for something else.
    fs::write(rig.repo.join("a.txt"), "more\n").unwrap();
    let more = rig.cli(&["on", "lab", "--submit", "--", "--time=1:00:00", "job.sh"]);
    for kept in fs::read_dir(rig.home.join(".local/state/oms/cache")).unwrap() {
        fs::remove_file(kept.unwrap().path()).unwrap();
    }
    std::thread::sleep(std::time::Duration::from_millis(1100));
    rig.put("far.slow", "45");
    let before = connections(&rig);
    let asked = std::time::Instant::now();
    for wait in [json!({"after_run": id(&more)}), json!({"in_minutes": 1})] {
        let mut ask = json!({"session": "s1", "cwd": rig.repo, "remind": "now"});
        (ask.as_object_mut().unwrap()).extend(wait.as_object().unwrap().clone());
        server.call("schedule.set", ask).unwrap();
    }
    rig.due(1);
    let here = json!({"session": "s1", "cwd": rig.repo});
    server.call("schedule.list", here).unwrap();
    server.until(|n| {
        n["method"] == "schedule.fired" && n["params"]["schedule"]["when"]["run"].is_null()
    });
    assert!(asked.elapsed().as_secs() < 30, "{:?}", asked.elapsed());
    assert_eq!(connections(&rig), before + 1, "it was asked");
}

#[test]
fn only_copies_that_hold_nothing_of_value_go_and_only_when_asked() {
    let rig = rig();
    cluster(&rig);
    let text = rig.read(".config/oms/config.toml");
    rig.config(&format!("{text}\n[machines.down]\nhost = \"down.invalid\""));
    let timeout = "ssh: connect to host down.invalid port 22: Connection timed out";
    fs::create_dir_all(rig.home.join("far-down.invalid")).unwrap();
    rig.put("far-down.invalid.fail", timeout);
    // Each on code of its own, so each in a copy of its own.
    let code = |n: &str| fs::write(rig.repo.join("a.txt"), n).unwrap();
    code("1\n");
    let result = id(&rig.cli(&["on", "lab", "--", "mkdir out; echo 1 > out/r.json"]));
    // This side went away, and the command ended later: nobody here read its output.
    code("2\n");
    let wait = |name: &str| format!("until [ -e ~/{name} ]; do sleep 0.1; done; echo {name}");
    let mut left = rig.command();
    left.args(["on", "lab", "--", &wait("go2")]);
    let mut left = left.spawn().unwrap();
    let live = || rig.json(&["machines"])["running"].clone();
    eventually("it runs", || live()[0]["progress"]["state"] == "running");
    let unread = live()[0]["id"].as_str().unwrap().to_string();
    left.kill().unwrap();
    left.wait().unwrap();
    rig.put("far/go2", "");
    code("3\n");
    let mut runs = rig.command();
    runs.args(["on", "lab", "--", &wait("go3")]);
    runs.stdout(std::process::Stdio::piped());
    let runs = runs.spawn().unwrap();
    let running = |all: Value| {
        let mut all = all.as_array().unwrap().clone();
        all.retain(|r| r["id"] != unread.as_str() && r["slurm"].is_null());
        all.first().and_then(|r| r["id"].as_str()).map(String::from)
    };
    eventually("it runs too", || running(live()).is_some());
    let running = running(live()).unwrap();
    code("4\n");
    let job = rig.cli(&["on", "lab", "--submit", "--", "--time=1:00:00", "job.sh"]);
    assert!(job.status.success(), "{job:?}");
    let job = rig.json(&["machines"])["running"].clone();
    let job = job
        .as_array()
        .unwrap()
        .iter()
        .find(|r| !r["slurm"].is_null());
    let job = job.unwrap()["id"].as_str().unwrap().to_string();
    code("5\n");
    let clean = id(&rig.cli(&["on", "lab", "--", "cat a.txt"]));
    let all = copies(&rig, &["storage"]);
    let place = Path::new(all[0]["path"].as_str().unwrap())
        .parent()
        .unwrap();
    fs::create_dir_all(place.join("mine")).unwrap();
    fs::write(place.join("mine/notes"), "mine").unwrap();
    // Something else may have a folder of its own beside the projects.
    rig.put("far/.oms/hooks/tree/keep", "theirs");

    let seen = copies(&rig, &["storage", "--size"]);
    assert_eq!(seen.len(), 6, "{seen:?}");
    for (id, stage) in [
        (&result, "read"),
        (&unread, "unread"),
        (&running, "running"),
        (&job, "pending"),
        (&clean, "read"),
    ] {
        let copy = used_by(&seen, id);
        assert_eq!(copy["runs"][0]["stage"], stage, "{id}: {copy}");
        assert!(copy["size_kb"].as_u64().is_some(), "{copy}");
    }
    assert_eq!(used_by(&seen, &result)["differs"], 1);
    assert_eq!(used_by(&seen, &clean)["differs"], 0);
    let shown = out(&rig.cli(&["storage", "--machine", "lab"]));
    assert!(shown.contains("ended, output not read yet"), "{shown}");
    assert!(shown.contains("not made by OMS"), "{shown}");
    // A machine nobody reaches is no machine without copies.
    let down = rig.json(&["storage", "--machine", "down"])["machines"][0].clone();
    assert_eq!(
        (&down["reached"], &down["copies"]),
        (&json!(false), &json!([]))
    );
    assert!(
        down["problem"].as_str().unwrap().contains("timed out"),
        "{down}"
    );
    let said = out(&rig.cli(&["cleanup", "--machine", "down"]));
    assert!(said.contains("down: not reached"), "{said}");

    // A record dropped here after its output was read keeps that said.
    assert!(rig.cli(&["attach", &clean, "--forget"]).status.success());
    // Asked only, nothing goes.
    let plan = copies(&rig, &["cleanup"]);
    let keep = |id: &str| {
        used_by(&plan, id)["keep"]
            .as_str()
            .unwrap_or("")
            .to_string()
    };
    for (id, why) in [
        (&result, "1 file differs from its commit"),
        (&unread, "was not read yet"),
        (&running, "runs there"),
        (&job, "waits in the queue"),
    ] {
        assert!(keep(id).contains(why), "{id}: {}", keep(id));
    }
    assert_eq!(used_by(&plan, &clean)["keep"], Value::Null);
    let mine = plan.iter().find(|c| c["made_by_oms"] == false).unwrap();
    assert_eq!(mine["keep"], "OMS did not make it");
    assert!(plan.iter().all(there));
    assert!(out(&rig.cli(&["cleanup", "--machine", "lab"])).contains("1 copy may go"));

    let gone = copies(&rig, &["cleanup", "--yes"]);
    let removed: Vec<_> = gone.iter().filter(|c| c["removed"] == true).collect();
    assert_eq!(removed, [used_by(&gone, &clean)]);
    assert!(!there(removed[0]));
    assert!(gone.iter().filter(|c| c["removed"] == false).all(there));
    assert!(place.join("mine/notes").exists());
    let result_file = Path::new(used_by(&gone, &result)["path"].as_str().unwrap());
    assert!(result_file.join("out/r.json").exists());
    // Once read, and once ended, they may go too.
    let read = rig.cli(&["attach", &unread]);
    // The login files of that cluster print a number first.
    assert_eq!(out(&read), "101\ngo2\n", "{read:?}");
    rig.put("far/go3", "");
    let ran = runs.wait_with_output().unwrap();
    assert!(out(&ran).ends_with("go3\n"), "{ran:?}");
    let gone = copies(&rig, &["cleanup", "--yes"]);
    let removed: Vec<_> = gone.iter().filter(|c| c["removed"] == true).collect();
    assert_eq!(removed.len(), 2, "{gone:?}");
    assert!(
        [&unread, &running]
            .iter()
            .all(|id| !there(used_by(&gone, id)))
    );
    assert_eq!(gone.iter().filter(|c| there(c)).count(), 3);

    // What Git ignores, such as a build cache, stays for the next run of that code.
    fs::write(rig.repo.join(".gitignore"), "cache/\n").unwrap();
    let cached = |script: &str| id(&rig.cli(&["on", "lab", "--", script]));
    let first = cached("mkdir -p cache; echo 1 >> cache/x");
    let second = cached("cat cache/x");
    let seen = copies(&rig, &["cleanup", "--size"]);
    let copy = used_by(&seen, &first);
    assert_eq!(copy, used_by(&seen, &second));
    assert_eq!((&copy["differs"], &copy["ignored"]), (&json!(0), &json!(1)));
    assert_eq!(copy["keep"], "only ignored files (caches or results)");
    assert!(copy["size_kb"].as_u64().is_some(), "{copy}");
    assert_eq!(rig.read("far/.oms/hooks/tree/keep"), "theirs");
}

#[test]
fn a_build_cache_marker_is_found_only_in_the_snapshot_that_left_it() {
    let rig = rig();
    // What Git ignores, such as a build cache, stays in the copy of one commit.
    fs::write(rig.repo.join(".gitignore"), "cache/\n").unwrap();
    let jobs = |cache: &str| {
        rig.cli(&[
            "jobs",
            "--machine",
            "lab",
            "--cpus",
            "1",
            "--build-cache",
            cache,
        ])
    };
    let check = |expected: &str| {
        let result = jobs("cache/x");
        assert!(
            result.status.success() && out(&result).contains(expected),
            "{result:?}"
        );
    };
    let run = |command: &str| {
        let result = rig.cli(&["on", "lab", "--", command]);
        assert!(result.status.success(), "{result:?}");
    };
    let build = "mkdir -p cache; echo marker > cache/x";
    run(build);
    check("build cache marker found");
    let mut server = rig.serve();
    let want = json!({"cwd": rig.repo, "machine": "lab", "build_cache": "cache/x"});
    let fit = server.call("machines.fit", want).unwrap();
    assert_eq!(fit["machines"][0]["build_cache"], true, "{fit}");
    drop(server);

    // Another commit is another copy, which has no cache of its own yet.
    fs::write(rig.repo.join("a.txt"), "changed\n").unwrap();
    rig.git(&["commit", "-qam", "next"]);
    check("no build cache marker");
    run(build);
    check("build cache marker found");
    run(": > cache/x");
    check("no build cache marker");
    run("rm cache/x && ln -s ../a.txt cache/x");
    check("no build cache marker");
    assert!(out(&jobs("a.txt")).contains("no build cache marker"));

    // A path that leaves the project is refused before any connection.
    let before = connections(&rig);
    for path in ["../outside", "/absolute", "cache/.env", ".git/config"] {
        let outside = jobs(path);
        assert!(!outside.status.success(), "{outside:?}");
    }
    assert_eq!(connections(&rig), before);
}

#[test]
fn a_start_and_a_cleanup_never_take_the_same_copy() {
    let rig = rig();
    let first = rig.cli(&["on", "lab", "--", "true"]);
    assert!(first.status.success());
    // The next start takes that copy and stops before its run says so.
    tool(
        &rig,
        "mkdir",
        "#!/bin/sh\ncase $* in */runs/*) [ ! -e ~/pause ] || { : >~/paused; until [ -e ~/go ]; do sleep 0.05; done; } ;; esac\nPATH=${PATH#*:} exec mkdir \"$@\"\n",
    );
    rig.put("far/pause", "");
    let mut start = rig.command();
    start.args(["on", "lab", "--", "git rev-parse HEAD; pwd -P"]);
    start.stdout(std::process::Stdio::piped());
    let start = start.spawn().unwrap();
    eventually("the start holds its copy", || {
        rig.home.join("far/paused").exists()
    });
    let mut cleanup = rig.command();
    cleanup.args(["cleanup", "--yes", "--machine", "lab"]);
    cleanup.stderr(std::process::Stdio::piped());
    let mut cleanup = cleanup.spawn().unwrap();
    let said = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let reader = {
        let (said, from) = (said.clone(), cleanup.stderr.take().unwrap());
        std::thread::spawn(move || {
            use std::io::BufRead;
            for line in std::io::BufReader::new(from).lines() {
                *said.lock().unwrap() += &(line.unwrap() + "\n");
            }
        })
    };
    eventually("the cleanup waits", || {
        said.lock().unwrap().contains("waits for a start")
    });
    rig.put("far/go", "");
    let ran = start.wait_with_output().unwrap();
    assert!(ran.status.success(), "{ran:?}");
    assert!(cleanup.wait().unwrap().success());
    reader.join().unwrap();
    let lines: Vec<_> = out(&ran).lines().map(String::from).collect();
    assert_eq!(lines[0], rig.git(&["rev-parse", "HEAD"]).trim());
    let copy = copies(&rig, &["storage"]);
    assert_eq!(copy.len(), 1);
    assert_eq!(copy[0]["path"], lines[1]);
    assert_eq!(copy[0]["runs"].as_array().unwrap().len(), 2);
    // Where no lock can be taken, nothing goes.
    tool(&rig, "flock", "#!/bin/sh\nexit 69\n");
    let kept = copies(&rig, &["cleanup", "--yes"]);
    assert!(
        kept[0]["keep"].as_str().unwrap().contains("no locks"),
        "{kept:?}"
    );
    assert!(there(&kept[0]));
    fs::remove_file(rig.home.join("far/bin/flock")).unwrap();
    let gone = copies(&rig, &["cleanup", "--yes"]);
    assert!(gone[0]["removed"] == true && !there(&gone[0]), "{gone:?}");
}

#[test]
fn a_full_disk_stops_a_start_before_it_leaves_anything_half_made() {
    let rig = rig();
    assert!(rig.cli(&["on", "lab", "--", "true"]).status.success());
    let trees = || {
        let all = fs::read_dir(rig.home.join("far/.oms")).unwrap();
        let all = all.flat_map(|p| fs::read_dir(p.unwrap().path().join("trees")).unwrap());
        let mut names: Vec<_> = all.map(|t| t.unwrap().file_name()).collect();
        names.sort();
        names
    };
    let uses = || {
        let all = fs::read_dir(rig.home.join("far/.oms")).unwrap();
        let all = all.flat_map(|p| fs::read_dir(p.unwrap().path().join("runs")).unwrap());
        all.filter(|r| r.as_ref().unwrap().path().join("tree").exists())
            .count()
    };
    let before = (trees(), uses());
    fs::write(rig.repo.join("a.txt"), "new\n").unwrap();
    let run = || rig.cli(&["on", "lab", "--", "echo ran >> ~/ran"]);
    tool(
        &rig,
        "df",
        "#!/bin/sh\nprintf 'Filesystem 1024-blocks Used Available Capacity Mounted on\\nfake 100 100 0 100%% /\\n'\n",
    );
    let full = run();
    assert!(
        !full.status.success() && err(&full).contains("the disk there is full"),
        "{full:?}"
    );
    assert_eq!((trees(), uses()), before);
    fs::remove_file(rig.home.join("far/bin/df")).unwrap();
    // The disk fills up in the middle of a copy.
    tool(
        &rig,
        "git",
        "#!/bin/sh\ncase $* in *'worktree add'*) eval \"t=\\${$(($# - 1))}\"; mkdir -p \"$t\"; echo half >\"$t/half\"; echo 'fatal: No space left on device' >&2; exit 128 ;; esac\nPATH=${PATH#*:} exec git \"$@\"\n",
    );
    let broken = run();
    assert!(
        err(&broken).contains("No space left on device"),
        "{broken:?}"
    );
    assert_eq!((trees(), uses()), before);
    fs::remove_file(rig.home.join("far/bin/git")).unwrap();
    // And once the copy is made: the run that named it lets it go again.
    tool(
        &rig,
        "mkdir",
        "#!/bin/sh\ncase $* in '-- empty'|*/runs/*/tmp) echo 'mkdir: No space left on device' >&2; exit 1 ;; esac\nPATH=${PATH#*:} exec mkdir \"$@\"\n",
    );
    // An empty local directory doesn't travel in the commit. Entering it
    // needs a mkdir, while starting at the root only needs the private tmp.
    let empty = rig.repo.join("empty");
    fs::create_dir(&empty).unwrap();
    let unentered = rig
        .command()
        .current_dir(empty)
        .args(["on", "lab", "--", "echo ran >> ~/ran"])
        .output()
        .unwrap();
    assert!(err(&unentered).contains("cannot enter"), "{unentered:?}");
    assert_eq!(uses(), before.1);
    let no_tmp = run();
    assert!(
        err(&no_tmp).contains("cannot make temporary directory"),
        "{no_tmp:?}"
    );
    assert_eq!(uses(), before.1);
    fs::remove_file(rig.home.join("far/bin/mkdir")).unwrap();
    assert_eq!(rig.read("far/ran"), "");
    assert!(run().status.success());
    assert_eq!((trees().len(), rig.read("far/ran")), (2, "ran\n".into()));
}

#[test]
fn no_run_takes_a_copy_while_anything_of_an_earlier_one_there_may_matter() {
    let rig = rig();
    // Settings that hide new files from `git status` hide no result.
    rig.put("far/.gitconfig", "[status]\n\tshowUntrackedFiles = no\n");
    let first = rig.cli(&["on", "lab", "--", "echo 1 > result"]);
    let next = rig.cli(&["on", "lab", "--", "true"]);
    assert_ne!(place(&first), place(&next));
    let plan = copies(&rig, &["cleanup", "--yes"]);
    let kept = used_by(&plan, &id(&first));
    assert!(there(kept) && kept["differs"] == 1, "{kept}");
    assert!(!there(used_by(&plan, &id(&next))), "{plan:?}");

    // Nobody here has read what this one said: the next run gets another copy.
    let mut left = rig.command();
    left.args([
        "on",
        "lab",
        "--",
        "until [ -e ~/go ]; do sleep 0.1; done; echo said",
    ]);
    let mut left = left.spawn().unwrap();
    let live = || rig.json(&["machines"])["running"].clone();
    eventually("it runs", || live()[0]["progress"]["state"] == "running");
    let record = live()[0].clone();
    left.kill().unwrap();
    left.wait().unwrap();
    rig.put("far/go", "");
    let (unread, dir) = (record["id"].as_str().unwrap(), record["directory"].clone());
    let exit = format!(
        "far/.oms/{}/runs/{unread}/exit",
        record["place"].as_str().unwrap()
    );
    eventually("it ends there", || rig.home.join(&exit).exists());
    let after = rig.cli(&["on", "lab", "--", "true"]);
    assert_ne!(json!(place(&after)), dir);
    assert_eq!(out(&rig.cli(&["attach", unread])), "said\n");

    // A command in a directory of a copy, through a link, uses that copy. An empty
    // directory is nothing that Git sees.
    symlink(dir.as_str().unwrap(), rig.home.join("far/link")).unwrap();
    fs::create_dir(Path::new(dir.as_str().unwrap()).join("sub")).unwrap();
    let mut within = rig.command();
    within.args([
        "on",
        "lab",
        "--in",
        "~/link/sub",
        "--",
        "until [ -e ~/go2 ]; do sleep 0.1; done",
    ]);
    let within = within.spawn().unwrap();
    eventually("it runs within", || {
        live()[0]["progress"]["state"] == "running"
    });
    let plan = copies(&rig, &["cleanup", "--yes"]);
    let copy = plan.iter().find(|c| c["path"] == dir).unwrap();
    assert!(
        there(copy) && copy["keep"].as_str().unwrap().ends_with("runs there"),
        "{copy}"
    );
    rig.put("far/go2", "");
    assert!(within.wait_with_output().unwrap().status.success());

    // A copy whose state Git could not tell in time is no clean copy.
    fs::write(rig.repo.join("a.txt"), "slow\n").unwrap();
    let clean = rig.cli(&["on", "lab", "--", "true"]);
    tool(
        &rig,
        "git",
        "#!/bin/sh\ncase \" $* \" in *' status '*) exit 124 ;; esac\nPATH=${PATH#*:} exec git \"$@\"\n",
    );
    let slow = rig.cli(&["on", "lab", "--", "true"]);
    fs::remove_file(rig.home.join("far/bin/git")).unwrap();
    assert!(slow.status.success(), "{slow:?}");
    assert_ne!(place(&slow), place(&clean));

    // A run forgotten here long ago no longer vouches for what it left.
    fs::write(rig.repo.join("a.txt"), "old\n").unwrap();
    let old = id(&rig.cli(&["on", "lab", "--", "true"]));
    assert!(rig.cli(&["attach", &old, "--forget"]).status.success());
    let offered = || copies(&rig, &["cleanup"]);
    assert_eq!(used_by(&offered(), &old)["keep"], Value::Null);
    let mark = rig.home.join(format!(".local/state/oms/remote/{old}.read"));
    let long_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(91 * 86_400);
    fs::File::options()
        .write(true)
        .open(&mark)
        .unwrap()
        .set_modified(long_ago)
        .unwrap();
    let kept = offered();
    let kept = used_by(&kept, &old)["keep"].clone();
    assert!(
        kept.as_str().unwrap().starts_with("nobody here can tell"),
        "{kept}"
    );
}

/// Slurm's programs in `dir`, as `cluster` puts them in `far`.
fn slurm_in(rig: &Rig, dir: &str) {
    let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fake/slurm.sh");
    let fake = fs::canonicalize(fake).unwrap();
    rig.put(
        &format!("{dir}/.bash_profile"),
        "PATH=$HOME/modules:$PATH\n",
    );
    fs::create_dir_all(rig.home.join(dir).join("slurm")).unwrap();
    fs::create_dir_all(rig.home.join(dir).join("modules")).unwrap();
    for name in ["sbatch", "squeue", "sacct", "scancel", "scontrol", "sinfo"] {
        symlink(&fake, rig.home.join(dir).join("modules").join(name)).unwrap();
    }
}
/// A job as the fake keeps it: state, reason, GPUs, limit, exit code, directory, owner.
fn job(rig: &Rig, dir: &str, id: &str, lines: &[&str]) {
    rig.put(&format!("{dir}/slurm/{id}"), &(lines.join("\n") + "\n"));
}
/// What Slurm was asked since `from` calls, on every cluster.
fn asked(rig: &Rig, from: &[usize; 2]) -> Vec<String> {
    let all = ["far", "far-gpu-a"].map(|d| rig.read(&format!("{d}/slurm/calls")));
    let lines = all
        .iter()
        .zip(from)
        .flat_map(|(text, n)| text.lines().skip(*n));
    lines.map(String::from).collect()
}
fn counted(rig: &Rig) -> [usize; 2] {
    ["far", "far-gpu-a"].map(|d| rig.read(&format!("{d}/slurm/calls")).lines().count())
}

#[test]
fn a_running_server_neither_uses_stale_machine_limits_nor_expands_its_authority() {
    let rig = rig();
    cluster(&rig);
    let initial =
        "[machines.lab]\nscheduler = 'slurm'\n[machines.lab.submit]\nmax_gpus = 2\nmax_hours = 4\n";
    rig.config(initial);
    let mut server = rig.serve();
    let status = json!({"cwd": rig.repo});
    let before = server.call("machines.status", status.clone()).unwrap();
    assert_eq!(before["machines"][0]["submit"]["max_gpus"], 2);
    let changed = initial.replace("max_gpus = 2", "max_gpus = 4");
    rig.config(&changed);
    assert_eq!(
        rig.json(&["machines", "--json"])["machines"][0]["submit"]["max_gpus"],
        4
    );
    let fresh = server.call("machines.status", status.clone()).unwrap();
    assert_eq!(fresh["machines"][0]["submit"]["max_gpus"], 4);
    let calls = connections(&rig);
    rig.config(&initial.replace("max_gpus = 2", "max_gpus = 0"));
    let fit = server
        .call(
            "machines.fit",
            json!({"cwd":rig.repo,"gpus":1,"refresh":true}),
        )
        .unwrap();
    assert_eq!(fit["machines"][0]["eligible"], false);
    rig.config("[machines.lab]\nscheduler = 'slurm'\nenabled = false");
    let jobs = server
        .call("machines.jobs", json!({"machine":"lab","refresh":true}))
        .unwrap();
    assert_eq!(jobs["clusters"][0]["status"], "disabled");
    assert!(
        server
            .call("machines.status", json!({"cwd":rig.repo,"machine":"lab"}))
            .is_err()
    );
    rig.config("");
    assert_eq!(
        server.call("machines.status", status.clone()).unwrap()["machines"],
        json!([])
    );
    for text in [
        format!("{initial}[projects.p]\nbuild = 'missing'"),
        initial.replace("max_gpus = 2", "max_gpus = 'bad'"),
    ] {
        rig.config(&text);
        for (method, params) in [
            ("machines.status", status.clone()),
            ("machines.status", json!({"cwd":rig.repo,"machine":"lab"})),
            (
                "machines.fit",
                json!({"cwd":rig.repo,"gpus":1,"refresh":true}),
            ),
            ("machines.jobs", json!({"refresh":true})),
        ] {
            let err = server.call(method, params).unwrap_err();
            assert!(
                err["message"].as_str().unwrap().contains("config.toml"),
                "{method}: {err}"
            );
        }
    }
    assert_eq!(connections(&rig), calls);
    // Unrelated changes must not initialize a new worker account or block a query.
    rig.config(&format!("{initial}[accounts.added]\nprovider = 'claude'\n"));
    let after = server.call("machines.status", status).unwrap();
    assert_eq!(after["machines"], before["machines"]);
    assert!(!rig.home.join(".local/state/oms/accounts/added").exists());
}

#[test]
fn live_logs_read_both_streams_without_waiting_or_trusting_old_queue_paths() {
    let rig = rig();
    cluster(&rig);
    rig.put("far/slurm/version", "slurm-wlm 19.05.5\n");
    rig.put("far/slurm/clean.queue", "");
    let dir = rig.home.join("far/work space");
    let dir = dir.to_str().unwrap();
    let add = |id, state, owner| {
        job(
            &rig,
            "far",
            id,
            &[state, "None", "1", "1:00", "0:0", dir, owner],
        )
    };
    add("7", "RUNNING", "me");
    add("8", "RUNNING", "other");
    add("9", "PENDING", "me");
    rig.put("far/slurm/7.errors", &format!("{dir}/train.err\n"));
    rig.put("far/work space/slurm-7.out", "old step=300\n");
    rig.put(
        "far/work space/train.err",
        &format!(
            "first{}\rstep=163500/200000\npassword=private_example_12345\n",
            "x".repeat(50000)
        ),
    );
    let args = |id| ["jobs", "--machine", "lab", "--log", id];
    // Clap can waive a required --gpus when it conflicts with --log.
    for flag in ["--gpu-type", "--vram-gb"] {
        let r = rig.cli(&["jobs", "--machine", "lab", "--log", "7", flag, "16"]);
        assert_eq!(r.status.code(), Some(2), "{flag}: {r:?}");
    }
    let logs = rig.json(&args("running"));
    let text = logs["text"].as_str().unwrap();
    for needle in [
        "lab 7 RUNNING",
        "stdout",
        "old step=300",
        "stderr",
        "step=163500/200000",
        "modified",
    ] {
        assert!(text.contains(needle), "{text}");
    }
    assert!(text.len() < 5000 && !text.contains("first") && !text.contains("private_example"));
    assert_eq!(rig.read("far/slurm/calls").lines().count(), 1);
    for id in ["8", "9", "7;exit"] {
        assert!(!rig.cli(&args(id)).status.success());
    }
    add("11_2", "RUNNING", "me");
    rig.put("far/work space/slurm-1102.out", "");
    for id in ["running", "11"] {
        assert!(!rig.cli(&args(id)).status.success());
    }
    assert!(out(&rig.cli(&args("11_2"))).contains("0 bytes"));
    fs::remove_file(rig.home.join("far/work space/train.err")).unwrap();
    symlink("slurm-7.out", rig.home.join("far/work space/train.err")).unwrap();
    assert!(out(&rig.cli(&args("7"))).contains("refused"));
    fs::remove_file(rig.home.join("far/work space/slurm-7.out")).unwrap();
    assert!(!rig.cli(&args("7")).status.success());
    rig.put("far/slurm/fail.squeue", "squeue: unavailable now");
    let failed = rig.cli(&args("7"));
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("unavailable now"));
}

#[test]
fn every_job_of_the_user_is_seen_on_every_cluster_and_none_is_touched() {
    let rig = rig();
    cluster(&rig);
    let limits = "[machines.lab.submit]\nmax_gpus = 4\nmax_hours = 4\n";
    rig.config(&format!(
        "[machines.lab]\nscheduler = \"slurm\"\n{limits}\
         [machines.gpu]\nhost = \"gpu-a\"\nscheduler = \"slurm\"\n\
         [machines.down]\nscheduler = \"slurm\"\n[machines.down.submit]\nmax_gpus = 8\nmax_hours = 9\n\
         [machines.slow]\nscheduler = \"slurm\"\n\
         [machines.old]\nscheduler = \"slurm\"\nuntil = \"2020-01-31\"\n[machines.old.submit]\nmax_gpus = 8\nmax_hours = 9\n\
         [machines.nos]\nscheduler = \"slurm\"\n[machines.box]\nhost = \"lab\""
    ));
    // One job of OMS, 101 on lab; the same number on the other cluster is another job.
    let submit = [
        "on",
        "lab",
        "--submit",
        "--",
        "--gpus=1",
        "--time=1:00:00",
        "job.sh",
    ];
    let sent = rig.cli(&submit);
    assert!(out(&sent).contains("as job 101"), "{sent:?}");
    let oms = out(&sent)
        .split("attach ")
        .nth(1)
        .unwrap()
        .split('`')
        .next()
        .unwrap()
        .to_string();
    let w = "/work";
    job(
        &rig,
        "far",
        "150",
        &["RUNNING", "None", "2", "2:00:00", "0:0", w],
    );
    job(
        &rig,
        "far",
        "160",
        &["RUNNING", "None", "8", "2:00:00", "0:0", w, "other"],
    );
    job(
        &rig,
        "far",
        "170",
        &["FAILED", "NonZeroExitCode", "1", "1:00:00", "3:0", w],
    );
    job(
        &rig,
        "far",
        "171",
        &["TIMEOUT", "TimeLimit", "1", "1:00:00", "0:0", w],
    );
    job(
        &rig,
        "far",
        "180",
        &["PENDING", "QOSMaxGRESPerUser", "4", "4:00:00", "0:0", w],
    );
    job(
        &rig,
        "far",
        "200_1",
        &["RUNNING", "None", "1", "1:00:00", "0:0", w],
    );
    job(
        &rig,
        "far",
        "200_2",
        &["PENDING", "Priority", "1", "1:00:00", "0:0", w],
    );
    for gone in ["170", "171"] {
        rig.put(&format!("far/slurm/{gone}.gone"), "");
    }
    slurm_in(&rig, "far-gpu-a");
    job(
        &rig,
        "far-gpu-a",
        "101",
        &["RUNNING", "None", "1", "UNLIMITED", "0:0", w],
    );
    // Its accounting is out of reach, another machine does not answer, a third is slow.
    rig.put(
        "far-gpu-a/slurm/fail.sacct",
        "sacct: error: Connection refused\n",
    );
    slurm_in(&rig, "far-down");
    rig.put(
        "far-down.fail",
        "ssh: connect to host down port 22: Connection timed out",
    );
    slurm_in(&rig, "far-slow");
    rig.put("far-slow.slow", "4");
    // One where Slurm's programs are not found at all.
    fs::create_dir_all(rig.home.join("far-nos")).unwrap();

    let before = (counted(&rig), connections(&rig));
    let started = std::time::Instant::now();
    let earliest = oms_core::now() - 86400;
    let all = rig.json(&["jobs", "--wait", "2"]);
    let latest = oms_core::now() - 86400;
    assert!(
        started.elapsed().as_secs() < 4,
        "one slow machine holds up the rest"
    );
    let status: Vec<_> = all["clusters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["name"].as_str().unwrap().to_string(),
                c["status"].as_str().unwrap().to_string(),
                c["accounting"].clone(),
            )
        })
        .collect();
    let want = [
        ("down", "unreachable", Value::Null),
        ("gpu", "ok", json!("no_answer")),
        ("lab", "ok", json!("answered")),
        ("nos", "no_slurm", Value::Null),
        ("old", "expired", Value::Null),
        ("slow", "slow", Value::Null),
    ];
    let want: Vec<_> = want
        .iter()
        .map(|(n, s, a)| (n.to_string(), s.to_string(), a.clone()))
        .collect();
    assert_eq!(status, want, "{all:#}");
    let jobs = all["jobs"].as_array().unwrap();
    let find = |machine: &str, id: &str, task: Value| {
        let found = jobs
            .iter()
            .find(|j| j["machine"] == machine && j["id"] == id && j["task"] == task);
        found
            .unwrap_or_else(|| panic!("{machine} {id}: {all:#}"))
            .clone()
    };
    assert_eq!(find("lab", "101", Value::Null)["oms"], oms.as_str());
    assert_eq!(find("gpu", "101", Value::Null)["oms"], Value::Null);
    let own = find("lab", "150", Value::Null);
    assert_eq!(
        (&own["phase"], &own["gpus"], &own["gpu_type"], &own["left"]),
        (&json!("running"), &json!(2), &json!("a100"), &json!(7195))
    );
    assert_eq!(own["output"], "/work/slurm-150.out");
    assert!(jobs.iter().all(|j| j["id"] != "160"), "another user's job");
    let failed = find("lab", "170", Value::Null);
    assert_eq!(
        (&failed["phase"], &failed["exit"]),
        (&json!("failed"), &json!([3, 0]))
    );
    assert_eq!(find("lab", "171", Value::Null)["state"], "TIMEOUT");
    assert_eq!(
        find("lab", "180", Value::Null)["reason"],
        "QOSMaxGRESPerUser"
    );
    assert_eq!(find("lab", "200", json!("1"))["phase"], "running");
    assert_eq!(find("lab", "200", json!("2"))["reason"], "Priority");
    for row in jobs {
        assert_eq!(keys(row), names(&contract()["cluster_job"]));
    }
    assert_eq!(keys(&all["clusters"][0]), names(&contract()["cluster"]));
    // Only read, and the accounting only for the window.
    let calls = asked(&rig, &before.0);
    assert!(
        calls
            .iter()
            .all(|c| c.starts_with("squeue --me ") || c.starts_with("sacct ")),
        "{calls:?}"
    );
    let sacct = calls.iter().filter(|c| c.starts_with("sacct"));
    for call in sacct.clone() {
        let time = call
            .split_once("--starttime ")
            .unwrap()
            .1
            .split_whitespace()
            .next()
            .unwrap();
        let date = std::process::Command::new("date")
            .args(["-d", time, "+%s"])
            .output()
            .unwrap();
        let seconds = out(&date).trim().parse::<i64>().unwrap();
        assert!((earliest..=latest).contains(&seconds), "{call}");
    }
    assert_eq!(sacct.count(), 2);
    let ssh = rig.read("ssh-calls");
    assert!(
        !ssh.contains("-- old ") && !ssh.contains("-- box "),
        "{ssh}"
    );

    // While accounting is down, the other queue reports completion of 101.
    // This must neither end lab's job nor permit a second submission there.
    job(
        &rig,
        "far-gpu-a",
        "101",
        &["COMPLETED", "None", "1", "UNLIMITED", "0:0", w],
    );
    // The user asks again, with time enough: every machine is asked anew, also those
    // that failed a moment ago, and the slow one answers.
    let text = out(&rig.cli(&["jobs", "--wait", "8"]));
    let new: Vec<_> = rig
        .read("ssh-calls")
        .lines()
        .skip(before.1)
        .map(String::from)
        .collect();
    for again in ["-- down ", "-- slow ", "-- lab "] {
        let tried = new.iter().filter(|c| c.contains(again)).count();
        assert_eq!(tried, 2, "{again}{new:?}");
    }
    assert!(
        text.contains("slow: ok, no jobs (ended: last 24 h)"),
        "{text}"
    );
    // An agent shares those readings, and leaves the one that failed alone for a while.
    let (calls, ssh) = (asked(&rig, &[0, 0]).len(), connections(&rig));
    let mut server = rig.serve();
    for _ in 0..2 {
        let mine = server
            .call("machines.jobs", json!({"refresh": true}))
            .unwrap();
        assert!(
            mine["text"].as_str().unwrap().contains("down: unreachable"),
            "{mine}"
        );
        let text = mine["text"].as_str().unwrap();
        assert!(
            text.contains("and 4 more") && text.contains("machine"),
            "{text}"
        );
        assert_eq!(mine["jobs"].as_array().unwrap().len(), 8);
    }
    drop(server);
    assert_eq!(
        (asked(&rig, &[0, 0]).len(), connections(&rig)),
        (calls, ssh)
    );
    for line in [
        "gpu: ok, 1 done; its accounting did not answer, so ended jobs are missing",
        "  gpu 101 a job COMPLETED",
        "lab: ok, 2 running, 3 waiting, 2 failed (ended: last 24 h)",
        "old: not asked: its use ended on 2020-01-31",
        &format!("  lab 101 a job PENDING (Priority), gpu, 1 a100 GPU, OMS {oms}, log "),
        "  lab 200_2 a job PENDING (Priority), gpu, 1 a100 GPU, log /work/slurm-20002.out",
        "  lab 170 a job FAILED, gpu, 1 a100 GPU, 00:00:05, exit 3\n",
    ] {
        assert!(text.contains(line), "{line}\n{text}");
    }
    assert!(
        text.contains("down: unreachable (ssh: connect to host down"),
        "{text}"
    );
    assert_eq!(text.matches(&format!("OMS {oms}")).count(), 1, "{text}");
    let live = rig.json(&["machines"])["running"].clone();
    assert_eq!(live.as_array().unwrap().len(), 1, "{live}");
    assert_eq!(live[0]["id"], oms);
    assert_eq!(live[0]["slurm"]["job"], "101");
    let twin = rig.cli(&submit);
    assert!(
        err(&twin).contains(&format!("the same job was submitted as {oms}")),
        "{twin:?}"
    );
    let failed = out(&rig.cli(&["jobs", "--failed", "--machine", "lab"]));
    let rows: Vec<_> = failed.lines().filter(|l| l.starts_with("  ")).collect();
    assert_eq!(rows.len(), 2, "{failed}");
    assert!(
        rows.iter()
            .all(|r| r.contains("FAILED") || r.contains("TIMEOUT")),
        "{failed}"
    );

    // A cluster without accounting says so.
    rig.put(
        "far/slurm/fail.sacct",
        "sacct: error: Slurm accounting storage is disabled\n",
    );
    let long = rig.cli(&["jobs", "--since", "9223372036854775807d"]);
    assert!(err(&long).contains("7d at most"), "{long:?}");
    let none = rig.json(&["jobs", "--machine", "lab", "--since", "2h"]);
    assert_eq!(none["clusters"][0]["accounting"], "off", "{none:#}");
    assert!(
        none["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .all(|j| j["id"] != "170")
    );
    fs::remove_file(rig.home.join("far/slurm/fail.sacct")).unwrap();

    // Where 2 GPUs could go: limits first, then what the nodes have. Machines that the
    // limits rule out are not asked.
    rig.program(
        "far/bin/nvidia-smi",
        "#!/bin/sh\ncase $* in *query-gpu*) echo 'G1, Tesla V100, 16384, 0, 0, 550.1' ;; esac",
    );
    let before = (counted(&rig), connections(&rig));
    let fit = out(&rig.cli(&[
        "jobs",
        "--gpus",
        "2",
        "--gpu-type",
        "a100",
        "--hours",
        "2",
        "--wait",
        "2",
    ]));
    for line in [
        "lab: eligible; gpu: 3 of 8 a100 GPUs free on 2 nodes, at most 3 on one, limit 1-00:00:00; you have 2 running and 3 waiting there",
        "gpu: not eligible: OMS may not submit there: no [machines.gpu.submit]",
        "down: unknown; unreachable (ssh: connect",
        "old: not eligible: its use ended on 2020-01-31",
        "slow: not eligible: OMS may not submit there",
        "box: not eligible: it has 0 a100 GPUs",
    ] {
        assert!(fit.contains(line), "{line}\n{fit}");
    }
    let new: Vec<_> = rig
        .read("ssh-calls")
        .lines()
        .skip(before.1)
        .map(String::from)
        .collect();
    assert!(
        new.iter()
            .all(|c| c.contains("-- lab ") || c.contains("-- down ")),
        "{new:?}"
    );
    let calls = asked(&rig, &before.0);
    assert!(
        calls
            .iter()
            .all(|c| ["squeue --me ", "sacct ", "sinfo ", "scontrol show "]
                .iter()
                .any(|p| c.starts_with(p))),
        "{calls:?}"
    );
    let other = out(&rig.cli(&["jobs", "--gpus", "2", "--gpu-type", "h100"]));
    assert!(
        other.contains(
            "lab: not eligible: no h100 GPUs in any partition that sinfo shows; seen: a100"
        ),
        "{other}"
    );
    let much = out(&rig.cli(&["jobs", "--gpus", "4", "--hours", "5"]));
    assert!(
        much.contains("lab: not eligible: over max_hours = 4; OMS jobs there hold 1 GPUs"),
        "{much}"
    );
    // What an agent gets: the same, short.
    let mut server = rig.serve();
    let want = json!({"cwd": rig.repo, "gpus": 2});
    let fit = server.call("machines.fit", want).unwrap();
    assert_eq!(keys(&fit["machines"][0]), names(&contract()["fit"]));
    assert_eq!(fit["machines"][0]["name"], "lab");
    assert_eq!(fit["machines"][0]["eligible"], true);
    assert_eq!(fit["machines"][1]["name"], "down");
    assert_eq!(fit["machines"][1]["eligible"], Value::Null);
    let text = fit["text"].as_str().unwrap();
    assert!(
        text.starts_with("Where a job of 2 GPUs could go.") && text.lines().count() == 9,
        "{text}"
    );
    let mine = server
        .call("machines.jobs", json!({"failed": true}))
        .unwrap();
    assert!(
        mine["text"]
            .as_str()
            .unwrap()
            .contains("  lab 171 a job TIMEOUT"),
        "{mine}"
    );
    drop(server);
    // A partition without GPUs, and as many jobs as are allowed: each with its reason.
    let config = fs::read_to_string(rig.home.join(".config/oms/config.toml")).unwrap();
    for (limit, why) in [
        ("partitions = [\"cpu\"]", "no GPUs in partitions cpu"),
        ("max_jobs = 1", "OMS has 1 jobs there, and max_jobs = 1"),
    ] {
        let with = format!("max_gpus = 4\n{limit}\n");
        rig.config(&config.replacen("max_gpus = 4\n", &with, 1));
        let fit = out(&rig.cli(&["jobs", "--gpus", "2", "--wait", "2"]));
        let line = format!("lab: not eligible: {why}");
        assert!(fit.contains(&line), "{line}\n{fit}");
    }
    // A `sinfo` that fails or hangs is said, and takes nothing else with it. Another
    // `setup` is another reading, so each is asked anew.
    for (n, file, text, why) in [
        (
            1,
            "fail.sinfo",
            "sinfo: error: no controller\n",
            "error: no controller",
        ),
        (2, "slow.sinfo", "30", "no answer in 8 s"),
    ] {
        let setup = format!("[machines.lab]\nsetup = \"true {n}\"\n");
        rig.config(&config.replacen("[machines.lab]\n", &setup, 1));
        rig.put(&format!("far/slurm/{file}"), text);
        let fit = rig.json(&["jobs", "--gpus", "2", "--wait", "15"]);
        let machines = fit["machines"].as_array().unwrap();
        let lab = machines.iter().find(|m| m["name"] == "lab").unwrap();
        assert_eq!(lab["eligible"], Value::Null, "{fit}");
        let why = format!("partitions unknown: sinfo: {why}");
        assert_eq!(lab["unknown"][0], why.as_str(), "{fit}");
        let look = out(&rig.cli(&["machines", "lab", "--refresh"]));
        assert!(look.contains(&why), "{look}");
        fs::remove_file(rig.home.join("far/slurm").join(file)).unwrap();
    }
    rig.config(&config);
    // Job numbers come round again: a job of the user in another directory, or one
    // submitted before the record began, is not OMS's job, and nothing ends it.
    let oms_job = |lines: &[(usize, &str)]| {
        let file = rig.home.join("far/slurm/101");
        let text = fs::read_to_string(&file).unwrap();
        let mut all: Vec<String> = text.lines().map(String::from).collect();
        for (line, word) in lines {
            all[line - 1] = word.to_string();
        }
        fs::write(file, all.join("\n") + "\n").unwrap();
        text
    };
    let first = oms_job(&[(8, "1700000000")]);
    let at = first.lines().nth(7).unwrap().to_string();
    let stop = rig.cli(&["attach", &oms, "--stop"]);
    assert!(
        err(&stop).contains("it is another job; nothing was cancelled"),
        "{stop:?}"
    );
    let dir = first.lines().nth(5).unwrap().to_string();
    oms_job(&[(6, "/somewhere/else"), (8, &at)]);
    let seen = rig.json(&["jobs", "--machine", "lab"]);
    let jobs = seen["jobs"].as_array().unwrap().iter();
    let job = jobs.clone().find(|j| j["id"] == "101").unwrap().clone();
    assert_eq!(job["oms"], Value::Null, "{job}");
    let stop = rig.cli(&["attach", &oms, "--stop"]);
    assert!(err(&stop).contains("it is another job"), "{stop:?}");
    oms_job(&[(6, &dir)]);
    // A look that finds it ends the row of those that did not: three would settle it as lost.
    let mut wait = rig.command();
    let mut wait = wait.args(["attach", &oms, "--every", "1"]).spawn().unwrap();
    eventually("it is found again", || {
        run(&rig, &oms)["remote"]["slurm"]["unsure"] == 0
    });
    wait.kill().unwrap();
    wait.wait().unwrap();
    // A stored job number is not permission to cancel when the queue has
    // forgotten it and accounting is unavailable.
    rig.put("far/slurm/101.gone", "");
    rig.put("far/slurm/fail.sacct", "sacct: error: Connection refused\n");
    let absent = rig.cli(&["attach", &oms, "--stop"]);
    assert!(
        !rig.read("far/slurm/calls").contains("scancel 101"),
        "{absent:?}"
    );
    assert!(err(&absent).contains("nothing was cancelled"), "{absent:?}");
    fs::remove_file(rig.home.join("far/slurm/fail.sacct")).unwrap();
    // An accounting row still saying PENDING is not a live queue observation.
    let stale = rig.cli(&["attach", &oms, "--stop"]);
    assert!(err(&stale).contains("nothing was cancelled"), "{stale:?}");
    fs::remove_file(rig.home.join("far/slurm/101.gone")).unwrap();
    // Its own job again: then it is ended, and said to be so only once Slurm shows it.
    rig.put("far/slurm/scancel.later", "");
    let stop = rig.cli(&["attach", &oms, "--stop"]);
    let said = format!("[{oms}: job 101 on lab: cancel requested; Slurm still shows PENDING]\n");
    assert_eq!(out(&stop), said, "{stop:?}");
    // Who only reads the record is to know as well.
    assert_eq!(run(&rig, &oms)["remote"]["slurm"]["stopping"], true);
    fs::remove_file(rig.home.join("far/slurm/scancel.later")).unwrap();
    let stop = rig.cli(&["attach", &oms, "--stop"]);
    assert_eq!(
        out(&stop),
        format!("[{oms}: job 101 on lab: CANCELLED]\n"),
        "{stop:?}"
    );
    assert!(rig.read("far/slurm/101").starts_with("CANCELLED"));
    // Nothing else was ever done to a job.
    let all = asked(&rig, &[0, 0]).join("\n");
    assert_eq!(all.matches("sbatch").count(), 1, "{all}");
    assert_eq!(
        all.matches("scancel").count(),
        2,
        "only its own job, when asked: {all}"
    );
    assert_eq!(
        all.matches("scontrol").count() - all.matches("scontrol show partition").count(),
        1,
        "only the release of its own job: {all}"
    );
}

#[test]
fn work_goes_where_its_data_and_room_are() {
    let rig = rig();
    rig.config(
        "[projects.repo]\ntrain = \"a\"\n\
         [machines.a]\ndata = \"~/data\"\nnotes = \"ask Kim at night\"\n\
         datasets = { \"casf@2016\" = \"casf\", \"bare@1\" = \"~/bare\", \"gone@1\" = \"gone\" }\n\
         [machines.b]\ndatasets = { \"casf@2020\" = \"/casf\" }\n[machines.c]\n\
         [machines.hpc]\nscheduler = \"slurm\"\ndatasets = { \"casf@2016\" = \"~/casf\" }\n\
         [machines.hpc.submit]\nmax_gpus = 8\nmax_hours = 9\n\
         [machines.nos]\nscheduler = \"slurm\"\n[machines.nos.submit]\nmax_gpus = 8\nmax_hours = 9\n\
         [machines.off]\nenabled = false\n[machines.old]\nuntil = \"2020-01-31\"",
    );
    rig.put("far-a/data/casf/VERSION", "v2016\n");
    rig.put("far-a/bare/x", "1");
    slurm_in(&rig, "far-hpc");
    fs::create_dir_all(rig.home.join("far-nos")).unwrap();
    let smi = |place: &str, text: &str| {
        let text = format!("#!/bin/sh\n{text}");
        rig.program(&format!("{place}/bin/nvidia-smi"), &text);
    };
    let gpus = |one: &str, two: &str, busy: &str| {
        format!(
            "case $* in\n*query-gpu*) printf 'G1, {one}, 0, 1\\nG2, {two}, 0, 1\\n' ;;\n\
             *compute*) echo {busy} ;;\nesac"
        )
    };
    let a100 = "NVIDIA A100-PCIE-40GB, 40960";
    let (used, idle) = (format!("{a100}, 9000"), format!("{a100}, 0"));
    smi("far-a", &gpus(&used, &idle, "G1"));
    smi("far-b", "echo 'cannot talk to the driver'; exit 9");
    let rtx = "NVIDIA GeForce RTX 4090, 24564, 0";
    smi(
        "far-c",
        &gpus(rtx, "NVIDIA GeForce RTX 4090, 24564, 1000", "''"),
    );
    let ask = |words: &[&str]| out(&rig.cli(&[&["jobs"], words].concat()));
    let line = |text: &str, name: &str| {
        let start = format!("  {name}: ");
        let found = text.lines().find_map(|l| l.strip_prefix(&start));
        found.unwrap_or_else(|| panic!("{name}: {text}")).to_owned()
    };
    let calls = |name: &str| {
        rig.read("ssh-calls")
            .matches(&format!("-- {name} "))
            .count()
    };

    // Whoever has the data comes first, another version is refused, a transfer that
    // would be needed is named, and what is ruled out here is not asked.
    let all = rig.json(&["jobs", "--data", "casf@2016"]);
    let all = all["machines"].as_array().unwrap();
    let order: Vec<_> = all
        .iter()
        .filter(|m| m["name"] != "(local)")
        .map(|m| (m["name"].as_str().unwrap(), m["eligible"].as_bool()))
        .collect();
    let (yes, no) = (Some(true), Some(false));
    assert_eq!(
        order,
        [
            ("a", yes),
            ("hpc", yes),
            ("c", yes),
            ("nos", None),
            ("off", no),
            ("old", no),
            ("b", no)
        ],
        "{all:#?}"
    );
    let b = all.iter().find(|m| m["name"] == "b").unwrap();
    assert_eq!(b["why"], json!(["has casf@2020, not casf@2016"]));
    let text = ask(&["--data", "casf@2016"]);
    assert!(
        text.starts_with("Where a job without GPUs on casf@2016 could go.")
            && !text.contains("was not looked at"),
        "{text}"
    );
    for (name, part) in [
        ("a", "casf@2016 is at ~/data/casf (checked "),
        ("hpc", "casf@2016 is at ~/casf (not checked)"),
        (
            "c",
            "needs casf@2016, which is on a, hpc; OMS copies no data",
        ),
        ("nos", "no slurm (squeue is not there)"),
        ("off", "switched off in the configuration"),
        ("old", "its use ended on 2020-01-31"),
    ] {
        assert!(line(&text, name).contains(part), "{part}\n{text}");
    }
    assert_eq!(["b", "off", "old"].map(calls), [0; 3]);
    let nowhere = ask(&["--data", "new@1", "--machine", "c"]);
    assert!(nowhere.contains("new@1 is registered nowhere"));
    let bare = ask(&["--data", "bare@1", "--machine", "a"]);
    assert!(bare.contains(", version not checked)"), "{bare}");
    let gone = ask(&["--data", "gone@1", "--machine", "a"]);
    let why = "not eligible: gone@1 cannot be read at ~/data/gone (read ";
    assert!(line(&gone, "a").starts_with(why), "{gone}");
    // Of a cluster the kept look says so, and then nothing connects.
    assert!(rig.cli(&["machines", "hpc"]).status.success());
    let before = calls("hpc");
    let kept = ask(&["--data", "casf@2016", "--machine", "hpc"]);
    assert!(
        kept.contains("casf@2016 cannot be read at ~/casf"),
        "{kept}"
    );
    assert_eq!(calls("hpc"), before);

    // Kind, memory, use and what nobody can read.
    let rtx = ask(&["--gpus", "1", "--gpu-type", "rtx", "--vram-gb", "24"]);
    for (name, part) in [
        ("c", "eligible; 2 of 2 NVIDIA GeForce RTX 4090 GPUs free"),
        ("a", "not eligible: it has 0 rtx GPUs"),
        ("b", "unknown; its GPUs (cannot talk to the driver)"),
        (
            "hpc",
            "not eligible: no rtx GPUs in any partition that sinfo shows; seen: a100",
        ),
    ] {
        assert!(line(&rtx, name).starts_with(part), "{part}\n{rtx}");
    }
    let tight = ask(&["--machine", "c", "--gpus", "2", "--vram-gb", "25"]);
    assert!(
        line(&tight, "c").contains("not eligible: 1 of its 2 GPUs have 25 GB"),
        "{tight}"
    );
    let large = ask(&["--gpus", "1", "--vram-gb", "30", "--hours", "2"]);
    for (name, part) in [
        ("a", "eligible; 1 of 2 NVIDIA A100-PCIE-40GB GPUs free"),
        ("a", "no time limit there"),
        ("c", "not eligible: 0 of its 2 GPUs have 30 GB"),
        ("hpc", "how much memory the a100 GPUs there have"),
    ] {
        assert!(line(&large, name).contains(part), "{part}\n{large}");
    }
    let own = "; the user has it for this project's train; ask Kim at night; ";
    assert!(line(&large, "a").contains(own), "{large}");
    let two = ask(&["--gpus", "2", "--machine", "a"]);
    assert!(
        two.contains("1 of 2 GPUs are in use now (in use, "),
        "{two}"
    );

    // Alternatives are compared against a single reading. An unavailable
    // preferred model can be replaced only by one explicitly listed.
    let before = calls("a");
    let alternatives = ask(&["--gpus", "1", "--gpu-type", "RTX4090,A100"]);
    assert!(
        line(&alternatives, "a").contains("GPU choice 2: A100"),
        "{alternatives}"
    );
    assert!(
        line(&alternatives, "c").contains("GPU choice 1: RTX4090"),
        "{alternatives}"
    );
    assert_eq!(calls("a"), before + 1);
    let order = alternatives.find("  c:").unwrap() < alternatives.find("  a:").unwrap();
    assert!(order, "{alternatives}");

    // Processors and memory: the partition that has them on one node.
    let cpus = ask(&["--cpus", "8", "--memory-gb", "100", "--machine", "hpc"]);
    let part = "hpc: eligible; partition cpu: 16 of 16 CPUs idle, 125 GB a node";
    assert!(
        cpus.contains(part) && !cpus.contains("partition gpu"),
        "{cpus}"
    );
    let both = ask(&["--cpus", "8", "--gpus", "1", "--machine", "hpc"]);
    let why = "not eligible: no node with 1 GPU, 8 CPUs in any partition that sinfo shows";
    assert!(both.contains(why), "{both}");
    let many = ask(&["--cpus", "1000000", "--machine", "c"]);
    assert!(
        line(&many, "c").starts_with("not eligible: only "),
        "{many}"
    );
    // One row for one machine; that none fits is said first; a name must be known.
    assert!(
        many.starts_with("No computer looked at fits a job of 1000000 CPUs")
            && many.contains("This computer was not looked at:")
            && many.lines().count() == 2,
        "{many}"
    );
    let typo = rig.cli(&["jobs", "--cpus", "1", "--machine", "labb"]);
    assert!(err(&typo).contains("no machine `labb`"), "{typo:?}");

    // The project's own bar, in the command and for an agent, with no connection
    // and no snapshot when no machine can be probed.
    let before = connections(&rig);
    fs::write(rig.repo.join(".oms.toml"), "deny_machines = [\"a\"]").unwrap();
    let barred = ask(&["--cpus", "1", "--machine", "a"]);
    let why = "a: not eligible: this project's machine policy keeps its code off";
    assert!(barred.contains(why), "{barred}");
    rig.program(
        "bin/git",
        "#!/bin/sh\nPATH=${PATH#*:}\necho \"$*\" >> ~/barred-git\nexec git \"$@\"\n",
    );
    let mut server = rig.serve();
    let want = json!({"cwd": rig.repo, "machine": "a", "cpus": 1, "build_cache": "cache/x"});
    let fit = server.call("machines.fit", want).unwrap();
    assert!(fit["text"].as_str().unwrap().contains(why), "{fit}");
    drop(server);
    fs::remove_file(rig.home.join("bin/git")).unwrap();
    let calls = rig.read("barred-git");
    assert!(!calls.contains("commit-tree"), "{calls}");
    assert_eq!(connections(&rig), before);
    fs::remove_file(rig.repo.join(".oms.toml")).unwrap();

    // A run gets the data it names, or does not begin.
    let on = |words: &[&str]| rig.cli(&[&["on"], words].concat());
    fs::write(rig.repo.join(".gitignore"), "cache/\n").unwrap();
    let show =
        "echo $OMS_DATA $OMS_DATASET $OMS_DATASET_ID; touch ~/ran; mkdir -p cache; echo 1 >cache/x";
    let ran = on(&["a", "--data", "casf@2016", "--", show]);
    let data = rig.home.join("far-a/data");
    let data = data.display();
    assert_eq!(
        out(&ran),
        format!("{data} {data}/casf casf@2016\n"),
        "{ran:?}"
    );
    assert!(err(&ran).contains(", with casf@2016, in "), "{ran:?}");
    let again = ask(&[
        "--data",
        "casf@2016",
        "--machine",
        "a",
        "--build-cache",
        "cache/x",
    ]);
    assert!(again.contains("build cache marker found"), "{again}");
    let other = ask(&[
        "--data",
        "bare@1",
        "--machine",
        "a",
        "--build-cache",
        "cache/x",
    ]);
    assert!(other.contains("no build cache marker"), "{other}");
    assert!(
        again.contains("this project last ran `echo $OMS_DATA "),
        "{again}"
    );
    // What still runs there may not hold yet what it will take; a look is no run.
    let mut live = rig.command();
    let wait = "until [ -e ~/go ]; do sleep 0.1; done";
    let mut live = live
        .args(["on", "a", "--in", "~", "--", wait])
        .spawn()
        .unwrap();
    let place_of = || ask(&["--gpus", "1", "--machine", "a"]);
    let busy = "OMS has 1 command running there, seen ";
    eventually("it is told", || place_of().contains(busy));
    rig.put("far-a/go", "");
    assert!(live.wait().unwrap().success());
    let after = place_of();
    let last = "last ran `echo $OMS_DATA ";
    assert!(after.contains(last) && !after.contains(busy), "{after}");
    let bare = on(&["a", "--data", "bare@1", "--", "true"]);
    let unsure = "with bare@1 (version not checked), in ";
    assert!(err(&bare).contains(unsure), "{bare:?}");
    // What Git ignores in a copy may be made of the data: other data gets another copy,
    // the same data and a run that names none go on in one that is there.
    let none = on(&["a", "--", "true"]);
    let same = on(&["a", "--data", "casf@2016", "--", "true"]);
    assert_ne!(place(&bare), place(&ran));
    assert_eq!(place(&same), place(&ran));
    assert!([place(&ran), place(&bare)].contains(&place(&none)));
    fs::remove_file(rig.home.join("far-a/ran")).unwrap();
    rig.put("far-a/data/casf/VERSION", "2017\n");
    for (data, why) in [
        ("gone@1", "gone@1 is not at "),
        ("casf@2016", "says it is version 2017, not casf@2016"),
    ] {
        let no = on(&["a", "--data", data, "--", show]);
        assert!(!no.status.success() && err(&no).contains(why), "{no:?}");
    }
    // A VERSION that says nothing is no proof either.
    rig.put("far-a/data/casf/VERSION", "\n");
    let no = on(&["a", "--data", "casf@2016", "--", show]);
    let why = "VERSION there names no version, or cannot be read";
    assert!(!no.status.success() && err(&no).contains(why), "{no:?}");
    assert!(!rig.home.join("far-a/ran").exists());
    let before = connections(&rig);
    let other = on(&["b", "--data", "casf@2016", "--", "true"]);
    let why = "casf@2016 is not in [machines.b.datasets]; it has casf@2020; it is on a, hpc";
    assert!(err(&other).contains(why), "{other:?}");
    assert_eq!(connections(&rig), before);
    // The same job on other data is another job.
    rig.put("far-hpc/casf/x", "1");
    fs::write(rig.repo.join("job.sh"), "#!/bin/sh\ntrue\n").unwrap();
    let submit = |data: &[&str]| {
        let job = ["--submit", "--", "--gpus=1", "--time=1:00:00", "job.sh"];
        on(&[&["hpc"], data, &job].concat())
    };
    let with = ["--data", "casf@2016"];
    assert!(submit(&with).status.success());
    let twin = submit(&with);
    assert!(
        err(&twin).contains("the same job was submitted"),
        "{twin:?}"
    );
    let without = submit(&[]);
    assert!(without.status.success(), "{without:?}");
}

#[test]
fn a_job_keeps_its_copy_while_slurm_has_it_and_gives_it_up_after() {
    let rig = rig();
    cluster(&rig);
    let submit = || {
        let sent = rig.cli(&["on", "lab", "--submit", "--", "--time=1:00:00", "job.sh"]);
        assert!(sent.status.success(), "{sent:?}");
        let text = out(&sent);
        let id = text.split("attach ").nth(1).unwrap().split('`').next();
        id.unwrap().to_string()
    };
    // What sbatch refused never ran: its copy serves the next job of that code.
    let refused = rig.cli(&["on", "lab", "--submit", "--", "--broken", "job.sh"]);
    assert!(!refused.status.success(), "{refused:?}");
    let first = submit();
    let seen = |words: &[&str]| copies(&rig, words);
    let all = seen(&["storage"]);
    let runs = all[0]["runs"].as_array().unwrap();
    assert!(all.len() == 1 && runs.len() == 2, "{all:?}");
    let stage = |all: &[Value], id: &str| {
        let runs = used_by(all, id)["runs"].as_array().unwrap().clone();
        runs.into_iter().find(|r| r["id"] == id).unwrap()["stage"].clone()
    };
    assert_eq!(stage(&seen(&["storage"]), &first), "pending");
    // What Slurm says now, not what was last learned here.
    set(&rig, "101", 1, "RUNNING");
    assert_eq!(stage(&seen(&["storage"]), &first), "running");
    set(&rig, "101", 1, "COMPLETED");
    // Its log, which Slurm puts there itself, is read by then as well.
    let copy = used_by(&seen(&["storage"]), &first)["path"].clone();
    let log = rig
        .home
        .join("far")
        .join(copy.as_str().unwrap().trim_start_matches("~/"));
    fs::write(log.join("slurm-101.out"), "the log\n").unwrap();
    assert!(rig.cli(&["attach", &first]).status.success());
    // Ended and read, it gives its copy to the next job of that code.
    let second = submit();
    let all = seen(&["storage"]);
    assert_eq!(
        used_by(&all, &first)["path"],
        used_by(&all, &second)["path"]
    );
    fs::remove_file(log.join("slurm-101.out")).unwrap();
    // One with a name that the next job may use as well is a result, and keeps the copy.
    set(&rig, "102", 1, "COMPLETED");
    assert!(rig.cli(&["attach", &second]).status.success());
    fs::write(log.join("slurm-0.out"), "of its first task\n").unwrap();
    let third = submit();
    let all = seen(&["storage"]);
    assert_ne!(used_by(&all, &first)["path"], used_by(&all, &third)["path"]);
    fs::remove_file(log.join("slurm-0.out")).unwrap();
    set(&rig, "103", 1, "COMPLETED");
    assert!(rig.cli(&["attach", &third]).status.success());
    assert!(rig.cli(&["attach", &second]).status.success());
    // Requeued, it waits again: its copy stays.
    set(&rig, "101", 1, "PENDING");
    let kept = seen(&["cleanup", "--yes"]);
    let copy = used_by(&kept, &first);
    assert!(
        there(copy) && copy["keep"] == format!("{first} waits in the queue"),
        "{copy}"
    );
    // Nobody can read the queue: nobody can tell.
    set(&rig, "101", 1, "COMPLETED");
    rig.put(
        "far/slurm/fail.squeue",
        "slurm_load_jobs error: Unable to contact slurm controller\n",
    );
    let kept = seen(&["cleanup", "--yes"]);
    let copy = used_by(&kept, &first);
    assert!(
        there(copy)
            && copy["keep"]
                .as_str()
                .unwrap()
                .starts_with("nobody here can tell"),
        "{copy}"
    );
    fs::remove_file(rig.home.join("far/slurm/fail.squeue")).unwrap();
    // It was requeued while somebody looked: what it did since was not read.
    let kept = seen(&["cleanup", "--yes"]);
    let unread = format!("the output of {first} was not read yet: `oms attach {first}`");
    let copy = used_by(&kept, &first);
    assert!(there(copy) && copy["keep"] == unread, "{copy}");
    assert!(rig.cli(&["attach", &first]).status.success());
    // Attached, a job that Slurm has again is followed anew.
    set(&rig, "101", 1, "RUNNING");
    let mut attach = rig.command();
    attach.args(["attach", &first, "--every", "1"]);
    attach.stdout(std::process::Stdio::null());
    attach.stderr(std::process::Stdio::piped());
    let attach = attach.spawn().unwrap();
    let state = || rig.json(&["machines"])["running"][0]["slurm"]["state"].clone();
    eventually("it lives again", || state() == "RUNNING");
    set(&rig, "101", 1, "COMPLETED");
    let attach = attach.wait_with_output().unwrap();
    assert!(attach.status.success(), "{attach:?}");
    assert!(
        err(&attach).contains("Slurm ran this job again: RUNNING"),
        "{attach:?}"
    );
    // So does the list of jobs, by a reading newer than the end it read.
    std::thread::sleep(std::time::Duration::from_secs(1));
    set(&rig, "101", 1, "RUNNING");
    let all = rig.json(&["jobs", "--machine", "lab"]);
    let row = &all["jobs"].as_array().unwrap()[0];
    assert!(row["oms"] == *first && row["state"] == "RUNNING", "{all}");
    assert_eq!(state(), "RUNNING");
    set(&rig, "101", 1, "COMPLETED");
    assert!(rig.cli(&["attach", &first]).status.success());
    // Requeued, run and ended while nobody looked: the accounting says it started after
    // Slurm was asked for what was read, and nothing takes its copy until it is read
    // again. Both by the cluster's clocks, so a slow connection changes nothing, and a
    // login node five seconds ahead of the controller neither.
    let mark = format!(".local/state/oms/remote/{first}.read");
    // `machine place SUBMITTED ASKED`, the last two by the cluster's clocks.
    let words = || {
        rig.read(&mark)
            .split(' ')
            .map(String::from)
            .collect::<Vec<_>>()
    };
    let asked = || words()[3].trim().parse::<i64>().unwrap();
    rig.put("far/slurm/101.start", &format!("{}\n", asked() - 5));
    rig.put("far.slow", "2");
    let third = submit();
    let all = seen(&["cleanup", "--yes"]);
    fs::remove_file(rig.home.join("far.slow")).unwrap();
    assert_ne!(used_by(&all, &first)["path"], used_by(&all, &third)["path"]);
    let copy = used_by(&all, &first);
    assert!(there(copy) && copy["keep"] == unread, "{copy}");
    // Nor while the accounting cannot say.
    rig.put(
        "far/slurm/fail.sacct",
        "sacct: error: Problem talking to the database\n",
    );
    let copy = used_by(&seen(&["cleanup", "--yes"]), &first).clone();
    assert!(
        there(&copy)
            && copy["keep"]
                .as_str()
                .unwrap()
                .starts_with("nobody here can tell"),
        "{copy}"
    );
    // Where it is switched off, nothing can tell, and the read counts.
    rig.put(
        "far/slurm/fail.sacct",
        "Slurm accounting storage is disabled\n",
    );
    assert_eq!(used_by(&seen(&["storage"]), &first)["keep"], Value::Null);
    fs::remove_file(rig.home.join("far/slurm/fail.sacct")).unwrap();
    // Attached while Slurm cannot say whether it ran the job again, nothing is read.
    let squeue = "far/slurm/fail.squeue";
    rig.put(
        squeue,
        "slurm_load_jobs error: Unable to contact slurm controller\n",
    );
    let attach = rig.cli(&["attach", &first]);
    assert!(
        err(&attach).contains("may be of an earlier run"),
        "{attach:?}"
    );
    fs::remove_file(rig.home.join(squeue)).unwrap();
    assert_eq!(used_by(&seen(&["storage"]), &first)["keep"], unread);
    // Attached, it shows how its last run ended, as only the accounting knows.
    let job = rig.read("far/slurm/101");
    let submitted: i64 = job.lines().nth(7).unwrap().parse().unwrap();
    set(&rig, "101", 1, "FAILED");
    set(&rig, "101", 5, "3:0");
    set(&rig, "101", 8, &(submitted + 100).to_string());
    rig.put("far/slurm/101.gone", "");
    let attach = rig.cli(&["attach", &first]);
    assert!(
        err(&attach).contains("Slurm ran this job again: FAILED"),
        "{attach:?}"
    );
    // Requeued, by a start well before it was read: the accounting names another submit.
    rig.put("far/slurm/101.start", &format!("{}\n", asked() - 60));
    set(&rig, "101", 8, &(submitted + 200).to_string());
    let copy = used_by(&seen(&["storage"]), &first).clone();
    assert_eq!(copy["keep"], unread, "{copy}");
    // A read from before OMS kept when Slurm was asked: nobody can tell, so it stays.
    rig.put(&mark, &words()[..2].join(" "));
    let copy = used_by(&seen(&["storage"]), &first).clone();
    assert_eq!(copy["keep"], unread, "{copy}");
    // Requeued, run and ended again a moment ago: the controller names the new submit
    // while the accounting still names the run that was requeued. The copy is neither
    // taken by a start nor removed.
    rig.cli(&["attach", &first]);
    assert_eq!(used_by(&seen(&["storage"]), &first)["keep"], Value::Null);
    fs::remove_file(rig.home.join("far/slurm/101.gone")).unwrap();
    set(&rig, "101", 1, "COMPLETED");
    set(&rig, "101", 8, &(submitted + 300).to_string());
    let lag = format!("{}\nREQUEUED\n", submitted + 200);
    rig.put("far/slurm/101.lag", &lag);
    let again = [
        "on",
        "lab",
        "--submit",
        "--again",
        "--",
        "--time=1:00:00",
        "job.sh",
    ];
    let sent = rig.cli(&again);
    assert!(sent.status.success(), "{sent:?}");
    let text = out(&sent);
    let fourth = text.split("attach ").nth(1).unwrap().split('`').next();
    let fourth = fourth.unwrap().to_string();
    let all = seen(&["cleanup", "--yes"]);
    assert_ne!(
        used_by(&all, &first)["path"],
        used_by(&all, &fourth)["path"]
    );
    let copy = used_by(&all, &first);
    assert!(there(copy) && copy["keep"] == unread, "{copy}");
    // The controller alone tells, whatever the accounting's old row says.
    rig.put("far/slurm/101.lag", &lag.replace("REQUEUED", "COMPLETED"));
    let copy = used_by(&seen(&["storage"]), &first).clone();
    assert_eq!(copy["keep"], unread, "{copy}");
    rig.put("far/slurm/101.lag", &lag);
    // Gone from the controller as well: the accounting's requeued row tells.
    rig.put("far/slurm/101.gone", "");
    let copy = used_by(&seen(&["storage"]), &first).clone();
    assert_eq!(copy["keep"], unread, "{copy}");
    fs::remove_file(rig.home.join("far/slurm/101.lag")).unwrap();
    rig.cli(&["attach", &first]);
    // Read before OMS kept when Slurm was asked, with its submit: it stays unread.
    let old = words()[..3].join(" ");
    rig.put(&mark, &old);
    let copy = used_by(&seen(&["storage"]), &first).clone();
    assert_eq!(copy["keep"], unread, "{copy}");
    // Its record dropped, nobody can read it again: only the user can let it count.
    assert!(rig.cli(&["attach", &first, "--forget"]).status.success());
    let copy = used_by(&seen(&["cleanup", "--yes"]), &first).clone();
    let keep = copy["keep"].as_str().unwrap_or_default();
    assert!(
        there(&copy) && keep.contains(&format!("`oms attach {first} --forget` lets")),
        "{copy}"
    );
    assert!(rig.cli(&["attach", &first, "--forget"]).status.success());
    assert_eq!(rig.read(&mark), format!("{old} vouched"));
    let gone = seen(&["cleanup", "--yes"]);
    assert!(!there(used_by(&gone, &first)), "{gone:?}");
}

#[test]
fn a_zero_batch_exit_cannot_hide_a_failed_srun_step() {
    let rig = rig();
    cluster(&rig);
    for (i, optional, steps, aggregate, code) in [
        (101, false, "0 FAILED 3:0\n", "3:0", 3),
        (102, true, "0 FAILED 3:0\n", "3:0", 0),
        (103, true, "0 FAILED 3:0\n1 OUT_OF_MEMORY 1:0\n", "3:0", 1),
        (104, false, "", "2:0", 2),
        (105, false, "2 TIMEOUT 0:15\n", "0:0", 1),
        (106, false, "", "", 1),
    ] {
        let mut args = vec!["on", "lab", "--submit"];
        if optional {
            args.extend(["--optional-step", "0"]);
        }
        args.extend(["--", "--time=1:00:00", "job.sh"]);
        let job = id(&rig.cli(&args));
        set(&rig, &i.to_string(), 1, "COMPLETED");
        rig.put(&format!("far/slurm/{i}.derived"), aggregate);
        rig.put(&format!("far/slurm/{i}.steps"), steps);
        if aggregate.is_empty() {
            // It is given up after looks a minute apart: the clock there goes on by one at each.
            tool(
                &rig,
                "date",
                "#!/bin/sh\necho x >>~/minutes\necho $(($(/bin/date \"$@\") + 60 * $(wc -l <~/minutes)))\n",
            );
        }
        let done = rig.cli(&["attach", &job, "--every", "1"]);
        assert_eq!(done.status.code(), Some(code), "{done:?}");
        let r = run(&rig, &job);
        assert_eq!(r["remote"]["slurm"]["rows"][0]["exit"], json!([0, 0]));
        if aggregate.is_empty() {
            assert_eq!(r["status"], "interrupted", "{r}");
        } else if code != 0 {
            assert_eq!(r["status"], "failed");
        }
    }
}

#[test]
fn an_array_ends_only_with_the_last_run_of_every_task() {
    let rig = rig();
    cluster(&rig);
    let words = ["--array=0-1", "--time=1:00:00", "job.sh"];
    let submit = || rig.cli(&[&["on", "lab", "--submit", "--"], &words[..]].concat());
    let array = id(&submit());
    // Once they run, each task has a row of its own.
    let row = rig.read("far/slurm/101").replace("PENDING", "RUNNING");
    fs::remove_file(rig.home.join("far/slurm/101")).unwrap();
    for task in ["101_0", "101_1"] {
        rig.put(&format!("far/slurm/{task}"), &row);
    }
    let forgotten = |task: &str| rig.put(&format!("far/slurm/{task}.gone"), "");
    let asked = |program: &str| rig.read("far/slurm/calls").matches(program).count();
    let state = || rig.json(&["machines"])["running"][0]["slurm"]["state"].clone();
    // Asks Slurm once, and hears of no end.
    let look = || {
        let looked = rig.cli(&["attach", &array, "--get", "none"]);
        assert!(err(&looked).contains("may still write"), "{looked:?}");
        assert_eq!(rig.json(&["machines"])["running"][0]["id"], array);
    };
    look();
    assert_eq!(state(), "2 RUNNING");

    // The queue has forgotten the first task and still lists the last one, which ended too.
    // Account for the last task's step results, but no look can infer a missing task.
    set(&rig, "101_0", 1, "COMPLETED");
    forgotten("101_0");
    set(&rig, "101_1", 1, "COMPLETED");
    (0..4).for_each(|_| look());
    assert!(asked("sacct") > 0);
    forgotten("101_1");
    let done = rig.cli(&["attach", &array]);
    assert_eq!(done.status.code(), Some(0), "{done:?}");
    assert!(out(&done).contains("2 COMPLETED"), "{done:?}");

    // The last task is requeued: seen to run again, the job is not submitted twice.
    let first = rig.read("far/slurm/101_1");
    let submitted: i64 = first.lines().nth(7).unwrap().parse().unwrap();
    let requeued = (submitted + 100).to_string();
    set(&rig, "101_1", 1, "RUNNING");
    set(&rig, "101_1", 8, &requeued);
    fs::remove_file(rig.home.join("far/slurm/101_1.gone")).unwrap();
    std::thread::sleep(std::time::Duration::from_secs(1));
    rig.cli(&["jobs", "--machine", "lab"]);
    look();
    assert_eq!(state(), "RUNNING");
    let twin = err(&submit());
    let same = format!("the same job was submitted as {array}");
    assert!(twin.contains(&same), "{twin}");

    // It ends, and the accounting still names the run before. That is not how the job
    // ended, and one answer counts once, however many sessions read it.
    rig.put("far/slurm/101_1", &first);
    forgotten("101_1");
    look();
    let mut server = rig.serve();
    for _ in 0..3 {
        let ask = json!({"cwd": rig.repo});
        server.call("machines.status", ask).unwrap();
    }
    drop(server);
    look();
    let all = copies(&rig, &["cleanup", "--yes"]);
    assert!(there(used_by(&all, &array)), "{all:?}");
    // Out of reach, it tells nothing either. Then it has the last run, and once that is
    // read the copy may go.
    let down = "far/slurm/fail.sacct";
    rig.put(down, "sacct: error: Connection refused\n");
    look();
    fs::remove_file(rig.home.join(down)).unwrap();
    for (line, word) in [(1, "FAILED"), (5, "3:0"), (8, &*requeued)] {
        set(&rig, "101_1", line, word);
    }
    let done = rig.cli(&["attach", &array]);
    assert_eq!(done.status.code(), Some(3), "{done:?}");
    assert!(out(&done).contains("1 FAILED, 1 COMPLETED"), "{done:?}");
    let all = copies(&rig, &["cleanup"]);
    assert_eq!(used_by(&all, &array)["keep"], Value::Null, "{all:?}");

    // Out of reach after that answer, it cannot rule out one more run: the result stays,
    // and counts as read when it was, not now.
    let mark = format!(".local/state/oms/remote/{array}.read");
    let read = format!("{} 1", rig.read(&mark).rsplit_once(' ').unwrap().0);
    rig.put(&mark, &read);
    rig.put(down, "sacct: error: Connection refused\n");
    let done = rig.cli(&["attach", &array]);
    assert_eq!(done.status.code(), Some(3), "{done:?}");
    assert!(err(&done).contains("may be of an earlier run"), "{done:?}");
    assert_eq!(rig.read(&mark), read);
    assert_eq!((asked("sbatch"), asked("scancel")), (1, 0));
}

#[test]
fn a_late_answer_from_before_a_requeue_ends_no_job() {
    let rig = rig();
    cluster(&rig);
    let submit = |file: &str| rig.cli(&["on", "lab", "--submit", "--", "--time=1:00:00", file]);
    let (first, other) = (id(&submit("a.sh")), id(&submit("b.sh")));
    set(&rig, "101", 1, "COMPLETED");
    assert!(rig.cli(&["attach", &first]).status.success());
    // `squeue` answers at once there, and one time that answer is long on its way.
    fs::create_dir(rig.home.join("far/real")).unwrap();
    let real = rig.home.join("far/real/squeue");
    fs::rename(rig.home.join("far/modules/squeue"), real).unwrap();
    tool(
        &rig,
        "squeue",
        "#!/bin/sh\nall=$(~/real/squeue \"$@\")\n[ ! -e ~/pause ] || { mv ~/pause ~/paused; n=200; until [ -e ~/go ]; do n=$((n-1)); [ $n -gt 0 ] || exit 1; sleep 0.05; done; }\nprintf '%s\\n' \"$all\"\n",
    );
    rig.put("far/pause", "");
    let mut look = rig.command();
    look.args(["attach", &other, "--get", "none"]);
    look.stderr(std::process::Stdio::piped());
    let look = look.spawn().unwrap();
    eventually("squeue has answered", || {
        rig.home.join("far/paused").exists()
    });
    // Meanwhile the first job is requeued, and seen to run again.
    let job = rig.read("far/slurm/101");
    let submitted: i64 = job.lines().nth(7).unwrap().parse().unwrap();
    set(&rig, "101", 1, "RUNNING");
    set(&rig, "101", 8, &(submitted + 100).to_string());
    // Reopening may happen in the same second as the outstanding request.
    assert!(rig.cli(&["jobs", "--machine", "lab"]).status.success());
    rig.put("far/go", "");
    let response = look.wait_with_output().unwrap();
    assert!(err(&response).contains("may still write"), "{response:?}");
    let twin = err(&submit("a.sh"));
    let same = format!("the same job was submitted as {first}");
    assert!(twin.contains(&same), "{twin}");
    let calls = rig.read("far/slurm/calls");
    assert_eq!(calls.matches("sbatch").count(), 2, "{calls}");
}

#[test]
fn a_remote_job_is_a_run_that_no_model_stops_and_no_core_takes_for_its_own() {
    let rig = rig();
    let m2 = id(&rig.cli(&["on", "lab", "--", "true"]));
    // The same job, but still running and of another project: nothing looks for it there.
    let runs = rig.home.join(".local/state/oms/runs");
    let mut record: Value =
        serde_json::from_slice(&fs::read(runs.join(&m2).join("run.json")).unwrap()).unwrap();
    for (field, value) in [
        ("id", json!("m1")),
        ("cwd", json!("elsewhere")),
        ("status", json!("running")),
        ("finished_at", Value::Null),
        ("exit_code", Value::Null),
    ] {
        record[field] = value;
    }
    record["remote"]["id"] = json!("m1");
    record["remote"]["project"] = json!("elsewhere");
    record["remote"]["progress"] = json!({"state": "running"});
    fs::create_dir(runs.join("m1")).unwrap();
    fs::write(runs.join("m1/run.json"), record.to_string()).unwrap();
    let mut c = rig.serve();
    let get = |c: &mut crate::rig::Client, id: &str| {
        c.call("agent.get", json!({"id": id})).unwrap()["run"].take()
    };
    let m1 = get(&mut c, "m1");
    assert_eq!(
        (&m1["action"], &m1["status"]),
        (&json!("remote"), &json!("running"))
    );
    let fields = names(&contract()["run"]).into_iter();
    let fields = fields.chain(names(&contract()["remote_run"])).collect();
    assert_eq!(keys(&m1), fields);
    assert_eq!(keys(&m1["remote"]), names(&contract()["work"]));
    let done = get(&mut c, &m2);
    assert_eq!(
        (&done["status"], &done["exit_code"]),
        (&json!("succeeded"), &json!(0))
    );
    let listed = c.call("agent.list", json!({})).unwrap();
    assert_eq!(listed["runs"].as_array().unwrap().len(), 2);
    // Only the user stops it, and nothing here can steer it.
    let refused = c.call("agent.cancel", json!({"id": "m1"})).unwrap_err();
    assert!(
        refused["message"]
            .to_string()
            .contains("oms attach m1 --stop"),
        "{refused}"
    );
    let steer = c
        .call("agent.steer", json!({"id": "m1", "text": "x"}))
        .unwrap();
    assert_eq!(steer["delivery"], "unsupported");
    // A new core does not take it for the work of a dead one.
    c.child.kill().unwrap();
    c.child.wait().unwrap();
    let mut c = rig.serve();
    assert_eq!(get(&mut c, "m1")["status"], "running");
    // One that the user forgot is no run any more.
    assert!(rig.cli(&["attach", &m2, "--forget"]).status.success());
    assert!(c.call("agent.get", json!({"id": m2})).is_err());
}

#[test]
fn preflight_runs_on_the_compute_node_before_the_payload() {
    let rig = rig();
    cluster(&rig);
    rig.config(
        "[machines.lab]\nscheduler = \"slurm\"\ndatasets = { \"samples@1\" = \"~/samples\" }\n\
         [machines.lab.submit]\nmax_gpus = 2\nmax_hours = 4",
    );
    rig.put("far/samples/VERSION", "v1\n");
    rig.put("far/samples/x", "1");
    rig.put("far/slurm/capture", "");
    let header = "#!/bin/bash\n#SBATCH --cpus-per-task=1\n\n";
    fs::write(rig.repo.join("job.sh"), format!("{header}echo ran $1\n")).unwrap();
    let submit = |words: &[&str]| {
        let sent = rig.cli(&[&["on", "lab", "--submit"], words].concat());
        assert!(sent.status.success(), "{sent:?}");
    };
    submit(&[
        "--data",
        "samples@1",
        "--require",
        "program=bash",
        "--require",
        "dataset=x",
        "--require",
        "results_mb=1",
        "--",
        "--time=1:00:00",
        "job.sh",
        "test",
    ]);
    assert!(rig.read("far/slurm/payload").starts_with(header));
    // Check the submission environment, not what a real scheduler exports to a node.
    let layout = rig.read("far/slurm/layout");
    let fields: Vec<_> = layout.lines().collect();
    assert_eq!(fields.len(), 5, "{layout}");
    assert_eq!(fields[0], fields[1]);
    assert_eq!(fields[2], format!("{}/artifacts", fields[1]));
    assert!(Path::new(fields[3]).is_dir() && fields[3].ends_with("/tmp"));
    assert_eq!(Path::new(fields[4]), rig.home.join("far/samples"));
    let compute = |path: &str| {
        std::process::Command::new("bash")
            .current_dir(rig.home.join("far"))
            .args(["slurm/payload", "test"])
            .env("OMS_DATASET_ID", "samples@1")
            .env("OMS_DATASET", path)
            .env("OMS_DATASET_CHECK", "checked")
            .env("CUDA_VISIBLE_DEVICES", "")
            .output()
            .unwrap()
    };
    let blocked = |path: &str, reason: &str| {
        let result = compute(path);
        assert_eq!(result.status.code(), Some(78), "{result:?}");
        assert!(err(&result).contains(reason), "{result:?}");
        assert!(!out(&result).contains("ran"));
    };
    blocked("inaccessible", "accessible");
    blocked("other", "accessible");
    rig.put("far/other/VERSION", "2");
    blocked("other", "VERSION");
    rig.put("far/other/VERSION", "1");
    blocked("other", "readable file");
    symlink("../samples/x", rig.home.join("far/other/x")).unwrap();
    blocked("other", "outside dataset");
    fs::remove_file(rig.home.join("far/other/x")).unwrap();
    rig.put(
        "far/other/x",
        "version https://git-lfs.github.com/spec/v1\noid sha256:abc",
    );
    blocked("other", "Git LFS");
    assert_eq!(out(&compute("samples")), "ran test\n");
    submit(&[
        "--require",
        "gpus=1",
        "--",
        "--time=1:00:00",
        "--wrap=echo ran",
    ]);
    blocked("samples", "CUDA device");
    submit(&[
        "--require",
        "program=oms-not-installed",
        "--",
        "--time=1:00:00",
        "--wrap=echo ran 2",
    ]);
    blocked("samples", "load or install");
    submit(&[
        "--require",
        "dir=empty",
        "--",
        "--time=1:00:00",
        "--wrap=echo ran 3",
    ]);
    fs::create_dir(rig.home.join("far/empty")).unwrap();
    blocked("samples", "submodules");
    let before = rig.read("far/slurm/calls").matches("sbatch").count();
    for (body, message) in [
        ("# only comments\n".to_owned(), "no commands"),
        ("echo x\n".repeat(150_000), "1 MiB"),
    ] {
        fs::write(rig.repo.join("job.sh"), format!("{header}{body}")).unwrap();
        let rejected = rig.cli(&[
            "on",
            "lab",
            "--submit",
            "--require",
            "program=bash",
            "--",
            "--time=1:00:00",
            "job.sh",
        ]);
        assert!(
            !rejected.status.success() && err(&rejected).contains(message),
            "{rejected:?}"
        );
    }
    assert_eq!(
        rig.read("far/slurm/calls").matches("sbatch").count(),
        before
    );
    let before = connections(&rig);
    for args in [
        vec!["--require", "dataset=x"],
        vec!["--data", "samples@1", "--require", "dataset=/x"],
        vec!["--data", "samples@1", "--require", "dataset=../other/x"],
    ] {
        let bad = rig.cli(&[&["on", "lab"][..], &args, &["--", "true"]].concat());
        assert!(
            !bad.status.success() && err(&bad).contains("relative to that dataset"),
            "{bad:?}"
        );
    }
    assert_eq!(connections(&rig), before);
    let bad = rig.cli(&["on", "lab", "--require", "gpus=0", "--", "true"]);
    assert!(!bad.status.success());
    let good = rig.cli(&["on", "lab", "--require", "file=a.txt", "--", "echo ran"]);
    assert_eq!(out(&good), "101\nran\n", "{good:?}");
}

#[test]
fn required_reports_come_first_and_another_clone_has_its_own_budget() {
    let rig = rig();
    rig.config(
        "[machines.lab]\n[projects.repo.results]\nmax_mb = 1\n\
         files = ['out/*/a']\nrequired = ['out/$OMS_RUN/metrics.json']",
    );
    let words = [
        "on",
        "lab",
        "--",
        "mkdir -p out/$OMS_RUN; truncate -s 1048576 out/$OMS_RUN/a; echo 1 >out/$OMS_RUN/metrics.json",
    ];
    let first = id(&rig.cli(&words));
    let manifest1 = manifest(&rig, &first);
    assert_eq!(manifest1["collected"], "complete", "{manifest1}");
    assert_eq!(
        file(&manifest1, &format!("out/{first}/a"))["level"],
        "remote_only"
    );
    let root = rig.home.join(".local/state/oms/remote/files").join(&first);
    fs::File::create(root.join("large"))
        .unwrap()
        .set_len(10 << 30)
        .unwrap();
    let blocked = rig.cli(&words);
    assert!(
        err(&blocked).contains("10 GiB of fetched files"),
        "{blocked:?}"
    );
    let other = rig.home.join("other/repo");
    rig.git(&["clone", "-q", ".", other.to_str().unwrap()]);
    let result = rig
        .command()
        .current_dir(&other)
        .args(words)
        .output()
        .unwrap();
    let manifest2 = manifest(&rig, &id(&result));
    assert_eq!(manifest2["collected"], "complete", "{result:?}");
    assert_ne!(manifest1["project"], manifest2["project"]);
    let report = rig.json(&["storage"]);
    let projects = &report["fetched"]["projects"];
    let usage = |m: &Value| projects[m["project"].as_str().unwrap()].clone();
    assert_eq!(usage(&manifest1)["remaining"], 0);
    assert!(usage(&manifest2)["remaining"].as_u64().unwrap() > 0);
    assert_eq!(usage(&manifest1)["largest"], json!(root));
}

#[test]
fn placement_reports_observed_phases_only_for_the_matching_run_and_attempt() {
    let rig = rig();
    results(&rig, &["out"]);
    let started = rig.cli(&["on", "lab", "--", "mkdir out; echo ok > out/file"]);
    assert!(started.status.success(), "{started:?}");
    let id = id(&started);
    let timing = || {
        let all = rig.json(&["jobs", "--cpus", "1"]);
        all["machines"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["name"] == "lab")
            .unwrap()["timing"]
            .clone()
    };
    let path = format!(".local/state/oms/runs/{id}/run.json");
    let mut run: Value = serde_json::from_str(&rig.read(&path)).unwrap();
    let log = format!(".local/state/oms/remote/files/{id}.json");
    let mut receipt: Value = serde_json::from_str(&rig.read(&log)).unwrap();
    let shown = timing();
    assert_eq!(shown["example"], id, "{shown}");
    let start = run["remote"]["requested_ms"]
        .as_i64()
        .expect("request clock");
    let end = receipt["completed_ms"].as_i64().expect("collection clock");
    assert_eq!(shown["through_collection_ms"], end - start);
    assert_eq!(shown["history"]["through_collection"]["samples"], 1);
    for bad in [Value::Null, json!(start - 1), json!(i64::MAX)] {
        receipt["completed_ms"] = bad;
        rig.put(&log, &receipt.to_string());
        let old = timing();
        assert!(old["through_collection_ms"].is_null());
        assert_eq!(old["collection_ms"], shown["collection_ms"]);
    }
    receipt["completed_ms"] = json!(end);
    rig.put(&log, &receipt.to_string());
    for (key, row) in [
        ("preparation", &run["remote"]),
        ("transfer", &run["remote"]),
        ("collection", &receipt),
    ] {
        assert_eq!(
            shown[format!("{key}_secs")],
            row[format!("{key}_ms")].as_u64().unwrap() / 1000
        );
    }
    run["remote"]["preparation_ms"] = json!(0);
    run["remote"]["transfer_ms"] = json!(1);
    rig.put(&path, &run.to_string());
    let short = timing();
    assert_eq!(short["preparation_ms"], 0);
    assert_eq!(short["transfer_ms"], 1);
    let text = rig.cli(&["jobs", "--cpus", "1"]);
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(
        text.contains("prepare 0s (n=1), transfer 1ms (n=1)"),
        "{text}"
    );
    receipt["collection_ms"] = json!(3712);
    rig.put(&log, &receipt.to_string());
    assert_eq!(timing()["collection_secs"], 3);
    run["remote"]["preparation_ms"] = json!(u64::MAX);
    run["remote"]["transfer_ms"] = json!(1);
    rig.put(&path, &run.to_string());
    assert!(
        timing()["phase_sum_secs"].is_null(),
        "overflow is not a zero-length phase"
    );
    run["remote"]["preparation_ms"] = json!(1000);
    rig.put(&path, &run.to_string());
    assert!(timing()["phase_sum_secs"].is_number());
    receipt["attempt"] = json!(777);
    rig.put(&log, &receipt.to_string());
    let mismatched = timing();
    assert!(mismatched["collection_secs"].is_null());
    assert!(mismatched["through_collection_ms"].is_null());
    assert!(mismatched["phase_sum_secs"].is_null());
    // Older records with no samples remain unknown, not measured zeros.
    let remote = run["remote"].as_object_mut().unwrap();
    remote.remove("preparation_ms");
    remote.remove("transfer_ms");
    rig.put(&path, &run.to_string());
    let old = timing();
    assert_eq!(old["example"], id);
    assert!(old["preparation_secs"].is_null() && old["transfer_secs"].is_null());
}

#[test]
fn placement_ranges_require_repeated_matching_work_not_just_a_project() {
    let rig = rig();
    results(&rig, &["out"]);
    let command = "mkdir -p out; echo ok > out/file";
    let run = |command| {
        let started = rig.cli(&["on", "lab", "--", command]);
        assert!(started.status.success(), "{started:?}");
        let id = id(&started);
        // Shift every start, including the two controls, by the same amount
        // to make room for synthetic elapsed times without changing order.
        let path = format!(".local/state/oms/runs/{id}/run.json");
        let mut r: Value = serde_json::from_str(&rig.read(&path)).unwrap();
        let at = r["remote"]["started_ms"].as_i64().unwrap() - 24_000;
        r["remote"]["started_ms"] = json!(at);
        r["remote"]["started_at"] = json!(at / 1000);
        r["remote"]["requested_ms"] = json!(at - 10_000);
        rig.put(&path, &r.to_string());
        id
    };
    let history = || {
        let all = rig.json(&["jobs", "--cpus", "1"]);
        let fit = all["machines"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["name"] == "lab")
            .unwrap();
        fit["timing"]["history"].clone()
    };
    run("true");
    rig.put("repo/a.txt", "other version\n");
    run(command);
    rig.put("repo/a.txt", "measured version\n");
    let mut ids = Vec::new();
    for n in [3, 7, 5] {
        let id = run(command);
        let path = format!(".local/state/oms/runs/{id}/run.json");
        let mut r: Value = serde_json::from_str(&rig.read(&path)).unwrap();
        // No sample is as short as the sum of the individual minima.
        // Round once, after adding the three local millisecond readings.
        let started = r["remote"]["started_ms"].as_i64().unwrap();
        r["remote"]["preparation_ms"] = json!((10 - n) * 1000 + 500);
        r["remote"]["transfer_ms"] = json!(n * 1000 + 400);
        r["remote"]["began_at"] = json!(120);
        r["remote"]["ended_at"] = json!(120 + n);
        rig.put(&path, &r.to_string());
        let log = format!(".local/state/oms/remote/files/{id}.json");
        let mut receipt: Value = serde_json::from_str(&rig.read(&log)).unwrap();
        receipt["collection_ms"] = json!(399);
        receipt["completed_ms"] = json!(started + (10 + n) * 1000);
        rig.put(&log, &receipt.to_string());
        ids.push(id);
        let data = history();
        assert_eq!(data["transfer"]["samples"], ids.len(), "{data}");
        assert_eq!(data["phase_sum"]["samples"], ids.len(), "{data}");
        assert_eq!(data["through_collection"]["samples"], ids.len());
        if ids.len() < 3 {
            assert!(data["phase_sum"]["range_secs"].is_null());
            assert!(data["through_collection"]["range_ms"].is_null());
            assert!(data["transfer"]["range_secs"].is_null());
        }
    }
    let data = history();
    assert_eq!(data["transfer"]["range_secs"], json!([3, 7]));
    assert_eq!(data["collection"]["samples"], 3);
    assert_eq!(data["collection"]["range_ms"], json!([399, 399]));
    assert_eq!(data["transfer"]["range_ms"], json!([3400, 7400]));
    assert_eq!(data["phase_sum"]["range_secs"], json!([14, 18]));
    assert_eq!(
        data["through_collection"]["range_ms"],
        json!([23000, 27000])
    );
    let text = rig.cli(&["jobs", "--cpus", "1"]);
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(text.contains("phase sum 16s (n=3, 14-18s)"), "{text}");
    assert!(
        text.contains("request to collection 25s (n=3, 23-27s)"),
        "{text}"
    );
    assert!(text.contains("collect 399ms (n=3, 399-399ms)"), "{text}");
    assert!(data["latest_at"].is_number());
    fs::remove_file(
        rig.home
            .join(format!(".local/state/oms/remote/files/{}.json", ids[0])),
    )
    .unwrap();
    let fewer = history();
    assert_eq!(fewer["transfer"], data["transfer"]);
    assert_eq!(fewer["collection"]["samples"], 2);
    assert_eq!(fewer["phase_sum"]["samples"], 2);
    assert_eq!(fewer["through_collection"]["samples"], 2);
    assert!(fewer["through_collection"]["range_ms"].is_null());
    assert!(fewer["phase_sum"]["range_secs"].is_null());
    assert!(fewer["collection"]["range_secs"].is_null());
    assert!(fewer["collection"]["range_ms"].is_null());
}

#[test]
fn placement_can_ask_about_a_command_without_running_it_or_hiding_a_failure() {
    let rig = rig();
    rig.put("repo/한 파일.env", "tracked");
    rig.put("repo/secrets.py", "source");
    rig.git(&["add", "한 파일.env", "secrets.py"]);
    rig.git(&["commit", "-qm", "fixture"]);
    let command = "echo sample";
    let good = id(&rig.cli(&["on", "lab", "--", command]));
    let failed = id(&rig.cli(&["on", "lab", "--", command]));
    let path = format!(".local/state/oms/runs/{failed}/run.json");
    let mut run: Value = serde_json::from_str(&rig.read(&path)).unwrap();
    run["remote"]["progress"] = json!({"state":"ended", "code":9});
    rig.put(&path, &run.to_string());
    let other = id(&rig.cli(&["on", "lab", "--", "echo unrelated"]));
    let timing = |cmd| {
        let all = rig.json(&["jobs", "--machine", "lab", "--command", cmd]);
        all["machines"][0]["timing"].clone()
    };
    rig.program(
        "bin/git",
        "#!/bin/sh\nPATH=${PATH#*:}\necho \"$*\" >> ~/preview-git\nexec git \"$@\"\n",
    );
    let seen = timing(command);
    let calls = rig.read("preview-git");
    assert!(calls.lines().count() <= 3, "{calls}");
    assert_eq!(seen["example"], good, "{seen}");
    assert_eq!(seen["history"]["execution"]["samples"], 1);
    assert_eq!(
        seen["latest_failure"],
        json!({"id":failed,"exit":9,"status":"failed"})
    );
    let shown = rig.cli(&["jobs", "--machine", "lab", "--command", command]);
    let text = String::from_utf8(shown.stdout).unwrap();
    assert!(
        text.contains(&good) && text.contains(&failed) && text.contains("exit code 9"),
        "{text}"
    );
    assert!(!text.contains("unrelated"));
    assert_eq!(timing("echo unrelated")["example"], other);
    let older = format!(".local/state/oms/runs/{good}/run.json");
    let original = rig.read(&older);
    let mut changed: Value = serde_json::from_str(&original).unwrap();
    changed["remote"]["computer"] = json!("a-different-computer");
    rig.put(&older, &changed.to_string());
    let unrelated = timing(command);
    assert!(unrelated["example"].is_null(), "{unrelated}");
    assert_eq!(unrelated["latest_failure"]["exit"], 9);
    assert!(unrelated["queue_secs"].is_null(), "{unrelated}");
    rig.put(&older, &original);
    assert_eq!(timing(command)["queue_secs"], 0);
    for (progress, cancelled, status) in [
        (json!({"state":"lost"}), false, "interrupted"),
        (json!({"state":"never"}), false, "failed"),
        (json!({"state":"ended", "code":0}), true, "cancelled"),
    ] {
        let mut newer = run.clone();
        newer["remote"]["progress"] = progress;
        newer["remote"]["cancelled"] = json!(cancelled);
        rig.put(&path, &newer.to_string());
        let t = timing(command);
        assert_eq!(t["example"], good);
        assert_eq!(t["latest_failure"]["status"], status, "{t}");
        assert_eq!(t["history"]["transfer"]["samples"], 1);
    }
    rig.put(&path, &run.to_string());
    rig.put("preview-git", "");
    assert!(timing("touch preview-must-not-run")["example"].is_null());
    assert_eq!(
        rig.read("preview-git").lines().count(),
        1,
        "no candidate, no snapshot"
    );
    assert!(!rig.repo.join("preview-must-not-run").exists());
    assert!(!rig.read("ssh-calls").contains("preview-must-not-run"));
    rig.put("preview-git", "");
    rig.put("repo/new-file", "different snapshot\n");
    assert!(timing(command)["example"].is_null());
    fs::remove_file(rig.repo.join("new-file")).unwrap();
    let public = rig.read("preview-git");
    rig.put("preview-git", "");
    rig.put("repo/.env", "not shared\n");
    assert_eq!(timing(command)["example"], good);
    fs::remove_file(rig.repo.join(".env")).unwrap();
    let calls = rig.read("preview-git");
    assert!(public.contains("rev-parse --verify HEAD"), "{public}");
    rig.put("repo/한 파일.env", "edited");
    rig.put("preview-git", "");
    assert_eq!(timing(command)["example"], good);
    let edited = rig.read("preview-git");
    rig.put("repo/secrets.py", "changed");
    assert!(timing(command)["example"].is_null(), "source is sent");
    rig.git(&["checkout", "--", "secrets.py"]);
    fs::remove_file(rig.repo.join("한 파일.env")).unwrap();
    assert!(timing(command)["example"].is_null(), "deletions are sent");
    rig.git(&["checkout", "--", "한 파일.env"]);
    for trace in [&public, &calls, &edited] {
        for redundant in ["attr:filter=lfs", "ls-tree -r", "commit-tree", " log -1 "] {
            assert!(!trace.contains(redundant), "{trace}");
        }
    }
    assert!(
        calls.contains("ls-tree --full-tree") && calls.contains(":(literal).env"),
        "{calls}"
    );
    for (trace, limit) in [(&calls, 4), (&edited, 3)] {
        assert!(trace.contains("HEAD^{tree} HEAD --show-prefix"), "{trace}");
        assert!(trace.lines().count() <= limit, "{trace}");
    }
    assert_eq!(timing(command)["example"], good);
    results(&rig, &["out"]);
    assert!(timing(command)["example"].is_null());
    let calls = rig.read("ssh-calls");
    for bad in ["", "two\nlines", &"x".repeat(500)] {
        assert!(!rig.cli(&["jobs", "--command", bad]).status.success());
    }
    assert_eq!(calls, rig.read("ssh-calls"));
}

#[test]
fn a_new_private_file_can_replace_a_sparse_directory() {
    let rig = rig();
    rig.put("repo/secrets/a", "tracked");
    rig.put("repo/src/x", "keep");
    rig.git(&["add", "secrets/a", "src/x"]);
    rig.git(&["commit", "-qm", "fixture"]);
    let command = "test -e secrets/a";
    let first = rig.cli(&["on", "lab", "--", command]);
    assert!(first.status.success(), "{first:?}");
    rig.git(&["sparse-checkout", "set", "src"]);
    rig.put("repo/secrets", "private");
    assert_eq!(rig.git(&["status", "--porcelain"]), "?? secrets\n");
    let jobs = rig.json(&["jobs", "--machine", "lab", "--command", command]);
    let next = rig.cli(&["on", "lab", "--", command]);
    assert_eq!(next.status.code(), Some(1), "{next:?}");
    assert!(jobs["machines"][0]["timing"]["example"].is_null(), "{jobs}");
}

#[test]
fn a_private_change_below_a_multiline_directory_can_still_query_history() {
    let rig = rig();
    let cwd = rig.repo.join("two\nlines");
    fs::create_dir(&cwd).unwrap();
    fs::write(cwd.join(".env"), "private").unwrap();
    let first = rig.cli(&["on", "lab", "--", "true"]);
    assert!(first.status.success(), "{first:?}");
    let asked = rig
        .command()
        .current_dir(cwd)
        .args(["jobs", "--machine", "lab", "--command", "true", "--json"])
        .output()
        .unwrap();
    assert!(asked.status.success(), "{asked:?}");
    let jobs: Value = serde_json::from_slice(&asked.stdout).unwrap();
    assert!(jobs["machines"][0]["timing"]["example"].is_null());
}

#[test]
fn timing_compares_result_rules_before_expanding_the_run_id() {
    let rig = rig();
    let config = rig.read(".config/oms/config.toml");
    let history = || {
        let reply = rig.json(&["jobs", "--cpus", "1"]);
        let machine = reply["machines"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["name"] == "lab")
            .unwrap();
        machine["timing"]["history"].clone()
    };
    let mut seen = std::collections::HashSet::new();
    for (n, files, expected) in [
        (12, "'out/$OMS_RUN/*', '!out/$OMS_RUN/extra'", 1),
        (3, "'!out/$OMS_RUN/extra', 'out/$OMS_RUN/*'", 1),
        (7, "'!out/$OMS_RUN/extra', 'out/$OMS_RUN/*'", 2),
        (5, "'!out/$OMS_RUN/extra', 'out/$OMS_RUN/*'", 3),
    ] {
        rig.config(&format!("{config}\n[projects.repo.results]\nfiles = [{files}]\nrequired = ['out/$OMS_RUN/metrics.json']"));
        let started = rig.cli(&[
            "on",
            "lab",
            "--",
            "mkdir -p out/$OMS_RUN; echo 1 >out/$OMS_RUN/metrics.json",
        ]);
        assert!(started.status.success(), "{started:?}");
        let id = id(&started);
        assert!(seen.insert(id.clone()));
        let path = format!(".local/state/oms/runs/{id}/run.json");
        let mut record: Value = serde_json::from_str(&rig.read(&path)).unwrap();
        assert_eq!(
            record["remote"]["required"][0],
            format!("out/{id}/metrics.json")
        );
        record["remote"]["transfer_ms"] = json!(n * 1000);
        rig.put(&path, &record.to_string());
        let data = history();
        assert_eq!(data["transfer"]["samples"], expected, "{data}");
        if expected < 3 {
            assert!(data["transfer"]["range_secs"].is_null());
        } else {
            assert_eq!(data["transfer"]["range_secs"], json!([3, 7]));
            assert_eq!(data["collection"]["samples"], 3);
            let text = rig.cli(&["jobs", "--cpus", "1"]);
            let text = String::from_utf8(text.stdout).unwrap();
            assert!(text.contains("transfer 5s (n=3, 3-7s)"), "{text}");
            assert!(text.contains("not a prediction"), "{text}");
        }
    }
}

#[test]
fn this_computer_is_compared_without_ssh_or_a_look_at_gpus_nobody_asked_for() {
    let rig = rig();
    rig.config("");
    rig.program("bin/nvidia-smi", r#"touch "$HOME/gpu-asked""#);
    let local = rig.json(&["jobs", "--cpus", "1"]);
    let local = &local["machines"][0];
    assert_eq!(local["name"], "(local)", "{local}");
    assert_eq!(local["eligible"], true, "{local}");
    assert!(!rig.home.join("ssh-calls").exists());
    assert!(!rig.home.join("gpu-asked").exists());
}

#[test]
fn retry_only_the_two_failed_indices_and_bind_dependencies_to_the_cluster() {
    let rig = rig();
    cluster(&rig);
    rig.config(
        &rig.read(".config/oms/config.toml")
            .replace("max_hours = 4", "max_hours = 4\nmax_jobs = 8"),
    );
    let launch = |extra: &[&str], args: &[&str]| {
        rig.cli(
            &[
                &["on", "lab", "--submit"],
                extra,
                &["--", "--time=1:00:00"],
                args,
            ]
            .concat(),
        )
    };
    let sent = launch(&[], &["--array=0-7", "job.sh"]);
    assert!(sent.status.success(), "{sent:?}");
    let parent = id(&sent);
    let row = rig.read("far/slurm/101");
    fs::remove_file(rig.home.join("far/slurm/101")).unwrap();
    // Another unrelated job keeps the fake cluster's next number distinct.
    rig.put("far/slurm/90", &row.replace("PENDING", "COMPLETED"));
    for index in 0..8 {
        let status = if [1, 6].contains(&index) {
            "FAILED"
        } else {
            "COMPLETED"
        };
        rig.put(
            &format!("far/slurm/101_{index}"),
            &row.replace("PENDING", status),
        );
    }
    let failed = rig.cli(&["attach", &parent]);
    assert_eq!(failed.status.code(), Some(1), "{failed:?}");
    let retry = || launch(&["--retry-failed", &parent], &["job.sh"]);
    fs::write(rig.repo.join("other"), "new code").unwrap();
    let changed = retry();
    assert!(err(&changed).contains("same code"), "{changed:?}");
    fs::remove_file(rig.repo.join("other")).unwrap();
    let old = row.lines().nth(7).unwrap().parse::<i64>().unwrap();
    set(&rig, "101_6", 8, &(old + 1).to_string());
    let changed = retry();
    assert!(
        err(&changed).contains("confirm the current Slurm attempt"),
        "{changed:?}"
    );
    set(&rig, "101_6", 8, &old.to_string());
    let retried = retry();
    assert!(retried.status.success(), "{retried:?}");
    let next = id(&retried);
    assert_eq!(run(&rig, &next)["remote"]["slurm"]["parent"]["run"], parent);
    let twice = retry();
    assert!(err(&twice).contains("already been retried"), "{twice:?}");
    let after =
        |how: &str, id: &str| launch(&["--after", &format!("{how}:{id}")], &["evaluate.sh"]);
    let rejected = after("afterok", &parent);
    assert!(err(&rejected).contains("did not meet"), "{rejected:?}");
    let dependent = after("afterok", &next);
    assert!(dependent.status.success(), "{dependent:?}");
    let calls = rig.read("far/slurm/calls");
    assert_eq!(calls.matches("sbatch ").count(), 3, "{calls}");
    assert_eq!(calls.matches("--array=1,6 ").count(), 1, "{calls}");
    assert!(calls.contains("--dependency=afterok:102 "), "{calls}");
}

#[test]
fn resume_after_timeout_rechecks_the_checkpoint_at_execution_and_limits_total_time() {
    let rig = rig();
    cluster(&rig);
    let original = rig.read(".config/oms/config.toml");
    let config = |hours| {
        rig.config(&format!(
            "{}\n[projects.repo.results]\nrequired = ['out/$OMS_RUN/checkpoint.json']",
            original.replace("max_hours = 4", &format!("max_hours = {hours}"))
        ))
    };
    config(4);
    rig.put("far/slurm/capture", "");
    let submit = |extra: &[&str]| {
        rig.cli(
            &[
                &["on", "lab", "--submit"],
                extra,
                &[
                    "--",
                    "--time=1:00:00",
                    "--wrap=cat \"$OMS_RESUME_CHECKPOINT\"",
                ],
            ]
            .concat(),
        )
    };
    let first = submit(&[]);
    let run_id = id(&first);
    let path = Path::new(&place(&first)).join(format!("out/{run_id}/checkpoint.json"));
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let checkpoint = json!({"resume":true, "step":8, "checkpoint_id":"ck8",
        "input_fingerprint":"a02", "settings_fingerprint":"f00"});
    fs::write(&path, checkpoint.to_string()).unwrap();
    let resume = || submit(&["--resume-from", &run_id]);
    assert!(!resume().status.success());
    set(&rig, "101", 1, "TIMEOUT");
    let ended = rig.cli(&["attach", &run_id]);
    assert!(!ended.status.success());
    config(1);
    let over = resume();
    assert!(
        err(&over).contains("remaining resume budget"),
        "{over:?} {ended:?}"
    );
    assert!(rig.read("far/slurm/102").starts_with("CANCELLED"));
    config(4);
    let next = resume();
    assert!(next.status.success(), "{next:?}");
    assert!(!resume().status.success());
    let saved = run(&rig, &id(&next));
    let progress = &saved["remote"]["slurm"]["parent"]["resume"];
    assert_eq!(progress["checkpoint"]["step"], 8);
    assert_eq!(progress["count"], 1);
    let compute = || {
        std::process::Command::new("sh")
            .current_dir(rig.home.join("far"))
            .arg("slurm/payload")
            .output()
            .unwrap()
    };
    let completed = compute();
    assert_eq!(out(&completed), checkpoint.to_string(), "{completed:?}");
    fs::write(&path, "{}").unwrap();
    let stopped = compute();
    assert_eq!(stopped.status.code(), Some(78), "{stopped:?}");
}

#[test]
fn event_watches_share_probes_and_wait_for_confirmation() {
    let rig = rig();
    rig.program("far/bin/nvidia-smi", "#!/bin/sh\ncase $* in\n*query-gpu*) echo 'G2, NVIDIA A100, 40960, 0, 0, 550.1' ;;\n*compute-apps*) : ;;\n*) echo '| CUDA UMD Version: 12.4 |' ;;\nesac");
    let mut server = rig.serve();
    let ask = |watch: &str| json!({"session":"s1","cwd":rig.repo,"watch":watch,"remind":"look"});
    for event in ["online:missing", "quota:no-such-login", "gpu:lab:"] {
        assert!(server.call("schedule.set", ask(event)).is_err());
    }
    for event in ["online:lab", "gpu:lab:A100", "gpu:lab:A1000", "quota:codex"] {
        server.call("schedule.set", ask(event)).unwrap();
    }
    drop(server);
    for _ in 0..2 {
        assert!(rig.cli(&["schedule", "tick"]).status.success());
    }
    let rows = rig.schedules();
    assert_eq!(rows.len(), 4);
    for (row, seen) in rows.iter().zip([true, true, false, true]) {
        assert_eq!(row["fires"], 0);
        assert_eq!(
            keys(&row["sample"]),
            names(&contract()["schedule_watch_sample"])
        );
        assert_eq!(row["sample"]["positive"].is_number(), seen, "{row}");
    }
    assert_eq!(connections(&rig), 1);
    assert!(rig.model_calls().is_empty());
}

#[test]
fn a_running_core_does_not_probe_a_retargeted_machine_for_its_watches() {
    let rig = rig();
    let config = |lab: &str| {
        rig.config(&format!(
            "[machines.lab]\nhost = \"{lab}\"\n[machines.other]\nhost = \"other.invalid\""
        ));
    };
    config("lab.invalid");
    let mut server = rig.serve();
    for event in ["online:lab", "gpu:lab:A100", "online:other"] {
        let ask = json!({"session":"s1","cwd":rig.repo,"watch":event,"remind":"look"});
        server.call("schedule.set", ask).unwrap();
    }
    config("moved.invalid");
    // Starts this core's passes, under the settings it began with.
    let here = json!({"session":"s1","cwd":rig.repo});
    server.call("schedule.list", here).unwrap();
    // One pass records all samples: the unchanged machine proves it looked.
    crate::rig::eventually("the unchanged machine is seen", || {
        rig.schedules()[2]["sample"]["positive"].is_number()
    });
    for row in &rig.schedules()[..2] {
        assert!(row["sample"]["checked"].is_number(), "{row}");
        assert!(row["sample"]["positive"].is_null(), "{row}");
    }
    let calls = rig.read("ssh-calls");
    assert!(calls.contains("other.invalid"), "{calls}");
    assert!(!calls.contains("lab.invalid"), "{calls}");
    assert!(!calls.contains("moved.invalid"), "{calls}");
}

fn launch_goal(rig: &Rig, server: &mut crate::rig::Client, cmd: &str) -> Value {
    let request = json!({"command":cmd,"cwd":rig.repo,"session":"proof","env":{"PI_SESSION_ID":"proof","PI_SESSION_FILE":"x","HOME":rig.home,"PATH":format!("{}/bin:/usr/bin:/bin",rig.home.display())}});
    let id = server.call("job.start", request).unwrap()["run"]["id"].take();
    let run = server.wait(id.as_str().unwrap());
    assert_eq!(run["status"], "succeeded", "{run}");
    run
}

#[test]
fn a_goal_binds_remote_evidence_to_its_launcher_and_verified_report() {
    let rig = rig();
    symlink(env!("CARGO_BIN_EXE_oms"), rig.home.join("bin/oms")).unwrap();
    let config = rig.read(".config/oms/config.toml");
    rig.config(&format!(
        "{config}\n[projects.repo.results]\nrequired = [\"out/$OMS_RUN/result.json\"]"
    ));
    let command =
        r#"oms on lab -- 'mkdir -p out/$OMS_RUN; echo "{\"time\":5}" >out/$OMS_RUN/result.json'"#;
    let start = |max: u64| {
        json!({"op":"start","session":"proof","cwd":rig.repo,"objective":"measure","approved":true,
        "criteria":[
            {"text":"local test","command":"true"},
            {"text":"remote success","command":command,"remote":{}},
            {"text":"within budget","command":command,"remote":{"benchmark":{"report":"out/$OMS_RUN/result.json","metric":"time","max":max}}}
        ]})
    };
    let mut server = rig.serve();
    let run =
        |server: &mut crate::rig::Client, cmd: &str| launch_goal(&rig, server, cmd)["id"].take();
    let tick = |item: u64, id: &Value| json!({"op":"update","session":"proof","item":item,"evidence":"checked","run":id});
    let settle = || json!({"op":"settle","session":"proof","tools":1,"tokens":1});
    server.call("goal.update", start(4)).unwrap();
    let too_slow = run(&mut server, command);
    let refused = server.call("goal.update", tick(3, &too_slow)).unwrap_err();
    assert!(
        refused["message"]
            .as_str()
            .unwrap()
            .contains("Failed remote evidence"),
        "{refused}"
    );
    server
        .call("goal.update", json!({"session":"proof","op":"clear"}))
        .unwrap();
    server.call("goal.update", start(5)).unwrap();
    assert!(server.call("goal.update", tick(3, &too_slow)).is_err());
    let local = run(&mut server, "true");
    server.call("goal.update", tick(1, &local)).unwrap();
    assert!(server.call("goal.update", tick(2, &local)).is_err());
    let child = run(&mut server, command);
    server.call("goal.update", tick(2, &child)).unwrap();
    let checked = server.call("goal.update", tick(3, &child)).unwrap();
    let proof = &checked["goal"]["items"][2]["proof"];
    assert_eq!(keys(proof), names(&contract()["goal_remote_proof"]));
    assert_eq!(proof["value"], 5.0);
    let id = proof["run"].as_str().unwrap();
    let m = manifest(&rig, id);
    let report = Path::new(m["path"].as_str().unwrap()).join(format!("out/{id}/result.json"));
    fs::write(report, "{\"time\":1}\n").unwrap();
    drop(server);
    let mut server = rig.serve();
    let stale = server.call("goal.update", settle()).unwrap();
    assert_eq!(stale["next"], "continue");
    let items = &stale["goal"]["items"];
    for (n, ok) in [true, true, false].into_iter().enumerate() {
        assert_eq!(items[n]["verified"], ok, "{items}");
    }
    let again = run(&mut server, command);
    server.call("goal.update", tick(3, &again)).unwrap();
    assert_eq!(server.call("goal.update", settle()).unwrap()["next"], "met");
    assert!(rig.model_calls().is_empty());
}

pub(crate) fn collected_job(root: &str) -> (Rig, Value) {
    let rig = rig();
    results(&rig, &["out"]);
    symlink(env!("CARGO_BIN_EXE_oms"), rig.home.join("bin/oms")).unwrap();
    let command = json!({"command":"oms on lab -- 'mkdir out; echo ok > out/file'", "cwd":rig.repo, "request_root":root,
        "env":{"HOME":rig.home,"PATH":format!("{}/bin:/usr/bin:/bin",rig.home.display())}});
    (rig, command)
}

#[test]
fn request_usage_counts_an_ssh_duration_once_and_keeps_old_gpu_rows() {
    let root = "a".repeat(32);
    let (rig, command) = collected_job(&root);
    let mut server = rig.serve();
    let started = server.call("job.start", command).unwrap();
    let job = server.wait(started["run"]["id"].as_str().unwrap());
    assert_eq!(job["status"], "succeeded", "{job}");
    drop(server);
    let run = &rig.json(&["machines"])["ended"][0];
    let seconds = run["ended_at"].as_i64().unwrap() - run["began_at"].as_i64().unwrap();
    let usage = || rig.json(&["status", "--usage", "--request", &root]);
    let measured = usage();
    let id = run["id"].as_str().unwrap();
    let stored: Value =
        serde_json::from_str(&rig.read(&format!(".local/state/oms/runs/{id}/run.json"))).unwrap();
    let manifest = manifest(&rig, id);
    for (phase, source) in [
        ("preparation", &stored["remote"]),
        ("transfer", &stored["remote"]),
        ("collection", &manifest),
    ] {
        let expected = source[format!("{phase}_ms")].as_u64().unwrap();
        assert_eq!(
            measured[format!("remote_{phase}_ms")],
            expected,
            "{measured}"
        );
        assert_eq!(measured[format!("remote_missing_{phase}_ms")], 0);
    }
    assert_eq!(measured["remote_execution_seconds"], seconds);
    assert_eq!(measured["remote_missing_execution_seconds"], 0);
    assert_eq!(measured["remote_gpu_seconds"], Value::Null);
    assert_eq!(measured["remote_missing_gpu_seconds"], 1);
    // The previous ledger format did not report elapsed time, even for a known zero GPU count.
    let ledger = ".local/state/oms/usage/runs.jsonl";
    let old =
        json!({"row":"remote", "request_root":root, "id":"m123456789abcdef0", "gpu_seconds":0});
    rig.put(ledger, &format!("{}{old}\n", rig.read(ledger)));
    let all = usage();
    assert_eq!(all["remote_runs"], 2);
    for phase in ["preparation", "transfer", "collection"] {
        let key = format!("remote_{phase}_ms");
        assert_eq!(all[&key], measured[&key]);
        assert_eq!(all[format!("remote_missing_{phase}_ms")], 1);
    }
    assert_eq!(all["remote_execution_seconds"], seconds);
    assert_eq!(all["remote_missing_execution_seconds"], 1);
    assert_eq!(all["remote_gpu_seconds"], 0);
    assert_eq!(all["remote_observed_gpu_seconds"], Value::Null);
    assert_eq!(all["remote_observed_tasks"], 0);
    assert_eq!(all["remote_missing_gpu_seconds"], 1);
}

#[test]
fn request_usage_replaces_a_slurm_allocation_after_requeue() {
    let rig = rig();
    cluster(&rig);
    symlink(env!("CARGO_BIN_EXE_oms"), rig.home.join("bin/oms")).unwrap();
    let root = "b".repeat(32);
    let mut server = rig.serve();
    let request = json!({"command":"oms on lab --submit -- --gpus=1 --array=0-1 --time=1:00:00 job.sh",
        "cwd":rig.repo, "request_root":root,
        "env":{"HOME":rig.home,"PATH":format!("{}/bin:/usr/bin:/bin",rig.home.display())}});
    let job = server.call("job.start", request).unwrap();
    let launch = server.wait(job["run"]["id"].as_str().unwrap());
    assert_eq!(launch["status"], "succeeded", "{launch}");
    drop(server);
    let running = rig.json(&["machines"]);
    let id = running["running"][0]["id"].as_str().unwrap();
    let usage = || rig.json(&["status", "--usage", "--request", &root]);
    let pending = usage();
    assert_eq!(pending["remote_runs"], 1, "{pending}");
    assert_eq!(pending["remote_missing_gpu_seconds"], 1);
    assert_eq!(pending["remote_gpu_seconds"], Value::Null);
    assert_eq!(pending["remote_execution_seconds"], Value::Null);
    assert_eq!(pending["remote_missing_execution_seconds"], 1);
    assert!(pending["remote_queue_seconds"].is_null());
    assert_eq!(pending["remote_missing_queue_seconds"], 1);
    assert_eq!(pending["jobs_missing_execution_seconds"], 0);
    assert_eq!(
        pending["job_execution_seconds"],
        pending["execution_sum_secs"]
    );
    assert!(pending["job_execution_seconds"].is_number());
    // The launcher can already have rotated out when the cluster reports results.
    fs::remove_dir_all(
        rig.home
            .join(".local/state/oms/runs")
            .join(launch["id"].as_str().unwrap()),
    )
    .unwrap();
    let row = rig.read("far/slurm/101").replace("PENDING", "COMPLETED");
    let submitted: i64 = row.lines().nth(7).unwrap().parse().unwrap();
    fs::remove_file(rig.home.join("far/slurm/101")).unwrap();
    for task in ["101_0", "101_1"] {
        rig.put(&format!("far/slurm/{task}"), &row);
        rig.put(&format!("far/slurm/{task}.gone"), "");
    }
    rig.put("far/slurm/101_0.start", &(submitted + 3).to_string());
    rig.put("far/slurm/101_1.start", &(submitted + 2).to_string());
    for _ in 0..2 {
        assert!(rig.cli(&["attach", id]).status.success());
    }
    let done = usage();
    assert_eq!(done["remote_gpu_seconds"], 10, "{done}");
    assert_eq!(done["remote_queue_seconds"], 5, "{done}");
    assert_eq!(done["remote_missing_queue_seconds"], 0);
    assert_eq!(done["remote_observed_gpu_seconds"], 10);
    assert_eq!(done["remote_observed_tasks"], 2);
    let ledger = ".local/state/oms/usage/runs.jsonl";
    let receipt = json!({"row":"collection", "request_root":root, "id":id, "attempt":submitted, "collection_ms":130});
    rig.put(
        ledger,
        &format!("{}{receipt}\n{receipt}\n", rig.read(ledger)),
    );
    assert_eq!(usage()["remote_collection_ms"], 130);
    assert_eq!(
        done["remote_execution_seconds"], 10,
        "two five-second tasks"
    );
    assert_eq!(done["remote_missing_execution_seconds"], 0);
    assert_eq!(
        done["job_execution_seconds"],
        pending["job_execution_seconds"]
    );
    assert_eq!(done["remote_missing_gpu_seconds"], 0);
    assert_eq!(done["jobs"], 1);
    assert_eq!(done["workers"], 0);
    assert_eq!(done["main_and_workers"], pending["main_and_workers"]);
    // A new attempt with one incomplete allocation invalidates the whole total.
    set(&rig, "101_1", 8, &(submitted + 1).to_string());
    // This start predates the new submission. Don't keep the old queue
    // reading, count it as zero or include just its sibling.
    rig.put("far/slurm/101_1.start", &submitted.to_string());
    rig.put("far/slurm/101_1.bare", "");
    assert!(rig.cli(&["attach", id]).status.success());
    let unknown = usage();
    assert!(unknown["remote_collection_ms"].is_null());
    assert_eq!(unknown["remote_missing_collection_ms"], 1);
    assert_eq!(unknown["remote_gpu_seconds"], Value::Null, "{unknown}");
    assert_eq!(unknown["remote_missing_gpu_seconds"], 1);
    assert_eq!(unknown["remote_observed_gpu_seconds"], 10);
    assert_eq!(unknown["remote_observed_tasks"], 3);
    assert!(unknown["remote_queue_seconds"].is_null());
    assert_eq!(unknown["remote_missing_queue_seconds"], 1);
    assert_eq!(unknown["remote_observed_tasks_missing_gpu_seconds"], 1);
    assert_eq!(
        unknown["remote_execution_seconds"], 10,
        "GPU count not needed for task time"
    );
    fs::remove_file(rig.home.join("far/slurm/101_1.bare")).unwrap();
    set(&rig, "101_1", 8, &(submitted + 2).to_string());
    rig.put("far/slurm/101_1.start", &(submitted + 2).to_string());
    set(&rig, "101_1", 3, "0");
    assert!(rig.cli(&["attach", id]).status.success());
    let latest = usage();
    assert_eq!(latest["remote_gpu_seconds"], 5, "{latest}");
    assert_eq!(latest["remote_queue_seconds"], 3);
    assert_eq!(latest["remote_observed_gpu_seconds"], 10);
    assert_eq!(latest["remote_observed_tasks"], 4);
    assert_eq!(latest["remote_observed_tasks_missing_gpu_seconds"], 1);
    // New submit time, identical aggregate and task durations. Count just the
    // requeued GPU task, not the unchanged CPU sibling or another attach.
    set(&rig, "101_0", 8, &(submitted + 3).to_string());
    for _ in 0..2 {
        assert!(rig.cli(&["attach", id]).status.success());
        let rerun = usage();
        assert_eq!(rerun["remote_gpu_seconds"], 5);
        assert_eq!(rerun["remote_observed_gpu_seconds"], 15);
        assert_eq!(rerun["remote_observed_tasks"], 5);
        assert_eq!(rerun["remote_queue_seconds"], 0);
    }
    assert_eq!(
        latest["remote_execution_seconds"], 10,
        "the CPU-only task still ran"
    );
    assert_eq!(latest["remote_runs"], 1);
    assert_eq!(
        rig.json(&["status", "--usage", "--request", &"d".repeat(32)])["remote_runs"],
        0
    );
    assert!(rig.model_calls().is_empty());
}

#[test]
fn a_goal_rejects_unfinished_and_requeued_slurm_children() {
    let rig = rig();
    cluster(&rig);
    symlink(env!("CARGO_BIN_EXE_oms"), rig.home.join("bin/oms")).unwrap();
    let mut server = rig.serve();
    let command = "oms on lab --submit -- --time=1:00:00 job.sh";
    let start = json!({"op":"start","session":"proof","cwd":rig.repo,"objective":"slurm","approved":true,
        "criteria":[{"text":"simulation","command":command,"remote":{}}]});
    server.call("goal.update", start).unwrap();
    let launched = launch_goal(&rig, &mut server, command);
    let tick =
        || json!({"op":"update","session":"proof","item":1,"evidence":"run","run":launched["id"]});
    let child = launched["summary"]
        .as_str()
        .unwrap()
        .lines()
        .find_map(|l| l.strip_prefix("[m")?.split_once(' '))
        .unwrap()
        .0;
    let id = format!("m{child}");
    // The goal reads it, so its session is not told besides.
    let told = |id: &str| {
        let mark = format!(".local/state/oms/remote/{id}.tell");
        rig.home.join(mark).exists()
    };
    assert!(!told(&id));
    assert!(server.call("goal.update", tick()).is_err());
    set(&rig, "101", 1, "COMPLETED");
    assert!(rig.cli(&["attach", &id]).status.success());
    let first = rig.read("far/slurm/101");
    let submit = first.lines().nth(7).unwrap().parse::<i64>().unwrap();
    let result = server.call("goal.update", tick()).unwrap();
    assert_eq!(result["goal"]["items"][0]["proof"]["attempt"], submit);
    set(&rig, "101", 1, "RUNNING");
    set(&rig, "101", 8, &(submit + 1).to_string());
    let next = server
        .call(
            "goal.update",
            json!({"op":"settle","session":"proof","tools":1,"tokens":1}),
        )
        .unwrap();
    assert_eq!(next["next"], "continue");
    assert_eq!(next["goal"]["items"][0]["verified"], false);
    assert_eq!(run(&rig, &id)["status"], "running");
    assert_eq!(rig.read("far/slurm/calls").matches("sbatch").count(), 1);
    let mut own = rig.command();
    own.args(["on", "lab", "--submit", "--", "--time=1:00:00", "own.sh"]);
    own.env("PI_SESSION_ID", "proof")
        .env("PI_SESSION_FILE", "x");
    assert!(told(&crate::remote::id(&own.output().unwrap())));
}

#[test]
fn a_goal_rechecks_machine_access_without_stale_ssh_or_new_grants() {
    let rig = rig();
    cluster(&rig);
    symlink(env!("CARGO_BIN_EXE_oms"), rig.home.join("bin/oms")).unwrap();
    let saved = rig.read(".config/oms/config.toml");
    let mut server = rig.serve();
    let command = "oms on lab --submit -- --time=1:00:00 job.sh";
    let start = json!({"op":"start","session":"proof","cwd":rig.repo,"objective":"slurm","approved":true,
        "criteria":[{"text":"simulation","command":command,"remote":{}}]});
    server.call("goal.update", start).unwrap();
    let launched = launch_goal(&rig, &mut server, command);
    let child = launched["summary"]
        .as_str()
        .unwrap()
        .lines()
        .find_map(|l| l.strip_prefix("[m")?.split_once(' '))
        .unwrap()
        .0;
    let id = format!("m{child}");
    set(&rig, "101", 1, "COMPLETED");
    assert!(rig.cli(&["attach", &id]).status.success());
    let tick =
        json!({"op":"update","session":"proof","item":1,"evidence":"run","run":launched["id"]});

    rig.config("[machines.lab]\nenabled = false\nscheduler = \"slurm\"\n");
    let before = connections(&rig);
    assert!(server.call("goal.update", tick.clone()).is_err());
    assert_eq!(connections(&rig), before);

    let mut denied = rig.serve();
    rig.config(&saved);
    let before = connections(&rig);
    assert!(denied.call("goal.update", tick.clone()).is_err());
    assert_eq!(connections(&rig), before);
    drop(denied);

    server.call("goal.update", tick).unwrap();
    rig.config("");
    let before = connections(&rig);
    let next = server
        .call(
            "goal.update",
            json!({"op":"settle","session":"proof","tools":1,"tokens":1}),
        )
        .unwrap();
    assert_eq!(next["next"], "continue");
    assert_eq!(next["goal"]["items"][0]["verified"], false);
    assert_eq!(connections(&rig), before);
}

#[test]
fn remote_request_keys_survive_restart_and_reject_changes_or_missing_evidence() {
    let rig = rig();
    let key = "retry_key.01";
    let again =
        |key: &str, command: &str| rig.cli(&["on", "lab", "--request-id", key, "--", command]);
    let command = "echo one >>~/starts; exit 7";
    let first = again(key, command);
    assert_eq!(first.status.code(), Some(7), "{first:?}");
    let run_id = id(&first);
    let calls = connections(&rig);
    let same = again(key, command);
    assert_eq!(same.status.code(), Some(7), "{same:?}");
    assert_eq!(id(&same), run_id);
    assert!(err(&same).contains("already recorded"));
    assert!(err(&again(key, "true")).contains("different work"));
    rig.git(&["branch", "other"]);
    rig.git(&["checkout", "-q", "other"]);
    assert!(err(&again(key, command)).contains("different work"));
    rig.git(&["checkout", "-q", "-"]);
    rig.put("repo/a.txt", "changed");
    assert!(err(&again(key, command)).contains("different work"));
    rig.git(&["restore", "a.txt"]);
    let path = format!(".local/state/oms/runs/{run_id}/run.json");
    let old = rig.read(&path);
    assert!(!old.contains(key));
    rig.put(&path, "{");
    assert!(!again(key, command).status.success());
    rig.put(&path, &old);
    assert!(rig.cli(&["attach", &run_id, "--forget"]).status.success());
    assert!(err(&again(key, command)).contains("retired"));
    assert!(!again("../bogus", "true").status.success());
    assert_eq!(calls, connections(&rig));
    let second = again("retry_key.02", command);
    assert_ne!(run_id, id(&second));
    assert_eq!(rig.read("far/starts"), "one\none\n");
    // One that never began is told as that, not as one that is gone.
    rig.put("far.fail", AWAY);
    assert!(!again("retry_key.03", command).status.success());
    let never = again("retry_key.03", command);
    let text = err(&never);
    assert!(
        !never.status.success() && text.contains(" on lab never started: ssh: connect"),
        "{text}"
    );
    fs::remove_file(rig.home.join("far.fail")).unwrap();

    // An identical command without a key is new work every time. Use the
    // full random suffix, not a short counter that repeats under concurrency.
    let mut seen = std::collections::HashSet::from([run_id, id(&second)]);
    for _ in 0..2 {
        let run = rig.cli(&["on", "lab", "--", command]);
        assert_eq!(run.status.code(), Some(7), "{run:?}");
        let fresh = id(&run);
        assert_eq!(fresh.strip_prefix('m').unwrap().len(), 16);
        assert!(seen.insert(fresh));
    }
    assert_eq!(rig.read("far/starts"), "one\n".repeat(4));
}

#[test]
fn remote_request_keys_reconcile_a_lost_submission_once_and_still_check_the_hold() {
    let mut rig = rig();
    in_session(&mut rig, "s1");
    cluster(&rig);
    let words = [
        "on",
        "lab",
        "--submit",
        "--request-id",
        "test01",
        "--",
        "--late",
        "--time=1:00:00",
        "a.sh",
    ];
    rig.put("far/slurm/fail.squeue", "no answer\n");
    let first = rig.cli(&words);
    assert!(!first.status.success(), "{first:?}");
    let run_id = id(&first);
    fs::remove_file(rig.home.join("far/slurm/fail.squeue")).unwrap();
    let next = rig.cli(&words);
    assert!(next.status.success(), "{next:?}");
    assert_eq!(id(&next), run_id);
    assert!(out(&next).starts_with("job 101 on lab;"), "{next:?}");
    let replay = rig.cli(&words);
    assert_eq!(id(&replay), run_id);
    assert_eq!(out(&replay), out(&next));
    let receipt = rig.json(&words);
    assert_eq!(receipt["id"], run_id);
    assert_eq!(receipt["job"], "101");
    assert_eq!(receipt["machine"], "lab");
    assert_eq!(
        receipt["tree"],
        rig.git(&["rev-parse", "HEAD^{tree}"]).trim()
    );
    assert!(receipt["state"].is_string());
    assert_eq!(receipt["told"], true, "{receipt}");
    let mut changed = words;
    changed[8] = "b.sh";
    assert!(err(&rig.cli(&changed)).contains("different work"));
    let calls = || rig.read("far/slurm/calls");
    assert_eq!(calls().matches("sbatch").count(), 1);
    assert_eq!(calls().matches("scontrol release 101").count(), 1);

    let mut over = words;
    over[4] = "test02";
    over[7] = "--time=5:00:00";
    rig.put("far/slurm/fail.squeue", "no answer\n");
    let told = |id: &str| {
        let mark = format!(".local/state/oms/remote/{id}.tell");
        rig.home.join(mark).exists()
    };
    let held = id(&rig.cli(&over));
    assert!(told(&held));
    fs::remove_file(rig.home.join("far/slurm/fail.squeue")).unwrap();
    let denied = rig.cli(&over);
    // That says that it never began, so it is no news.
    assert!(!told(&held));
    assert!(!denied.status.success(), "{denied:?}");
    assert!(err(&denied).contains("max_hours"), "{denied:?}");
    let never = |words: &[&str], why: &str| {
        let replay = rig.cli(words);
        assert!(
            !replay.status.success()
                && out(&replay).contains(" on lab never started: ")
                && out(&replay).contains(why),
            "{replay:?}"
        );
    };
    never(&over, "job 102 was cancelled before it started: ");
    assert_eq!(calls().matches("sbatch").count(), 2);
    assert_eq!(calls().matches("scancel 102").count(), 1);
    assert!(!calls().contains("release 102"));
    // Nor is there a number to tell of what Slurm refused.
    let mut wrong = words;
    (wrong[4], wrong[6]) = ("test03", "--broken");
    assert!(!rig.cli(&wrong).status.success());
    never(&wrong, "sbatch: error: no such partition");
    // Nor is it news after an attach that found it over the limits.
    over[4] = "test04";
    rig.put("far/slurm/fail.squeue", "no answer\n");
    let held = id(&rig.cli(&over));
    assert!(told(&held));
    fs::remove_file(rig.home.join("far/slurm/fail.squeue")).unwrap();
    let denied = rig.cli(&["attach", &held]);
    assert!(err(&denied).contains("max_hours"), "{denied:?}");
    assert!(!told(&held));
}

#[test]
fn remote_request_keys_never_repeat_a_live_command_even_after_controller_death() {
    let rig = rig();
    let words = [
        "on",
        "lab",
        "--request-id",
        "running",
        "--",
        "echo x >>~/starts; n=0; while [ ! -f ~/finish ] && [ $n -lt 200 ]; do sleep 0.1; n=$((n+1)); done",
    ];
    let mut controller = rig.command().args(words).spawn().unwrap();
    eventually("the first execution started", || {
        rig.read("far/starts") == "x\n"
    });
    let while_running = rig.cli(&words);
    assert!(!while_running.status.success(), "{while_running:?}");
    let run_id = id(&while_running);
    controller.kill().unwrap();
    controller.wait().unwrap();
    let replay = rig.cli(&words);
    assert!(!replay.status.success(), "{replay:?}");
    assert_eq!(id(&replay), run_id);
    rig.put("far/finish", "");
    let done = rig.cli(&["attach", &run_id]);
    assert!(done.status.success(), "{done:?}");
    let replay = rig.cli(&words);
    assert!(replay.status.success(), "{replay:?}");
    assert_eq!(id(&replay), run_id);
    assert_eq!(rig.read("far/starts"), "x\n");
}
