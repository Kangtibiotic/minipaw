use std::collections::BTreeSet;
use std::fs::File;
use std::io;

use crate::llm::ChatMessage;
use crate::memory::clipped;
use crate::minicore::MiniCore;

use super::{
    invalid, live_event, parse_plan_with_retained_steps, task_context, Round, Step, Task,
    TaskStore, MAX_STEPS,
};

pub(super) const STALL_ROUNDS: usize = 3;

pub(super) fn track(task: &mut Task, store: &TaskStore, round: &Round) -> io::Result<()> {
    if let Some(&baseline) = task.stalled_rounds.first() {
        let prior: Round = serde_json::from_reader(File::open(store.round_path(baseline))?)?;
        let unchanged = prior.action == round.action
            && round
                .tools
                .iter()
                .filter(|tool| tool.ok && !tool.cmd.starts_with("evidence "))
                .all(|tool| {
                    prior.tools.iter().any(|previous| {
                        previous.cmd == tool.cmd && previous.ok && previous.result == tool.result
                    })
                });
        if !unchanged {
            task.stalled_rounds.clear();
        }
    }
    if task.stalled_rounds.len() < STALL_ROUNDS {
        task.stalled_rounds.push(task.rounds);
    }
    Ok(())
}

pub(super) fn run(
    core: &mut MiniCore,
    store: &TaskStore,
    task: &mut Task,
    round: &mut Round,
    max_steps: usize,
    previous_reason: &str,
    live: bool,
) -> io::Result<()> {
    let mut context = task_context(task, store, previous_reason)?;
    let retained = |step: &&Step| step.completed_at_round.is_some() || step.waiting_for.is_some();
    let keep_ids: BTreeSet<_> = task
        .steps
        .iter()
        .filter(retained)
        .map(|step| step.spec.id.clone())
        .collect();
    let max_steps = max_steps.min(MAX_STEPS - keep_ids.len());
    if max_steps == 0 {
        task.stalled_rounds.clear();
        task.reason = "No room to replace pending steps".to_owned();
        return Ok(());
    }
    context.push_str(&format!(
        "\nReplace the remaining pending steps with at most {max_steps} revised steps. Retained step IDs: {keep_ids:?}.\nRepeated rounds without an accepted step or new successful tool observations:"
    ));
    for number in std::mem::take(&mut task.stalled_rounds) {
        let prior: Round = serde_json::from_reader(File::open(store.round_path(number))?)?;
        context.push_str(&format!(
            "\nRound {number}, {}: {}\n",
            prior.action,
            clipped(&prior.output, 220)
        ));
        for (index, tool) in prior.tools.iter().enumerate() {
            context.push_str(&format!(
                "Tool {} (ok={}): {}\n{}\n",
                index + 1,
                tool.ok,
                clipped(&tool.cmd, 120),
                clipped(&tool.result, 220)
            ));
        }
    }
    const PROMPT: &str = "Revise a stalled task plan using the tool evidence. Group actions by observable milestone and leave individual calls and sequence numbers to the executor. Identify which prerequisite, action, permission or input is missing. Write the needed action and how to verify it in the new step goals. Preserve completed steps and steps with declared waits by omitting them from the replacement; dependencies can reference their existing IDs. For a restriction outside the task's control, have a step report the specific blocker rather than repeat an unchanged action. Give every step a kind: \"what\" answers from notes without tools, \"why\" inspects with read-only commands, \"how\" writes files, runs scripts or changes state. Set \"read_only\":true for steps whose result only requires inspection. Keep each goal within 512 bytes. Return only JSON of the form {\"steps\":[{\"id\":\"short-id\",\"kind\":\"how\",\"goal\":\"action and evidence\",\"needs\":[]}]} within the supplied step limit.";
    round.model_calls = 1;
    match core.llm.try_chat(PROMPT, &[ChatMessage::user(context)]) {
        Ok(response) => {
            if live {
                live_event("Model · revised plan", &response);
            }
            let plan = parse_plan_with_retained_steps(&response, &keep_ids).and_then(|plan| {
                if plan.steps.len() > max_steps {
                    return Err(invalid(format!(
                        "Revised plan must fit within {max_steps} steps"
                    )));
                }
                if plan.steps.iter().eq(task
                    .steps
                    .iter()
                    .filter(|step| !retained(step))
                    .map(|step| &step.spec))
                {
                    return Err(invalid("Revised plan repeated the stalled plan"));
                }
                Ok(plan)
            });
            match plan {
                Ok(plan) => {
                    task.steps.retain(|step| keep_ids.contains(&step.spec.id));
                    task.steps.extend(plan.steps.into_iter().map(Step::from));
                    task.reason =
                        "Replaced pending steps after repeated rounds without new successful observations".to_owned();
                    round.plan_replaced = true;
                }
                Err(err) => task.reason = format!("Invalid revised plan: {err}"),
            }
            round.output = response;
        }
        Err(err) => {
            if live {
                live_event("Model request failed", &err);
            }
            task.reason = format!("Revision model request failed: {}", clipped(&err, 340));
            round.output = err;
        }
    }
    Ok(())
}
