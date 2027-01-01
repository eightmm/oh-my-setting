use super::{Asked, Failure, Result, facts, sh};

const GPU: [&str; 3] = ["gpus", "gpu", "vram_mb"];

fn key(spec: &str) -> &str {
    spec.split_once('=').map_or("", |(key, _)| key)
}

/// Requirements that a run without Slurm gets for itself until it ends. It may have
/// waited for them.
pub(crate) fn reserves(required: &[String]) -> bool {
    required.iter().any(|r| reserved_key(key(r)))
}

fn reserved_key(key: &str) -> bool {
    GPU.contains(&key) || matches!(key, "cpus" | "ram_mb")
}

/// Checks each KEY=VALUE: the ones for preflight.sh, and those to reserve.
fn sorted<'a>(required: &'a [String], data: Option<&str>) -> Result<(Vec<&'a str>, Vec<&'a str>)> {
    if required.len() > 32 {
        return Err(Failure::invalid("at most 32 requirements"));
    }
    let mut unique = std::collections::BTreeSet::new();
    for spec in required {
        let (key, value) = spec.split_once('=').unwrap_or(("", ""));
        let valid = match key {
            "gpus" | "vram_mb" | "cpus" | "ram_mb" | "scratch_mb" | "results_mb" => {
                unique.insert(key)
                    && value
                        .parse::<u32>()
                        .is_ok_and(|n| n > 0 && n.to_string() == value)
            }
            "program" => !value.starts_with('-') && !value.contains(char::is_whitespace),
            "file" | "dir" => true,
            "dataset" => {
                if data.is_none()
                    || value.starts_with('/')
                    || value.split('/').any(|part| part == "..")
                {
                    return Err(Failure::invalid(
                        "--require dataset=FILE needs --data and a path relative to that dataset",
                    ));
                }
                true
            }
            "gpu" => unique.insert(key) && value.bytes().any(|b| b.is_ascii_alphanumeric()),
            _ => false,
        };
        if !valid
            || value.trim().is_empty()
            || value.len() > 256
            || value.contains(char::is_control)
        {
            return Err(Failure::invalid(
                "--require takes program, file, dir, dataset, gpu or a positive number for gpus, vram_mb, cpus, ram_mb, scratch_mb, results_mb (key=value)",
            ));
        }
    }
    let all = required.iter().map(String::as_str);
    Ok(all.partition(|spec| !reserved_key(key(spec))))
}

/// Checks that end the shell they stand in.
fn check(data: Option<&str>, words: &[&str]) -> String {
    let mut args = sh(data.unwrap_or(""));
    for word in words {
        args.push(' ');
        args.push_str(&sh(word));
    }
    let check = sh(include_str!("preflight.sh"));
    format!("timeout -k 2 30 bash -c {check} oms {args} || exit 78")
}

/// The lines before a command that reserve `words` and set what it gets. The shell that
/// they stand in keeps the reservation, so it has to become or start the command.
fn reservation(words: &[&str]) -> String {
    let words: Vec<_> = words.iter().map(|w| sh(w)).collect();
    format!(
        r#"oms_reserve() (
set +eufC
unset IFS
{}{}"$@"
)
oms_held=$(oms_reserve reserve_file) && exec {{oms_fd}}<>"$oms_held" && oms_cards=$(oms_reserve reserve "$oms_held" "$oms_fd" {}) || exit 78
export OMS_RESERVED=${{oms_held##*/}}
[ -z "$oms_cards" ] || export CUDA_VISIBLE_DEVICES=$oms_cards
unset -f oms_reserve
unset oms_held oms_cards oms_fd
"#,
        facts::HARDWARE_PROBE,
        facts::RESERVE,
        words.join(" ")
    )
}

/// The lines before a command that no Slurm starts.
fn before(data: Option<&str>, checks: &[&str], held: &[&str]) -> String {
    let mut lines = String::new();
    if !checks.is_empty() {
        lines = check(data, checks) + "\n";
    }
    if !held.is_empty() {
        lines += &reservation(held);
    }
    lines
}

/// Keep foreground queues and file locks outside the local allocation. In
/// particular, a task-spooler daemon must not inherit the reservation fd.
/// Recognize only unambiguous argv forms, never parse a user's shell line.
fn queued_command(words: &[String]) -> (&[String], &[String]) {
    let mut at = match words {
        [cmd, f, n, ..] if cmd == "tsp" && f == "-f" && n == "-n" => 3,
        [cmd, f, ..] if cmd == "tsp" && f == "-f" => 2,
        _ => 0,
    };
    if let [cmd, path, ..] = &words[at..]
        && cmd == "flock"
        && !path.starts_with('-')
        && !path.is_empty()
    {
        at += 2;
    }
    if !matches!(words.get(at), Some(word) if !word.is_empty() && !word.starts_with('-')) {
        at = 0;
    }
    words.split_at(at)
}

/// A local command. Queue only the short CLI invocation, not the probe script.
pub fn reserved(required: &[String], words: &[String]) -> Result<std::process::Command> {
    use std::process::Command;
    let (checks, held) = sorted(required, None)?;
    if held.is_empty() {
        return Err(Failure::invalid(
            "oms reserve needs gpus, gpu, vram_mb, cpus or ram_mb",
        ));
    }
    let (queue, command) = queued_command(words);
    if let Some((program, args)) = queue.split_first() {
        let mut outer = Command::new(program);
        outer
            .args(args)
            .arg(std::env::current_exe()?)
            .arg("reserve");
        for need in required {
            outer.arg("--require").arg(need);
        }
        outer.arg("--");
        // Wrappers run a program, never a shell line or a shell builtin.
        let argv = command.iter().map(|s| sh(s)).collect::<Vec<_>>().join(" ");
        outer.arg(format!("exec -- {argv}"));
        return Ok(outer);
    }
    let mut shell = Command::new("bash");
    shell
        .arg("-c")
        .arg(before(None, &checks, &held) + &super::line(command));
    Ok(shell)
}

/// Only the requested checks run, and only inside the actual allocation. Without one,
/// what a run asks to have for itself is reserved after them.
pub(super) fn guards(asked: &Asked<'_>, resume: Option<&super::related::Resume>) -> Result<String> {
    let required = asked.requirements;
    let data = asked.data.filter(|_| asked.submit);
    if required.is_empty() && data.is_none() && resume.is_none() {
        return Ok(String::new());
    }
    let (mut checks, held) = sorted(required, asked.data)?;
    if !asked.submit {
        let mut guard = before(asked.data, &checks, &held);
        if !held.is_empty() {
            // $0 is the job's file. What it waited is no time that it ran.
            guard += ": >|\"${0%/*}/began\"\n";
        }
        return Ok(guard);
    }
    if held.iter().any(|spec| !GPU.contains(&key(spec))) {
        return Err(Failure::invalid(
            "Slurm hands out processors and memory: give --cpus-per-task and --mem after --",
        ));
    }
    checks.extend(held);
    let mut guard = check(asked.data, &checks);
    if let Some(resume) = resume {
        guard += &format!(
            r#"
export OMS_RESUME_CHECKPOINT={}
[ "$(timeout -k 2 30 git -C / hash-object --no-filters -- "$OMS_RESUME_CHECKPOINT")" = {} ] || {{
    echo 'OMS preflight: checkpoint missing or changed' >&2
    exit 78
}}"#,
            sh(&resume.path),
            sh(&resume.hash)
        );
    }
    Ok(format!(
        "{}\noms_submit {} ",
        include_str!("submit.sh"),
        sh(&guard)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_foreground_argv_wrappers_go_before_admission() {
        for (args, prefix) in [
            ("tsp -f -n flock lock program", 5),
            ("tsp -f program", 2),
            ("flock lock program", 2),
            ("flock -n lock program", 0),
            ("flock lock -c script", 0),
            ("tsp -n program", 0),
            ("tsp -f -L label program", 0),
            ("flock 9", 0),
        ] {
            let words = args
                .split_whitespace()
                .map(String::from)
                .collect::<Vec<_>>();
            assert_eq!(super::queued_command(&words).0.len(), prefix, "{args}");
            assert!(super::queued_command(&[args.to_owned()]).0.is_empty());
        }
    }

    #[test]
    fn what_is_checked_and_what_is_reserved_are_told_apart() {
        let all = |specs: &[&str]| specs.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let asked = all(&[
            "cpus=2",
            "file=a=b",
            "gpu=RTX 6000",
            "vram_mb=1",
            "ram_mb=3",
        ]);
        let (checks, held) = sorted(&asked, None).unwrap();
        assert_eq!(checks, ["file=a=b"]);
        assert_eq!(held, ["cpus=2", "gpu=RTX 6000", "vram_mb=1", "ram_mb=3"]);
        assert!(reserves(&asked));
        assert!(reserves(&all(&["cpus=1"])));
        assert!(!reserves(&all(&["program=gpus", "scratch_mb=1"])));
        for wrong in [
            "cpus=0", "cpus=01", "ram_mb=", "gpus", "gpu=--", "gpu= ", "cores=1",
        ] {
            let why = sorted(&all(&[wrong]), None).unwrap_err().message;
            assert!(why.contains("cpus, ram_mb"), "{wrong}: {why}");
        }
        assert!(sorted(&all(&["cpus=1", "cpus=2"]), None).is_err());
    }
}
