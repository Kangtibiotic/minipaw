use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::prompts::PromptStore;
use crate::types::{now_epoch_secs, AgentChoice, MessageClass, TaskId};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewVerdict {
    Equivalent,
    Related,
    Diverged,
}

#[derive(Debug, Clone)]
pub struct AdvisorReview {
    pub class: MessageClass,
    pub served_by: AgentChoice,
    pub similarity: f32,
    pub verdict: ReviewVerdict,
    pub primary_output: String,
    pub advisor_output: String,
}

impl AdvisorReview {
    pub fn render(&self) -> String {
        format!(
            "[advisor-review] class={} served_by={} similarity={:.2} verdict={:?}\nprimary:\n{}\n\nadvisor:\n{}",
            self.class,
            self.served_by,
            self.similarity,
            self.verdict,
            cap(&self.primary_output, 800),
            cap(&self.advisor_output, 800)
        )
    }
}

pub fn review_outputs(
    class: MessageClass,
    served_by: AgentChoice,
    primary_output: &str,
    advisor_output: &str,
) -> AdvisorReview {
    let similarity = dice_similarity(primary_output, advisor_output);
    let verdict = if similarity >= 0.80 {
        ReviewVerdict::Equivalent
    } else if similarity >= 0.45 {
        ReviewVerdict::Related
    } else {
        ReviewVerdict::Diverged
    };
    AdvisorReview {
        class,
        served_by,
        similarity,
        verdict,
        primary_output: primary_output.to_owned(),
        advisor_output: advisor_output.to_owned(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdvisorAdvice {
    NoChange,
    PromptRule {
        class: MessageClass,
        rule: String,
    },
    Skill {
        name: String,
        description: String,
        exec: String,
    },
}

impl AdvisorAdvice {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::NoChange => "no-change",
            Self::PromptRule { .. } => "prompt-rule",
            Self::Skill { .. } => "skill",
        }
    }

    pub fn summary(&self) -> String {
        match self {
            Self::NoChange => "no change".to_owned(),
            Self::PromptRule { class, rule } => {
                format!("prompt rule for {class}: {}", one_line(rule, 120))
            }
            Self::Skill {
                name, description, ..
            } => format!("skill {name}: {}", one_line(description, 120)),
        }
    }
}

pub fn parse_advice(class: MessageClass, response: &str) -> Option<AdvisorAdvice> {
    let line = response.lines().map(str::trim).find(|line| {
        !line.is_empty()
            && (*line == "NO_CHANGE"
                || line.starts_with("PROMPT_RULE:")
                || line.starts_with("SKILL:"))
    })?;

    if line == "NO_CHANGE" {
        return Some(AdvisorAdvice::NoChange);
    }

    if let Some(rule) = line.strip_prefix("PROMPT_RULE:") {
        let rule = rule.trim();
        if rule.is_empty() || rule.len() > 240 {
            return None;
        }
        return Some(AdvisorAdvice::PromptRule {
            class,
            rule: rule.to_owned(),
        });
    }

    if let Some(body) = line.strip_prefix("SKILL:") {
        let parts: Vec<&str> = body.split('|').map(str::trim).collect();
        if parts.len() != 3 {
            return None;
        }
        let name = parts[0];
        let description = parts[1];
        let exec = parts[2];
        if !valid_skill_name(name) || description.is_empty() || exec.is_empty() {
            return None;
        }
        return Some(AdvisorAdvice::Skill {
            name: name.to_owned(),
            description: description.to_owned(),
            exec: exec.to_owned(),
        });
    }

    None
}

pub fn apply_advice_scoped(
    workspace: &Path,
    prompts: &PromptStore,
    advice: &AdvisorAdvice,
    subclass: Option<&str>,
) -> io::Result<String> {
    match (advice, subclass) {
        (AdvisorAdvice::PromptRule { class, rule }, Some(subclass)) => {
            let index = prompts.append_rule_to_subclass(*class, subclass, rule)?;
            Ok(format!("appended rule {index} to {class}.{subclass}.md"))
        }
        _ => apply_advice(workspace, prompts, advice),
    }
}

pub fn apply_advice(
    workspace: &Path,
    prompts: &PromptStore,
    advice: &AdvisorAdvice,
) -> io::Result<String> {
    match advice {
        AdvisorAdvice::NoChange => Ok("no change".to_owned()),
        AdvisorAdvice::PromptRule { class, rule } => {
            let index = prompts.append_rule(*class, rule)?;
            Ok(format!("appended rule {index} to {class}.md"))
        }
        AdvisorAdvice::Skill {
            name,
            description,
            exec,
        } => {
            let path = write_skill(workspace, name, description, exec)?;
            Ok(format!("wrote {}", path.display()))
        }
    }
}

#[derive(Debug, Clone)]
pub struct Proposal {
    pub id: String,
    pub path: PathBuf,
    pub task_id: Option<TaskId>,
    pub class: Option<MessageClass>,
    pub kind: String,
    pub created_at: u64,
    pub body: String,
}

pub fn write_proposal(
    workspace: &Path,
    task_id: TaskId,
    advice: &AdvisorAdvice,
) -> io::Result<PathBuf> {
    let dir = workspace.join("proposals");
    fs::create_dir_all(&dir)?;
    let created_at = now_epoch_secs();
    let id = format!("{created_at}-{}-t{}", advice.kind(), task_id.0);
    let path = dir.join(format!("{id}.md"));
    fs::write(&path, render_proposal(task_id, created_at, advice))?;
    Ok(path)
}

pub fn list_proposals(workspace: &Path) -> Vec<Proposal> {
    let dir = workspace.join("proposals");
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<_> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("md"))
        .collect();
    paths.sort();
    paths
        .into_iter()
        .filter_map(|path| read_proposal(&path))
        .collect()
}

pub fn find_proposal(workspace: &Path, id: &str) -> Option<Proposal> {
    read_proposal(&workspace.join("proposals").join(format!("{id}.md")))
}

pub fn apply_proposal(
    workspace: &Path,
    prompts: &PromptStore,
    proposal: &Proposal,
) -> io::Result<String> {
    let advice = advice_from_proposal(proposal).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("proposal {} is malformed", proposal.id),
        )
    })?;
    let outcome = apply_advice(workspace, prompts, &advice)?;
    fs::remove_file(&proposal.path)?;
    Ok(outcome)
}

pub fn reject_proposal(proposal: &Proposal) -> io::Result<()> {
    fs::remove_file(&proposal.path)
}

fn render_proposal(task_id: TaskId, created_at: u64, advice: &AdvisorAdvice) -> String {
    let mut out = String::from("---\n");
    out.push_str(&format!("task: {task_id}\n"));
    out.push_str(&format!("created_at: {created_at}\n"));
    out.push_str(&format!("kind: {}\n", advice.kind()));
    match advice {
        AdvisorAdvice::NoChange => {
            out.push_str("---\n\nNo change proposed.\n");
        }
        AdvisorAdvice::PromptRule { class, rule } => {
            out.push_str(&format!("class: {class}\n"));
            out.push_str("---\n\n");
            out.push_str(rule.trim());
            out.push('\n');
        }
        AdvisorAdvice::Skill {
            name,
            description,
            exec,
        } => {
            out.push_str(&format!("skill_name: {name}\n"));
            out.push_str(&format!("skill_description: {description}\n"));
            out.push_str(&format!("skill_exec: {exec}\n"));
            out.push_str("---\n\n");
            out.push_str(&render_skill(name, description, exec));
        }
    }
    out
}

fn read_proposal(path: &Path) -> Option<Proposal> {
    let content = fs::read_to_string(path).ok()?;
    let id = path.file_stem()?.to_string_lossy().into_owned();
    let (front, body) = split_frontmatter(&content)?;
    let mut task_id = None;
    let mut class = None;
    let mut kind = String::new();
    let mut created_at = 0;
    for line in front.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        match key.trim() {
            "task" => {
                task_id = value
                    .trim()
                    .strip_prefix('t')
                    .unwrap_or(value.trim())
                    .parse::<u64>()
                    .ok()
                    .map(TaskId);
            }
            "class" => class = MessageClass::parse(value.trim()),
            "kind" => kind = value.trim().to_owned(),
            "created_at" => created_at = value.trim().parse::<u64>().unwrap_or(0),
            _ => {}
        }
    }
    Some(Proposal {
        id,
        path: path.to_owned(),
        task_id,
        class,
        kind,
        created_at,
        body: body.to_owned(),
    })
}

fn advice_from_proposal(proposal: &Proposal) -> Option<AdvisorAdvice> {
    match proposal.kind.as_str() {
        "no-change" => Some(AdvisorAdvice::NoChange),
        "prompt-rule" => Some(AdvisorAdvice::PromptRule {
            class: proposal.class?,
            rule: proposal.body.trim().to_owned(),
        }),
        "skill" => {
            let content = fs::read_to_string(&proposal.path).ok()?;
            let (front, _) = split_frontmatter(&content)?;
            let name = frontmatter_value(front, "skill_name")?;
            let description = frontmatter_value(front, "skill_description")?;
            let exec = frontmatter_value(front, "skill_exec")?;
            Some(AdvisorAdvice::Skill {
                name,
                description,
                exec,
            })
        }
        _ => None,
    }
}

fn split_frontmatter(content: &str) -> Option<(&str, &str)> {
    let rest = content.strip_prefix("---\n")?;
    let end = rest.find("\n---")?;
    let body_start = end + "\n---".len();
    Some((&rest[..end], rest[body_start..].trim_start_matches('\n')))
}

fn frontmatter_value(front: &str, key: &str) -> Option<String> {
    for line in front.lines() {
        let Some((left, right)) = line.split_once(':') else {
            continue;
        };
        if left.trim() == key {
            return Some(right.trim().to_owned());
        }
    }
    None
}

fn write_skill(workspace: &Path, name: &str, description: &str, exec: &str) -> io::Result<PathBuf> {
    let dir = workspace.join("skills");
    fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{name}.md"));
    fs::write(&path, render_skill(name, description, exec))?;
    Ok(path)
}

fn render_skill(name: &str, description: &str, exec: &str) -> String {
    format!("---\nname: {name}\ndescription: {description}\nexec: {exec}\n---\n\nGenerated from advisor review.\n")
}

fn dice_similarity(a: &str, b: &str) -> f32 {
    let left = tokens(a);
    let right = tokens(b);
    if left.is_empty() && right.is_empty() {
        return 1.0;
    }
    let denom = left.len() + right.len();
    if denom == 0 {
        return 0.0;
    }
    let overlap = left.intersection(&right).count();
    (2 * overlap) as f32 / denom as f32
}

fn tokens(text: &str) -> BTreeSet<String> {
    text.split(|ch: char| !ch.is_ascii_alphanumeric())
        .map(str::trim)
        .filter(|term| term.len() >= 3)
        .filter(|term| !is_weak_token(term))
        .map(str::to_ascii_lowercase)
        .collect()
}

fn is_weak_token(term: &str) -> bool {
    matches!(
        term.to_ascii_lowercase().as_str(),
        "the"
            | "and"
            | "for"
            | "with"
            | "that"
            | "this"
            | "you"
            | "your"
            | "are"
            | "was"
            | "were"
            | "from"
            | "have"
            | "has"
            | "had"
            | "not"
    )
}

fn valid_skill_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
}

fn cap(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &text[..end])
}

fn one_line(text: &str, max_bytes: usize) -> String {
    let flat = text.replace('\n', " ");
    cap(&flat, max_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_marks_unrelated_answers_as_diverged() {
        let review = review_outputs(
            MessageClass::MiniWhat,
            AgentChoice::Primary,
            "disk has 200 MB free",
            "current time is 10:25 UTC",
        );
        assert_eq!(review.verdict, ReviewVerdict::Diverged);
    }

    #[test]
    fn parses_prompt_rule_advice() {
        let parsed = parse_advice(
            MessageClass::MiniHow,
            "PROMPT_RULE: always read command output before DONE",
        );
        assert_eq!(
            parsed,
            Some(AdvisorAdvice::PromptRule {
                class: MessageClass::MiniHow,
                rule: "always read command output before DONE".into()
            })
        );
    }

    #[test]
    fn rejects_bad_skill_names() {
        assert!(parse_advice(MessageClass::MiniHow, "SKILL: bad name | desc | echo ok").is_none());
    }
}
