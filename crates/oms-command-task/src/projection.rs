use crate::{Error, Result};
use oms_context::Json;
use std::{
    fs::File,
    io::{BufRead, BufReader, Seek, SeekFrom},
    path::Path,
};

/// Safe bounded progress tail with the same 8 MiB cutoff and first-partial-line
/// discard as plan_retro.read_progress. Malformed/non-object rows are ignored.
pub(super) fn progress_tail(path: &Path) -> Result<Vec<Json>> {
    use rustix::fs::{self, AtFlags, Mode, OFlags};
    use std::path::Component;
    const CAP: u64 = 8 * 1024 * 1024;
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut dir =
        fs::open("/", flags, Mode::empty()).map_err(|e| Error::io("open progress root", e))?;
    for part in path
        .parent()
        .ok_or_else(|| Error::new(1, "progress path has no parent"))?
        .components()
    {
        match part {
            Component::RootDir | Component::CurDir => {}
            Component::Normal(name) => {
                dir = match fs::openat(&dir, name, flags, Mode::empty()) {
                    Ok(fd) => fd,
                    Err(rustix::io::Errno::NOENT) => return Ok(Vec::new()),
                    Err(e) => return Err(Error::io("open progress ancestry", e)),
                };
            }
            _ => return Err(Error::new(1, "unsafe progress path")),
        }
    }
    let name = path
        .file_name()
        .ok_or_else(|| Error::new(1, "progress path has no leaf"))?;
    let fd = match fs::openat(
        &dir,
        name,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::NOENT) => return Ok(Vec::new()),
        Err(e) => return Err(Error::io("open progress record", e)),
    };
    let before = fs::fstat(&fd).map_err(|e| Error::io("inspect progress record", e))?;
    if before.st_nlink != 1
        || before.st_uid != rustix::process::getuid().as_raw()
        || fs::FileType::from_raw_mode(before.st_mode) != fs::FileType::RegularFile
    {
        return Err(Error::new(1, "unsafe progress record"));
    }
    let mut file = File::from(fd);
    let size = u64::try_from(before.st_size).map_err(|_| Error::new(1, "invalid progress size"))?;
    if size > CAP {
        file.seek(SeekFrom::Start(size - CAP))
            .map_err(|e| Error::io("seek progress tail", e))?;
    }
    let mut reader = BufReader::new(file);
    let mut row = Vec::new();
    if size > CAP {
        reader
            .read_until(b'\n', &mut row)
            .map_err(|e| Error::io("skip partial progress row", e))?;
    }
    let mut rows = Vec::new();
    let mut consumed = 0;
    loop {
        row.clear();
        let read = reader
            .read_until(b'\n', &mut row)
            .map_err(|e| Error::io("read progress tail", e))?;
        if read == 0 {
            break;
        }
        consumed += read;
        if consumed > CAP as usize {
            return Err(Error::new(1, "progress changed beyond read bound"));
        }
        if let Ok(value) = oms_context::parse_experiment_json(&row, CAP as usize)
            && matches!(value, Json::Object(_))
        {
            rows.push(value);
        }
    }
    let after = fs::fstat(reader.get_ref()).map_err(|e| Error::io("inspect progress record", e))?;
    let named = fs::statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW)
        .map_err(|e| Error::io("inspect progress name", e))?;
    let shape = |s: &rustix::fs::Stat| {
        (
            s.st_dev,
            s.st_ino,
            s.st_nlink,
            s.st_uid,
            s.st_mode,
            s.st_size,
            s.st_mtime,
            s.st_mtime_nsec,
            s.st_ctime,
            s.st_ctime_nsec,
        )
    };
    if shape(&before) != shape(&after) || shape(&after) != shape(&named) {
        return Err(Error::new(1, "progress changed during read"));
    }
    Ok(rows)
}
