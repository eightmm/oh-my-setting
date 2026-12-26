use super::{Asked, Failure, Result, sh};

/// Only the requested checks run, and only inside the actual allocation.
pub(super) fn guards(asked: &Asked<'_>, resume: Option<&super::related::Resume>) -> Result<String> {
    let required = asked.requirements;
    let data = asked.data.filter(|_| asked.submit);
    if required.is_empty() && data.is_none() && resume.is_none() {
        return Ok(String::new());
    }
    if required.len() > 32 {
        return Err(Failure::invalid("at most 32 requirements"));
    }
    let mut args = sh(asked.data.unwrap_or(""));
    let mut unique = std::collections::BTreeSet::new();
    for spec in required {
        let (key, value) = spec.split_once('=').unwrap_or(("", ""));
        let valid = match key {
            "gpus" | "vram_mb" | "scratch_mb" | "results_mb" => {
                unique.insert(key)
                    && value
                        .parse::<u32>()
                        .is_ok_and(|n| n > 0 && n.to_string() == value)
            }
            "program" => !value.starts_with('-') && !value.contains(char::is_whitespace),
            "file" | "dir" => true,
            "dataset" => {
                if asked.data.is_none()
                    || value.starts_with('/')
                    || value.split('/').any(|part| part == "..")
                {
                    return Err(Failure::invalid(
                        "--require dataset=FILE needs --data and a path relative to that dataset",
                    ));
                }
                true
            }
            "gpu" => unique.insert(key),
            _ => false,
        };
        if !valid
            || value.trim().is_empty()
            || value.len() > 256
            || value.contains(char::is_control)
        {
            return Err(Failure::invalid(
                "--require takes program, file, dir, dataset, gpu or a positive number for gpus, vram_mb, scratch_mb, results_mb (key=value)",
            ));
        }
        args.push(' ');
        args.push_str(&sh(spec));
    }
    let check = sh(include_str!("preflight.sh"));
    let mut guard = format!("timeout -k 2 30 bash -c {check} oms {args} || exit 78");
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
    if asked.submit {
        Ok(format!(
            "{}\noms_submit {} ",
            include_str!("submit.sh"),
            sh(&guard)
        ))
    } else {
        Ok(format!("{guard}\n"))
    }
}
