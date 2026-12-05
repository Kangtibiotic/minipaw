use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SandboxMode {
    Tools,
    Strict,
}

#[derive(Debug)]
pub(crate) struct ProjectSandbox {
    root: PathBuf,
    mode: SandboxMode,
    #[cfg(target_os = "linux")]
    files: linux::Ruleset,
    #[cfg(target_os = "linux")]
    commands: Option<linux::Ruleset>,
}

impl ProjectSandbox {
    pub(crate) fn new(root: &Path, runtime_home: &Path, mode: SandboxMode) -> io::Result<Self> {
        #[cfg(target_os = "linux")]
        {
            if root.parent().is_none() || runtime_home.starts_with(root) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "project sandbox requires a project below / with the runtime home outside it",
                ));
            }
            let files = linux::Ruleset::new(root)?;
            let commands = match mode {
                SandboxMode::Tools => Some(linux::Ruleset::for_commands(root, runtime_home)?),
                SandboxMode::Strict => None,
            };
            Ok(Self {
                root: root.to_owned(),
                mode,
                files,
                commands,
            })
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (root, runtime_home, mode);
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "project sandbox requires Linux Landlock",
            ))
        }
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn mode(&self) -> SandboxMode {
        self.mode
    }

    pub(crate) fn filesystem<T: Send>(
        &self,
        operation: impl FnOnce() -> io::Result<T> + Send,
    ) -> io::Result<T> {
        #[cfg(target_os = "linux")]
        {
            // Landlock is irreversible and inherited by new threads. Keep the
            // CLI and its runtime storage in their original security domain.
            std::thread::scope(|scope| {
                std::thread::Builder::new()
                    .spawn_scoped(scope, || {
                        self.files.restrict()?;
                        operation()
                    })?
                    .join()
                    .map_err(|_| io::Error::other("sandboxed file operation panicked"))?
            })
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = operation;
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "project sandbox requires Linux Landlock",
            ))
        }
    }

    pub(crate) fn configure_command(self: &Arc<Self>, command: &mut Command) -> io::Result<()> {
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::process::CommandExt;

            command
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("LANG", "C.UTF-8")
                .env("TMPDIR", &self.root);
            let sandbox = Arc::clone(self);
            // The child calls only syscalls before exec. CLOEXEC preserves
            // Rust's spawn error pipe until exec and closes inherited FDs then.
            unsafe {
                command.pre_exec(move || {
                    sandbox
                        .commands
                        .as_ref()
                        .unwrap_or(&sandbox.files)
                        .restrict()?;
                    linux::close_inherited_on_exec()
                });
            }
            Ok(())
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = command;
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "project sandbox requires Linux Landlock",
            ))
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::fs::OpenOptions;
    use std::io;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::fs::OpenOptionsExt;
    use std::path::Path;

    const EXECUTE: u64 = 1 << 0;
    const WRITE_FILE: u64 = 1 << 1;
    const READ_FILE: u64 = 1 << 2;
    const READ_DIR: u64 = 1 << 3;
    const MAKE_CHAR: u64 = 1 << 6;
    const MAKE_FIFO: u64 = 1 << 10;
    const MAKE_BLOCK: u64 = 1 << 11;
    const FILESYSTEM_V3: u64 = (1 << 15) - 1;
    const PROJECT_ACCESS: u64 = FILESYSTEM_V3 & !(MAKE_CHAR | MAKE_FIFO | MAKE_BLOCK);
    const VERSION_QUERY: libc::c_uint = 1;
    const PATH_BENEATH: libc::c_int = 1;
    const CLOSE_RANGE_CLOEXEC: libc::c_uint = 1 << 2;

    // Linux's landlock_path_beneath_attr has no trailing padding.
    #[repr(C, packed)]
    struct PathBeneath {
        allowed_access: u64,
        parent_fd: libc::c_int,
    }

    #[derive(Debug)]
    pub(super) struct Ruleset(OwnedFd);

    impl Ruleset {
        pub(super) fn new(project: &Path) -> io::Result<Self> {
            // ABI 3 mediates truncation in addition to the ABI 1 and 2 actions.
            let abi = unsafe {
                libc::syscall(
                    libc::SYS_landlock_create_ruleset,
                    std::ptr::null::<u64>(),
                    0usize,
                    VERSION_QUERY,
                )
            };
            if abi < 3 {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "project sandbox requires enabled Linux Landlock ABI 3 or newer",
                ));
            }
            let handled_access_fs = FILESYSTEM_V3;
            let fd = check(unsafe {
                libc::syscall(
                    libc::SYS_landlock_create_ruleset,
                    &raw const handled_access_fs,
                    size_of::<u64>(),
                    0u32,
                )
            })?;
            let rules = Self(unsafe { OwnedFd::from_raw_fd(fd as libc::c_int) });
            rules.allow(project, PROJECT_ACCESS)?;
            Ok(rules)
        }

        pub(super) fn for_commands(project: &Path, runtime_home: &Path) -> io::Result<Self> {
            let rules = Self::new(project)?;
            // These are OS toolchain locations, including split-/usr layouts.
            // Executable directories do not need to be listable.
            for (path, access) in [
                ("/usr/bin", EXECUTE | READ_FILE),
                ("/bin", EXECUTE | READ_FILE),
                ("/usr/lib", EXECUTE | READ_FILE | READ_DIR),
                ("/usr/lib64", EXECUTE | READ_FILE | READ_DIR),
                ("/lib", EXECUTE | READ_FILE | READ_DIR),
                ("/lib64", EXECUTE | READ_FILE | READ_DIR),
                ("/etc/ld.so.cache", READ_FILE),
                ("/dev/null", READ_FILE | WRITE_FILE),
            ] {
                let path = match Path::new(path).canonicalize() {
                    Ok(path) => path,
                    Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
                    Err(err) => return Err(err),
                };
                if project.starts_with(&path) || runtime_home.starts_with(&path) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "project sandbox paths must be outside the system toolchain",
                    ));
                }
                rules.allow(&path, access)?;
            }
            Ok(rules)
        }

        fn allow(&self, path: &Path, allowed_access: u64) -> io::Result<()> {
            let file = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_PATH | libc::O_NOFOLLOW)
                .open(path)?;
            let rule = PathBeneath {
                allowed_access,
                parent_fd: file.as_raw_fd(),
            };
            check(unsafe {
                libc::syscall(
                    libc::SYS_landlock_add_rule,
                    self.0.as_raw_fd(),
                    PATH_BENEATH,
                    &raw const rule,
                    0u32,
                )
            })?;
            Ok(())
        }

        pub(super) fn restrict(&self) -> io::Result<()> {
            check(
                unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1usize, 0usize, 0usize, 0usize) }
                    .into(),
            )?;
            check(unsafe {
                libc::syscall(libc::SYS_landlock_restrict_self, self.0.as_raw_fd(), 0u32)
            })?;
            Ok(())
        }
    }

    pub(super) fn close_inherited_on_exec() -> io::Result<()> {
        check(unsafe {
            libc::syscall(libc::SYS_close_range, 3u32, u32::MAX, CLOSE_RANGE_CLOEXEC)
        })?;
        Ok(())
    }

    fn check(result: libc::c_long) -> io::Result<libc::c_long> {
        if result < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(result)
        }
    }
}
