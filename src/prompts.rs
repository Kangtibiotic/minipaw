use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::types::MessageClass;

const MINIHOW_DEFAULT: &str = r#"{{soul}}

OS: {{os}}
Workspace: {{workspace}}

{{skills}}
You are handling an execution task. Your first non-empty line must be one directive:
EXEC: <shell command>
DONE: <final answer>

Rules:
1. Use EXEC for arithmetic, file reads, command output, or live system state.
2. Keep each EXEC command deterministic and limited to the requested task.
3. Do not answer with DONE until the required EXEC results are visible in the conversation.
4. If a command is denied or fails, try a safer narrower command before giving up.
5. In DONE, cite only facts that appeared in prior EXEC output or in the user message.
6. When combining numbers, print labeled intermediate values before the final value.
7. If the task asks for distance traveled, consumed battery, gain, average, percentage, used/free/available, or any other computed value, run a separate EXEC: python3 -c "..." after the measurements and before DONE.
8. Before DONE, verify that the final answer mentions every named object, message field, label, and required output phrase from the user request.
"#;

const MINIWHY_DEFAULT: &str = r#"{{soul}}

You are handling an analysis task. Explain the reasoning concisely.
If memory would materially improve the answer, put this directive on line 1:
DATA: <plain memory query>
Otherwise answer directly.
"#;

const MINIWHAT_DEFAULT: &str = r#"{{soul}}

You are handling a concise factual query.
If the answer may be stale, incomplete, or uncertain, say that before the answer.
Use the memory context only when it is relevant.

{{memory}}
"#;

const COACH_DEFAULT: &str = r#"A smaller primary model and a stronger advisor model answered the same minipaw task.
Propose one narrow improvement that would help the primary match the advisor next time.

Reply with one directive on the first non-empty line:
NO_CHANGE
PROMPT_RULE: <one concrete rule, no numbering, <= 240 chars>
SKILL: <kebab-name> | <description> | <single shell command>

Choose NO_CHANGE when outputs are equivalent, the advisor is only stylistically different,
or an existing rule already covers the failure. Do not weaken safety rules.

class={{class}}
task={{task}}

primary_output:
{{primary_output}}

advisor_output:
{{advisor_output}}

current_prompt:
{{current_prompt}}

available_skills:
{{skills}}

Advisor constraints:
- Prefer existing robot_* and self_* skills over direct OS files when the task asks for robot or self telemetry.
- Do not propose reading /proc or /sys when a matching self_* skill exists.
- Do not collapse a task's required tool chain into one script when separate skill calls are part of the task.
"#;

#[derive(Debug, Clone)]
pub struct PromptStore {
    workspace: PathBuf,
}

impl PromptStore {
    pub fn new(workspace: PathBuf) -> Self {
        Self { workspace }
    }

    pub fn install(workspace: &Path) -> io::Result<Self> {
        let dir = workspace.join("prompts");
        fs::create_dir_all(&dir)?;
        for (name, body) in default_prompt_files() {
            let path = dir.join(name);
            if !path.exists() {
                fs::write(&path, body)?;
            }
        }
        Ok(Self {
            workspace: workspace.to_owned(),
        })
    }

    pub fn workspace(&self) -> &Path {
        &self.workspace
    }

    pub fn read_class(&self, class: MessageClass) -> String {
        let path = self.class_path(class);
        fs::read_to_string(path).unwrap_or_else(|_| default_for_class(class).to_owned())
    }

    pub fn render_class(&self, class: MessageClass, vars: &[(&str, &str)]) -> String {
        render_template(&self.read_class(class), vars)
    }

    pub fn read_class_with_subclass(&self, class: MessageClass, subclass: Option<&str>) -> String {
        let mut prompt = self.read_class(class);
        let Some(subclass) = subclass.and_then(normalize_subclass_name) else {
            return prompt;
        };
        let overlay_path = self
            .workspace
            .join("prompts")
            .join(format!("{class}.{subclass}.md"));
        let Ok(overlay) = fs::read_to_string(overlay_path) else {
            return prompt;
        };
        prompt.push_str("\n\n");
        prompt.push_str(overlay.trim());
        prompt.push('\n');
        prompt
    }

    pub fn render_class_with_subclass(
        &self,
        class: MessageClass,
        subclass: Option<&str>,
        vars: &[(&str, &str)],
    ) -> String {
        render_template(&self.read_class_with_subclass(class, subclass), vars)
    }

    pub fn read_coach(&self) -> String {
        fs::read_to_string(self.workspace.join("prompts").join("advisor-coach.md"))
            .unwrap_or_else(|_| COACH_DEFAULT.to_owned())
    }

    pub fn render_coach(&self, vars: &[(&str, &str)]) -> String {
        render_template(self.read_coach().as_str(), vars)
    }

    pub fn append_rule(&self, class: MessageClass, rule: &str) -> io::Result<usize> {
        let path = self.class_path(class);
        let existing =
            fs::read_to_string(&path).unwrap_or_else(|_| default_for_class(class).to_owned());
        let next = next_rule_number(&existing);
        let mut updated = existing.trim_end().to_owned();
        updated.push('\n');
        updated.push_str(&format!("{next}. {}\n", rule.trim()));
        fs::write(path, updated)?;
        Ok(next)
    }

    pub fn append_rule_to_subclass(
        &self,
        class: MessageClass,
        subclass: &str,
        rule: &str,
    ) -> io::Result<usize> {
        let Some(subclass) = normalize_subclass_name(subclass) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid subclass name",
            ));
        };
        let path = self
            .workspace
            .join("prompts")
            .join(format!("{class}.{subclass}.md"));
        let existing = fs::read_to_string(&path).unwrap_or_default();
        let next = next_rule_number(&existing);
        let mut updated = existing.trim_end().to_owned();
        if !updated.is_empty() {
            updated.push('\n');
        }
        updated.push_str(&format!("{next}. {}\n", rule.trim()));
        fs::write(path, updated)?;
        Ok(next)
    }

    fn class_path(&self, class: MessageClass) -> PathBuf {
        self.workspace.join("prompts").join(format!("{class}.md"))
    }
}

fn default_prompt_files() -> &'static [(&'static str, &'static str)] {
    &[
        ("minihow.md", MINIHOW_DEFAULT),
        ("miniwhy.md", MINIWHY_DEFAULT),
        ("miniwhat.md", MINIWHAT_DEFAULT),
        ("advisor-coach.md", COACH_DEFAULT),
    ]
}

fn default_for_class(class: MessageClass) -> &'static str {
    match class {
        MessageClass::MiniHow => MINIHOW_DEFAULT,
        MessageClass::MiniWhy => MINIWHY_DEFAULT,
        MessageClass::MiniWhat => MINIWHAT_DEFAULT,
    }
}

fn render_template(template: &str, vars: &[(&str, &str)]) -> String {
    let mut out = template.to_owned();
    for (key, value) in vars {
        out = out.replace(&format!("{{{{{key}}}}}"), value);
    }
    out
}

fn normalize_subclass_name(value: &str) -> Option<String> {
    let trimmed = value.trim().to_ascii_lowercase();
    if trimmed.is_empty()
        || !trimmed
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
    {
        return None;
    }
    Some(trimmed)
}

fn next_rule_number(text: &str) -> usize {
    let mut max_seen = 0usize;
    for line in text.lines() {
        let trimmed = line.trim_start();
        let Some(end) = trimmed.find(|ch: char| !ch.is_ascii_digit()) else {
            continue;
        };
        if end == 0 || !trimmed[end..].starts_with(". ") {
            continue;
        }
        if let Ok(value) = trimmed[..end].parse::<usize>() {
            max_seen = max_seen.max(value);
        }
    }
    max_seen + 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_template_variables() {
        let rendered = render_template("{{a}} + {{b}}", &[("a", "one"), ("b", "two")]);
        assert_eq!(rendered, "one + two");
    }

    #[test]
    fn numbered_rules_continue_from_highest_seen() {
        assert_eq!(next_rule_number("1. a\n7. b\nnot a rule"), 8);
        assert_eq!(next_rule_number("no rules"), 1);
    }

    #[test]
    fn reads_subclass_overlay_when_present() {
        let root = std::env::temp_dir().join(format!(
            "minipaw-prompts-{}",
            crate::types::now_epoch_secs()
        ));
        let prompts_dir = root.join("prompts");
        fs::create_dir_all(&prompts_dir).unwrap();
        fs::write(prompts_dir.join("minihow.md"), "base {{value}}\n").unwrap();
        fs::write(
            prompts_dir.join("minihow.transport.md"),
            "overlay {{value}}\n",
        )
        .unwrap();

        let store = PromptStore::new(root.clone());
        let rendered = store.render_class_with_subclass(
            MessageClass::MiniHow,
            Some("transport"),
            &[("value", "ok")],
        );

        assert!(rendered.contains("base ok"));
        assert!(rendered.contains("overlay ok"));
        let _ = fs::remove_dir_all(root);
    }
}
