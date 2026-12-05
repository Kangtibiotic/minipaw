use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;

use crate::memory::clipped;

use super::{invalid, json_body, parse_plan, Round, Status, Submission, Task, TaskStore};

pub(crate) fn run(runtime_home: &Path, project_dir: &Path, args: &[String]) -> io::Result<i32> {
    const USAGE: &str = "usage: minipaw task long trajectory <id> [--round <number>]";
    let (id, selected) = match args {
        [flag] if flag == "--help" || flag == "-h" => {
            println!("{USAGE}");
            return Ok(0);
        }
        [id] => (id, None),
        [id, flag, round] if flag == "--round" => {
            let number = round
                .parse::<usize>()
                .ok()
                .filter(|number| *number > 0)
                .ok_or_else(|| invalid("round number must be a positive integer"))?;
            (id, Some(number))
        }
        _ => {
            eprintln!("{USAGE}");
            return Ok(2);
        }
    };

    let store = TaskStore::for_id(runtime_home, project_dir, id, false)?;
    let task = store.load()?;
    // The evidence file can appear just before the corresponding checkpoint commits.
    let committed = task
        .rounds
        .saturating_sub(usize::from(task.in_flight.is_some()));
    let mut numbers = Vec::new();
    for entry in fs::read_dir(&store.dir)? {
        let name = entry?.file_name();
        let number = name
            .to_str()
            .and_then(|text| text.strip_prefix("round-"))
            .and_then(|text| text.strip_suffix(".json"))
            .and_then(|text| text.parse::<usize>().ok());
        if let Some(number) = number.filter(|number| (1..=committed).contains(number)) {
            numbers.push(number);
        }
    }
    numbers.extend(task.recoveries.iter().map(|recovery| recovery.round));
    if task.in_flight.is_some() {
        numbers.push(task.rounds);
    }
    numbers.sort_unstable();
    numbers.dedup();

    let mut later_attempts = BTreeSet::new();
    let mut timeline = Vec::new();
    for number in numbers.into_iter().rev() {
        if task.interrupted_round(number) {
            if selected.is_none_or(|selected| selected == number) {
                let mut block = Vec::new();
                write_interrupted(&mut block, &task, &store, number, selected.is_some())?;
                timeline.push(block);
            }
            continue;
        }
        let round: Round = serde_json::from_reader(File::open(store.round_path(number))?)?;
        if selected.is_none_or(|selected| selected == number) {
            let mut block = Vec::new();
            let (label, note) = summarize(&task, number, &round, &later_attempts);
            let mut action = round.action.clone();
            if let Some(kind) = round.kind {
                action.push_str(&format!(" [{}]", kind.label()));
            }
            if let Some(next) = round.escalated_to {
                action.push_str(&format!(" → {}", next.label()));
            }
            writeln!(block, "│")?;
            writeln!(
                block,
                "├─ {number:02}  {label:<12} {}  ·  model {} / tools {}",
                preview(&action, 52),
                round.model_calls,
                round.tool_calls()
            )?;
            if selected.is_some() && round.model_calls > 0 && !round.output.is_empty() {
                let heading = if matches!(label, "PLANNED" | "REPLANNED")
                    || serde_json::from_str::<Submission>(json_body(&round.output)).is_ok()
                {
                    "Model output"
                } else {
                    "Recorded round output"
                };
                writeln!(block, "│      {heading}")?;
                for line in round.output.lines() {
                    writeln!(block, "│        {}", terminal_text(line))?;
                }
            } else if !note.is_empty() {
                let limit = if selected.is_some() { 420 } else { 116 };
                writeln!(block, "│      {}", preview(&note, limit))?;
            }
            if selected.is_some() {
                for (index, tool) in round.tools.iter().enumerate() {
                    let status = if tool.ok { "OK" } else { "FAIL" };
                    writeln!(
                        block,
                        "│      {}. [{status}] {}",
                        index + 1,
                        preview(&tool.cmd, 180)
                    )?;
                    let excerpt = clipped(&tool.result, 320);
                    let mut lines = excerpt.lines().filter(|line| !line.trim().is_empty());
                    for line in lines.by_ref().take(6) {
                        writeln!(block, "│          {}", preview(line, 320))?;
                    }
                    if lines.next().is_some() {
                        writeln!(block, "│          …")?;
                    }
                }
            }
            timeline.push(block);
            if selected.is_some() {
                break;
            }
        }
        if let Some(step) = round.action.strip_prefix("step ") {
            later_attempts.insert(step.to_owned());
        }
    }
    if let Some(number) = selected.filter(|_| timeline.is_empty()) {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("round {number} has no recorded evidence"),
        ));
    }

    let mut out = io::stdout().lock();
    writeln!(out, "{id}  [{:?}]", task.status)?;
    writeln!(
        out,
        "    {} model calls · {} tool calls · {} rounds started",
        task.model_calls, task.tool_calls, task.rounds
    )?;
    writeln!(out, "    Goal  {}", preview(&task.spec.goal, 116))?;
    if timeline.is_empty() {
        writeln!(out, "    No committed rounds yet")?;
    }
    for block in timeline.iter().rev() {
        out.write_all(block)?;
    }
    writeln!(out, "└─ {:?}  {}", task.status, preview(&task.reason, 116))?;
    let artifacts: BTreeSet<_> = task
        .steps
        .iter()
        .flat_map(|step| step.artifacts.iter().map(String::as_str))
        .collect();
    if !artifacts.is_empty() {
        let names = artifacts.into_iter().collect::<Vec<_>>().join(", ");
        writeln!(out, "   Artifacts  {}", preview(&names, 116))?;
    }
    Ok(0)
}

fn write_interrupted(
    out: &mut impl Write,
    task: &Task,
    store: &TaskStore,
    number: usize,
    detailed: bool,
) -> io::Result<()> {
    let recovery = task
        .recoveries
        .iter()
        .find(|recovery| recovery.round == number);
    let action = recovery
        .map(|recovery| recovery.action.as_str())
        .or_else(|| task.in_flight.as_deref().filter(|_| number == task.rounds))
        .unwrap_or_default();
    let status = if recovery.is_some() {
        "RECONCILED"
    } else if task.status == Status::Running {
        "IN FLIGHT"
    } else {
        "INTERRUPTED"
    };
    writeln!(out, "│")?;
    writeln!(out, "├─ {number:02}  {status}  {}", preview(action, 52))?;
    if let Some(recovery) = recovery {
        writeln!(out, "│      {}", preview(&recovery.note, 116))?;
    }
    let Some(attempts) = store.attempts(number)? else {
        writeln!(out, "│      No tool journal for this round")?;
        return Ok(());
    };
    for (index, attempt) in attempts.iter().enumerate() {
        let status = match &attempt.result {
            Some(result) if result.ok => "OK",
            Some(_) => "FAIL",
            None => "NO RECEIPT",
        };
        writeln!(
            out,
            "│      {}. [{status}] {}",
            index + 1,
            preview(&attempt.command, 180)
        )?;
        if let Some(result) = attempt.result.as_ref().filter(|_| detailed) {
            writeln!(out, "│          {}", preview(&result.result, 320))?;
        }
    }
    Ok(())
}

fn summarize(
    task: &Task,
    number: usize,
    round: &Round,
    later_attempts: &BTreeSet<String>,
) -> (&'static str, String) {
    match round.action.as_str() {
        "replan" if round.plan_replaced => ("REPLANNED", round.output.clone()),
        "replan" => ("PLAN ISSUE", round.output.clone()),
        "plan" => match parse_plan(&round.output) {
            Ok(plan) => {
                let steps: Vec<_> = plan
                    .steps
                    .iter()
                    .map(|step| {
                        let node = format!("{}[{}]", step.id, step.kind.label());
                        if step.needs.is_empty() {
                            node
                        } else {
                            format!("{node} ← {}", step.needs.join(" + "))
                        }
                    })
                    .collect();
                ("PLANNED", steps.join(" · "))
            }
            Err(_) => ("PLAN ISSUE", round.output.clone()),
        },
        "acceptance" => {
            let label = if task.status == Status::Done && task.rounds == number {
                "PASS"
            } else if !round.output.is_empty() || round.tools.iter().any(|tool| !tool.ok) {
                "FAIL"
            } else {
                "UNFINISHED"
            };
            let note = if round.output.is_empty() {
                round
                    .tools
                    .last()
                    .map(|tool| tool.result.clone())
                    .unwrap_or_default()
            } else {
                round.output.clone()
            };
            (label, note)
        }
        action => {
            let id = action.strip_prefix("step ").unwrap_or(action);
            if let Some(step) = task.steps.iter().find(|step| step.spec.id == id) {
                if step.completed_at_round == Some(number) {
                    return ("COMPLETE", step.note.clone());
                }
                if step.last_round == Some(number) && step.waiting_for.is_some() {
                    return ("WAITING", step.note.clone());
                }
                if step.last_round == Some(number) && task.status == Status::Blocked {
                    if let Ok(Submission::Blocked { note }) =
                        serde_json::from_str(json_body(&round.output))
                    {
                        return ("BLOCKED", note);
                    }
                }
            }
            if let Ok(Submission::Wait { trigger, note }) =
                serde_json::from_str(json_body(&round.output))
            {
                return ("WAIT REQUEST", format!("{trigger} · {note}"));
            }
            let label = if later_attempts.contains(id) {
                "RETRIED"
            } else {
                "ATTEMPT"
            };
            (label, round.output.clone())
        }
    }
}

fn preview(text: &str, budget: usize) -> String {
    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    clipped(&terminal_text(&one_line), budget)
}

// Model and tool outputs can contain terminal escape sequences.
pub(super) fn terminal_text(text: &str) -> String {
    text.chars()
        .map(|ch| if ch.is_control() { '�' } else { ch })
        .collect()
}
