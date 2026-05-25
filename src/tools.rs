use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use crate::types::{PlanStepKind, ToolResult};

/// What the runner is about to do and what it would change. Passed to the
/// configured confirmer for operator approval before mutating files.
pub struct ConfirmRequest<'a> {
    pub kind: &'a str,
    pub path: &'a Path,
    pub diff: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmDecision {
    Allow,
    Deny,
}

/// Pluggable confirmation hook. The CLI wires this to a stdin prompt when
/// `MINIPAW_CONFIRM_WRITES=1` is set; tests and embedded users can supply
/// their own closures. `Arc<dyn Fn>` keeps `ToolPolicy` cheap to clone and
/// thread-safe.
pub type Confirmer = Arc<dyn Fn(&ConfirmRequest<'_>) -> ConfirmDecision + Send + Sync>;

#[derive(Clone)]
pub struct ToolPolicy {
    /// Runtime workspace (`~/.minipaw`). Kept on the policy so callers that
    /// need to resolve runtime files (skills, prompts) can reach it via the
    /// tool runner. Tool operations themselves never read from here.
    pub workspace: PathBuf,
    /// Target project directory. All file reads, directory listings, and
    /// command executions resolve relative paths against this root and run
    /// with this as their current working directory. Defaults to `workspace`
    /// when the caller has no separate project to point at.
    pub project_root: PathBuf,
    pub max_file_bytes: usize,
    pub max_output_bytes: usize,
    pub timeout: Duration,
    pub allow_exec: bool,
    /// Explicit user allowlist. Empty means allow all (when allow_exec=true).
    pub allowed_exec: BTreeSet<String>,
    /// Programs added by skills — always allowed, never affect the "empty=all" logic.
    pub skill_exec: BTreeSet<String>,
    /// When set, the runner calls this before applying `edit` / `write`. A
    /// `Deny` decision is reported back as a structured error so the LLM can
    /// re-plan. `None` skips the hook entirely (current behavior).
    pub confirmer: Option<Confirmer>,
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

#[derive(Clone)]
pub struct ToolRunner {
    policy: ToolPolicy,
}

impl ToolRunner {
    pub fn new(policy: ToolPolicy) -> Self {
        Self { policy }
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
            PlanStepKind::ReadFileRange { path, start, end } => {
                self.read_file_range(path, *start, *end)
            }
            PlanStepKind::ListDir(path) => self.list_dir(path),
            PlanStepKind::Grep {
                pattern,
                path,
                case_insensitive,
            } => self.grep(pattern, path, *case_insensitive),
            PlanStepKind::Find { name_pattern, path } => self.find(name_pattern, path),
            PlanStepKind::Exec { program, args } => self.exec(program, args),
            PlanStepKind::Edit { path, old, new, replace_all } => {
                self.edit_file(path, old, new, *replace_all)
            }
            PlanStepKind::Write { path, body, force } => self.write_file(path, body, *force),
        }
    }

    fn read_file(&self, requested: &str) -> ToolResult {
        let path = project_path(&self.policy.project_root, requested);
        let output = match read_limited(&path, self.policy.max_file_bytes) {
            Ok(text) => text,
            Err(err) => format!("read failed: {err}"),
        };
        ToolResult {
            name: "fs.read".to_owned(),
            ok: !output.starts_with("read failed:"),
            output,
        }
    }

    fn read_file_range(
        &self,
        requested: &str,
        start: Option<usize>,
        end: Option<usize>,
    ) -> ToolResult {
        let path = project_path(&self.policy.project_root, requested);
        let original = match fs::read_to_string(&path) {
            Ok(s) => s,
            Err(err) => {
                return ToolResult {
                    name: "fs.read".to_owned(),
                    ok: false,
                    output: format!("read failed: {err}"),
                };
            }
        };
        let lines: Vec<&str> = original.lines().collect();
        let total = lines.len();
        let lo = start.unwrap_or(1).max(1);
        let hi = end.unwrap_or(total).min(total);
        if lo > total {
            return ToolResult {
                name: "fs.read".to_owned(),
                ok: false,
                output: format!(
                    "read failed: start line {lo} is past end of file ({total} lines)"
                ),
            };
        }
        if lo > hi {
            return ToolResult {
                name: "fs.read".to_owned(),
                ok: false,
                output: format!("read failed: start line {lo} > end line {hi}"),
            };
        }
        // 1-indexed inclusive → 0-indexed half-open.
        let slice = &lines[(lo - 1)..hi];
        let mut output = slice.join("\n");
        if !output.is_empty() {
            output.push('\n');
        }
        // The same byte cap still applies to the slice; if the requested
        // window is itself oversized, truncate with a clear marker.
        if output.len() > self.policy.max_file_bytes {
            let cap = self.policy.max_file_bytes;
            let mut end_byte = cap;
            while end_byte > 0 && !output.is_char_boundary(end_byte) {
                end_byte -= 1;
            }
            output.truncate(end_byte);
            output.push_str(&format!(
                "\n[range {lo}:{hi} truncated to {cap} bytes; re-read a smaller range]\n"
            ));
        }
        // A leading header lets the model see which range it actually got
        // back — important when its requested range was clamped.
        let header = format!("[lines {lo}:{hi} of {total}]\n");
        ToolResult {
            name: "fs.read".to_owned(),
            ok: true,
            output: header + &output,
        }
    }

    fn list_dir(&self, requested: &str) -> ToolResult {
        let path = project_path(&self.policy.project_root, requested);
        let output = match list_dir(&path, self.policy.max_output_bytes) {
            Ok(text) => text,
            Err(err) => format!("list failed: {err}"),
        };
        ToolResult {
            name: "fs.list".to_owned(),
            ok: !output.starts_with("list failed:"),
            output,
        }
    }

    fn grep(&self, pattern: &str, requested: &str, case_insensitive: bool) -> ToolResult {
        if pattern.is_empty() {
            return ToolResult {
                name: "fs.grep".to_owned(),
                ok: false,
                output: "grep failed: empty pattern".to_owned(),
            };
        }
        let root = project_path(&self.policy.project_root, requested);
        let needle = if case_insensitive {
            pattern.to_lowercase()
        } else {
            pattern.to_owned()
        };
        let mut matches: Vec<String> = Vec::new();
        let mut files_seen = 0usize;
        let mut files_skipped_binary = 0usize;
        let mut paths: Vec<PathBuf> = Vec::new();
        collect_walk(&root, &mut paths, MAX_WALK_FILES);
        for path in paths {
            files_seen += 1;
            if matches.len() >= MAX_GREP_MATCHES {
                break;
            }
            // Quick binary heuristic: scan first 1 KB for a NUL byte.
            let bytes = match fs::read(&path) {
                Ok(b) => b,
                Err(_) => continue,
            };
            let head_end = bytes.len().min(1024);
            if bytes[..head_end].contains(&0u8) {
                files_skipped_binary += 1;
                continue;
            }
            let Ok(text) = std::str::from_utf8(&bytes) else {
                files_skipped_binary += 1;
                continue;
            };
            let rel = path
                .strip_prefix(&self.policy.project_root)
                .unwrap_or(&path)
                .display()
                .to_string();
            for (idx, line) in text.lines().enumerate() {
                if matches.len() >= MAX_GREP_MATCHES {
                    break;
                }
                let hit = if case_insensitive {
                    line.to_lowercase().contains(&needle)
                } else {
                    line.contains(&needle)
                };
                if hit {
                    let mut display_line = line.to_owned();
                    if display_line.len() > MAX_GREP_LINE_BYTES {
                        let mut end = MAX_GREP_LINE_BYTES;
                        while end > 0 && !display_line.is_char_boundary(end) {
                            end -= 1;
                        }
                        display_line.truncate(end);
                        display_line.push('…');
                    }
                    matches.push(format!("{rel}:{}:{}", idx + 1, display_line));
                }
            }
        }
        if matches.is_empty() {
            return ToolResult {
                name: "fs.grep".to_owned(),
                ok: true,
                output: format!(
                    "no matches for {pattern:?} (scanned {files_seen} file{}, skipped {files_skipped_binary} non-text)",
                    if files_seen == 1 { "" } else { "s" }
                ),
            };
        }
        let truncated = matches.len() >= MAX_GREP_MATCHES;
        let mut output = matches.join("\n");
        if truncated {
            output.push_str(&format!(
                "\n[truncated at {MAX_GREP_MATCHES} matches; narrow the pattern or path]"
            ));
        }
        output = cap_text(&output, self.policy.max_output_bytes);
        ToolResult {
            name: "fs.grep".to_owned(),
            ok: true,
            output,
        }
    }

    fn find(&self, name_pattern: &str, requested: &str) -> ToolResult {
        if name_pattern.is_empty() {
            return ToolResult {
                name: "fs.find".to_owned(),
                ok: false,
                output: "find failed: empty name pattern".to_owned(),
            };
        }
        let root = project_path(&self.policy.project_root, requested);
        let mut paths: Vec<PathBuf> = Vec::new();
        collect_walk(&root, &mut paths, MAX_WALK_FILES);
        let mut hits: Vec<String> = Vec::new();
        for path in &paths {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if glob_match(name_pattern, name) {
                let rel = path
                    .strip_prefix(&self.policy.project_root)
                    .unwrap_or(path)
                    .display()
                    .to_string();
                hits.push(rel);
                if hits.len() >= MAX_FIND_HITS {
                    break;
                }
            }
        }
        if hits.is_empty() {
            return ToolResult {
                name: "fs.find".to_owned(),
                ok: true,
                output: format!(
                    "no files match {name_pattern:?} (scanned {} entries)",
                    paths.len()
                ),
            };
        }
        let truncated = hits.len() >= MAX_FIND_HITS;
        let mut output = hits.join("\n");
        if truncated {
            output.push_str(&format!(
                "\n[truncated at {MAX_FIND_HITS} matches; narrow the pattern or path]"
            ));
        }
        output = cap_text(&output, self.policy.max_output_bytes);
        ToolResult {
            name: "fs.find".to_owned(),
            ok: true,
            output,
        }
    }

    fn edit_file(&self, requested: &str, old: &str, new: &str, replace_all: bool) -> ToolResult {
        // Gated by the same master switch as exec — operators who turned off
        // mutations should not have file edits applied either.
        if !self.policy.allow_exec {
            return ToolResult {
                name: "fs.edit".to_owned(),
                ok: false,
                output: "edit denied: allow_exec is off".to_owned(),
            };
        }
        if old.is_empty() {
            return ToolResult {
                name: "fs.edit".to_owned(),
                ok: false,
                output: "edit failed: old text is empty (would match everywhere)".to_owned(),
            };
        }
        let path = project_path(&self.policy.project_root, requested);
        let original = match fs::read_to_string(&path) {
            Ok(s) => s,
            Err(err) => {
                return ToolResult {
                    name: "fs.edit".to_owned(),
                    ok: false,
                    output: format!("edit failed: cannot read {}: {err}", path.display()),
                };
            }
        };
        let count = count_occurrences(&original, old);
        if count == 0 {
            return ToolResult {
                name: "fs.edit".to_owned(),
                ok: false,
                output: "edit failed: old text not found".to_owned(),
            };
        }
        if count > 1 && !replace_all {
            return ToolResult {
                name: "fs.edit".to_owned(),
                ok: false,
                output: format!(
                    "edit failed: old text matches {count} times — add --all to replace every occurrence or extend the old text with more surrounding context until it is unique"
                ),
            };
        }
        let updated = if replace_all {
            original.replace(old, new)
        } else {
            original.replacen(old, new, 1)
        };
        if updated.len() > self.policy.max_file_bytes {
            return ToolResult {
                name: "fs.edit".to_owned(),
                ok: false,
                output: format!(
                    "edit failed: result would be {} bytes; limit is {} bytes",
                    updated.len(),
                    self.policy.max_file_bytes
                ),
            };
        }
        if let Some(confirmer) = &self.policy.confirmer {
            let diff = format_edit_diff(&path, old, new, count, replace_all);
            let request = ConfirmRequest {
                kind: "edit",
                path: &path,
                diff,
            };
            if confirmer(&request) == ConfirmDecision::Deny {
                return ToolResult {
                    name: "fs.edit".to_owned(),
                    ok: false,
                    output: format!(
                        "edit denied by operator: {}. The file was not modified.",
                        path.display()
                    ),
                };
            }
        }
        match atomic_write(&path, updated.as_bytes()) {
            Ok(()) => ToolResult {
                name: "fs.edit".to_owned(),
                ok: true,
                output: format!(
                    "edited {} ({} occurrence{} replaced)",
                    path.display(),
                    count,
                    if count == 1 { "" } else { "s" }
                ),
            },
            Err(err) => ToolResult {
                name: "fs.edit".to_owned(),
                ok: false,
                output: format!("edit failed: write {}: {err}", path.display()),
            },
        }
    }

    fn write_file(&self, requested: &str, body: &str, force: bool) -> ToolResult {
        if !self.policy.allow_exec {
            return ToolResult {
                name: "fs.write".to_owned(),
                ok: false,
                output: "write denied: allow_exec is off".to_owned(),
            };
        }
        if body.len() > self.policy.max_file_bytes {
            return ToolResult {
                name: "fs.write".to_owned(),
                ok: false,
                output: format!(
                    "write failed: body is {} bytes; limit is {} bytes",
                    body.len(),
                    self.policy.max_file_bytes
                ),
            };
        }
        let path = project_path(&self.policy.project_root, requested);
        if path.exists() && !force {
            return ToolResult {
                name: "fs.write".to_owned(),
                ok: false,
                output: format!(
                    "write failed: {} already exists. Use --force to overwrite, or `edit` to modify the existing file",
                    path.display()
                ),
            };
        }
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                if let Err(err) = fs::create_dir_all(parent) {
                    return ToolResult {
                        name: "fs.write".to_owned(),
                        ok: false,
                        output: format!(
                            "write failed: cannot create parent {}: {err}",
                            parent.display()
                        ),
                    };
                }
            }
        }
        if let Some(confirmer) = &self.policy.confirmer {
            let diff = format_write_diff(&path, body, force && path.exists());
            let request = ConfirmRequest {
                kind: "write",
                path: &path,
                diff,
            };
            if confirmer(&request) == ConfirmDecision::Deny {
                return ToolResult {
                    name: "fs.write".to_owned(),
                    ok: false,
                    output: format!(
                        "write denied by operator: {}. No file was created.",
                        path.display()
                    ),
                };
            }
        }
        match atomic_write(&path, body.as_bytes()) {
            Ok(()) => ToolResult {
                name: "fs.write".to_owned(),
                ok: true,
                output: format!(
                    "wrote {} ({} byte{})",
                    path.display(),
                    body.len(),
                    if body.len() == 1 { "" } else { "s" }
                ),
            },
            Err(err) => ToolResult {
                name: "fs.write".to_owned(),
                ok: false,
                output: format!("write failed: {}: {err}", path.display()),
            },
        }
    }

    fn exec(&self, program: &str, args: &[String]) -> ToolResult {
        if !self.policy.allows_program(program) {
            return ToolResult {
                name: "exec.run".to_owned(),
                ok: false,
                output: format!("exec denied: {program} is not allowlisted"),
            };
        }

        let mut child = match Command::new(program)
            .args(args)
            .current_dir(&self.policy.project_root)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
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

/// Caps for the grep/find tools so a single query can't run away on a huge
/// tree. Tuned to be useful for source repos (tens of thousands of lines) but
/// cheap to evaluate.
const MAX_WALK_FILES: usize = 5_000;
const MAX_GREP_MATCHES: usize = 200;
const MAX_GREP_LINE_BYTES: usize = 240;
const MAX_FIND_HITS: usize = 500;

/// Directory basenames that grep/find skip unconditionally — generated
/// artifacts, VCS metadata, virtualenvs, etc. Adding noise is the main way
/// these tools become useless on real repos, so be aggressive about
/// ignoring it.
const SKIP_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    ".venv",
    "__pycache__",
    ".mypy_cache",
    ".pytest_cache",
    "dist",
    "build",
];

/// Walk `root` recursively (files only) and append paths to `out`, in stable
/// sorted order at each directory level. Skips `SKIP_DIRS` and stops once
/// `out` reaches `cap`.
fn collect_walk(root: &Path, out: &mut Vec<PathBuf>, cap: usize) {
    if out.len() >= cap {
        return;
    }
    if root.is_file() {
        out.push(root.to_path_buf());
        return;
    }
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut files: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_symlink() {
            // Skip symlinks to avoid loops and accidental escapes.
            continue;
        }
        if kind.is_dir() {
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("");
            if SKIP_DIRS.contains(&name) {
                continue;
            }
            dirs.push(path);
        } else if kind.is_file() {
            files.push(path);
        }
    }
    files.sort();
    dirs.sort();
    for f in files {
        if out.len() >= cap {
            return;
        }
        out.push(f);
    }
    for d in dirs {
        if out.len() >= cap {
            return;
        }
        collect_walk(&d, out, cap);
    }
}

/// Glob match supporting `*` (any run of chars including empty) and `?` (one
/// char). Match is anchored — pattern must match the whole name. No `**`,
/// no character classes, no escaping. Sufficient for `*.rs`, `foo_*.md`,
/// `Cargo.???`, etc.
fn glob_match(pattern: &str, name: &str) -> bool {
    glob_match_inner(pattern.as_bytes(), name.as_bytes())
}

fn glob_match_inner(pat: &[u8], name: &[u8]) -> bool {
    let mut pi = 0usize;
    let mut ni = 0usize;
    let mut star_pi: Option<usize> = None;
    let mut star_ni = 0usize;
    while ni < name.len() {
        if pi < pat.len() && (pat[pi] == b'?' || pat[pi] == name[ni]) {
            pi += 1;
            ni += 1;
        } else if pi < pat.len() && pat[pi] == b'*' {
            star_pi = Some(pi);
            star_ni = ni;
            pi += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ni += 1;
            ni = star_ni;
        } else {
            return false;
        }
    }
    while pi < pat.len() && pat[pi] == b'*' {
        pi += 1;
    }
    pi == pat.len()
}

fn project_path(project_root: &Path, requested: &str) -> PathBuf {
    let path = Path::new(requested);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        project_root.join(path)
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

/// Build a compact, human-readable diff for an `edit` confirmation prompt.
/// Not a unified-diff parser-output format — the line prefixes match `diff`'s
/// `-`/`+` so the operator can read it at a glance. Each side is shown with
/// per-line prefixes; long lines are truncated.
fn format_edit_diff(path: &Path, old: &str, new: &str, count: usize, replace_all: bool) -> String {
    let mut out = String::new();
    out.push_str(&format!("--- {}\n", path.display()));
    out.push_str(&format!("+++ {}\n", path.display()));
    let scope = if replace_all && count > 1 {
        format!(" (all {count} occurrences)")
    } else if count > 1 {
        format!(" (occurrence 1 of {count})")
    } else {
        String::new()
    };
    out.push_str(&format!("@@ edit{scope} @@\n"));
    for line in old.lines() {
        out.push_str("- ");
        out.push_str(&truncate_for_diff(line));
        out.push('\n');
    }
    for line in new.lines() {
        out.push_str("+ ");
        out.push_str(&truncate_for_diff(line));
        out.push('\n');
    }
    out
}

/// Build a confirmation diff for a `write`. New files show the full body
/// prefixed with `+`; overwrites note that the existing file will be
/// clobbered.
fn format_write_diff(path: &Path, body: &str, overwriting: bool) -> String {
    let mut out = String::new();
    if overwriting {
        out.push_str(&format!("--- {} (will be overwritten)\n", path.display()));
        out.push_str(&format!("+++ {}\n", path.display()));
    } else {
        out.push_str(&format!("+++ {} (new file)\n", path.display()));
    }
    out.push_str(&format!("@@ write @@\n"));
    for line in body.lines() {
        out.push_str("+ ");
        out.push_str(&truncate_for_diff(line));
        out.push('\n');
    }
    out
}

fn truncate_for_diff(line: &str) -> String {
    const MAX: usize = 240;
    if line.len() <= MAX {
        return line.to_owned();
    }
    let mut end = MAX;
    while end > 0 && !line.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &line[..end])
}

fn count_occurrences(haystack: &str, needle: &str) -> usize {
    if needle.is_empty() {
        return 0;
    }
    let mut count = 0;
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(needle) {
        count += 1;
        start += pos + needle.len();
    }
    count
}

/// Write `bytes` to `path` durably enough: stage in a sibling tempfile in the
/// same directory, then rename into place. Rename on POSIX is atomic when the
/// source and destination are on the same filesystem (guaranteed here because
/// they're in the same directory).
fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path.parent().unwrap_or(Path::new("."));
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "out".to_owned());
    let tmp = parent.join(format!(".{}.minipaw-edit.{}.tmp", file_name, std::process::id()));
    fs::write(&tmp, bytes)?;
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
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

    fn edit_runner(workspace: PathBuf) -> ToolRunner {
        ToolRunner::new(ToolPolicy {
            workspace: workspace.clone(),
            project_root: workspace,
            max_file_bytes: 64 * 1024,
            max_output_bytes: 64 * 1024,
            timeout: Duration::from_secs(1),
            allow_exec: true,
            allowed_exec: BTreeSet::new(),
            skill_exec: BTreeSet::new(),
            confirmer: None,
        })
    }

    fn temp_workspace(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "minipaw-edit-{}-{}-{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn edit_replaces_single_occurrence_atomically() {
        let dir = temp_workspace("single");
        let path = dir.join("hello.txt");
        fs::write(&path, "hello world\n").unwrap();

        let runner = edit_runner(dir.clone());
        let result = runner.run_step(&PlanStepKind::Edit {
            path: "hello.txt".to_owned(),
            old: "world".to_owned(),
            new: "friend".to_owned(),
            replace_all: false,
        });

        assert!(result.ok, "expected success, got: {}", result.output);
        assert_eq!(fs::read_to_string(&path).unwrap(), "hello friend\n");
        // No tempfile leftover.
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".minipaw-edit."))
            .collect();
        assert!(leftovers.is_empty(), "tempfile leaked: {leftovers:?}");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn edit_refuses_when_old_text_missing() {
        let dir = temp_workspace("missing");
        let path = dir.join("x.txt");
        fs::write(&path, "abc\n").unwrap();

        let runner = edit_runner(dir.clone());
        let result = runner.run_step(&PlanStepKind::Edit {
            path: "x.txt".to_owned(),
            old: "not-there".to_owned(),
            new: "z".to_owned(),
            replace_all: false,
        });

        assert!(!result.ok);
        assert!(result.output.contains("not found"));
        assert_eq!(fs::read_to_string(&path).unwrap(), "abc\n");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn edit_refuses_when_old_text_matches_multiple_times_without_all_flag() {
        let dir = temp_workspace("multi");
        let path = dir.join("x.txt");
        fs::write(&path, "foo foo foo\n").unwrap();

        let runner = edit_runner(dir.clone());
        let result = runner.run_step(&PlanStepKind::Edit {
            path: "x.txt".to_owned(),
            old: "foo".to_owned(),
            new: "bar".to_owned(),
            replace_all: false,
        });

        assert!(!result.ok);
        assert!(result.output.contains("matches 3"), "got: {}", result.output);
        assert_eq!(fs::read_to_string(&path).unwrap(), "foo foo foo\n");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn edit_replaces_all_occurrences_when_flag_set() {
        let dir = temp_workspace("all");
        let path = dir.join("x.txt");
        fs::write(&path, "foo foo foo\n").unwrap();

        let runner = edit_runner(dir.clone());
        let result = runner.run_step(&PlanStepKind::Edit {
            path: "x.txt".to_owned(),
            old: "foo".to_owned(),
            new: "bar".to_owned(),
            replace_all: true,
        });

        assert!(result.ok, "got: {}", result.output);
        assert_eq!(fs::read_to_string(&path).unwrap(), "bar bar bar\n");
        assert!(result.output.contains("3 occurrences"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn edit_denied_when_allow_exec_is_off() {
        let dir = temp_workspace("off");
        let path = dir.join("x.txt");
        fs::write(&path, "hi\n").unwrap();

        let runner = ToolRunner::new(ToolPolicy {
            workspace: dir.clone(),
            project_root: dir.clone(),
            max_file_bytes: 1024,
            max_output_bytes: 1024,
            timeout: Duration::from_secs(1),
            allow_exec: false,
            allowed_exec: BTreeSet::new(),
            skill_exec: BTreeSet::new(),
            confirmer: None,
        });
        let result = runner.run_step(&PlanStepKind::Edit {
            path: "x.txt".to_owned(),
            old: "hi".to_owned(),
            new: "bye".to_owned(),
            replace_all: false,
        });
        assert!(!result.ok);
        assert!(result.output.contains("denied"));
        assert_eq!(fs::read_to_string(&path).unwrap(), "hi\n");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn edit_rejects_empty_old_string() {
        let dir = temp_workspace("empty");
        let path = dir.join("x.txt");
        fs::write(&path, "stuff\n").unwrap();

        let runner = edit_runner(dir.clone());
        let result = runner.run_step(&PlanStepKind::Edit {
            path: "x.txt".to_owned(),
            old: "".to_owned(),
            new: "anything".to_owned(),
            replace_all: false,
        });
        assert!(!result.ok);
        assert!(result.output.contains("empty"));
        assert_eq!(fs::read_to_string(&path).unwrap(), "stuff\n");
        let _ = fs::remove_dir_all(&dir);
    }

    fn runner_with_confirmer(workspace: PathBuf, confirmer: Confirmer) -> ToolRunner {
        ToolRunner::new(ToolPolicy {
            workspace: workspace.clone(),
            project_root: workspace,
            max_file_bytes: 64 * 1024,
            max_output_bytes: 64 * 1024,
            timeout: Duration::from_secs(1),
            allow_exec: true,
            allowed_exec: BTreeSet::new(),
            skill_exec: BTreeSet::new(),
            confirmer: Some(confirmer),
        })
    }

    fn deny_all_confirm(_req: &ConfirmRequest<'_>) -> ConfirmDecision {
        ConfirmDecision::Deny
    }

    fn allow_all_confirm(_req: &ConfirmRequest<'_>) -> ConfirmDecision {
        ConfirmDecision::Allow
    }

    #[test]
    fn edit_with_deny_confirmer_leaves_file_unchanged() {
        let dir = temp_workspace("confirm-deny-edit");
        let path = dir.join("x.txt");
        fs::write(&path, "before\n").unwrap();

        let runner = runner_with_confirmer(dir.clone(), Arc::new(deny_all_confirm));
        let result = runner.run_step(&PlanStepKind::Edit {
            path: "x.txt".to_owned(),
            old: "before".to_owned(),
            new: "after".to_owned(),
            replace_all: false,
        });

        assert!(!result.ok);
        assert!(result.output.contains("denied"));
        assert_eq!(fs::read_to_string(&path).unwrap(), "before\n");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn edit_with_allow_confirmer_applies_normally() {
        let dir = temp_workspace("confirm-allow-edit");
        let path = dir.join("x.txt");
        fs::write(&path, "before\n").unwrap();

        let runner = runner_with_confirmer(dir.clone(), Arc::new(allow_all_confirm));
        let result = runner.run_step(&PlanStepKind::Edit {
            path: "x.txt".to_owned(),
            old: "before".to_owned(),
            new: "after".to_owned(),
            replace_all: false,
        });

        assert!(result.ok);
        assert_eq!(fs::read_to_string(&path).unwrap(), "after\n");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_with_deny_confirmer_does_not_create_file() {
        let dir = temp_workspace("confirm-deny-write");
        let runner = runner_with_confirmer(dir.clone(), Arc::new(deny_all_confirm));

        let result = runner.run_step(&PlanStepKind::Write {
            path: "new.txt".to_owned(),
            body: "anything".to_owned(),
            force: false,
        });
        assert!(!result.ok);
        assert!(result.output.contains("denied"));
        assert!(!dir.join("new.txt").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn confirmer_sees_request_metadata() {
        // Capture the request passed in so we can assert the runner builds
        // it with the right kind, path, and a non-empty diff. Use shared
        // state via Arc<Mutex<>> — function pointers can't capture, so we
        // pay for a small closure here.
        let dir = temp_workspace("confirm-spy");
        let path = dir.join("x.txt");
        fs::write(&path, "before\n").unwrap();

        let captured: Arc<std::sync::Mutex<Option<(String, PathBuf, String)>>> =
            Arc::new(std::sync::Mutex::new(None));
        let captured_for_fn = captured.clone();
        let confirmer: Confirmer = Arc::new(move |req: &ConfirmRequest<'_>| {
            *captured_for_fn.lock().unwrap() = Some((
                req.kind.to_owned(),
                req.path.to_path_buf(),
                req.diff.clone(),
            ));
            ConfirmDecision::Allow
        });

        let runner = runner_with_confirmer(dir.clone(), confirmer);
        runner.run_step(&PlanStepKind::Edit {
            path: "x.txt".to_owned(),
            old: "before".to_owned(),
            new: "after".to_owned(),
            replace_all: false,
        });

        let snap = captured.lock().unwrap().clone().expect("confirmer never called");
        assert_eq!(snap.0, "edit");
        assert_eq!(snap.1, path);
        assert!(snap.2.contains("- before"));
        assert!(snap.2.contains("+ after"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn glob_match_handles_basic_wildcards() {
        assert!(glob_match("*.rs", "foo.rs"));
        assert!(!glob_match("*.rs", "foo.txt"));
        assert!(glob_match("foo_*", "foo_bar"));
        assert!(!glob_match("foo_*", "bar_foo"));
        assert!(glob_match("?at", "cat"));
        assert!(!glob_match("?at", "cats"));
        assert!(glob_match("*", ""));
        assert!(glob_match("*", "anything"));
        assert!(glob_match("a*b*c", "abc"));
        assert!(glob_match("a*b*c", "axxxbxxxc"));
        assert!(!glob_match("a*b*c", "abcd"));
    }

    #[test]
    fn grep_returns_path_line_text_format() {
        let dir = temp_workspace("grep");
        fs::write(dir.join("a.rs"), "fn one() {}\nfn two() {}\n").unwrap();
        fs::write(dir.join("b.rs"), "fn two() {}\nfn three() {}\n").unwrap();
        let runner = edit_runner(dir.clone());

        let result = runner.run_step(&PlanStepKind::Grep {
            pattern: "two".to_owned(),
            path: ".".to_owned(),
            case_insensitive: false,
        });
        assert!(result.ok, "got: {}", result.output);
        // Both files have a match for "two"; both should appear.
        assert!(result.output.contains("a.rs:2:fn two()"));
        assert!(result.output.contains("b.rs:1:fn two()"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn grep_skips_known_noise_directories() {
        let dir = temp_workspace("grep-skip");
        fs::create_dir_all(dir.join("target/debug")).unwrap();
        fs::create_dir_all(dir.join(".git")).unwrap();
        fs::write(dir.join("target/debug/junk.txt"), "FOUND\n").unwrap();
        fs::write(dir.join(".git/config"), "FOUND\n").unwrap();
        fs::write(dir.join("real.rs"), "FOUND\n").unwrap();

        let runner = edit_runner(dir.clone());
        let result = runner.run_step(&PlanStepKind::Grep {
            pattern: "FOUND".to_owned(),
            path: ".".to_owned(),
            case_insensitive: false,
        });
        assert!(result.ok);
        assert!(result.output.contains("real.rs"));
        assert!(!result.output.contains("target/debug/junk.txt"));
        assert!(!result.output.contains(".git/config"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn grep_ignore_case_finds_mixed_case() {
        let dir = temp_workspace("grep-ci");
        fs::write(dir.join("a.txt"), "Hello World\nhello world\n").unwrap();
        let runner = edit_runner(dir.clone());

        let result = runner.run_step(&PlanStepKind::Grep {
            pattern: "HELLO".to_owned(),
            path: ".".to_owned(),
            case_insensitive: true,
        });
        assert!(result.ok);
        assert!(result.output.contains("a.txt:1:Hello World"));
        assert!(result.output.contains("a.txt:2:hello world"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn grep_reports_no_matches_distinctly_from_failure() {
        let dir = temp_workspace("grep-none");
        fs::write(dir.join("a.txt"), "nothing useful\n").unwrap();
        let runner = edit_runner(dir.clone());

        let result = runner.run_step(&PlanStepKind::Grep {
            pattern: "definitely-not-here".to_owned(),
            path: ".".to_owned(),
            case_insensitive: false,
        });
        // No matches is OK (not an error); the output line says so.
        assert!(result.ok);
        assert!(result.output.contains("no matches"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn grep_skips_binary_files() {
        let dir = temp_workspace("grep-binary");
        // File with a NUL in the first 1KB is treated as binary.
        let mut binary_bytes: Vec<u8> = b"some prefix".to_vec();
        binary_bytes.push(0);
        binary_bytes.extend_from_slice(b"FOUND");
        fs::write(dir.join("blob.bin"), &binary_bytes).unwrap();
        fs::write(dir.join("text.txt"), "FOUND\n").unwrap();
        let runner = edit_runner(dir.clone());

        let result = runner.run_step(&PlanStepKind::Grep {
            pattern: "FOUND".to_owned(),
            path: ".".to_owned(),
            case_insensitive: false,
        });
        assert!(result.ok);
        assert!(result.output.contains("text.txt"));
        assert!(!result.output.contains("blob.bin"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn find_matches_glob_recursively() {
        let dir = temp_workspace("find");
        fs::create_dir_all(dir.join("src/foo")).unwrap();
        fs::write(dir.join("a.rs"), "").unwrap();
        fs::write(dir.join("b.txt"), "").unwrap();
        fs::write(dir.join("src/c.rs"), "").unwrap();
        fs::write(dir.join("src/foo/d.rs"), "").unwrap();
        let runner = edit_runner(dir.clone());

        let result = runner.run_step(&PlanStepKind::Find {
            name_pattern: "*.rs".to_owned(),
            path: ".".to_owned(),
        });
        assert!(result.ok, "got: {}", result.output);
        assert!(result.output.contains("a.rs"));
        assert!(result.output.contains("src/c.rs"));
        assert!(result.output.contains("src/foo/d.rs"));
        assert!(!result.output.contains("b.txt"));
        let _ = fs::remove_dir_all(&dir);
    }

    fn write_sample(dir: &Path, name: &str, content: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, content).unwrap();
        path
    }

    #[test]
    fn read_range_returns_only_requested_lines() {
        let dir = temp_workspace("range");
        write_sample(&dir, "x.txt", "alpha\nbeta\ngamma\ndelta\nepsilon\n");
        let runner = edit_runner(dir.clone());

        let result = runner.run_step(&PlanStepKind::ReadFileRange {
            path: "x.txt".to_owned(),
            start: Some(2),
            end: Some(4),
        });
        assert!(result.ok, "got: {}", result.output);
        // Header should advertise the range.
        assert!(result.output.starts_with("[lines 2:4 of 5]"));
        assert!(result.output.contains("beta"));
        assert!(result.output.contains("gamma"));
        assert!(result.output.contains("delta"));
        assert!(!result.output.contains("alpha"));
        assert!(!result.output.contains("epsilon"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_range_open_start_starts_at_first_line() {
        let dir = temp_workspace("range-open-start");
        write_sample(&dir, "x.txt", "one\ntwo\nthree\n");
        let runner = edit_runner(dir.clone());

        let result = runner.run_step(&PlanStepKind::ReadFileRange {
            path: "x.txt".to_owned(),
            start: None,
            end: Some(2),
        });
        assert!(result.ok);
        assert!(result.output.contains("one"));
        assert!(result.output.contains("two"));
        assert!(!result.output.contains("three"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_range_open_end_runs_to_eof() {
        let dir = temp_workspace("range-open-end");
        write_sample(&dir, "x.txt", "one\ntwo\nthree\nfour\n");
        let runner = edit_runner(dir.clone());

        let result = runner.run_step(&PlanStepKind::ReadFileRange {
            path: "x.txt".to_owned(),
            start: Some(3),
            end: None,
        });
        assert!(result.ok);
        assert!(result.output.contains("three"));
        assert!(result.output.contains("four"));
        assert!(!result.output.contains("two"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_range_clamps_end_past_eof() {
        let dir = temp_workspace("range-past-eof");
        write_sample(&dir, "x.txt", "a\nb\nc\n");
        let runner = edit_runner(dir.clone());

        let result = runner.run_step(&PlanStepKind::ReadFileRange {
            path: "x.txt".to_owned(),
            start: Some(2),
            end: Some(999),
        });
        assert!(result.ok);
        // Header should reflect the clamped range, so the model knows we
        // didn't actually return 999 lines.
        assert!(result.output.starts_with("[lines 2:3 of 3]"), "got: {}", result.output);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_range_rejects_start_past_eof() {
        let dir = temp_workspace("range-past-start");
        write_sample(&dir, "x.txt", "only\n");
        let runner = edit_runner(dir.clone());

        let result = runner.run_step(&PlanStepKind::ReadFileRange {
            path: "x.txt".to_owned(),
            start: Some(100),
            end: Some(200),
        });
        assert!(!result.ok);
        assert!(result.output.contains("past end"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_creates_new_file() {
        let dir = temp_workspace("write-new");
        let runner = edit_runner(dir.clone());

        let result = runner.run_step(&PlanStepKind::Write {
            path: "fresh.rs".to_owned(),
            body: "fn main() {}\n".to_owned(),
            force: false,
        });
        assert!(result.ok, "got: {}", result.output);
        assert_eq!(fs::read_to_string(dir.join("fresh.rs")).unwrap(), "fn main() {}\n");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_refuses_existing_file_without_force() {
        let dir = temp_workspace("write-exists");
        let path = dir.join("there.txt");
        fs::write(&path, "original").unwrap();

        let runner = edit_runner(dir.clone());
        let result = runner.run_step(&PlanStepKind::Write {
            path: "there.txt".to_owned(),
            body: "different".to_owned(),
            force: false,
        });
        assert!(!result.ok);
        assert!(result.output.contains("already exists"));
        // Original content preserved.
        assert_eq!(fs::read_to_string(&path).unwrap(), "original");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_overwrites_existing_with_force() {
        let dir = temp_workspace("write-force");
        let path = dir.join("there.txt");
        fs::write(&path, "original").unwrap();

        let runner = edit_runner(dir.clone());
        let result = runner.run_step(&PlanStepKind::Write {
            path: "there.txt".to_owned(),
            body: "different".to_owned(),
            force: true,
        });
        assert!(result.ok, "got: {}", result.output);
        assert_eq!(fs::read_to_string(&path).unwrap(), "different");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_creates_parent_directories() {
        let dir = temp_workspace("write-mkdir");
        let runner = edit_runner(dir.clone());

        let result = runner.run_step(&PlanStepKind::Write {
            path: "sub/dir/new.rs".to_owned(),
            body: "// nested\n".to_owned(),
            force: false,
        });
        assert!(result.ok, "got: {}", result.output);
        assert!(dir.join("sub/dir/new.rs").is_file());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_denied_when_allow_exec_is_off() {
        let dir = temp_workspace("write-off");
        let runner = ToolRunner::new(ToolPolicy {
            workspace: dir.clone(),
            project_root: dir.clone(),
            max_file_bytes: 1024,
            max_output_bytes: 1024,
            timeout: Duration::from_secs(1),
            allow_exec: false,
            allowed_exec: BTreeSet::new(),
            skill_exec: BTreeSet::new(),
            confirmer: None,
        });
        let result = runner.run_step(&PlanStepKind::Write {
            path: "x.txt".to_owned(),
            body: "anything".to_owned(),
            force: false,
        });
        assert!(!result.ok);
        assert!(result.output.contains("denied"));
        assert!(!dir.join("x.txt").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn denies_exec_by_default() {
        let runner = ToolRunner::new(ToolPolicy {
            workspace: PathBuf::from("."),
            project_root: PathBuf::from("."),
            max_file_bytes: 64,
            max_output_bytes: 64,
            timeout: Duration::from_secs(1),
            allow_exec: false,
            allowed_exec: BTreeSet::new(),
            skill_exec: BTreeSet::new(),
            confirmer: None,
        });

        let result = runner.run_step(&PlanStepKind::Exec {
            program: "true".to_owned(),
            args: Vec::new(),
        });

        assert!(!result.ok);
        assert!(result.output.contains("denied"));
    }
}
