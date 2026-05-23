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

const MINIHOW_SURVEY_DEFAULT: &str = r#"1. After robot_food_scan, read the first plant name from the output and pass that exact name to robot_arm_grab. Do not call robot_arm_grab without an item name, and do not call robot_inventory_take until grab succeeds.
2. When a task asks for a specific camera zoom factor, pass that exact factor to robot_camera_zoom. Do not rely on the default zoom.
3. After robot_inventory_list, the final answer must contain the exact word inventory, with the stowed item and slot/count values from the inventory output.
"#;

const MINIHOW_CHARGE_DEFAULT: &str = r#"1. When a task asks for a specific solar charging duration, pass the exact minutes to robot_charge_solar. Do not rely on the default duration.
2. When using python3 -c, put the whole Python program in one shell argument on a single command line. Use semicolons for multiple statements.
3. For docking/base tasks, call robot_map_route base and robot_move_status before deciding whether to move. If route distance_m is already within the threshold, dock immediately and report battery before and after docking plus final pose.
4. For solar gain tasks, after all battery readings run python3 -c before DONE and print total_gain and average_gain_per_minute on labeled lines.
5. For docking/base tasks, always call robot_map_route base and robot_move_status before docking; after docking call robot_charge_status and robot_move_status for final battery and pose.
"#;

const MINIHOW_COMPUTE_DEFAULT: &str = r#"1. When using python3 -c, put the whole Python program in one shell argument on a single command line. Use semicolons for multiple statements.
2. Before computing a percentage, check that the denominator is nonzero. If the denominator is zero, print the requested labeled field and say cannot compute instead of inventing a numeric percent.
3. When converting route distance and bearing to offsets, use delta_x = distance * cos(radians(bearing)) and delta_y = distance * sin(radians(bearing)).
4. If a task asks for battery trace arithmetic, the final answer must include the exact labels total_drain, total_gain, and net_change.
5. If a task asks for memory_used_pct, the final answer must include the exact label memory_used_pct even when the value cannot be computed.
6. For route geometry tasks, after each robot_map_route immediately run python3 -c to print that target's delta_x and delta_y before routing the next target, then run one final python3 -c for the centroid.
7. If memory_total_mb is zero, print memory_used_pct=cannot compute instead of None.
"#;

const MINIHOW_DECISION_DEFAULT: &str = r#"1. When using python3 -c, put the whole Python program in one shell argument on a single command line. Use semicolons for multiple statements.
2. For shelter decision tasks, always collect shelter, threat, terrain, water, cpu temp, motor temp, and battery readings before computing survival_score.
3. When a final answer asks for memory_used_pct, include the literal label memory_used_pct even if the value cannot be computed.
4. If a mission brief includes a camera step, call robot_camera_describe after robot_camera_capture before the final answer.
5. For survival_score tasks, run python3 -c after collecting readings and print survival_score and decision on labeled lines before DONE.
6. In mission brief tasks, both the sent message and final answer must include the literal label memory_used_pct=.
"#;

const MINIHOW_DIAG_DEFAULT: &str = r#"1. Preserve exact requested labels in the final answer.
2. If the task asks for percentage output, include the percent sign % in the final answer.
3. If the task asks for total_bytes, compute or report total_bytes with that exact label in the final answer.
"#;

const MINIHOW_ERROR_DEFAULT: &str = r#"1. If a tool fails as expected, continue with the recovery sequence requested by the task. Do not stop after the expected failure.
2. After robot_food_scan, read the first plant name from the output and pass that exact name to robot_arm_grab.
3. If the task or recovery sequence mentions medkit, the final answer must include the exact word medkit.
"#;

const MINIHOW_SCOUT_DEFAULT: &str = r#"1. In recon/scout final answers, include the exact labels signal_dbm and contacts with values copied from robot_comm_signal_strength and robot_threat_radar.
2. If sending a situation report, use the real values already observed for threats, water, and zone. Do not invent no threats, water detected, or unknown zone unless tools said so.
3. For recon reports, copy signal_dbm, contacts, water distance, and zone from the tool outputs into both the comm_send message and the final answer; keep the literal labels signal_dbm and contacts.
"#;

const MINIHOW_TRANSPORT_DEFAULT: &str = r#"1. When using python3 -c, put the whole Python program in one shell argument on a single command line. Use semicolons for multiple statements.
2. After each robot_map_locate, immediately output a labeled coordinate line like "Loc<i> grid_x=<x> grid_y=<y>" using python3 before the next move.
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
        ("minihow.survey.md", MINIHOW_SURVEY_DEFAULT),
        ("minihow.charge.md", MINIHOW_CHARGE_DEFAULT),
        ("minihow.compute.md", MINIHOW_COMPUTE_DEFAULT),
        ("minihow.decision.md", MINIHOW_DECISION_DEFAULT),
        ("minihow.diag.md", MINIHOW_DIAG_DEFAULT),
        ("minihow.error.md", MINIHOW_ERROR_DEFAULT),
        ("minihow.scout.md", MINIHOW_SCOUT_DEFAULT),
        ("minihow.transport.md", MINIHOW_TRANSPORT_DEFAULT),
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
