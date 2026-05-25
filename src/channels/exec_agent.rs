use crate::channels::AgentHandler;
use crate::tools::{ToolPolicy, ToolRunner};
use crate::types::PlanStepKind;

pub struct ExecAgent {
    runner: ToolRunner,
}

impl ExecAgent {
    pub fn new(policy: ToolPolicy) -> Self {
        Self {
            runner: ToolRunner::new(policy),
        }
    }
}

impl AgentHandler for ExecAgent {
    fn name(&self) -> &str {
        "exec"
    }

    fn execute(&self, command: &str) -> Result<String, String> {
        let step = parse_exec_command(command);
        let result = self.runner.run_step(&step);
        if result.ok {
            Ok(result.output)
        } else {
            Err(result.output)
        }
    }
}

fn parse_exec_command(command: &str) -> PlanStepKind {
    // The `edit` and `write` verbs are parsed BEFORE the shell-metachar check
    // because their bodies may contain `<`, `>`, `|`, etc. that would
    // otherwise dispatch to `sh -c`. The bodies live in <<<TAG ... TAG
    // heredoc blocks following the verb line.
    if let Some(step) = try_parse_edit(command) {
        return step;
    }
    if let Some(step) = try_parse_write(command) {
        return step;
    }
    let trimmed = command.trim();
    if has_shell_metachar(trimmed) {
        return PlanStepKind::Exec {
            program: "sh".to_owned(),
            args: vec!["-c".to_owned(), trimmed.to_owned()],
        };
    }
    let parts = shell_split(trimmed);
    let mut iter = parts.iter().map(String::as_str);
    let Some(verb) = iter.next() else {
        return PlanStepKind::Answer("(empty command)".to_owned());
    };
    match verb {
        "read" | "cat" => {
            // Pull out `--lines A:B` (or `--lines=A:B`) if present; remaining
            // non-option tokens form the path. The colon form supports `A:B`,
            // `A:` (start through end of file), and `:B` (start of file through
            // line B). Unrecognized -flags are dropped as before.
            let mut range: Option<(Option<usize>, Option<usize>)> = None;
            let mut range_parse_err: Option<String> = None;
            let mut path_parts: Vec<String> = Vec::new();
            let mut pending_lines = false;
            for token in iter {
                if pending_lines {
                    match parse_lines_arg(token) {
                        Ok(r) => range = Some(r),
                        Err(err) => range_parse_err = Some(err),
                    }
                    pending_lines = false;
                    continue;
                }
                if token == "--lines" {
                    pending_lines = true;
                    continue;
                }
                if let Some(value) = token.strip_prefix("--lines=") {
                    match parse_lines_arg(value) {
                        Ok(r) => range = Some(r),
                        Err(err) => range_parse_err = Some(err),
                    }
                    continue;
                }
                if token.starts_with('-') {
                    continue;
                }
                path_parts.push(token.to_owned());
            }
            if pending_lines {
                return PlanStepKind::Answer(
                    "read --lines requires an argument like A:B".to_owned(),
                );
            }
            if let Some(err) = range_parse_err {
                return PlanStepKind::Answer(err);
            }
            let path = path_parts.join(" ");
            if path.is_empty() {
                return PlanStepKind::Answer("read requires a path".to_owned());
            }
            match range {
                Some((start, end)) => PlanStepKind::ReadFileRange { path, start, end },
                None => PlanStepKind::ReadFile(path),
            }
        }
        "grep" => {
            // Parse: grep [-i|--ignore-case] <pattern> [<path>]
            // Pattern must be the first non-flag positional. If a second
            // positional follows, it's the path; otherwise default to ".".
            let mut case_insensitive = false;
            let mut positionals: Vec<String> = Vec::new();
            for token in iter {
                match token {
                    "-i" | "--ignore-case" => case_insensitive = true,
                    other if other.starts_with('-') => {
                        // Unknown flags are ignored to match the loose
                        // behavior of `cat`/`ls` parsing. If we get noise
                        // complaints later we can tighten this.
                    }
                    other => positionals.push(other.to_owned()),
                }
            }
            let Some(pattern) = positionals.first().cloned() else {
                return PlanStepKind::Answer(
                    "grep failed: missing pattern. Usage: grep [-i] <pattern> [<path>]".to_owned(),
                );
            };
            let path = positionals.get(1).cloned().unwrap_or_else(|| ".".to_owned());
            PlanStepKind::Grep {
                pattern,
                path,
                case_insensitive,
            }
        }
        "find" => {
            // Parse: find <name-pattern> [<path>]
            // Drop -flags for tolerance to the LLM emitting `find -name '*.rs'`
            // out of habit — we accept the bare glob whether `-name` is there
            // or not.
            let mut positionals: Vec<String> = Vec::new();
            let mut pending_name_value = false;
            for token in iter {
                if pending_name_value {
                    positionals.insert(0, token.to_owned());
                    pending_name_value = false;
                    continue;
                }
                match token {
                    "-name" | "--name" => pending_name_value = true,
                    other if other.starts_with('-') => {
                        // Drop noise like `-type f`, `-maxdepth 3`, etc.
                    }
                    other => positionals.push(other.to_owned()),
                }
            }
            let Some(name_pattern) = positionals.first().cloned() else {
                return PlanStepKind::Answer(
                    "find failed: missing name pattern. Usage: find <glob> [<path>]".to_owned(),
                );
            };
            let path = positionals.get(1).cloned().unwrap_or_else(|| ".".to_owned());
            PlanStepKind::Find { name_pattern, path }
        }
        "ls" | "list" => {
            // Drop option tokens (e.g. "-la", "-1") before collecting the path
            // so that "ls -la /some/path" correctly resolves to ListDir("/some/path").
            let path = iter.filter(|t| !t.starts_with('-')).collect::<Vec<_>>().join(" ");
            PlanStepKind::ListDir(if path.is_empty() {
                ".".to_owned()
            } else {
                path
            })
        }
        _ => {
            let program = verb.to_owned();
            let args = iter.map(str::to_owned).collect();
            PlanStepKind::Exec { program, args }
        }
    }
}

/// Return true when `command` contains shell metacharacters outside of quotes.
fn has_shell_metachar(command: &str) -> bool {
    let mut chars = command.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' | '\'' => {
                let quote = ch;
                for c in chars.by_ref() {
                    if c == quote {
                        break;
                    }
                }
            }
            '>' | '<' | '|' | ';' | '&' => return true,
            _ => {}
        }
    }
    false
}

/// Split a command string into tokens respecting single and double quotes.
fn shell_split(s: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut chars = s.chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            '"' => {
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => {
                            if let Some(next) = chars.next() {
                                match next {
                                    'n' => current.push('\n'),
                                    't' => current.push('\t'),
                                    'r' => current.push('\r'),
                                    other => current.push(other),
                                }
                            }
                        }
                        _ => current.push(c),
                    }
                }
            }
            '\'' => {
                while let Some(c) = chars.next() {
                    match c {
                        '\'' => break,
                        '\\' => {
                            if let Some(next) = chars.next() {
                                match next {
                                    'n' => current.push('\n'),
                                    't' => current.push('\t'),
                                    'r' => current.push('\r'),
                                    other => current.push(other),
                                }
                            }
                        }
                        _ => current.push(c),
                    }
                }
            }
            c if c.is_whitespace() => {
                if !current.is_empty() {
                    tokens.push(current.clone());
                    current.clear();
                }
            }
            _ => current.push(ch),
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

/// Parse a `--lines A:B` argument into a (start, end) pair. Either side may
/// be empty (`A:`, `:B`) to mean "from start" or "through end of file". A
/// bare number with no colon (`A`) is rejected because it's ambiguous —
/// callers can write `A:A` for a single line.
fn parse_lines_arg(raw: &str) -> Result<(Option<usize>, Option<usize>), String> {
    let trimmed = raw.trim();
    let Some((lo_str, hi_str)) = trimmed.split_once(':') else {
        return Err(format!(
            "read --lines must use the form A:B (got {trimmed:?}); use A:A for a single line"
        ));
    };
    let lo = if lo_str.trim().is_empty() {
        None
    } else {
        Some(
            lo_str
                .trim()
                .parse::<usize>()
                .map_err(|_| format!("read --lines: cannot parse start {lo_str:?}"))?,
        )
    };
    let hi = if hi_str.trim().is_empty() {
        None
    } else {
        Some(
            hi_str
                .trim()
                .parse::<usize>()
                .map_err(|_| format!("read --lines: cannot parse end {hi_str:?}"))?,
        )
    };
    if let (Some(a), Some(b)) = (lo, hi) {
        if a > b {
            return Err(format!("read --lines: start {a} > end {b}"));
        }
        if a == 0 {
            return Err("read --lines: line numbers are 1-indexed; 0 is not valid".to_owned());
        }
    }
    if matches!(lo, Some(0)) {
        return Err("read --lines: line numbers are 1-indexed; 0 is not valid".to_owned());
    }
    Ok((lo, hi))
}

/// Parse an `edit` command. Returns `None` when the first non-empty line does
/// not start with `edit `, so non-edit verbs fall through to the existing
/// parser unchanged. Returns `Some(Answer(...))` on parse failure so the LLM
/// sees a structured error in the EXEC result instead of an opaque "no such
/// program".
///
/// Surface:
///
/// ```text
/// edit <path> [--all]
/// <<<OLD
/// exact text to replace
/// OLD
/// <<<NEW
/// replacement text
/// NEW
/// ```
fn try_parse_edit(command: &str) -> Option<PlanStepKind> {
    let mut lines = command.lines();
    let first = lines.next()?.trim();
    let rest = first.strip_prefix("edit")?;
    // Require a separator after `edit` so we don't claim a verb named
    // `editor`, `editfoo`, etc.
    if !rest.starts_with(char::is_whitespace) && !rest.is_empty() {
        return None;
    }
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    if tokens.is_empty() {
        return Some(PlanStepKind::Answer(
            "edit failed: missing path. Usage: edit <path> [--all] then <<<OLD ... OLD <<<NEW ... NEW".to_owned(),
        ));
    }
    let mut replace_all = false;
    let mut path: Option<String> = None;
    for t in &tokens {
        match *t {
            "--all" => replace_all = true,
            other if other.starts_with("--") => {
                return Some(PlanStepKind::Answer(format!(
                    "edit failed: unknown flag {other}. Only --all is supported."
                )));
            }
            other => {
                if path.is_some() {
                    return Some(PlanStepKind::Answer(
                        "edit failed: more than one path on the edit line".to_owned(),
                    ));
                }
                path = Some(other.to_owned());
            }
        }
    }
    let Some(path) = path else {
        return Some(PlanStepKind::Answer(
            "edit failed: missing path".to_owned(),
        ));
    };

    let body = lines.collect::<Vec<_>>().join("\n");
    let old = match extract_heredoc(&body, "OLD") {
        Ok(Some(text)) => text,
        Ok(None) => {
            return Some(PlanStepKind::Answer(
                "edit failed: missing <<<OLD block".to_owned(),
            ));
        }
        Err(err) => return Some(PlanStepKind::Answer(format!("edit failed: {err}"))),
    };
    let new = match extract_heredoc(&body, "NEW") {
        Ok(Some(text)) => text,
        Ok(None) => {
            return Some(PlanStepKind::Answer(
                "edit failed: missing <<<NEW block".to_owned(),
            ));
        }
        Err(err) => return Some(PlanStepKind::Answer(format!("edit failed: {err}"))),
    };

    Some(PlanStepKind::Edit {
        path,
        old,
        new,
        replace_all,
    })
}

/// Parse a `write` command. Same shape as `try_parse_edit` but with a single
/// `<<<BODY ... BODY` heredoc block. Returns `None` for non-write commands.
///
/// Surface:
///
/// ```text
/// write <path> [--force]
/// <<<BODY
/// new file contents
/// BODY
/// ```
///
/// By default the write refuses to clobber an existing file — the model is
/// expected to use `edit` for modifying existing content. `--force` opts in
/// to the overwrite for the rare case where a full rewrite is genuinely
/// preferred (e.g. a regenerated file).
fn try_parse_write(command: &str) -> Option<PlanStepKind> {
    let mut lines = command.lines();
    let first = lines.next()?.trim();
    let rest = first.strip_prefix("write")?;
    if !rest.starts_with(char::is_whitespace) && !rest.is_empty() {
        return None;
    }
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    if tokens.is_empty() {
        return Some(PlanStepKind::Answer(
            "write failed: missing path. Usage: write <path> [--force] then <<<BODY ... BODY".to_owned(),
        ));
    }
    let mut force = false;
    let mut path: Option<String> = None;
    for t in &tokens {
        match *t {
            "--force" => force = true,
            other if other.starts_with("--") => {
                return Some(PlanStepKind::Answer(format!(
                    "write failed: unknown flag {other}. Only --force is supported."
                )));
            }
            other => {
                if path.is_some() {
                    return Some(PlanStepKind::Answer(
                        "write failed: more than one path on the write line".to_owned(),
                    ));
                }
                path = Some(other.to_owned());
            }
        }
    }
    let Some(path) = path else {
        return Some(PlanStepKind::Answer(
            "write failed: missing path".to_owned(),
        ));
    };

    let body_text = lines.collect::<Vec<_>>().join("\n");
    let body = match extract_heredoc(&body_text, "BODY") {
        Ok(Some(text)) => text,
        Ok(None) => {
            return Some(PlanStepKind::Answer(
                "write failed: missing <<<BODY block".to_owned(),
            ));
        }
        Err(err) => return Some(PlanStepKind::Answer(format!("write failed: {err}"))),
    };

    Some(PlanStepKind::Write { path, body, force })
}

/// Extract a single heredoc block tagged `<<<TAG` ... line-containing-only-`TAG`.
/// Returns `Ok(None)` when the opening marker is absent. Returns `Err` when the
/// marker is open but never closed.
fn extract_heredoc(body: &str, tag: &str) -> Result<Option<String>, String> {
    let open_marker = format!("<<<{tag}");
    let mut lines = body.lines();
    while let Some(line) = lines.next() {
        if line.trim() == open_marker {
            let mut collected = Vec::new();
            for inner in lines.by_ref() {
                if inner.trim() == tag {
                    return Ok(Some(collected.join("\n")));
                }
                collected.push(inner);
            }
            return Err(format!("<<<{tag} block was opened but never closed"));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_edit_with_old_and_new_blocks() {
        let cmd = "edit src/foo.rs\n<<<OLD\nfoo\nbar\nOLD\n<<<NEW\nfoo2\nbar2\nNEW";
        match parse_exec_command(cmd) {
            PlanStepKind::Edit { path, old, new, replace_all } => {
                assert_eq!(path, "src/foo.rs");
                assert_eq!(old, "foo\nbar");
                assert_eq!(new, "foo2\nbar2");
                assert!(!replace_all);
            }
            other => panic!("expected Edit step, got {other:?}"),
        }
    }

    #[test]
    fn parses_edit_with_all_flag() {
        let cmd = "edit x.txt --all\n<<<OLD\na\nOLD\n<<<NEW\nb\nNEW";
        match parse_exec_command(cmd) {
            PlanStepKind::Edit { replace_all, .. } => assert!(replace_all),
            other => panic!("expected Edit step, got {other:?}"),
        }
    }

    #[test]
    fn edit_with_missing_new_block_becomes_structured_answer() {
        let cmd = "edit x.txt\n<<<OLD\na\nOLD";
        match parse_exec_command(cmd) {
            PlanStepKind::Answer(msg) => assert!(msg.contains("<<<NEW")),
            other => panic!("expected Answer with edit error, got {other:?}"),
        }
    }

    #[test]
    fn edit_does_not_steal_lookalike_verbs() {
        // `editor` is not the `edit` verb — fall through to normal parsing.
        match parse_exec_command("editor src/foo.rs") {
            PlanStepKind::Exec { program, .. } => assert_eq!(program, "editor"),
            other => panic!("expected Exec step, got {other:?}"),
        }
    }

    #[test]
    fn parses_grep_with_pattern_and_path() {
        match parse_exec_command("grep TODO src/") {
            PlanStepKind::Grep {
                pattern,
                path,
                case_insensitive,
            } => {
                assert_eq!(pattern, "TODO");
                assert_eq!(path, "src/");
                assert!(!case_insensitive);
            }
            other => panic!("expected Grep, got {other:?}"),
        }
    }

    #[test]
    fn parses_grep_with_ignore_case_flag() {
        match parse_exec_command("grep -i hello") {
            PlanStepKind::Grep {
                pattern,
                path,
                case_insensitive,
            } => {
                assert_eq!(pattern, "hello");
                assert_eq!(path, ".");
                assert!(case_insensitive);
            }
            other => panic!("expected Grep, got {other:?}"),
        }
    }

    #[test]
    fn parses_grep_with_quoted_multiword_pattern() {
        match parse_exec_command("grep \"foo bar baz\" src/") {
            PlanStepKind::Grep { pattern, path, .. } => {
                assert_eq!(pattern, "foo bar baz");
                assert_eq!(path, "src/");
            }
            other => panic!("expected Grep, got {other:?}"),
        }
    }

    #[test]
    fn grep_without_pattern_returns_diagnostic() {
        match parse_exec_command("grep") {
            PlanStepKind::Answer(msg) => assert!(msg.contains("missing pattern")),
            other => panic!("expected Answer, got {other:?}"),
        }
    }

    #[test]
    fn parses_find_with_glob() {
        match parse_exec_command("find *.rs src/") {
            PlanStepKind::Find { name_pattern, path } => {
                assert_eq!(name_pattern, "*.rs");
                assert_eq!(path, "src/");
            }
            other => panic!("expected Find, got {other:?}"),
        }
    }

    #[test]
    fn find_tolerates_legacy_dash_name_syntax() {
        // The LLM might emit `find . -name '*.rs'` out of habit. We accept
        // the bare glob whether `-name` is there or not.
        match parse_exec_command("find . -name *.rs") {
            PlanStepKind::Find { name_pattern, path } => {
                assert_eq!(name_pattern, "*.rs");
                assert_eq!(path, ".");
            }
            other => panic!("expected Find, got {other:?}"),
        }
    }

    #[test]
    fn parses_read_with_lines_range() {
        match parse_exec_command("read src/cli.rs --lines 10:20") {
            PlanStepKind::ReadFileRange { path, start, end } => {
                assert_eq!(path, "src/cli.rs");
                assert_eq!(start, Some(10));
                assert_eq!(end, Some(20));
            }
            other => panic!("expected ReadFileRange, got {other:?}"),
        }
    }

    #[test]
    fn parses_read_with_equals_form_and_open_ends() {
        match parse_exec_command("cat foo.rs --lines=5:") {
            PlanStepKind::ReadFileRange { start, end, .. } => {
                assert_eq!(start, Some(5));
                assert_eq!(end, None);
            }
            other => panic!("expected ReadFileRange, got {other:?}"),
        }
        match parse_exec_command("cat foo.rs --lines=:42") {
            PlanStepKind::ReadFileRange { start, end, .. } => {
                assert_eq!(start, None);
                assert_eq!(end, Some(42));
            }
            other => panic!("expected ReadFileRange, got {other:?}"),
        }
    }

    #[test]
    fn read_without_lines_flag_stays_plain_readfile() {
        // Regression: existing `cat <path>` behavior must not change.
        match parse_exec_command("cat README.md") {
            PlanStepKind::ReadFile(path) => assert_eq!(path, "README.md"),
            other => panic!("expected ReadFile, got {other:?}"),
        }
    }

    #[test]
    fn read_with_malformed_range_returns_diagnostic_answer() {
        match parse_exec_command("read foo --lines 5") {
            PlanStepKind::Answer(msg) => assert!(msg.contains("A:B"), "got: {msg}"),
            other => panic!("expected Answer with diagnostic, got {other:?}"),
        }
        match parse_exec_command("read foo --lines 20:10") {
            PlanStepKind::Answer(msg) => assert!(msg.contains("20") && msg.contains("10")),
            other => panic!("expected Answer with diagnostic, got {other:?}"),
        }
        match parse_exec_command("read foo --lines 0:5") {
            PlanStepKind::Answer(msg) => assert!(msg.contains("1-indexed")),
            other => panic!("expected Answer with diagnostic, got {other:?}"),
        }
    }

    #[test]
    fn parses_write_with_body_block() {
        let cmd = "write new.rs\n<<<BODY\nfn main() {}\n\nfn other() {}\nBODY";
        match parse_exec_command(cmd) {
            PlanStepKind::Write { path, body, force } => {
                assert_eq!(path, "new.rs");
                assert_eq!(body, "fn main() {}\n\nfn other() {}");
                assert!(!force);
            }
            other => panic!("expected Write step, got {other:?}"),
        }
    }

    #[test]
    fn parses_write_with_force_flag() {
        let cmd = "write x.txt --force\n<<<BODY\nstuff\nBODY";
        match parse_exec_command(cmd) {
            PlanStepKind::Write { force, .. } => assert!(force),
            other => panic!("expected Write step, got {other:?}"),
        }
    }

    #[test]
    fn write_with_missing_body_block_becomes_structured_answer() {
        let cmd = "write x.txt";
        match parse_exec_command(cmd) {
            PlanStepKind::Answer(msg) => assert!(msg.contains("<<<BODY")),
            other => panic!("expected Answer with write error, got {other:?}"),
        }
    }

    #[test]
    fn write_does_not_steal_lookalike_verbs() {
        match parse_exec_command("writeln foo") {
            PlanStepKind::Exec { program, .. } => assert_eq!(program, "writeln"),
            other => panic!("expected Exec step, got {other:?}"),
        }
    }

    #[test]
    fn edit_payload_keeps_shell_metachars_intact() {
        // `>` inside the heredoc body must NOT route to `sh -c` — that was the
        // bug the early-return for edit fixes.
        let cmd = "edit x.rs\n<<<OLD\nfn old() { 1 > 0 }\nOLD\n<<<NEW\nfn new() { 0 < 1 }\nNEW";
        match parse_exec_command(cmd) {
            PlanStepKind::Edit { old, new, .. } => {
                assert_eq!(old, "fn old() { 1 > 0 }");
                assert_eq!(new, "fn new() { 0 < 1 }");
            }
            other => panic!("expected Edit step, got {other:?}"),
        }
    }
}
