use super::super::tests::temp_dir;
use super::*;
use std::io::Write;

fn add(path: &Path, text: &str) {
    let log = fs::OpenOptions::new().create(true).append(true).open(path);
    log.unwrap().write_all(text.as_bytes()).unwrap();
}

/// The binary reads 128 MiB for a page; what it does at that border is the same here.
#[test]
fn pages_that_end_at_the_scan_cap_add_up_while_the_log_grows() {
    const CAP: u64 = 100_000;
    let dir = temp_dir("cap");
    let path = dir.join("x.log");
    let filler = |n: usize| "progress\n".repeat(n);
    // The first match lies across the end of the first page, the second far behind it.
    add(&path, &".".repeat(CAP as usize - 3));
    add(&path, &format!("MARKER\n{}", filler(9_000)));
    add(&path, &format!("MARKER\n{}", filler(9_000)));
    let ask = |query: &str, cursor: Option<&str>| {
        let file = fs::File::open(&path).unwrap();
        let opened = file.metadata().unwrap();
        page(&file, &opened, query, cursor, 20, CAP)
    };
    let look = |cursor: Option<&str>| ask("MARKER", cursor).unwrap();
    let mut pages = vec![look(None)];
    assert!(pages[0].matches.is_empty() && pages[0].partial);
    // That page has no match, but it is full of what another query looks for.
    let error = ask("...", pages[0].next.as_deref()).unwrap_err();
    assert!(error.message.contains("not of this exact query"), "{error}");
    while let Some(next) = pages.last().unwrap().next.clone() {
        if pages.len() == 2 {
            add(&path, &format!("MARKER {}", filler(5_000)));
        }
        pages.push(look(Some(&next)));
        assert!(pages.len() < 10, "the cursor does not advance");
    }
    assert!(pages.len() > 3 && pages.iter().all(|page| page.partial));
    assert!(pages.windows(2).all(|two| two[0].to == two[1].from));
    assert!(pages.iter().all(|page| page.to - page.from <= CAP));
    let end = pages.last().unwrap();
    assert_eq!((pages[0].from, end.to), (0, end.size));
    let text = fs::read_to_string(&path).unwrap();
    let all = pages.iter().flat_map(|page| &page.matches);
    let all: Vec<_> = all.map(|found| found.offset as usize).collect();
    let want: Vec<_> = text.match_indices("MARKER").map(|(at, _)| at).collect();
    assert_eq!(want.len(), 3);
    assert_eq!(all, want);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_log_that_is_cut_short_or_rewritten_during_the_search_gives_no_page() {
    let dir = temp_dir("during");
    let path = dir.join("x.log");
    add(&path, "");
    let log = fs::File::options().read(true).write(true).open(&path);
    let log = log.unwrap();
    // As if the log changed right after it was opened.
    let during = |change: &dyn Fn()| {
        log.set_len(0).unwrap();
        add(&path, &"hit\n".repeat(5_000));
        log.set_modified(std::time::UNIX_EPOCH).unwrap();
        let opened = log.metadata().unwrap();
        change();
        page(&log, &opened, "hit", None, 5, SCAN_CAP)
    };
    // What is added meanwhile is for a later page.
    let page = during(&|| add(&path, "hit\n")).unwrap();
    assert_eq!((page.size, page.to), (20_000, 19));
    let cut = || log.set_len(19_999).unwrap();
    // Far from both ends, and as long as before.
    let overwrite = || log.write_all_at(b"new", 10_000).unwrap();
    for change in [&cut as &dyn Fn(), &overwrite] {
        let error = during(change).unwrap_err();
        assert!(error.message.contains("during the search"), "{error}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_log_of_another_user_is_not_read() {
    let dir = temp_dir("owner");
    add(&dir.join("x.log"), "text\n");
    let me = rustix::process::geteuid().as_raw();
    assert!(open(&dir, Path::new("x.log"), me).is_ok());
    let error = open(&dir, Path::new("x.log"), me ^ 1).unwrap_err();
    assert_eq!(error.kind, FailureKind::PermissionDenied);
    fs::remove_dir_all(dir).unwrap();
}
