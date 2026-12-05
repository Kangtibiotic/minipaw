use std::collections::BTreeSet;
use std::fs::File;
use std::io;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::minicore::ExecRecord;

use super::{checks::CheckReceipt, invalid, write_json, Round, Task, TaskStore};

#[derive(Serialize, Deserialize)]
struct Checkpoint {
    task: Task,
    round: Round,
}

#[derive(Serialize)]
struct CheckpointRef<'a> {
    task: &'a Task,
    round: &'a Round,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Recovery {
    pub(super) round: usize,
    pub(super) action: String,
    pub(super) note: String,
    /// Set when the interrupted round was classified for automatic replay.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) replay_safe: bool,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Attempt {
    pub(super) command: String,
    pub(super) external: Option<String>,
    pub(super) result: Option<ExecRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) check: Option<CheckAttempt>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct CheckAttempt {
    pub(super) index: usize,
    pub(super) preview: bool,
    pub(super) inputs: Option<Vec<[u8; 32]>>,
}

pub(crate) struct Journal {
    path: PathBuf,
    attempts: Vec<Attempt>,
    recovered_commands: BTreeSet<String>,
}

impl Journal {
    pub(super) fn create(store: &TaskStore, task: &Task) -> io::Result<Self> {
        let mut recovered_commands = BTreeSet::new();
        // Historical why rounds marked replay-safe could have dispatched external programs.
        for recovery in &task.recoveries {
            if let Some(attempts) = store.attempts(recovery.round)? {
                recovered_commands.extend(attempts.into_iter().filter_map(|item| item.external));
            }
        }
        let journal = Self {
            path: store.journal_path(task.rounds),
            attempts: Vec::new(),
            recovered_commands,
        };
        write_json(&journal.path, &journal.attempts)?;
        Ok(journal)
    }

    pub(crate) fn run(
        &mut self,
        command: &str,
        external: Option<String>,
        execute: impl FnOnce() -> ExecRecord,
    ) -> io::Result<ExecRecord> {
        let suppressed = external
            .as_ref()
            .is_some_and(|key| self.recovered_commands.contains(key));
        self.begin(
            command,
            if suppressed { None } else { external },
            None,
        )?;
        let result = if suppressed {
            ExecRecord {
                cmd: command.to_owned(),
                ok: false,
                result: "This exact external command was attempted in an interrupted round. Use its evidence and reconcile the workspace before continuing.".to_owned(),
            }
        } else {
            execute()
        };
        self.finish(&result)?;
        Ok(result)
    }

    pub(super) fn run_check(
        &mut self,
        command: &str,
        index: usize,
        preview: bool,
        execute: impl FnOnce() -> CheckReceipt,
    ) -> io::Result<CheckReceipt> {
        self.begin(command, None, Some(CheckAttempt { index, preview, inputs: None }))?;
        let receipt = execute();
        self.attempts.last_mut().unwrap().check.as_mut().unwrap().inputs = receipt.inputs.clone();
        self.finish(&receipt.result)?;
        Ok(receipt)
    }

    fn begin(&mut self, command: &str, external: Option<String>, check: Option<CheckAttempt>) -> io::Result<()> {
        self.attempts.push(Attempt {
            command: command.to_owned(),
            external,
            result: None,
            check,
        });
        write_json(&self.path, &self.attempts)
    }

    fn finish(&mut self, result: &ExecRecord) -> io::Result<()> {
        self.attempts.last_mut().unwrap().result = Some(result.clone());
        write_json(&self.path, &self.attempts)
    }
}

impl TaskStore {
    fn journal_path(&self, round: usize) -> PathBuf {
        self.dir.join(format!("round-{round}-tools.json"))
    }

    pub(super) fn attempts(&self, round: usize) -> io::Result<Option<Vec<Attempt>>> {
        match File::open(self.journal_path(round)) {
            Ok(file) => Ok(Some(serde_json::from_reader(file)?)),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                // Older workers saved the receipts just before updating the task state.
                let file = match File::open(self.round_path(round)) {
                    Ok(file) => file,
                    Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
                    Err(err) => return Err(err),
                };
                let saved: Round = serde_json::from_reader(file)?;
                let attempts = saved
                    .tools
                    .into_iter()
                    .map(|result| Attempt {
                        command: result.cmd.clone(),
                        external: None,
                        result: Some(result),
                        check: None,
                    })
                    .collect();
                Ok(Some(attempts))
            }
            Err(err) => Err(err),
        }
    }

    pub(super) fn commit(&self, task: &Task, round: &Round) -> io::Result<()> {
        // Write the round and resulting task state together before publishing either.
        write_json(
            &self.dir.join("checkpoint.json"),
            &CheckpointRef { task, round },
        )?;
        self.publish(task, round)
    }

    pub(super) fn restore(&self, task: &mut Task) -> io::Result<()> {
        if task.in_flight.is_none() {
            return Ok(());
        }
        let file = match File::open(self.dir.join("checkpoint.json")) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err),
        };
        let Checkpoint { task: next, round } = serde_json::from_reader(file)?;
        if next.rounds == task.rounds {
            if next.in_flight.is_some()
                || task.in_flight.as_deref() != Some(round.action.as_str())
                || next.project_dir != task.project_dir
                || next.project_sandbox != task.project_sandbox
                || next.workdir != task.workdir
            {
                return Err(invalid("invalid round checkpoint"));
            }
            self.publish(&next, &round)?;
            *task = next;
        }
        Ok(())
    }

    fn publish(&self, task: &Task, round: &Round) -> io::Result<()> {
        write_json(&self.round_path(task.rounds), round)?;
        self.save(task)
    }
}
