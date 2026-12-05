use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::sandbox::{ProjectSandbox, SandboxMode};
use crate::types::{PlanStepKind, ToolResult};

/// An operator-declared read-only invocation, matched against the executed argv.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReadOnlyCommand {
    pub(crate) program: String,
    #[serde(default)]
    pub(crate) args: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct ToolPolicy {
    pub workspace: PathBuf,
    pub max_file_bytes: usize,
    pub max_output_bytes: usize,
    pub timeout: Duration,
    pub allow_exec: bool,
    /// Explicit user allowlist. Empty means allow all (when allow_exec=true).
    pub allowed_exec: BTreeSet<String>,
    /// Programs added by skills — always allowed, never affect the "empty=all" logic.
    pub skill_exec: BTreeSet<String>,
}

impl ToolPolicy {
    pub fn allows_program(&self, program: &str) -> bool {
        if !self.allow_exec {
            return false;
        }
        if self.skill_exec.contains(program) {
            return true;
        }
        self.allowed_exec.is_empty() || self.allowed_exec.contains(program)
    }
}

#[derive(Debug, Clone)]
pub struct ToolRunner {
    policy: ToolPolicy,
    sandbox: Option<Arc<ProjectSandbox>>,
    read_only: bool,
    read_only_commands: Vec<ReadOnlyCommand>,
}

impl ToolRunner {
    pub fn new(policy: ToolPolicy) -> Self {
        Self {
            policy,
            sandbox: None,
            read_only: false,
            read_only_commands: Vec::new(),
        }
    }

    pub(crate) fn with_project_sandbox(
        mut self,
        project: &Path,
        runtime_home: &Path,
        mode: SandboxMode,
    ) -> io::Result<Self> {
        if self
            .sandbox
            .as_ref()
            .is_none_or(|sandbox| sandbox.root() != project || sandbox.mode() != mode)
        {
            self.sandbox = Some(Arc::new(ProjectSandbox::new(project, runtime_home, mode)?));
        }
        Ok(self)
    }

    pub(crate) fn sandbox_mode(&self) -> Option<SandboxMode> {
        self.sandbox.as_ref().map(|sandbox| sandbox.mode())
    }

    pub(crate) fn with_workspace(mut self, workspace: &Path) -> Self {
        self.policy.workspace = workspace.to_owned();
        self
    }

    pub(crate) fn project_io<T: Send>(
        &self,
        operation: impl FnOnce() -> io::Result<T> + Send,
    ) -> io::Result<T> {
        match &self.sandbox {
            Some(sandbox) => sandbox.filesystem(operation),
            None => operation(),
        }
    }

    pub(crate) fn with_read_only_commands(mut self, commands: &[ReadOnlyCommand]) -> Self {
        self.read_only_commands = commands.to_vec();
        self
    }

    pub(crate) fn is_declared_read_only(&self, program: &str, args: &[String]) -> bool {
        self.policy.allows_program(program)
            && self
                .read_only_commands
                .iter()
                .any(|command| command.program == program && command.args == args)
    }

    /// Limit inspection to built-in reads and explicitly declared commands.
    pub fn read_only(mut self) -> Self {
        self.read_only = true;
        self
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    pub fn policy(&self) -> &ToolPolicy {
        &self.policy
    }

    pub fn run_step(&self, step: &PlanStepKind) -> ToolResult {
        match step {
            PlanStepKind::Answer(text) => ToolResult {
                name: "answer".to_owned(),
                ok: true,
                output: text.clone(),
            },
            PlanStepKind::ReadFile(path) => self.read_file(path),
            PlanStepKind::ListDir(path) => self.list_dir(path),
            PlanStepKind::Exec { program, args } => self.exec(program, args),
        }
    }

    fn resolve_path(&self, requested: &str) -> io::Result<PathBuf> {
        let path = workspace_path(&self.policy.workspace, requested);
        if !self.read_only {
            return Ok(path);
        }
        let path = path.canonicalize()?;
        if !path.starts_with(self.policy.workspace.canonicalize()?) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "read-only inspection is limited to the task workspace",
            ));
        }
        Ok(path)
    }

    fn read_file(&self, requested: &str) -> ToolResult {
        let result = self.project_io(|| {
            let path = self.resolve_path(requested)?;
            if self.read_only || self.sandbox.is_some() {
                let file = open_regular(&path)?;
                return read_bounded(file, self.policy.max_file_bytes);
            }
            read_limited(&path, self.policy.max_file_bytes)
        });
        let output = match result {
            Ok(text) => text,
            Err(err) => format!("read failed: {err}"),
        };
        ToolResult {
            name: "fs.read".to_owned(),
            ok: !output.starts_with("read failed:"),
            output,
        }
    }

    fn list_dir(&self, requested: &str) -> ToolResult {
        let result = self.project_io(|| {
            let path = self.resolve_path(requested)?;
            list_dir(&path, self.policy.max_output_bytes)
        });
        let output = match result {
            Ok(text) => text,
            Err(err) => format!("list failed: {err}"),
        };
        ToolResult {
            name: "fs.list".to_owned(),
            ok: !output.starts_with("list failed:"),
            output,
        }
    }

    fn exec(&self, program: &str, args: &[String]) -> ToolResult {
        if self.read_only && !self.is_declared_read_only(program, args) {
            return ToolResult {
                name: "exec.run".to_owned(),
                ok: false,
                output: format!(
                    "exec denied: {program} with these arguments is unavailable in a read-only step. Use built-in cat/read, ls/list, or an explicitly declared read-only command."
                ),
            };
        }
        if !self.policy.allows_program(program) {
            return ToolResult {
                name: "exec.run".to_owned(),
                ok: false,
                output: format!("exec denied: {program} is not allowlisted"),
            };
        }

        let mut command = Command::new(program);
        command
            .args(args)
            .current_dir(&self.policy.workspace)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let child = if let Some(sandbox) = &self.sandbox {
            sandbox
                .configure_command(&mut command)
                .and_then(|()| command.spawn())
        } else {
            command.spawn()
        };
        let mut child = match child {
            Ok(child) => child,
            Err(err) => {
                return ToolResult {
                    name: "exec.run".to_owned(),
                    ok: false,
                    output: format!("exec failed: {err}"),
                };
            }
        };

        let deadline = Instant::now() + self.policy.timeout;
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() >= deadline => {
                    let _ = child.kill();
                    return ToolResult {
                        name: "exec.run".to_owned(),
                        ok: false,
                        output: "exec timed out".to_owned(),
                    };
                }
                Ok(None) => thread::sleep(Duration::from_millis(20)),
                Err(err) => {
                    let _ = child.kill();
                    return ToolResult {
                        name: "exec.run".to_owned(),
                        ok: false,
                        output: format!("exec wait failed: {err}"),
                    };
                }
            }
        }

        match child.wait_with_output() {
            Ok(output) => {
                let mut text = String::new();
                text.push_str(&String::from_utf8_lossy(&output.stdout));
                if !output.stderr.is_empty() {
                    text.push_str("\nstderr:\n");
                    text.push_str(&String::from_utf8_lossy(&output.stderr));
                }
                ToolResult {
                    name: "exec.run".to_owned(),
                    ok: output.status.success(),
                    output: cap_text(&text, self.policy.max_output_bytes),
                }
            }
            Err(err) => ToolResult {
                name: "exec.run".to_owned(),
                ok: false,
                output: format!("exec output failed: {err}"),
            },
        }
    }
}

fn workspace_path(workspace: &Path, requested: &str) -> PathBuf {
    let path = Path::new(requested);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        workspace.join(path)
    }
}

fn read_limited(path: &Path, max_bytes: usize) -> io::Result<String> {
    let data = fs::read(path)?;
    if data.len() > max_bytes {
        return Ok(format!(
            "file is {} bytes; limit is {} bytes",
            data.len(),
            max_bytes
        ));
    }
    Ok(String::from_utf8_lossy(&data).into_owned())
}

pub(crate) fn open_regular(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Reject FIFOs after open without waiting on a writer.
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a regular file",
        ));
    }
    Ok(file)
}

fn read_bounded(file: fs::File, max_bytes: usize) -> io::Result<String> {
    use std::io::Read;
    let mut data = Vec::new();
    let size = file.metadata()?.len();
    file.take(max_bytes.saturating_add(1) as u64)
        .read_to_end(&mut data)?;
    if data.len() > max_bytes {
        return Ok(format!(
            "file is {} bytes; limit is {} bytes",
            size.max(data.len() as u64),
            max_bytes
        ));
    }
    Ok(String::from_utf8_lossy(&data).into_owned())
}

fn list_dir(path: &Path, max_bytes: usize) -> io::Result<String> {
    let mut names = Vec::new();
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let suffix = if kind.is_dir() { "/" } else { "" };
        names.push(format!("{}{}", entry.file_name().to_string_lossy(), suffix));
    }
    names.sort_unstable();
    Ok(cap_text(&names.join("\n"), max_bytes))
}

fn cap_text(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }

    let mut end = max_bytes;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n[truncated to {} bytes]", &text[..end], max_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn denies_exec_by_default() {
        let runner = ToolRunner::new(ToolPolicy {
            workspace: PathBuf::from("."),
            max_file_bytes: 64,
            max_output_bytes: 64,
            timeout: Duration::from_secs(1),
            allow_exec: false,
            allowed_exec: BTreeSet::new(),
            skill_exec: BTreeSet::new(),
        });

        let result = runner.run_step(&PlanStepKind::Exec {
            program: "true".to_owned(),
            args: Vec::new(),
        });

        assert!(!result.ok);
        assert!(result.output.contains("denied"));
    }

    #[test]
    fn read_only_runner_allows_inspection_and_denies_writes() {
        let dir = std::env::temp_dir().join(format!("minipaw-ro-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("a.txt"), "alpha\nbeta\n").unwrap();
        let runner = ToolRunner::new(ToolPolicy {
            workspace: dir.clone(),
            max_file_bytes: 1024,
            max_output_bytes: 1024,
            timeout: Duration::from_secs(5),
            allow_exec: true,
            allowed_exec: BTreeSet::new(),
            skill_exec: BTreeSet::new(),
        })
        .read_only();
        let exec = |program: &str, args: &[&str]| {
            runner.run_step(&PlanStepKind::Exec {
                program: program.to_owned(),
                args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            })
        };

        let list = runner.run_step(&PlanStepKind::ListDir(".".to_owned()));
        assert!(list.ok && list.output.contains("a.txt"));
        assert!(!runner.run_step(&PlanStepKind::ListDir("..".to_owned())).ok);
        assert!(!runner.run_step(&PlanStepKind::ReadFile(".".to_owned())).ok);
        assert!(
            runner
                .run_step(&PlanStepKind::ReadFile("a.txt".to_owned()))
                .ok
        );
        for (program, args) in [
            ("sh", &["-c", "echo x > b.txt"][..]),
            ("python3", &["-c", "print(1)"][..]),
            ("grep", &["beta", "a.txt"][..]),
            ("find", &["."][..]),
        ] {
            let result = exec(program, args);
            assert!(
                !result.ok && result.output.contains("read-only"),
                "{program}: {}",
                result.output
            );
        }
        assert!(!dir.join("b.txt").exists());
        assert!(dir.join("a.txt").exists());
        fs::remove_dir_all(dir).unwrap();
    }
}
