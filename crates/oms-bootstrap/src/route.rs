use crate::{Discovery, Error, SourceInventory, ValidatedPayload, discover, hex};
use std::ffi::{OsStr, OsString};
use std::io::IsTerminal;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

pub type CommandOutput = (i32, Vec<u8>, Vec<u8>);

/// Implement in the parent's native main. Use its registry for public names
/// and navigation and its existing pure ownership selectors for migration.
/// No second inventory of public commands belongs in this crate.
pub trait CommandAdapter {
    fn is_public(&self, name: &OsStr) -> bool;
    fn owns_native(&self, args: &[OsString]) -> bool;
    fn navigation(&self, args: &[OsString], source: &Path) -> CommandOutput;
}

#[derive(Debug, Clone, Copy)]
pub struct Terminal {
    pub stdin: bool,
    pub stdout: bool,
}
impl Terminal {
    pub fn current() -> Self {
        Self {
            stdin: std::io::stdin().is_terminal(),
            stdout: std::io::stdout().is_terminal(),
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Navigation {
    Usage,
    Version,
    Help,
    List,
}
pub enum Route {
    Navigation {
        kind: Navigation,
        args: Vec<OsString>,
    },
    Native {
        args: Vec<OsString>,
    },
}
pub struct Prepared {
    source: Discovery,
    payload: Option<ValidatedPayload>,
    route: Route,
}
impl Prepared {
    pub fn source(&self) -> &Discovery {
        &self.source
    }
    pub fn payload(&self) -> Option<&ValidatedPayload> {
        self.payload.as_ref()
    }
    pub fn route(&self) -> &Route {
        &self.route
    }
    /// The parent calls this immediately before in-process native execution.
    /// The embedding main was authenticated by its trampoline before startup;
    /// this confirms it is also the payload selected by current source state.
    pub fn native_args(&self) -> Result<&[OsString], Error> {
        let Route::Native { args } = &self.route else {
            return Err(Error::integrity("frontdoor route is not native"));
        };
        let payload = self.payload.as_ref().ok_or_else(|| {
            Error::integrity("native payload unavailable; run oms doctor --repair")
        })?;
        payload.recheck(&self.source)?;
        payload.authenticates_current_process()?;
        Ok(args)
    }
    pub fn navigation(&self, adapter: &impl CommandAdapter) -> Result<CommandOutput, Error> {
        let Route::Navigation { args, .. } = &self.route else {
            return Err(Error::integrity("frontdoor route is not navigation"));
        };
        self.source.check()?;
        if let Some(payload) = &self.payload {
            payload.recheck(&self.source)?;
        }
        Ok(adapter.navigation(args, self.source.source_root()))
    }
    /// For a separate trusted launcher, selection happens before exec. The
    /// payload action's exit status is final and never controls fallback.
    pub fn into_native_exec(self) -> Result<crate::CheckedExec, Error> {
        let Route::Native { args } = self.route else {
            return Err(Error::integrity("frontdoor route is not native"));
        };
        let payload = self.payload.ok_or_else(|| {
            Error::integrity("native payload unavailable; run oms doctor --repair")
        })?;
        Ok(payload.into_exec(self.source, args))
    }
}

pub struct Frontdoor;
impl Frontdoor {
    /// Must run before unrelated Python activation, including for COPY.
    /// A migrated invocation never calls an interpreter during preparation.
    pub fn prepare(
        entry: &Path,
        args: &[OsString],
        terminal: Terminal,
        adapter: &impl CommandAdapter,
        inventory: &SourceInventory<'_>,
    ) -> Result<Prepared, Error> {
        platform()?;
        let source = discover(entry, None)?;
        let route = select(args, terminal, adapter)?;
        let payload = ValidatedPayload::load_frontdoor(&source, inventory)?;
        if payload.is_none() && matches!(route, Route::Native { .. }) {
            return Err(Error::integrity(
                "native payload unavailable; run oms doctor --repair",
            ));
        }
        Ok(Prepared {
            source,
            payload,
            route,
        })
    }
}

fn select(
    args: &[OsString],
    terminal: Terminal,
    adapter: &impl CommandAdapter,
) -> Result<Route, Error> {
    let first = args.first().map(|v| v.as_bytes()).unwrap_or(b"");
    if first.is_empty() {
        return if terminal.stdin && terminal.stdout {
            // Bare interactive `oms` is `oms panel`: honor native ownership.
            let panel = vec![OsString::from("panel")];
            if adapter.owns_native(&panel) {
                Ok(Route::Native { args: panel })
            } else {
                Err(unknown_tool(&panel[0]))
            }
        } else {
            Ok(Route::Navigation {
                kind: Navigation::Usage,
                args: vec![OsString::from("--help")],
            })
        };
    }
    let navigation = match first {
        b"-h" | b"--help" => Some(Navigation::Usage),
        b"--version" => Some(Navigation::Version),
        b"help" => Some(Navigation::Help),
        b"list" => Some(Navigation::List),
        _ => None,
    };
    if let Some(kind) = navigation {
        return Ok(Route::Navigation {
            kind,
            args: args.to_vec(),
        });
    }
    if !first
        .iter()
        .all(|v| v.is_ascii_alphanumeric() || matches!(v, b'.' | b'_' | b'-'))
    {
        let mut output = b"error: invalid tool name: ".to_vec();
        output.extend_from_slice(args[0].as_bytes());
        return Err(Error::bytes(2, output));
    }
    if !adapter.is_public(&args[0]) || !adapter.owns_native(args) {
        return Err(unknown_tool(&args[0]));
    }
    Ok(Route::Native {
        args: args.to_vec(),
    })
}
pub fn unknown_tool(tool: &OsStr) -> Error {
    let mut output = b"error: unknown tool: ".to_vec();
    output.extend_from_slice(tool.as_bytes());
    output.extend_from_slice(b" (run: oms list --all)");
    Error::bytes(2, output)
}
fn platform() -> Result<(), Error> {
    fn windows(value: &OsStr) -> bool {
        let bytes = value.as_bytes();
        matches!(bytes, b"windows" | b"Windows" | b"WINDOWS")
            || [
                b"MINGW".as_slice(),
                b"MSYS",
                b"CYGWIN",
                b"msys",
                b"cygwin",
                b"win32",
            ]
            .iter()
            .any(|prefix| bytes.starts_with(prefix))
    }
    if std::env::var_os("OMS_PLATFORM_OVERRIDE").is_some_and(|v| windows(&v))
        || std::env::var_os("OSTYPE").is_some_and(|v| windows(&v))
        || !matches!(std::env::consts::OS, "linux" | "macos")
    {
        return Err(Error::discovery(
            "native Windows (Git Bash/MSYS2/Cygwin) is not supported; install inside WSL2 with the repository and home on the Linux filesystem (not /mnt/c).",
        ));
    }
    Ok(())
}

/// Private arguments are parsed as OS strings, never shell or JSON text.
/// Parsing grants no authority: callers must then discover/validate the root.
#[derive(Debug)]
pub enum PrivateInvocation {
    Frontdoor {
        entry: PathBuf,
        args: Vec<OsString>,
    },
    Select {
        root: PathBuf,
        revision: String,
        args: Vec<OsString>,
    },
    Dispatch {
        root: PathBuf,
        revision: String,
        args: Vec<OsString>,
    },
}
impl PrivateInvocation {
    pub fn parse(args: &[OsString]) -> Result<Option<Self>, Error> {
        let Some(mode) = args.first().map(|v| v.as_bytes()) else {
            return Ok(None);
        };
        if mode == b"--oms-frontdoor" {
            if args.len() < 3 || args[2] != "--" || args[1].is_empty() {
                return Err(Error::integrity(
                    "runtime-core: invalid private frontdoor invocation",
                ));
            }
            return Ok(Some(Self::Frontdoor {
                entry: PathBuf::from(&args[1]),
                args: args[3..].to_vec(),
            }));
        }
        if !matches!(mode, b"--oms-select" | b"--oms-dispatch") {
            return Ok(None);
        }
        let delimiter = if mode == b"--oms-dispatch" {
            oms_safe_fs::parse_dispatch_prefix(args)
                .map_err(|_| Error::integrity("runtime-core: invalid private dispatch invocation"))?
                .delimiter
        } else {
            3
        };
        if args.len() <= delimiter + 1
            || args[delimiter] != "--"
            || !Path::new(&args[1]).is_absolute()
            || !hex(args[2].as_bytes(), 40)
        {
            return Err(Error::integrity(
                "runtime-core: invalid private dispatch invocation",
            ));
        }
        let root = PathBuf::from(&args[1]);
        let revision = args[2].to_str().expect("hex revision").to_owned();
        let args = args[delimiter + 1..].to_vec();
        Ok(Some(if mode == b"--oms-select" {
            Self::Select {
                root,
                revision,
                args,
            }
        } else {
            Self::Dispatch {
                root,
                revision,
                args,
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Panel(bool);
    impl CommandAdapter for Panel {
        fn is_public(&self, _: &OsStr) -> bool {
            true
        }
        fn owns_native(&self, args: &[OsString]) -> bool {
            self.0 && args == [OsString::from("panel")]
        }
        fn navigation(&self, _: &[OsString], _: &Path) -> CommandOutput {
            (0, Vec::new(), Vec::new())
        }
    }
    const TTY: Terminal = Terminal {
        stdin: true,
        stdout: true,
    };

    #[test]
    fn bare_interactive_entry_honors_native_panel_ownership() {
        match select(&[], TTY, &Panel(true)).unwrap() {
            Route::Native { args } => assert_eq!(args, [OsString::from("panel")]),
            _ => panic!("owned panel must be native"),
        }
        assert!(select(&[], TTY, &Panel(false)).is_err());
        assert!(select(&["panel.sh".into()], TTY, &Panel(true)).is_err());
        let pipe = Terminal {
            stdin: true,
            stdout: false,
        };
        assert!(matches!(
            select(&[], pipe, &Panel(true)).unwrap(),
            Route::Navigation {
                kind: Navigation::Usage,
                ..
            }
        ));
    }
}
