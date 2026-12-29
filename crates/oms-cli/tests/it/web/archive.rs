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

#[test]
fn a_login_that_reads_archives_nothing() {
    let rig = Rig::new();
    save(&store(&rig), &record(&rig, "r1", 50, RunStatus::Succeeded));
    let web = Web::known(&rig);
    let id = project(&web, &rig);
    for verb in ["archive", "unarchive"] {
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
