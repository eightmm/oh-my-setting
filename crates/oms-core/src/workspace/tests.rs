use super::*;

#[test]
fn names_that_hold_secrets_are_known_also_quoted_or_in_a_key_directory() {
    for name in [
        "a/.env",
        "\"q\\\"d/.env\"",
        "\"caf\\351/.env\"",
        "x.ppk",
        "infra/terraform.tfstate",
        "k8s/kubeconfig",
        ".vault-token",
        ".ssh/config",
        "home/.gnupg/pubring.kbx",
        ".netrc",
        ".kube/config",
        "home/.docker/config.json",
        "client_secret_1.json",
        ".env_prod",
        ".env.sh",
    ] {
        assert!(private(name), "{name}");
    }
    for name in [
        ".env.example",
        ".env_example",
        "src/env.rs",
        "ssh/config",
        "notes.txt",
        ".docker/compose.yml",
    ] {
        assert!(!private(name), "{name}");
    }
}

#[tokio::test]
async fn an_edit_of_a_private_file_is_not_sent_and_still_tells_runs_apart() {
    let tmp = std::env::temp_dir().join(format!("oms-send-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let repo = tmp.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    sh(
        &repo,
        "git init -q; git config user.name t; git config user.email t@example.invalid
            echo one > train.env; echo one > .npmrc; echo one > credentials.py; echo one > credentials.json; git add .; git commit -qm i
            echo two > train.env; echo two > .npmrc; echo two > credentials.json",
    );
    let index = tmp.join("index");
    let two = sendable(&repo, &index).await.unwrap();
    assert_eq!((&two.commit, two.changed, two.edited), (&two.head, 0, 3));
    let kept = [".npmrc", "credentials.json", "train.env"];
    let kept = kept.map(|name| format!("{name} (your change to it)"));
    assert_eq!(two.left_out, kept);
    sh(&repo, "echo three > train.env");
    let three = sendable(&repo, &index).await.unwrap();
    let id = async |name: &str| tree(&repo, name).await.unwrap();
    assert_ne!(id(&two.here).await, id(&three.here).await);
    assert_eq!(two.tree, id(&two.commit).await);
    assert_eq!(three.tree, two.tree);
    assert_ne!(three.tree, three.here);
    sh(&repo, "echo never-send > .env");
    // Settings of the environment are no source, whatever the ending.
    assert!(!is_source("a/.env.sh") && is_source("secrets.sh"));
    // Source that only has such a name goes as it is.
    sh(&repo, "echo two > credentials.py");
    let source = sendable(&repo, &index).await.unwrap();
    assert_eq!((source.changed, source.edited), (1, 3));
    assert_eq!(source.tree, id(&source.commit).await);
    assert_ne!(source.tree, three.tree);
    assert_ne!(source.tree, source.here);
    let show = format!("git show {}:credentials.py {0}:train.env", source.commit);
    assert_eq!(sh(&repo, &show), "two\none\n");

    // Ignoring a submodule in local diffs does not make a staged gitlink
    // disappear from the projected tree, even with private edits to filter.
    sh(&repo, "git init -q lib; git -C lib config user.name t; git -C lib config user.email t@example.invalid
        git -C lib commit --allow-empty -qm first
        git config -f .gitmodules submodule.lib.path lib
        git config -f .gitmodules submodule.lib.ignore all
        git add credentials.py .gitmodules lib; git commit -qm link
        git -C lib commit --allow-empty -qm second; git add lib");
    let link = sendable(&repo, &index).await.unwrap();
    assert_eq!(link.tree, id(&link.commit).await);
    assert_eq!((link.changed, link.edited), (1, 3));
    assert_eq!(link.submodules, ["lib"]);
    assert_eq!(
        sh(&repo, &format!("git show {}:train.env", link.commit)),
        "one\n"
    );
    // A private literal pathspec must not restore a matching public file.
    let odd = ":(glob)*\n한글.env";
    let names = [odd, ".env.*", ".env.example", "secret.env"];
    for name in names {
        std::fs::write(repo.join(name), "base").unwrap();
    }
    sh(&repo, "git add -A; git commit -qm names");
    for name in names {
        std::fs::write(repo.join(name), "edited").unwrap();
    }
    sh(
        &repo,
        "git add -A; rm secret.env; ln -s elsewhere secret.env",
    );
    let before = std::fs::read(repo.join(".git/index")).unwrap();
    let odd_files = sendable(&repo, &index).await.unwrap();
    assert_eq!(std::fs::read(repo.join(".git/index")).unwrap(), before);
    assert_eq!(std::fs::read_to_string(repo.join(odd)).unwrap(), "edited");
    assert!(repo.join("secret.env").is_symlink());
    for name in names {
        let object = format!("{}:{name}", odd_files.commit);
        let content = git(&repo, &["show", &object], &[]).await.unwrap();
        assert_eq!(
            content.trim(),
            if name == ".env.example" {
                "edited"
            } else {
                "base"
            },
            "{name}"
        );
    }
    let _ = std::fs::remove_dir_all(&tmp);
}

/// A copy is named after its run, and one run's end stops what carries its name.
fn own(tmp: &Path) -> PathBuf {
    tmp.join(tmp.file_name().unwrap())
}

fn sh(dir: &Path, script: &str) -> String {
    let out = std::process::Command::new("sh")
        .args(["-ec", script])
        .current_dir(dir)
        .output();
    let out = out.unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[tokio::test]
async fn a_worker_copy_has_dirty_files_and_returns_an_applicable_patch() {
    let tmp = std::env::temp_dir().join(format!("oms-ws-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let repo = tmp.join("repo");
    std::fs::create_dir_all(repo.join("sub")).unwrap();
    sh(
        &repo,
        "git init -q; git config user.name t; git config user.email t@example.invalid
            git config diff.noprefix true; git config diff.context 0
            printf 'x\\r\\ny\\r\\n' > crlf; printf 'caf\\351\\n' > latin1
            echo one > a; echo s > sub/s; echo skip > .gitignore; git add .; git commit -qm i
            echo two > a; echo new > fresh; echo x > skip; git add fresh",
    );
    let before = sh(
        &repo,
        "git status --porcelain; git stash list; git for-each-ref",
    );

    let copy = Checkout::create(&repo.join("sub"), &own(&tmp), None)
        .await
        .unwrap();
    assert!(copy.cwd.ends_with("sub"));
    let read = |f: &str| std::fs::read_to_string(copy.path.join(f)).ok();
    assert_eq!(read("a").as_deref(), Some("two\n"));
    assert_eq!(read("fresh").as_deref(), Some("new\n"));
    assert_eq!(read("skip"), None, "ignored files stay out");
    let patch = tmp.join("p");
    assert!(copy.change(&patch).await.unwrap().files.is_empty());

    std::fs::write(copy.path.join("a"), "three\n").unwrap();
    std::fs::write(copy.path.join("made"), "m\n").unwrap();
    std::fs::write(copy.path.join("crlf"), "x\r\nz\r\n").unwrap();
    std::fs::write(copy.path.join("latin1"), b"caf\xe9 \xe8\n").unwrap();
    std::fs::write(copy.path.join("long"), vec![b'l'; 5 << 20]).unwrap();
    std::fs::write(copy.path.join("skip"), "only copy\n").unwrap();
    std::fs::create_dir(copy.path.join("target")).unwrap();
    std::fs::write(copy.path.join("target/skip"), "built\n").unwrap();
    // What a Git that was killed here leaves behind.
    std::fs::create_dir(tmp.join("p.tmp")).unwrap();
    for lock in ["p.index.lock", "p.tmp/index.lock", "p.tmp/check.lock"] {
        std::fs::write(tmp.join(lock), "").unwrap();
    }
    let change = copy.change(&patch).await.unwrap();
    assert!(!tmp.join("p.tmp").exists());
    assert_eq!(
        change.files,
        ["M\ta", "M\tcrlf", "M\tlatin1", "A\tlong", "A\tmade"]
    );
    assert_eq!(change.left_out, ["skip"]);
    let whole = std::fs::read(&patch).unwrap();
    for size in [0, whole.len() / 2, whole.len() - 1] {
        std::fs::write(&patch, &whole[..size]).unwrap();
        assert!(
            check_patch(
                &copy.path,
                &copy.base,
                &patch,
                &tmp.join("check"),
                &change.identity.as_ref().unwrap().tree
            )
            .await
            .is_err(),
            "cut at {size}"
        );
    }
    std::fs::write(&patch, &whole).unwrap();
    assert_eq!(std::fs::read_to_string(repo.join("a")).unwrap(), "two\n");
    copy.remove().await;
    assert_eq!(
        sh(
            &repo,
            "git status --porcelain; git stash list; git for-each-ref"
        ),
        before
    );
    assert_eq!(sh(&repo, "git worktree list | wc -l").trim(), "1");

    sh(&repo, "git apply ../p; grep -q three a; grep -q m made");
    let bytes = |f: &str| std::fs::read(repo.join(f)).unwrap();
    assert_eq!(bytes("crlf"), b"x\r\nz\r\n");
    assert_eq!(bytes("latin1"), b"caf\xe9 \xe8\n");
    assert_eq!(bytes("long").len(), 5 << 20);
    assert!(diff(&repo, None).await.unwrap().unwrap().contains("three"));
    std::fs::remove_dir_all(&tmp).unwrap();
}

/// The worktrees Git knows in `repo`, whole or half.
fn entries(repo: &Path) -> Vec<String> {
    let entries = std::fs::read_dir(repo.join(".git/worktrees"));
    let entries = entries.into_iter().flatten().flatten();
    let mut names: Vec<_> = entries
        .map(|e| e.file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn copies_come_and_go_only_between_the_changes_of_other_worktrees() {
    let tmp = std::env::temp_dir().join(format!("oms-entry-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let repo = tmp.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    sh(
        &repo,
        "git init -q; git config user.name t; git config user.email t@example.invalid
            echo one > a; git add .; git commit -qm i; git worktree add -q --detach ../other",
    );
    let (_, base) = Base::take(&repo, &tmp.join("index")).await.unwrap();
    let old = own(&tmp);
    let old = Checkout::create(&repo, &old, Some(&base)).await.unwrap();
    // Another core has its turn, and its Git shows what each does for an instant: an
    // entry whose way to the repository is there, but still empty.
    let turn = std::fs::File::open(repo.join(".git")).unwrap();
    turn.try_lock().unwrap();
    let link = repo.join(".git/worktrees/other/commondir");
    let whole = std::fs::read(&link).unwrap();
    std::fs::write(&link, "").unwrap();
    let wait = Duration::from_millis(300);
    let new = tmp.join("new");
    let mut create = Box::pin(Checkout::create(&repo, &new, Some(&base)));
    let early = tokio::time::timeout(wait, &mut create).await;
    let early = early.map(|made| made.map(|copy| copy.path));
    assert!(early.is_err(), "{early:?}");
    let mut remove = Box::pin(old.remove());
    let early = tokio::time::timeout(wait, &mut remove).await;
    assert!(early.is_err(), "removed with an entry half written");
    // One that is cancelled while it waits has done nothing.
    let never = tmp.join("never");
    let cancelled = Checkout::create(&repo, &never, Some(&base));
    assert!(tokio::time::timeout(wait, cancelled).await.is_err());
    std::fs::write(&link, whole).unwrap();
    drop(turn);
    let (made, ()) = tokio::join!(create, remove);
    let made = made.unwrap();
    assert_eq!(std::fs::read(new.join("a")).unwrap(), b"one\n");
    assert!(!own(&tmp).exists() && !never.exists());
    assert_eq!(entries(&repo), ["new", "other"]);
    made.remove().await;

    // Given up as soon as Git began its entry: that is whole or gone, never half.
    for n in 0..8 {
        let name = format!("cut{n}");
        let (at, entry) = (tmp.join(&name), repo.join(".git/worktrees").join(&name));
        tokio::select! {
            _ = Checkout::create(&repo, &at, Some(&base)) => {}
            () = async { while !entry.exists() { tokio::task::yield_now().await } } => {}
        }
        Checkout::discard(&repo, &at).await;
        assert!(!at.exists());
        assert_eq!(entries(&repo), ["other"], "{name}");
    }
    sh(
        &repo,
        "git worktree remove ../other; git status --porcelain | cmp - /dev/null",
    );
    std::fs::remove_dir_all(&tmp).unwrap();
}

#[tokio::test]
async fn copies_get_their_files_at_once_and_a_failure_in_the_words_of_git() {
    let tmp = std::env::temp_dir().join(format!("oms-files-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let repo = tmp.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    // As with Git LFS, writing a file takes long: here until both copies write theirs.
    sh(
        &repo,
        "git init -q; git config user.name t; git config user.email t@example.invalid
            echo 'a filter=slow' > .gitattributes; echo one > a
            git config filter.slow.required true; git config filter.slow.clean cat
            git config filter.slow.smudge '[ ! -e ../fail ] || exit 1; cat; echo x >> ../here; n=0
                until [ $(wc -l < ../here) -ge 2 ]; do n=$((n+1)); [ $n -lt 100 ] || exit 1; sleep 0.1; done'
            git add .; git commit -qm i",
    );
    let (_, base) = Base::take(&repo, &tmp.join("index")).await.unwrap();
    let (one, two) = (tmp.join("one"), tmp.join("two"));
    let (one, two) = tokio::join!(
        Checkout::create(&repo, &one, Some(&base)),
        Checkout::create(&repo, &two, Some(&base)),
    );
    for copy in [one.unwrap(), two.unwrap()] {
        assert_eq!(std::fs::read(copy.path.join("a")).unwrap(), b"one\n");
        copy.remove().await;
    }
    let plain = "touch ../fail; ! LC_ALL=C git worktree add -q --detach ../plain 2>&1";
    let plain = sh(&repo, plain);
    assert!(plain.contains("smudge filter slow failed"), "{plain}");
    let at = tmp.join("three");
    let failed = Checkout::create(&repo, &at, Some(&base)).await.err();
    let message = failed.unwrap().message;
    assert_eq!(message, format!("git worktree: {}", plain.trim()));
    assert!(!at.exists());
    assert!(entries(&repo).is_empty());
    std::fs::remove_dir_all(&tmp).unwrap();
}

#[tokio::test]
async fn a_turn_is_compared_with_the_files_before_it() {
    let tmp = std::env::temp_dir().join(format!("oms-turn-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let (repo, index) = (tmp.join("repo "), tmp.join("index"));
    std::fs::create_dir(&repo).unwrap();
    // No commit yet, and work in progress from before.
    sh(
        &repo,
        "git init -q; git config user.name t; git config user.email t@example.invalid
            printf 'a\\nb\\n' > old; echo staged > staged; git add staged; echo mine > mine",
    );
    let look = async |since: Option<&str>| changes(&repo, since, &index).await.unwrap();
    let before = look(None).await.tree.unwrap();
    let sub = repo.join("nested folder");
    let objects = tmp.join("scratch objects");
    std::fs::create_dir(&sub).unwrap();
    std::fs::create_dir(&objects).unwrap();
    // A trailing space is part of the project identity, not Git framing.
    assert_eq!(root(&sub).await.as_ref(), Some(&repo));
    let nested = observe(&sub, &index, &objects).await.unwrap();
    assert_eq!(nested.root, repo);
    assert_eq!(nested.tree.as_ref(), Some(&before));
    let status = "git status --porcelain > ../status";
    sh(&repo, status);
    let same = look(Some(&before)).await;
    assert_eq!(same.tree.as_ref(), Some(&before));
    sh(&repo, "git status --porcelain | cmp - ../status");
    // Made by a shell, staged, committed, or only spaced: all are seen.
    sh(
        &repo,
        "printf ' a\\n\\nb\\n' > old; echo x > new; git add new; git commit -qm c; rm mine
            printf '\\0' > bin",
    );
    let after = look(Some(&before)).await;
    let names: Vec<_> = after.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(names, ["bin", "mine", "new"]);
    assert_eq!(after.files[0].added, None);
    let range = format!("{before}..{}", after.tree.unwrap());
    std::fs::write(repo.join("later"), "not part of it").unwrap();
    sh(&repo, "rm new");
    assert_eq!(files(&repo).await.unwrap(), "bin\nlater\nold\nstaged\n");
    let text = diff(&repo, Some(&range)).await.unwrap().unwrap();
    assert!(text.contains("+x") && text.contains("-mine"), "{text}");
    assert!(
        !text.contains("staged") && !text.contains("later"),
        "{text}"
    );
    assert!(diff(&repo, Some("HEAD..nothing")).await.is_err());
    // A second tracked file can change entirely beyond the truncated prompt.
    std::fs::write(repo.join("new"), "x".repeat(MAX_DIFF + 100)).unwrap();
    std::fs::write(repo.join("staged"), "first\n").unwrap();
    let Review {
        text: prompt,
        full: key,
        ..
    } = review_input(&repo, None).await.unwrap();
    std::fs::write(repo.join("staged"), "other\n").unwrap();
    let Review {
        text: again,
        full: changed,
        ..
    } = review_input(&repo, None).await.unwrap();
    assert!(prompt == again && key.is_some() && key != changed);
    // A line that OMS cannot hold does not leave a diff that looks whole.
    std::fs::write(repo.join("new"), "x".repeat(5 << 20)).unwrap();
    let Review {
        text: prompt,
        full: key,
        ..
    } = review_input(&repo, None).await.unwrap();
    let prompt = prompt.unwrap();
    assert!(key.is_some() && prompt.contains("too large to attach"));
    assert!(
        prompt.contains(" new ") && prompt.contains(" staged "),
        "{prompt}"
    );
    assert!(
        changes(Path::new("/"), None, &index)
            .await
            .unwrap()
            .tree
            .is_none()
    );
    assert!(!index.exists());
    std::fs::remove_dir_all(&tmp).unwrap();
}

#[tokio::test]
async fn an_overview_counts_without_touching_the_repository() {
    let tmp = std::env::temp_dir().join(format!("oms-over-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let repo = tmp.join("app");
    std::fs::create_dir_all(repo.join("sub")).unwrap();
    assert_eq!(overview(&tmp).await.unwrap().name, None);
    sh(
        &repo,
        "git init -q -b main; git config user.name t; git config user.email t@example.invalid",
    );
    let fresh = overview(&repo).await.unwrap();
    assert_eq!(fresh.branch.as_deref(), Some("main"));
    assert_eq!((fresh.commit, fresh.changed), (None, 0));
    sh(
        &repo,
        "printf 'a\\nb\\n' > old; echo s > sub/s; git add .; git commit -qm i
            git switch -qc topic --track main; echo x > x; git add x; git commit -qm x
            echo c >> old; git add old; echo d >> old; git rm -q sub/s; echo n > '새 파일'
            mkdir new; touch new/a new/b; git config status.showUntrackedFiles no
            git clone -q --bare . ../bare
            git worktree add -q --detach ../copy",
    );
    // Only touched: Git would like to note that.
    sh(&repo, "touch -t 200001010000 x");
    let index = std::fs::read(repo.join(".git/index")).unwrap();
    std::fs::create_dir_all(repo.join("sub")).unwrap();
    let seen = overview(&repo.join("sub")).await.unwrap();
    assert_eq!(seen.name.as_deref(), Some("app"));
    assert_eq!(seen.branch.as_deref(), Some("topic"));
    assert_eq!((seen.ahead, seen.behind), (Some(1), Some(0)));
    assert_eq!((seen.changed, seen.staged, seen.untracked), (2, 2, 2));
    let lines = |of: &Overview| (of.added, of.deleted);
    assert_eq!((lines(&seen), seen.linked), ((Some(2), Some(1)), false));
    assert_eq!(std::fs::read(repo.join(".git/index")).unwrap(), index);
    let copy = overview(&tmp.join("copy")).await.unwrap();
    assert_eq!((copy.name.as_deref(), copy.linked), (Some("app"), true));
    assert_eq!((copy.branch, copy.ahead), (None, None));
    let bare = overview(&tmp.join("bare")).await.unwrap();
    assert_eq!((bare.name, bare.bare, seen.bare), (None, true, false));
    // A file that only got another name has no line that is new.
    sh(&repo, "git reset -q --hard; git mv old other");
    let moved = overview(&repo).await.unwrap();
    assert_eq!((moved.changed, lines(&moved)), (1, (Some(0), Some(0))));

    // Nothing is fetched for it where a clone lacks what was committed before.
    sh(
        &repo,
        "git commit -qm moved; seq 90 > long; git add long; git commit -qm long
            sed -i.old s/^5/6/ long; rm long.old; git commit -qam after
            git config uploadpack.allowFilter true
            git clone -q --filter=blob:none \"file://$PWD\" ../part; cd ../part
            git reset -q --soft HEAD~1; git mv long longer",
    );
    let part = tmp.join("part");
    let missing = "git rev-list --objects --missing=print HEAD | grep -c '^?'";
    let lacks = sh(&part, missing);
    let packs = || sh(&part, "ls .git/objects/pack");
    let before = packs();
    let seen = overview(&part).await.unwrap();
    assert_eq!((packs(), sh(&part, missing)), (before, lacks));
    // Without its text nobody can tell that it is the same file, or how many lines are new.
    assert_eq!((seen.branch.as_deref(), seen.staged), (Some("topic"), 2));
    assert_eq!(lines(&seen), (None, None));
    std::fs::remove_dir_all(&tmp).unwrap();
}

#[tokio::test]
async fn large_nested_and_oddly_named_untracked_files() {
    let tmp = std::env::temp_dir().join(format!("oms-big-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let repo = tmp.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    sh(
        &repo,
        "git init -q; git config user.name t; git config user.email t@example.invalid
            echo a > a; git add .; git commit -qm i
            git init -q nested; echo n > nested/n
            echo odd > '한글 *?.txt'; echo tab > \"$(printf 'a\\tb')\"; ln -s nowhere link",
    );
    let big = std::fs::File::create(repo.join("big")).unwrap();
    big.set_len(MAX_FILE + 1).unwrap();
    let mut copy = Checkout::create(&repo, &own(&tmp), None).await.unwrap();
    copy.skipped.sort();
    assert_eq!(copy.skipped, ["big", "nested/"]);
    for name in ["한글 *?.txt", "a\tb", "link"] {
        assert!(copy.path.join(name).symlink_metadata().is_ok(), "{name}");
    }
    assert!(!copy.path.join("big").exists());
    // A repository the worker makes is not in the patch.
    sh(
        &copy.path,
        "git init -q tool; cd tool; echo x > x; git add .
            git -c user.name=t -c user.email=t@example.invalid commit -qm t",
    );
    let change = copy.change(&tmp.join("p")).await.unwrap();
    assert_eq!(change.left_out, ["tool/"]);
    copy.remove().await;
    std::fs::remove_dir_all(&tmp).unwrap();
}

#[tokio::test]
async fn what_a_patch_cannot_carry_is_named() {
    let tmp = std::env::temp_dir().join(format!("oms-lost-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let repo = tmp.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    // Not `lfs`: where Git LFS is installed its own settings would win.
    sh(
            &repo,
            "git init -q; git config user.name t; git config user.email t@example.invalid
            printf '* text=auto\\nwin* eol=crlf\\nid ident\\nbig* filter=big\\n' > .gitattributes
            git config filter.big.clean 'f=$(cat); case $f in version*) echo \"$f\";;
                *) echo version https://git-lfs; echo \"$f\" | sha256sum;; esac'
            ln -s win link; echo '$Id$' > id; echo moved > moved; echo ren > ren.bat
            for f in big big2 big3 file kept edit.bat mode.bat run.bat seen.bat tree win win2 win3 win4; do
                echo 1 > $f; done; git add .; git commit -qm i; git config filter.big.smudge false",
        );
    let copy = Checkout::create(&repo, &own(&tmp), None).await.unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    // Git converted these itself.
    let change = copy.change(&tmp.join("p")).await.unwrap();
    assert_eq!((change.files, change.left_out), (vec![], vec![]));
    // Repositories in the place of files, names Git refuses, and line
    // endings it converts away, also after its index took note of them.
    sh(
            &copy.path,
            "for f in file link; do rm $f; git init -q $f; echo 1 > $f/f; git -C $f add .
                git -C $f -c user.name=t -c user.email=t@example.invalid commit -qm i; done
            rm tree; git worktree add -q --detach tree; echo 2 > kept; mv moved new
            ln -s kept .gitmodules; echo 1 > 'git~1'
            for f in run.bat seen.bat mode.bat; do printf '1\\r\\n' > $f; done; git status > /dev/null
            chmod +x mode.bat; printf '1\\r\\n2\\r\\n' > edit.bat; rm ren.bat; printf 'ren\\r\\n' > to.bat",
        );
    // Written, but with what Git would check out, or what the patch holds;
    // the last one only if Git were to look at it.
    sh(
            &copy.path,
            "cp win w; cat w > win; rm w; echo 2 > win2; git checkout -q win2
            printf '1\\r\\n2\\r\\n' > win3; printf '1\\n2\\n' > win4; echo 2 >> id; echo content > big
            grep -q 'Id: ' id; git update-index --assume-unchanged big2; echo content > big2
            grep -q git-lfs big3; echo 1 > big3",
        );
    let again = Checkout::reopen(&copy.path, copy.base.clone());
    for copy in [&copy, &again] {
        let mut change = copy.change(&tmp.join("p")).await.unwrap();
        change.files.sort();
        let files = [
            "D\tfile",
            "D\tlink",
            "D\ttree",
            "M\tbig",
            "M\tedit.bat",
            "M\tid",
            "M\tkept",
            "M\tmode.bat",
            "M\twin3",
            "M\twin4",
            "R100\tmoved\tnew",
            "R100\tren.bat\tto.bat",
        ];
        assert_eq!(change.files, files);
        change.left_out.sort();
        let left = [
            ".gitmodules",
            "big2",
            "edit.bat",
            "file/",
            "git~1",
            "link/",
            "mode.bat",
            "run.bat",
            "seen.bat",
            "to.bat",
            "tree/",
        ];
        assert_eq!(change.left_out, left);
    }
    // A tracked file that became something Git refuses to take.
    sh(
        &copy.path,
        "rm .gitmodules; echo 1 > .gitmodules; git add .gitmodules",
    );
    sh(&copy.path, "rm .gitmodules; ln -s kept .gitmodules");
    let change = copy.change(&tmp.join("p")).await.unwrap();
    assert!(change.left_out.iter().any(|f| f == ".gitmodules"));
    copy.remove().await;
    std::fs::remove_dir_all(&tmp).unwrap();
}

#[tokio::test]
async fn new_python_cache_files_are_shelved_not_adopted_or_lost() {
    let tmp = std::env::temp_dir().join(format!("oms-pyc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let repo = tmp.join("repo");
    std::fs::create_dir_all(repo.join("pkg/__pycache__")).unwrap();
    sh(
        &repo,
        "git init -q; git config user.name t; git config user.email t@example.invalid
            echo x=1 > pkg/n.py; echo tracked > pkg/__pycache__/m.cpython-312.pyc
            git add -f .; git commit -qm i
            echo user > pkg/__pycache__/u.cpython-312.pyc",
    );
    let copy = Checkout::create(&repo, &own(&tmp), None).await.unwrap();
    sh(
        &copy.path,
        "test -f pkg/__pycache__/u.cpython-312.pyc
            echo new > pkg/__pycache__/m.cpython-312.pyc
            echo gen > pkg/__pycache__/n.cpython-312.pyc
            git add -f pkg/__pycache__/n.cpython-312.pyc
            echo legacy > pkg/n.pyc; echo deliberate > lib.pyc; echo x=2 > pkg/n.py",
    );
    let patch = tmp.join("p");
    let change = copy.change(&patch).await.unwrap();
    assert_eq!(
        change.files,
        [
            "A\tlib.pyc",
            "M\tpkg/__pycache__/m.cpython-312.pyc",
            "M\tpkg/n.py"
        ]
    );
    assert_eq!(
        change.left_out,
        ["pkg/__pycache__/n.cpython-312.pyc", "pkg/n.pyc"]
    );
    let shelf = tmp.join("shelf");
    assert!(copy.shelve(&change.left_out, &shelf).await.is_ok());
    assert_eq!(
        sh(&shelf, "cat pkg/n.pyc pkg/__pycache__/n.cpython-312.pyc"),
        "legacy\ngen\n"
    );
    sh(&repo, "git apply ../p; test ! -e pkg/n.pyc; test ! -e pkg/__pycache__/n.cpython-312.pyc
            grep -q user pkg/__pycache__/u.cpython-312.pyc; grep -q new pkg/__pycache__/m.cpython-312.pyc");
    std::fs::remove_dir_all(&tmp).unwrap();
}

#[tokio::test]
async fn a_conflict_whose_file_became_something_else_is_no_trouble() {
    let tmp = std::env::temp_dir().join(format!("oms-conflict-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let repo = tmp.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    sh(
            &repo,
            "git init -q; git checkout -qb ours; git config user.name t; git config user.email t@example.invalid
            mkdir d; echo 1 > d/f; echo 1 > both; echo 1 > gone; echo 1 > split; git add .; git commit -qm 1
            git switch -qc theirs; echo 2 > d/f; echo 2 > both; echo 2 > gone
            rm split; mkdir split; echo 2 > split/x; git add .; git commit -qm 2
            git switch -q ours; echo 3 > d/f; echo 3 > both; git rm -q gone; echo 3 > split; git commit -qam 3",
        );
    let merge =
        "git -c user.name=t -c user.email=t@example.invalid merge theirs > /dev/null || true";
    let nest = |name: &str| {
        format!(
            "rm {name}; git init -q {name}; echo q > {name}/q; git -C {name} add .
                git -C {name} -c user.name=t -c user.email=t@example.invalid commit -qm q"
        )
    };
    let copy = Checkout::create(&repo, &own(&tmp), None).await.unwrap();
    for (script, files, left) in [
        (
            "rm both; mkdir both; echo x > both/a".into(),
            "both/a d/f gone split/x",
            "",
        ),
        (
            "rm gone; mkdir gone; echo x > gone/a".into(),
            "both d/f gone/a split/x",
            "",
        ),
        ("mv d e; ln -s e d".into(), "both d e/f gone split/x", ""),
        (nest("both"), "d/f gone split/x", "both/"),
        (nest("gone"), "both d/f gone split/x", "gone/"),
        (
            format!("echo 1 > new; git add -N new; {}", nest("new")),
            "both d/f gone split/x",
            "new/",
        ),
        ("rm both gone".into(), "d/f split/x", ""),
    ] {
        let clean = format!("git reset -q --hard {}; git clean -qffd", copy.base.trim());
        sh(&copy.path, &format!("{clean}; {merge}; {script}"));
        let listed = super::files(&copy.path).await.unwrap();
        let seen = listed.lines().collect::<std::collections::HashSet<_>>();
        assert_eq!(
            seen.len(),
            listed.lines().count(),
            "one name per file, not per stage: {listed}"
        );
        if script == "rm both gone" {
            assert!(seen.contains("d/f") && !seen.contains("both") && !seen.contains("gone"));
        }
        let index = tmp.join("index");
        let seen = changes(&copy.path, None, &index).await.unwrap();
        let change = copy.change(&tmp.join("p")).await.unwrap();
        assert_eq!(change.left_out.join(" "), left, "{script}");
        let git = format!(
            "export GIT_INDEX_FILE=$PWD/../staged; git read-tree {}; git apply --cached ../p",
            copy.base
        );
        // Git calls its own copy of our side `split~HEAD`, or keeps it there.
        let list = format!("{git}; git ls-files | grep -v '^split~' | tr '\\n' ' '");
        assert_eq!(sh(&copy.path, &list).trim(), files, "{script}");
        let tree = sh(&copy.path, &format!("{git}; git write-tree"));
        assert_eq!(seen.tree.as_deref(), Some(tree.trim()), "{script}");
    }
    // In the caller's files it may stay unresolved.
    sh(
        &repo,
        &format!("{merge}; rm both; mkdir both; echo x > both/a"),
    );
    let other = Checkout::create(&repo, &tmp.join("other"), None)
        .await
        .unwrap();
    assert!(other.path.join("both/a").exists());
    other.remove().await;
    copy.remove().await;
    // A copy starts with empty submodules, so there Git cannot merge them.
    sh(
            &repo,
            "git reset -q --hard; git clean -qffd
            at() { for s in $1; do git update-index --add --cacheinfo 160000,$(printf %040d $2),$s; done; }
            at 'sub su\\b' 1; git commit -qm 4; git switch -qc left; at 'sub su\\b' 2; echo 4 > x; git add x
            git commit -qm 5; git switch -q ours; at sub 3; git update-index --force-remove 'su\\b'; git commit -qm 6",
        );
    let copy = Checkout::create(&repo, &own(&tmp), None).await.unwrap();
    sh(
        &copy.path,
        "git merge left > /dev/null 2>&1 || true; git status --short | grep -q 'UU sub'",
    );
    let again = Checkout::reopen(&copy.path, copy.base.clone());
    for copy in [&copy, &again] {
        let change = copy.change(&tmp.join("p")).await.unwrap();
        assert_eq!(change.files, ["A\tx"]);
        assert_eq!(change.left_out, ["\"su\\\\b/\"", "sub/"]);
        let seen = changes(&copy.path, None, &tmp.join("index")).await.unwrap();
        assert_eq!(seen.left_out, change.left_out);
    }
    copy.remove().await;
    std::fs::remove_dir_all(&tmp).unwrap();
}
