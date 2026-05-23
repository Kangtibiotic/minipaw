use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::Path;

use crate::advisor::{apply_advice_scoped, AdvisorAdvice};
use crate::minicore::{MiniCore, SessionTrace};
use crate::types::AgentChoice;

#[derive(Debug, Clone)]
pub struct CaseSpec {
    pub id: String,
    pub task: String,
    pub subclass: String,
    pub must_tools: Vec<String>,
    pub must_in_output: Vec<String>,
    pub must_in_exec: Vec<String>,
    pub min_tool_calls: usize,
}

impl CaseSpec {
    pub fn rubric_text(&self) -> String {
        format!(
            "min_tool_calls: {}\nmust_tools: {}\nmust_in_output: {}\nmust_in_exec: {}",
            self.min_tool_calls,
            join_or_none(&self.must_tools),
            join_or_none(&self.must_in_output),
            join_or_none(&self.must_in_exec)
        )
    }
}

#[derive(Debug, Clone)]
pub struct CritiqueConfig {
    pub apply: bool,
}

#[derive(Debug, Clone)]
pub struct CritiqueRecord {
    pub case_id: String,
    pub subclass: String,
    pub task: String,
    pub rubric: String,
    pub primary_trace: SessionTrace,
    pub advisor_trace: SessionTrace,
    pub critique: String,
    pub advice: Option<AdvisorAdvice>,
    pub applied: Option<String>,
}

pub fn load_cases(path: &Path) -> io::Result<Vec<CaseSpec>> {
    let text = fs::read_to_string(path)?;
    parse_manifest(&text).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
}

pub fn run_critique_training(
    core: &mut MiniCore,
    cases: &[CaseSpec],
    cfg: &CritiqueConfig,
) -> Vec<CritiqueRecord> {
    let mut records = Vec::with_capacity(cases.len());
    for case in cases {
        println!("train critique case={} subclass={}", case.id, case.subclass);
        core.clear_robot_state();
        let primary_trace = core.run_eval(AgentChoice::Primary, &case.task, Some(&case.subclass));
        let advisor_trace = core.run_eval(AgentChoice::Advisor, &case.task, Some(&case.subclass));
        let rubric = case.rubric_text();
        let (critique, advice) = core.ask_advisor_critique(
            &case.task,
            Some(&case.subclass),
            &primary_trace,
            &advisor_trace,
            &rubric,
        );
        let applied = if cfg.apply {
            apply_one(core, advice.as_ref(), &case.subclass)
        } else {
            None
        };
        records.push(CritiqueRecord {
            case_id: case.id.clone(),
            subclass: case.subclass.clone(),
            task: case.task.clone(),
            rubric,
            primary_trace,
            advisor_trace,
            critique,
            advice,
            applied,
        });
    }
    records
}

pub fn render_critique_report(records: &[CritiqueRecord]) -> String {
    let mut out = String::new();
    out.push_str("# Advisor 批改训练报告\n\n");
    out.push_str("这个报告用于看清楚训练循环在做什么：primary 先独立做题，advisor 再独立做题，最后 advisor 对比两边轨迹，指出 primary 的具体问题，并产出一条以后可复用的改进建议。\n\n");
    out.push_str(&format!("- 样本数：{}\n", records.len()));
    out.push_str(&format!(
        "- 成功解析出的改进建议：{}\n",
        records.iter().filter(|r| r.advice.is_some()).count()
    ));
    out.push_str(&format!(
        "- 已写入 prompt/skill 的建议：{}\n",
        records.iter().filter(|r| r.applied.is_some()).count()
    ));
    out.push_str("- 注意：这里是“训练批改报告”，不是最终 benchmark 分数；是否提升还要单独跑 validation/test。\n\n");
    out.push_str(
        "| 样本 | 子类 | Primary 工具调用数 | Advisor 工具调用数 | 解析出的建议 | 是否写入 |\n",
    );
    out.push_str("|---|---|---:|---:|---|---|\n");
    for record in records {
        let advice = record
            .advice
            .as_ref()
            .map(advice_summary_zh)
            .unwrap_or_else(|| "未解析出可写入建议".to_owned());
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} |\n",
            record.case_id,
            record.subclass,
            record.primary_trace.execs.len(),
            record.advisor_trace.execs.len(),
            markdown_cell(&advice),
            markdown_cell(record.applied.as_deref().unwrap_or("未写入"))
        ));
    }
    out.push('\n');
    for record in records {
        out.push_str(&format!("## {}\n\n", record.case_id));
        out.push_str(&format!("**题目**：{}\n\n", record.task.trim()));
        out.push_str("**检查标准**：\n\n```text\n");
        out.push_str(record.rubric.trim());
        out.push_str("\n```\n\n");
        out.push_str("### Advisor 批改意见\n\n```text\n");
        out.push_str(record.critique.trim());
        out.push_str("\n```\n\n");
        out.push_str("### Primary 最终答案\n\n```text\n");
        out.push_str(record.primary_trace.output.trim());
        out.push_str("\n```\n\n");
        out.push_str("### Advisor 最终答案\n\n```text\n");
        out.push_str(record.advisor_trace.output.trim());
        out.push_str("\n```\n\n");
    }
    out
}

fn advice_summary_zh(advice: &AdvisorAdvice) -> String {
    match advice {
        AdvisorAdvice::NoChange => "不需要修改".to_owned(),
        AdvisorAdvice::PromptRule { class, rule } => {
            format!("给 {class} 增加 prompt 规则：{}", one_line(rule, 120))
        }
        AdvisorAdvice::Skill {
            name, description, ..
        } => format!("新增工具/技能 {name}：{}", one_line(description, 120)),
    }
}

pub fn filter_cases(
    mut cases: Vec<CaseSpec>,
    ids: Option<&HashSet<String>>,
    subclasses: Option<&HashSet<String>>,
    limit: Option<usize>,
) -> Vec<CaseSpec> {
    if let Some(ids) = ids {
        cases.retain(|case| ids.contains(&case.id));
    }
    if let Some(subclasses) = subclasses {
        cases.retain(|case| subclasses.contains(&case.subclass));
    }
    if let Some(limit) = limit {
        cases.truncate(limit);
    }
    cases
}

fn apply_one(
    core: &mut MiniCore,
    advice: Option<&AdvisorAdvice>,
    subclass: &str,
) -> Option<String> {
    let advice = advice?;
    if matches!(advice, AdvisorAdvice::NoChange) {
        return None;
    }
    let workspace = core.prompts().workspace().to_owned();
    match apply_advice_scoped(&workspace, core.prompts(), advice, Some(subclass)) {
        Ok(outcome) => {
            if matches!(advice, AdvisorAdvice::Skill { .. }) {
                core.reload_skills();
            }
            Some(outcome)
        }
        Err(err) => Some(format!("apply failed: {err}")),
    }
}

fn parse_manifest(text: &str) -> Result<Vec<CaseSpec>, String> {
    let mut out = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let case = parse_case_line(line)
            .ok_or_else(|| format!("failed to parse manifest line {}", idx + 1))?;
        out.push(case);
    }
    Ok(out)
}

fn parse_case_line(line: &str) -> Option<CaseSpec> {
    Some(CaseSpec {
        id: json_string(line, "id")?,
        task: json_string(line, "input")?,
        subclass: json_string(line, "subclass")
            .or_else(|| json_string(line, "category"))
            .unwrap_or_else(|| "general".to_owned()),
        must_tools: json_string_array(line, "must_tools"),
        must_in_output: json_string_array(line, "must_in_output"),
        must_in_exec: json_string_array(line, "must_in_exec"),
        min_tool_calls: json_usize(line, "min_tool_calls").unwrap_or(8),
    })
}

fn json_string(text: &str, key: &str) -> Option<String> {
    let marker = format!("\"{key}\"");
    let pos = text.find(&marker)?;
    let after_key = &text[pos + marker.len()..];
    let colon = after_key.find(':')?;
    let value = after_key[colon + 1..].trim_start();
    let value = value.strip_prefix('"')?;
    let mut out = String::new();
    let mut escaped = false;
    for ch in value.chars() {
        if escaped {
            out.push(match ch {
                '"' => '"',
                '\\' => '\\',
                '/' => '/',
                'n' => '\n',
                'r' => '\r',
                't' => '\t',
                other => other,
            });
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            return Some(out);
        } else {
            out.push(ch);
        }
    }
    None
}

fn json_string_array(text: &str, key: &str) -> Vec<String> {
    let marker = format!("\"{key}\"");
    let Some(pos) = text.find(&marker) else {
        return Vec::new();
    };
    let after_key = &text[pos + marker.len()..];
    let Some(colon) = after_key.find(':') else {
        return Vec::new();
    };
    let value = after_key[colon + 1..].trim_start();
    let Some(body) = value.strip_prefix('[') else {
        return Vec::new();
    };
    let Some(end) = body.find(']') else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut rest = &body[..end];
    while let Some(start) = rest.find('"') {
        let candidate = &rest[start..];
        if let Some(item) = parse_quoted(candidate) {
            out.push(item.0);
            rest = &candidate[item.1..];
        } else {
            break;
        }
    }
    out
}

fn parse_quoted(text: &str) -> Option<(String, usize)> {
    let mut out = String::new();
    let mut escaped = false;
    for (idx, ch) in text.char_indices().skip(1) {
        if escaped {
            out.push(ch);
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            return Some((out, idx + 1));
        } else {
            out.push(ch);
        }
    }
    None
}

fn json_usize(text: &str, key: &str) -> Option<usize> {
    let marker = format!("\"{key}\"");
    let pos = text.find(&marker)?;
    let after_key = &text[pos + marker.len()..];
    let colon = after_key.find(':')?;
    let value = after_key[colon + 1..].trim_start();
    let digits: String = value.chars().take_while(|ch| ch.is_ascii_digit()).collect();
    digits.parse().ok()
}

fn join_or_none(items: &[String]) -> String {
    if items.is_empty() {
        "(none)".to_owned()
    } else {
        items.join(", ")
    }
}

fn markdown_cell(text: &str) -> String {
    text.replace('|', "\\|").replace('\n', " ")
}

fn one_line(text: &str, limit: usize) -> String {
    let mut out = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if out.chars().count() > limit {
        out = out.chars().take(limit.saturating_sub(3)).collect();
        out.push_str("...");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_case_manifest_line() {
        let line = r#"{"id":"A01","category":"survey","input":"Do x","must_tools":["robot_a","self_b"],"must_in_output":["ok"],"min_tool_calls":3}"#;
        let case = parse_case_line(line).unwrap();
        assert_eq!(case.id, "A01");
        assert_eq!(case.subclass, "survey");
        assert_eq!(case.must_tools, vec!["robot_a", "self_b"]);
        assert_eq!(case.min_tool_calls, 3);
    }
}
