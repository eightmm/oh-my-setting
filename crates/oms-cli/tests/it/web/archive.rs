//! Leaving a project out of the list from the page, and listing it again.
use super::*;

/// The action as the page asks for it, at a project.
#[cfg(target_os = "linux")]
fn ask(web: &Web, id: &str, verb: &str, body: &str) -> Got {
    let path = format!("/api/v1/projects/{id}/{verb}");
    web.send("POST", &path, &web.ours(), body)
}

#[cfg(target_os = "linux")]
fn archived(web: &Web, id: &str) -> bool {
    web.read(&format!("/projects/{id}"))["project"]["archived"] == true
}

#[cfg(target_os = "linux")]
fn pinned(web: &Web, id: &str) -> bool {
    web.read(&format!("/projects/{id}"))["project"]["pinned"] == true
}

#[cfg(target_os = "linux")]
fn order(web: &Web) -> Vec<String> {
    web.read("/projects")["projects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap().into())
        .collect()
}

#[test]
fn a_login_that_reads_archives_nothing() {
    let rig = Rig::new();
    save(&store(&rig), &record(&rig, "r1", 50, RunStatus::Succeeded));
    let web = Web::known(&rig);
    let id = project(&web, &rig);
    for verb in ["archive", "unarchive", "pin", "unpin"] {
        let path = format!("/api/v1/projects/{id}/{verb}");
        let got = web.send("POST", &path, &web.ours(), "{}");
        assert_eq!((got.status, got.kind().as_str()), (403, "read_only"));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_project_is_archived_and_restored_by_its_id_alone() {
    let rig = Rig::new();
    save(&store(&rig), &record(&rig, "r1", 50, RunStatus::Succeeded));
    let web = Web::acting(&rig);
    let id = project(&web, &rig);

    // Neither its name nor its directory stands for it, and nothing else is taken along.
    for other in ["repo", "%2e", "nobody"] {
        assert_eq!(ask(&web, other, "archive", "{}").status, 404, "{other}");
    }
    let more = ask(&web, &id, "archive", "{\"which\":\"repo\"}");
    assert_eq!(more.status, 400, "{}", more.body);
    assert!(!archived(&web, &id));

    for (verb, result, now) in [
        ("archive", "archived", true),
        ("archive", "already", true),
        ("unarchive", "restored", false),
        ("unarchive", "already", false),
    ] {
        let got = ask(&web, &id, verb, "{}");
        assert_eq!(got.json()["result"], result, "{}", got.body);
        assert_eq!(archived(&web, &id), now);
    }
    // Nothing went with it.
    assert_eq!(web.read("/runs/r1")["project_id"], json!(id));

    let log = actions(&rig);
    assert_eq!(log.len(), 8, "{log:?}");
    assert_eq!(log[1]["act"], "archive");
    assert_eq!(log[1]["project"], json!(id));
    assert_eq!(log[1]["result"], "archived");
}

#[cfg(target_os = "linux")]
#[test]
fn a_project_that_is_pinned_or_at_work_stays_in_the_list() {
    let rig = Rig::new();
    let store = store(&rig);
    save(&store, &record(&rig, "r1", 50, RunStatus::Succeeded));
    let web = Web::acting(&rig);
    let id = project(&web, &rig);
    let refused = |why: &str| {
        let got = ask(&web, &id, "archive", "{}");
        let why = format!("{why}, so the project stays in the list");
        assert_eq!(got.refused(), (409, "refused".into(), why));
        assert!(!archived(&web, &id));
    };

    rig.json(&["projects", "pin", &id]);
    refused("it is pinned");
    rig.json(&["projects", "unpin", &id]);

    save(&store, &at_work(&rig, "r2"));
    refused("work in it is running or queued");
}

#[cfg(target_os = "linux")]
#[test]
fn a_project_is_pinned_and_unpinned_by_its_id_alone() {
    let rig = Rig::new();
    let store = store(&rig);
    save(&store, &record(&rig, "r1", 50, RunStatus::Succeeded));
    let other_dir = rig.home.join("other");
    fs::create_dir_all(&other_dir).unwrap();
    let mut newer = record(&rig, "r2", 10, RunStatus::Succeeded);
    newer.cwd = other_dir.display().to_string();
    save(&store, &newer);

    let web = Web::acting(&rig);
    let id = project(&web, &rig);
    let before = order(&web);
    assert_eq!(before.len(), 2, "{before:?}");
    let other = before[0].clone();
    assert_ne!(other, id);
    assert_eq!(before, vec![other.clone(), id.clone()]);

    // Neither its name nor its directory stands for it, and nothing else is taken along.
    for bad in ["repo", "%2e", "nobody"] {
        for verb in ["pin", "unpin"] {
            assert_eq!(ask(&web, bad, verb, "{}").status, 404, "{verb} {bad}");
        }
    }
    let more = ask(&web, &id, "pin", "{\"which\":\"repo\"}");
    assert_eq!(more.status, 400, "{}", more.body);
    assert!(!pinned(&web, &id));

    for (verb, result, now) in [("pin", "pinned", true), ("pin", "already", true)] {
        let got = ask(&web, &id, verb, "{}");
        assert_eq!(got.json()["result"], result, "{}", got.body);
        assert_eq!(pinned(&web, &id), now);
    }
    assert_eq!(order(&web), vec![id.clone(), other.clone()]);

    // A pinned project stays out of archive.
    let refused = ask(&web, &id, "archive", "{}");
    assert_eq!(
        refused.refused(),
        (
            409,
            "refused".into(),
            "it is pinned, so the project stays in the list".into()
        )
    );
    assert!(!archived(&web, &id));

    // Pinning persists in the core registry across a restart.
    drop(web);
    let web = Web::acting(&rig);
    assert!(pinned(&web, &id));
    assert_eq!(order(&web), vec![id.clone(), other.clone()]);

    for (verb, result, now) in [("unpin", "unpinned", false), ("unpin", "already", false)] {
        let got = ask(&web, &id, verb, "{}");
        assert_eq!(got.json()["result"], result, "{}", got.body);
        assert_eq!(pinned(&web, &id), now);
    }
    assert_eq!(order(&web), vec![other, id.clone()]);

    let log = actions(&rig);
    assert_eq!(log.len(), 10, "{log:?}");
    assert_eq!(log[1]["act"], "pin");
    assert_eq!(log[1]["project"], json!(id));
    assert_eq!(log[1]["result"], "pinned");
    assert_eq!(log[7]["act"], "unpin");
    assert_eq!(log[7]["project"], json!(id));
    assert_eq!(log[7]["result"], "unpinned");
}
