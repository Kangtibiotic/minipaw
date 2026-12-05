use std::io::{self, Read};
use std::path::Path;

use ring::digest::{Context, SHA256};
use serde::{Deserialize, Serialize};

use crate::minicore::ExecRecord;
use crate::tools::{open_regular, ToolRunner};
use crate::types::PlanStepKind;

use super::{
    checked_path, invalid, journal::Journal, live_event, read_limited, relative_path, Task,
    TaskStore, MAX_CHECK_FILE,
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Check {
    File {
        path: String,
        contains: String,
    },
    Command {
        program: String,
        #[serde(default)]
        args: Vec<String>,
        /// Opt in for deterministic, read-only checks in a stable environment.
        /// List all mutable inputs, including the verifier if it can change.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        reuse_inputs: Vec<String>,
    },
}

type Fingerprints = Vec<[u8; 32]>;

// The flattened record keeps interrupted acceptance state readable across versions.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct CheckReceipt {
    #[serde(flatten)]
    pub(super) result: ExecRecord,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) inputs: Option<Fingerprints>,
}

impl From<ExecRecord> for CheckReceipt {
    fn from(result: ExecRecord) -> Self {
        Self {
            result,
            inputs: None,
        }
    }
}

pub(super) enum Verification {
    Resume(CheckReceipt),
    Reuse(CheckReceipt),
    Run { stale: bool },
}

impl Check {
    pub(super) fn validate(&self) -> io::Result<()> {
        match self {
            Self::File { path, contains }
                if relative_path(Path::new(path)) && !contains.is_empty() => Ok(()),
            Self::Command { program, reuse_inputs, .. }
                if !program.trim().is_empty()
                    && reuse_inputs.iter().all(|path| relative_path(Path::new(path))) => Ok(()),
            _ => Err(invalid("file checks need a relative path and nonempty text, and command checks need a program and relative reuse_inputs")),
        }
    }

    pub(crate) fn reusable(&self) -> bool {
        matches!(self, Self::Command { reuse_inputs, .. } if !reuse_inputs.is_empty())
    }

    pub(crate) fn description(&self) -> String {
        match self {
            Self::File { path, .. } => format!("file check {path}"),
            Self::Command { program, args, .. } => format!("command check {program} {args:?}"),
        }
    }

    fn fingerprints(&self, tools: &ToolRunner) -> io::Result<Fingerprints> {
        let Self::Command { reuse_inputs, .. } = self else {
            return Ok(Vec::new());
        };
        tools.project_io(|| {
            reuse_inputs
                .iter()
                .map(|input| {
                    let path = checked_path(&tools.policy().workspace, Path::new(input))?;
                    let mut file = open_regular(&path)?;
                    let mut digest = Context::new(&SHA256);
                    let mut buffer = [0; 8192];
                    loop {
                        let count = file.read(&mut buffer)?;
                        if count == 0 {
                            break;
                        }
                        digest.update(&buffer[..count]);
                    }
                    Ok(digest.finish().as_ref().try_into().unwrap())
                })
                .collect()
        })
    }

    pub(super) fn matches(&self, tools: &ToolRunner, receipt: &CheckReceipt) -> bool {
        receipt.inputs.as_ref().is_some_and(|inputs| {
            self.fingerprints(tools)
                .is_ok_and(|current| current == *inputs)
        })
    }

    pub(super) fn run(&self, tools: &ToolRunner, cmd: String) -> CheckReceipt {
        let workdir = &tools.policy().workspace;
        let inputs = if self.reusable() {
            match self.fingerprints(tools) {
                Ok(inputs) => Some(inputs),
                Err(err) => {
                    return ExecRecord {
                        cmd,
                        ok: false,
                        result: format!("Cannot fingerprint declared check inputs: {err}"),
                    }
                    .into()
                }
            }
        } else {
            None
        };
        let (mut ok, mut result) = match self {
            Self::File { path, contains } => {
                let result = tools.project_io(|| {
                    let file = checked_path(workdir, Path::new(path))?;
                    read_limited(&file, MAX_CHECK_FILE)
                })
                    .and_then(|data| String::from_utf8(data).map_err(invalid))
                    .and_then(|text| {
                        if text.contains(contains) {
                            Ok(())
                        } else {
                            Err(invalid("expected text was absent"))
                        }
                    });
                (
                    result.is_ok(),
                    result
                        .err()
                        .map_or_else(|| "matched".to_owned(), |err| err.to_string()),
                )
            }
            Self::Command { program, args, .. } => {
                let result = tools.run_step(&PlanStepKind::Exec {
                    program: program.clone(),
                    args: args.clone(),
                });
                (result.ok, result.output)
            }
        };
        if let Some(inputs) = &inputs {
            if !self
                .fingerprints(tools)
                .is_ok_and(|current| current == *inputs)
            {
                ok = false;
                result.push_str("\nDeclared inputs changed while the check ran.");
            }
        }
        CheckReceipt {
            result: ExecRecord { cmd, ok, result },
            inputs,
        }
    }
}

pub(super) fn describe_previews(checks: &[Check], context: &mut String) {
    if checks.iter().any(Check::reusable) {
        context.push_str("\nThe runtime can save reusable receipts for these declared checks. When your changes for a deliverable are finished and the check's inputs exist, run the matching check with EXEC: check <number> before submitting. The runtime will decide whether to reuse the receipt at acceptance.\n");
        for (index, check) in checks
            .iter()
            .enumerate()
            .filter(|(_, check)| check.reusable())
        {
            context.push_str(&format!("- {}: {}\n", index + 1, check.description()));
        }
    }
}

pub(crate) fn preview(
    checks: &[Check],
    request: &str,
    command: &str,
    tools: &ToolRunner,
    journal: &mut Journal,
    live: bool,
) -> io::Result<ExecRecord> {
    let check = request
        .trim()
        .parse::<usize>()
        .ok()
        .and_then(|number| number.checked_sub(1))
        .and_then(|index| {
            checks
                .get(index)
                .filter(|check| check.reusable())
                .map(|check| (index, check))
        });
    let Some((index, check)) = check else {
        return journal.run(command, None, || ExecRecord {
            cmd: command.to_owned(),
            ok: false,
            result: "Use a declared reusable check number from the selected step.".to_owned(),
        });
    };
    let description = check.description();
    journal
        .run_check(command, index, true, || {
            if live {
                live_event(
                    "Declared check · executing",
                    &format!("{}: {description}", index + 1),
                );
            }
            check.run(tools, command.to_owned())
        })
        .map(|receipt| receipt.result)
}

pub(super) fn prepare(
    task: &Task,
    store: &TaskStore,
    tools: &ToolRunner,
) -> io::Result<Vec<Verification>> {
    let mut previews = vec![None; task.spec.checks.len()];
    let mut missing = task
        .spec
        .checks
        .iter()
        .filter(|check| check.reusable())
        .count();
    if missing > 0 {
        for number in (1..=task.rounds).rev() {
            // Only published, committed rounds can supply preview receipts.
            if task.interrupted_round(number) || !store.round_path(number).is_file() {
                continue;
            }
            for (tool, attempt) in store
                .attempts(number)?
                .unwrap_or_default()
                .into_iter()
                .enumerate()
                .rev()
            {
                let (Some(metadata), Some(result)) = (attempt.check, attempt.result) else {
                    continue;
                };
                if !metadata.preview
                    || !result.ok
                    || metadata.inputs.is_none()
                    || !task
                        .spec
                        .checks
                        .get(metadata.index)
                        .is_some_and(Check::reusable)
                {
                    continue;
                }
                if let Some(slot) = previews
                    .get_mut(metadata.index)
                    .filter(|slot| slot.is_none())
                {
                    *slot = Some((
                        number,
                        tool + 1,
                        CheckReceipt {
                            result,
                            inputs: metadata.inputs,
                        },
                    ));
                    missing -= 1;
                }
            }
            if missing == 0 {
                break;
            }
        }
    }
    let resumed = task.acceptance_resume.as_deref().unwrap_or_default();
    Ok(task
        .spec
        .checks
        .iter()
        .zip(previews)
        .enumerate()
        .map(|(index, (check, preview))| {
            if let Some(receipt) = resumed.get(index) {
                if !receipt.result.ok || !check.reusable() || check.matches(tools, receipt)
                {
                    return Verification::Resume(receipt.clone());
                }
            }
            let stale = resumed.get(index).is_some() || preview.is_some();
            if let Some((number, tool, mut receipt)) = preview {
                if check.matches(tools, &receipt) {
                    receipt.result.cmd = check.description();
                    receipt.result.result = format!(
                        "Reused check {} receipt from round {number}, tool {tool}.\n{}",
                        index + 1,
                        receipt.result.result,
                    );
                    return Verification::Reuse(receipt);
                }
            }
            Verification::Run { stale }
        })
        .collect())
}

pub(super) fn reserve(plan: &[Verification], checks: &[Check], remaining: usize) -> usize {
    let required = plan
        .iter()
        .filter(|item| matches!(item, Verification::Run { .. }))
        .count();
    // An earlier check can invalidate a later receipt during acceptance.
    let possible = plan
        .iter()
        .zip(checks)
        .filter(|(item, check)| matches!(item, Verification::Run { .. }) || check.reusable())
        .count();
    required.max(possible.min(remaining))
}
