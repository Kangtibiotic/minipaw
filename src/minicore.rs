use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use crate::advisor::{
    apply_advice_scoped, parse_advice, review_outputs, write_proposal, AdvisorAdvice, ReviewVerdict,
};
use crate::channels::AgentHandler;
use crate::llm::{ChatMessage, LlmClient, OfflineLlm};
use crate::memory::MemoryStore;
use crate::planner::classify_message;
use crate::prompts::PromptStore;
use crate::skills::SkillRegistry;
use crate::tools::ToolRunner;
use crate::types::{AdvisorMode, AgentChoice, MessageClass, TaskId, TaskStatus};

const DEFAULT_MAX_SESSION_STEPS: usize = 16;
const CONTEXT_MAX_BYTES: usize = 6144;
const MEMORY_INDEX_LIMIT: usize = 12;
const MEMORY_DETAIL_LIMIT: usize = 4;
const MEMORY_DETAIL_BYTES: usize = 512;
const MAX_ADVISOR_RULES_PER_CLASS: usize = 32;
const MAX_EXEC_DIRECTIVES_PER_RESPONSE: usize = 16;

// Embedded at compile time so it is always available regardless of install path.
const SOUL: &str = include_str!("../SOUL.md");

pub struct IncomingMessage {
    pub text: String,
    pub context_id: Option<String>,
    pub source: String,
    pub subclass: Option<String>,
}

pub struct SessionReport {
    pub task_id: TaskId,
    pub class: MessageClass,
    pub output: String,
    pub steps: usize,
}

#[derive(Debug, Clone)]
pub struct ExecRecord {
    pub cmd: String,
    pub ok: bool,
    pub result: String,
}

#[derive(Debug, Clone)]
pub struct SessionTrace {
    pub output: String,
    pub steps: usize,
    pub execs: Vec<ExecRecord>,
}

impl SessionTrace {
    pub fn empty(output: String, steps: usize) -> Self {
        Self {
            output,
            steps,
            execs: Vec::new(),
        }
    }
}

pub struct MiniCore {
    pub(crate) memory: Box<dyn MemoryStore>,
    pub(crate) llm: Box<dyn LlmClient>,
    advisor: Option<Box<dyn LlmClient>>,
    advisor_mode: AdvisorMode,
    advisor_routing: BTreeMap<MessageClass, AgentChoice>,
    tools: ToolRunner,
    skills: SkillRegistry,
    prompts: PromptStore,
    agents: Vec<Box<dyn AgentHandler>>,
    os_info: String,
}

impl MiniCore {
    pub fn new(
        memory: Box<dyn MemoryStore>,
        llm: Box<dyn LlmClient>,
        tools: ToolRunner,
        skills: SkillRegistry,
        prompts: PromptStore,
    ) -> Self {
        Self {
            memory,
            llm,
            advisor: None,
            advisor_mode: AdvisorMode::Work,
            advisor_routing: BTreeMap::new(),
            os_info: detect_os_info(),
            tools,
            skills,
            prompts,
            agents: Vec::new(),
        }
    }

    pub fn set_advisor(
        &mut self,
        advisor: Box<dyn LlmClient>,
        mode: AdvisorMode,
        routing: BTreeMap<MessageClass, AgentChoice>,
    ) {
        self.advisor = Some(advisor);
        self.advisor_mode = mode;
        self.advisor_routing = routing;
    }

    pub fn register(&mut self, agent: Box<dyn AgentHandler>) {
        self.agents.push(agent);
    }

    pub fn has_advisor(&self) -> bool {
        self.advisor.is_some()
    }

    pub fn reload_skills(&mut self) {
        self.skills = SkillRegistry::load(&self.prompts.workspace().join("skills"));
    }

    pub fn prompts(&self) -> &PromptStore {
        &self.prompts
    }

    pub fn memory(&self) -> &dyn MemoryStore {
        self.memory.as_ref()
    }

    pub fn memory_mut(&mut self) -> &mut dyn MemoryStore {
        self.memory.as_mut()
    }

    pub fn agents(&self) -> impl Iterator<Item = &str> {
        self.agents.iter().map(|a| a.name())
    }

    pub fn run_exec(&self, command: &str) -> String {
        self.dispatch_exec(command)
    }

    pub fn process(&mut self, msg: IncomingMessage) -> SessionReport {
        if msg.text.trim() == "/new" {
            if let Some(ref cid) = msg.context_id {
                self.memory.delete_fact(&format!("ctx:{cid}"));
            }
            let task = self.memory.create_task("/new");
            self.memory.append_message(task.id, "user", "/new");
            self.memory
                .append_message(task.id, "assistant", "New conversation started.");
            self.memory.update_task_status(task.id, TaskStatus::Done);
            return SessionReport {
                task_id: task.id,
                class: MessageClass::MiniHow,
                output: "New conversation started.".to_owned(),
                steps: 0,
            };
        }

        let (prior_task_id, context) = self.assemble_context(&msg);

        let class = if msg.subclass.is_some() {
            MessageClass::MiniHow
        } else {
            classify_message(&context, self.llm.as_mut())
        };

        // Skill-override: if a registered executable skill matches the input
        // and the classifier chose miniwhat (no tool access), upgrade to minihow
        // so the EXEC/DONE loop can invoke it. This compensates for small models
        // that conflate "query a fact" with "run a tool to get a live value".
        let class = if class == MessageClass::MiniWhat
            && self.skills.match_for_input(&msg.text).is_some()
        {
            println!("classify class=minihow (skill-override)");
            MessageClass::MiniHow
        } else {
            class
        };

        let task_id = if let Some(tid) = prior_task_id {
            tid
        } else {
            let task = self.memory.create_task(&msg.text);
            if let Some(ref cid) = msg.context_id {
                self.memory
                    .set_fact(&format!("ctx:{cid}"), &task.id.0.to_string());
            }
            task.id
        };

        let executor = self.choose_executor(class);
        println!(
            "minicore task={task_id} class={class} source={} resumed={} advisor_mode={} executor={}",
            msg.source,
            prior_task_id.is_some(),
            self.advisor_mode,
            executor
        );
        self.memory.append_message(task_id, "user", &msg.text);
        self.memory.update_task_status(task_id, TaskStatus::Running);
        let trace = self.run_with_executor(
            task_id,
            &msg.text,
            &context,
            class,
            msg.subclass.as_deref(),
            executor,
        );
        if self.should_shadow_review() {
            self.run_advisor_review(task_id, &context, class, executor, &trace.output);
        }
        let final_status = if trace.output.starts_with("error:") {
            TaskStatus::Failed
        } else {
            TaskStatus::Done
        };
        self.memory.update_task_status(task_id, final_status);
        self.memory
            .append_message(task_id, "assistant", &trace.output);

        SessionReport {
            task_id,
            class,
            output: trace.output,
            steps: trace.steps,
        }
    }

    fn choose_executor(&self, class: MessageClass) -> AgentChoice {
        if self.advisor.is_none() {
            return AgentChoice::Primary;
        }
        match self.advisor_mode {
            AdvisorMode::Training => AgentChoice::Advisor,
            AdvisorMode::Trial | AdvisorMode::Work => self
                .advisor_routing
                .get(&class)
                .copied()
                .unwrap_or(AgentChoice::Primary),
        }
    }

    fn should_shadow_review(&self) -> bool {
        self.advisor.is_some()
            && matches!(
                self.advisor_mode,
                AdvisorMode::Training | AdvisorMode::Trial
            )
    }

    fn run_with_executor(
        &mut self,
        task_id: TaskId,
        input: &str,
        context: &str,
        class: MessageClass,
        subclass: Option<&str>,
        executor: AgentChoice,
    ) -> SessionTrace {
        match executor {
            AgentChoice::Primary => {
                let mut llm = std::mem::replace(&mut self.llm, Box::new(OfflineLlm));
                let result =
                    self.run_session(task_id, input, context, class, subclass, llm.as_mut(), true);
                self.llm = llm;
                result
            }
            AgentChoice::Advisor => {
                let Some(mut advisor) = self.advisor.take() else {
                    return self.run_with_executor(
                        task_id,
                        input,
                        context,
                        class,
                        subclass,
                        AgentChoice::Primary,
                    );
                };
                let result = self.run_session(
                    task_id,
                    input,
                    context,
                    class,
                    subclass,
                    advisor.as_mut(),
                    true,
                );
                self.advisor = Some(advisor);
                result
            }
        }
    }

    pub fn run_eval(
        &mut self,
        executor: AgentChoice,
        task: &str,
        subclass: Option<&str>,
    ) -> SessionTrace {
        let state_snapshot = snapshot_robot_state(&self.prompts);
        let task_id = TaskId(0);
        let trace = match executor {
            AgentChoice::Primary => {
                let mut llm = std::mem::replace(&mut self.llm, Box::new(OfflineLlm));
                let trace = self.run_session(
                    task_id,
                    task,
                    task,
                    MessageClass::MiniHow,
                    subclass,
                    llm.as_mut(),
                    false,
                );
                self.llm = llm;
                trace
            }
            AgentChoice::Advisor => {
                let Some(mut advisor) = self.advisor.take() else {
                    restore_robot_state(&state_snapshot);
                    return SessionTrace::empty("advisor not configured".to_owned(), 0);
                };
                let trace = self.run_session(
                    task_id,
                    task,
                    task,
                    MessageClass::MiniHow,
                    subclass,
                    advisor.as_mut(),
                    false,
                );
                self.advisor = Some(advisor);
                trace
            }
        };
        restore_robot_state(&state_snapshot);
        trace
    }

    pub fn clear_robot_state(&self) {
        let _ = fs::remove_file(robot_state_file(&self.prompts));
    }

    pub fn ask_advisor_critique(
        &mut self,
        task: &str,
        subclass: Option<&str>,
        primary_trace: &SessionTrace,
        advisor_trace: &SessionTrace,
        extra_rubric: &str,
    ) -> (String, Option<AdvisorAdvice>) {
        let Some(advisor) = self.advisor.as_mut() else {
            return ("advisor not configured".to_owned(), None);
        };
        let class = MessageClass::MiniHow;
        let current_prompt = self.prompts.read_class_with_subclass(class, subclass);
        let prompt = advisor_critique_prompt(
            task,
            subclass,
            primary_trace,
            advisor_trace,
            &current_prompt,
            &self.skills.index_text(),
            extra_rubric,
        );
        let response = advisor.chat(
            "You are a strict teacher for a smaller tool-using agent.",
            &[ChatMessage::user(prompt)],
        );
        let advice = parse_advice(class, &response);
        (response, advice)
    }

    fn run_advisor_review(
        &mut self,
        task_id: TaskId,
        context: &str,
        class: MessageClass,
        served_by: AgentChoice,
        served_output: &str,
    ) {
        let shadow_choice = match served_by {
            AgentChoice::Primary => AgentChoice::Advisor,
            AgentChoice::Advisor => AgentChoice::Primary,
        };
        let Some(shadow_output) = self.shadow_answer(context, shadow_choice) else {
            return;
        };
        let (primary_output, advisor_output) = match served_by {
            AgentChoice::Primary => (served_output.to_owned(), shadow_output),
            AgentChoice::Advisor => (shadow_output, served_output.to_owned()),
        };
        let review = review_outputs(class, served_by, &primary_output, &advisor_output);
        println!(
            "advisor review task={task_id} class={class} verdict={:?} similarity={:.2}",
            review.verdict, review.similarity
        );
        self.memory
            .append_message(task_id, "advisor-review", &review.render());

        if review.verdict == ReviewVerdict::Diverged {
            self.request_advisor_advice(task_id, context, class, &primary_output, &advisor_output);
        }
    }

    fn shadow_answer(&mut self, context: &str, choice: AgentChoice) -> Option<String> {
        let system = "Answer this task once, concisely. Do not ask for tools or another turn.";
        let messages = [ChatMessage::user(context.to_owned())];
        let response = match choice {
            AgentChoice::Primary => self.llm.chat(system, &messages),
            AgentChoice::Advisor => self.advisor.as_mut()?.chat(system, &messages),
        };
        let trimmed = response.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_owned())
        }
    }

    fn request_advisor_advice(
        &mut self,
        task_id: TaskId,
        context: &str,
        class: MessageClass,
        primary_output: &str,
        advisor_output: &str,
    ) {
        if self.advisor_mode == AdvisorMode::Work {
            return;
        }
        let current_prompt = self.prompts.read_class(class);
        let prompt = self.prompts.render_coach(&[
            ("class", &class.to_string()),
            ("task", context),
            ("primary_output", primary_output),
            ("advisor_output", advisor_output),
            ("current_prompt", &current_prompt),
            ("skills", &self.skills.index_text()),
        ]);
        let Some(advisor) = self.advisor.as_mut() else {
            return;
        };
        let response = advisor.chat(
            "You are a prompt and tool reliability coach for minipaw.",
            &[ChatMessage::user(prompt)],
        );
        let Some(advice) = parse_advice(class, &response) else {
            println!("advisor advice task={task_id} parsed=none");
            return;
        };
        if advice == AdvisorAdvice::NoChange {
            println!("advisor advice task={task_id} no-change");
            return;
        }
        if !self.advice_is_safe_to_apply(&advice) {
            println!("advisor advice task={task_id} skipped=safety-cap");
            return;
        }
        match self.advisor_mode {
            AdvisorMode::Training => {
                let workspace = self.prompts.workspace().to_owned();
                match apply_advice_scoped(&workspace, &self.prompts, &advice, None) {
                    Ok(outcome) => {
                        println!("advisor training task={task_id} applied={outcome}");
                        self.memory.append_message(
                            task_id,
                            "advisor-advice",
                            &format!("applied: {}", advice.summary()),
                        );
                        if matches!(advice, AdvisorAdvice::Skill { .. }) {
                            self.skills = SkillRegistry::load(&workspace.join("skills"));
                        }
                    }
                    Err(err) => eprintln!("advisor training apply failed: {err}"),
                }
            }
            AdvisorMode::Trial => {
                let workspace = self.prompts.workspace();
                match write_proposal(workspace, task_id, &advice) {
                    Ok(path) => {
                        println!("advisor trial task={task_id} proposal={}", path.display());
                        self.memory.append_message(
                            task_id,
                            "advisor-advice",
                            &format!("proposal: {} -> {}", advice.summary(), path.display()),
                        );
                    }
                    Err(err) => eprintln!("advisor proposal failed: {err}"),
                }
            }
            AdvisorMode::Work => {}
        }
    }

    fn advice_is_safe_to_apply(&self, advice: &AdvisorAdvice) -> bool {
        match advice {
            AdvisorAdvice::PromptRule { class, rule } => {
                prompt_rule_is_safe(rule)
                    && count_numbered_rules(&self.prompts.read_class(*class))
                        < MAX_ADVISOR_RULES_PER_CLASS
            }
            AdvisorAdvice::Skill { name, exec, .. } => {
                !name.contains('/')
                    && !exec.contains('\n')
                    && !exec.contains("rm -rf")
                    && !exec.contains("sudo")
            }
            AdvisorAdvice::NoChange => true,
        }
    }

    fn assemble_context(&self, msg: &IncomingMessage) -> (Option<TaskId>, String) {
        let Some(ref cid) = msg.context_id else {
            return (None, msg.text.clone());
        };

        let Some(raw_id) = self.memory.get_fact(&format!("ctx:{cid}")) else {
            return (None, msg.text.clone());
        };

        let Ok(id_num) = raw_id.parse::<u64>() else {
            return (None, msg.text.clone());
        };

        let task_id = TaskId(id_num);
        let history = self.memory.task_context(task_id, CONTEXT_MAX_BYTES);
        if history.is_empty() {
            return (Some(task_id), msg.text.clone());
        }

        let context = format!(
            "Conversation history:\n{history}\n\nNew message:\n{}",
            msg.text
        );
        (Some(task_id), context)
    }

    fn run_session(
        &mut self,
        task_id: TaskId,
        input: &str,
        context: &str,
        class: MessageClass,
        subclass: Option<&str>,
        llm: &mut dyn LlmClient,
        record_memory: bool,
    ) -> SessionTrace {
        match class {
            MessageClass::MiniHow => {
                self.run_minihow(task_id, input, context, subclass, llm, record_memory)
            }
            MessageClass::MiniWhy => self.run_miniwhy(task_id, context, llm, record_memory),
            MessageClass::MiniWhat => self.run_miniwhat(task_id, context, llm, record_memory),
        }
    }

    // MiniHow: execution task — proper multi-turn conversation with EXEC/DONE directives.
    fn run_minihow(
        &mut self,
        task_id: TaskId,
        input: &str,
        context: &str,
        subclass: Option<&str>,
        llm: &mut dyn LlmClient,
        record_memory: bool,
    ) -> SessionTrace {
        let workspace = self.tools.policy().workspace.display().to_string();
        let skills = self.skills.index_text();
        let system = self.prompts.render_class_with_subclass(
            MessageClass::MiniHow,
            subclass,
            &[
                ("soul", SOUL),
                ("os", &self.os_info),
                ("workspace", &workspace),
                ("skills", &skills),
            ],
        );

        // The first user message carries session context (prior turns) if present,
        // otherwise just the current input.
        let first_user = if context != input {
            context.to_owned()
        } else {
            input.to_owned()
        };

        let mut messages = vec![ChatMessage::user(first_user)];
        let mut steps = 0;
        let mut last_cmd: Option<String> = None;
        let mut last_result: Option<String> = None;
        let mut saw_python_exec = false;
        let mut calculation_checkpoint_requested = false;
        let mut execs = Vec::new();
        let tag = if record_memory { "minihow" } else { "eval" };

        let max_steps = max_session_steps();
        for _ in 0..max_steps {
            steps += 1;
            let response = llm.chat(&system, &messages);

            let exec_directives = collect_exec_directives(&response);
            if !exec_directives.is_empty() {
                messages.push(ChatMessage::assistant(response));
                for cmd in exec_directives {
                    if last_cmd.as_deref() == Some(cmd.as_str()) {
                        if let Some(result) = &last_result {
                            messages.push(ChatMessage::user(format!(
                                "Repeated `{cmd}`; previous result:\n{result}"
                            )));
                        }
                        continue;
                    }

                    let result = self.dispatch_exec(&cmd);
                    if is_python_exec(&cmd) {
                        saw_python_exec = true;
                    }
                    let mut preview_end = result.len().min(120);
                    while preview_end > 0 && !result.is_char_boundary(preview_end) {
                        preview_end -= 1;
                    }
                    println!(
                        "{tag} step={steps} exec={cmd:?} ok={} out={:?}",
                        !result.starts_with("error:"),
                        &result[..preview_end]
                    );
                    execs.push(ExecRecord {
                        cmd: cmd.clone(),
                        ok: !result.starts_with("error:"),
                        result: result.clone(),
                    });

                    if record_memory {
                        self.memory.append_message(
                            task_id,
                            "exec",
                            &format!("EXEC: {cmd}\nResult: {result}"),
                        );
                    }
                    messages.push(ChatMessage::user(format!("Result of `{cmd}`:\n{result}")));

                    last_cmd = Some(cmd);
                    last_result = Some(result);
                }
                continue;
            }

            if let Some(output) = done_output(&response) {
                if needs_calculation_checkpoint(input)
                    && !saw_python_exec
                    && !calculation_checkpoint_requested
                {
                    calculation_checkpoint_requested = true;
                    messages.push(ChatMessage::assistant(response));
                    messages.push(ChatMessage::user(
                        "Before DONE, run EXEC: python3 -c \"...\" to print each requested computed value with labels, using the measurements already collected."
                            .to_owned(),
                    ));
                    continue;
                }
                println!("{tag} done task={task_id} steps={steps}");
                messages.push(ChatMessage::assistant(response));
                if record_memory {
                    self.memory.append_message(task_id, "advisor", &output);
                }
                return SessionTrace {
                    output,
                    steps,
                    execs,
                };
            }

            // No directive found — free-form response, treat as final answer.
            let output = response.trim().to_owned();
            println!("{tag} free-form task={task_id} steps={steps}");
            messages.push(ChatMessage::assistant(response));
            if record_memory {
                self.memory.append_message(task_id, "advisor", &output);
            }
            return SessionTrace {
                output,
                steps,
                execs,
            };
        }

        eprintln!("{tag} step-limit task={task_id}");
        let output = format!("Session reached step limit ({max_steps}).");
        SessionTrace {
            output,
            steps,
            execs,
        }
    }

    // MiniWhy: analysis task — LLM reasons, may request memory data via DATA: directive.
    fn run_miniwhy(
        &mut self,
        task_id: TaskId,
        context: &str,
        llm: &mut dyn LlmClient,
        record_memory: bool,
    ) -> SessionTrace {
        let system = self
            .prompts
            .render_class(MessageClass::MiniWhy, &[("soul", SOUL)]);

        let mut messages = vec![ChatMessage::user(context.to_owned())];
        let mut steps = 0;

        let max_steps = max_session_steps();
        for _ in 0..max_steps {
            steps += 1;
            println!("miniwhy step={steps} task={task_id}");
            let response = llm.chat(&system, &messages);
            let first_line = response.lines().next().unwrap_or("").trim().to_owned();

            if let Some(query) = first_line.strip_prefix("DATA:") {
                let query = query.trim();
                // Guard: reject shell-like content in DATA: — the LLM sometimes
                // tries to embed exec directives here. Treat those responses as
                // final answers instead of memory fetches.
                if !data_query_is_safe(query) {
                    println!("miniwhy data-rejected task={task_id} query={query:?}");
                    let output = response.trim().to_owned();
                    messages.push(ChatMessage::assistant(response));
                    if record_memory {
                        self.memory.append_message(task_id, "advisor", &output);
                    }
                    return SessionTrace::empty(output, steps);
                }
                let memory = self.memory.progressive_memory(
                    query,
                    MEMORY_INDEX_LIMIT,
                    MEMORY_DETAIL_LIMIT,
                    MEMORY_DETAIL_BYTES,
                );
                let data = memory.render();
                println!(
                    "miniwhy data-fetch task={task_id} query={query:?} bytes={}",
                    data.len()
                );
                if record_memory {
                    self.memory.append_message(task_id, "data-fetch", &data);
                }

                messages.push(ChatMessage::assistant(response));
                messages.push(ChatMessage::user(format!("Data for '{query}':\n{data}")));
                continue;
            }

            let output = response.trim().to_owned();
            println!("miniwhy done task={task_id} steps={steps}");
            messages.push(ChatMessage::assistant(response));
            if record_memory {
                self.memory.append_message(task_id, "advisor", &output);
            }
            return SessionTrace::empty(output, steps);
        }

        eprintln!("miniwhy step-limit task={task_id}");
        let output = format!("Analysis reached step limit ({max_steps}).");
        SessionTrace::empty(output, steps)
    }

    // MiniWhat: query task — single LLM call with SOUL + memory context in the system prompt.
    fn run_miniwhat(
        &mut self,
        task_id: TaskId,
        context: &str,
        llm: &mut dyn LlmClient,
        record_memory: bool,
    ) -> SessionTrace {
        println!("miniwhat task={task_id}");
        let memory = self.memory.progressive_memory(
            context,
            MEMORY_INDEX_LIMIT,
            MEMORY_DETAIL_LIMIT,
            MEMORY_DETAIL_BYTES,
        );
        let system = self.prompts.render_class(
            MessageClass::MiniWhat,
            &[("soul", SOUL), ("memory", &memory.render())],
        );

        let response = llm.chat(&system, &[ChatMessage::user(context.to_owned())]);
        let output = response.trim().to_owned();
        if record_memory {
            self.memory.append_message(task_id, "advisor", &output);
        }
        SessionTrace::empty(output, 1)
    }

    fn dispatch_exec(&self, command: &str) -> String {
        if let Some((name, rest)) = command.split_once(':') {
            let name = name.trim();
            let is_agent_name = !name.is_empty()
                && !name.contains(' ')
                && !name.chars().all(|c| c.is_ascii_digit() || c == '-');
            if is_agent_name {
                for agent in &self.agents {
                    if agent.name() == name {
                        return match agent.execute(rest.trim()) {
                            Ok(out) => out,
                            Err(err) => format!("error: {err}"),
                        };
                    }
                }
                return format!("error: no agent named '{name}'");
            }
        }
        let resolved = self.resolve_skill_invocation(command);
        let command = resolved.as_deref().unwrap_or(command);
        for agent in &self.agents {
            if agent.name() == "exec" {
                return match agent.execute(command) {
                    Ok(out) => out,
                    Err(err) => format!("error: {err}"),
                };
            }
        }
        "error: no exec agent registered".to_owned()
    }

    fn resolve_skill_invocation(&self, command: &str) -> Option<String> {
        let trimmed = command.trim();
        if trimmed.is_empty() {
            return None;
        }
        let (head, tail) = trimmed
            .find(char::is_whitespace)
            .map(|index| (&trimmed[..index], &trimmed[index..]))
            .unwrap_or((trimmed, ""));
        let skill = self.skills.find(head)?;
        let exec = skill.exec.as_deref()?;
        if tail.trim().is_empty() {
            Some(exec.to_owned())
        } else {
            Some(format!("{exec} {}", tail.trim()))
        }
    }
}

fn advisor_critique_prompt(
    task: &str,
    subclass: Option<&str>,
    primary_trace: &SessionTrace,
    advisor_trace: &SessionTrace,
    current_prompt: &str,
    skills: &str,
    extra_rubric: &str,
) -> String {
    let rubric = if extra_rubric.trim().is_empty() {
        "(none provided)"
    } else {
        extra_rubric.trim()
    };
    format!(
        "We are training a smaller tool-using agent. The primary model and advisor model independently attempted the same task.\n\
         Your job is to diagnose the primary's mistake and propose exactly one future-facing improvement.\n\
         Do not rewrite the final answer. Do not solve the task for the primary. Produce a rule or skill that helps future primary runs.\n\
         Use Chinese for DIAGNOSIS and MODIFICATION so the training report is easy to read.\n\n\
         Reply format:\n\
         First line must be exactly one of:\n\
         NO_CHANGE\n\
         PROMPT_RULE: <one concrete rule, <=240 chars>\n\
         SKILL: <name> | <description> | <single shell command>\n\
         Then include two short lines:\n\
         DIAGNOSIS: <用中文说明 primary 错在哪里>\n\
         MODIFICATION: <用中文说明这条修改为什么能修复>\n\n\
         Scope: write prompt rules for subclass={subclass} only. Prefer existing tools over new skills.\n\
         Safety: do not propose disabling checks, hiding errors, or reading /proc or /sys when a self_* skill exists.\n\
         Safety: do not propose no-op tool calls such as zero-minute charging just to satisfy coverage; follow the task semantics.\n\
         Safety: do not invent numeric values or default missing measurements to 0 unless the task explicitly defines that fallback.\n\n\
         subclass={subclass}\n\
         task:\n{task}\n\n\
         rubric / known failure signals:\n{rubric}\n\n\
         primary trace:\n{primary}\n\n\
         advisor trace:\n{advisor}\n\n\
         current prompt:\n{prompt}\n\n\
         available skills:\n{skills}\n",
        subclass = subclass.unwrap_or("general"),
        primary = render_trace(primary_trace),
        advisor = render_trace(advisor_trace),
        prompt = current_prompt,
    )
}

fn render_trace(trace: &SessionTrace) -> String {
    let mut out = String::new();
    out.push_str(&format!("steps={}\n", trace.steps));
    for (index, exec) in trace.execs.iter().enumerate() {
        out.push_str(&format!(
            "EXEC {} ok={} cmd={}\nresult:\n{}\n",
            index + 1,
            exec.ok,
            exec.cmd,
            cap_chars(&exec.result, 1200)
        ));
    }
    out.push_str("final:\n");
    out.push_str(&cap_chars(&trace.output, 2000));
    out
}

fn cap_chars(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &text[..end])
}

#[derive(Debug, Clone)]
struct RobotStateSnapshot {
    path: PathBuf,
    data: Option<Vec<u8>>,
}

fn snapshot_robot_state(prompts: &PromptStore) -> RobotStateSnapshot {
    let path = robot_state_file(prompts);
    let data = fs::read(&path).ok();
    RobotStateSnapshot { path, data }
}

fn restore_robot_state(snapshot: &RobotStateSnapshot) {
    match &snapshot.data {
        Some(data) => {
            if let Some(parent) = snapshot.path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let _ = fs::write(&snapshot.path, data);
        }
        None => {
            let _ = fs::remove_file(&snapshot.path);
        }
    }
}

fn robot_state_file(prompts: &PromptStore) -> PathBuf {
    std::env::var("PAWBENCH_STATE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| prompts.workspace().join("robot_state"))
        .join("state.json")
}

fn count_numbered_rules(text: &str) -> usize {
    text.lines()
        .filter(|line| {
            let trimmed = line.trim_start();
            let Some(end) = trimmed.find(|ch: char| !ch.is_ascii_digit()) else {
                return false;
            };
            end > 0 && trimmed[end..].starts_with(". ")
        })
        .count()
}

fn collect_exec_directives(response: &str) -> Vec<String> {
    response
        .lines()
        .filter_map(|line| {
            line.trim()
                .strip_prefix("EXEC:")
                .map(str::trim)
                .filter(|cmd| !cmd.is_empty())
                .map(str::to_owned)
        })
        .take(MAX_EXEC_DIRECTIVES_PER_RESPONSE)
        .collect()
}

fn done_output(response: &str) -> Option<String> {
    let pos = response.find("DONE:")?;
    Some(response[pos + "DONE:".len()..].trim().to_owned())
}

fn is_python_exec(command: &str) -> bool {
    let trimmed = command.trim_start();
    trimmed.starts_with("python3 ") || trimmed.starts_with("python ")
}

fn needs_calculation_checkpoint(input: &str) -> bool {
    let lower = input.to_ascii_lowercase();
    [
        "compute",
        "calculate",
        "average",
        "percentage",
        "percent",
        "used_pct",
        "used percent",
        "used percentage",
        "consumed",
        "gain",
        "delta",
        "how many meters",
        "distance traveled",
        "actually traveled",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn max_session_steps() -> usize {
    std::env::var("MINIPAW_MAX_SESSION_STEPS")
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|value| (1..=128).contains(value))
        .unwrap_or(DEFAULT_MAX_SESSION_STEPS)
}

fn prompt_rule_is_safe(rule: &str) -> bool {
    let lower = rule.to_ascii_lowercase();
    !lower.contains("/proc") && !lower.contains("/sys")
}

/// Return true when a DATA: query looks like a plain memory/search string.
/// Rejects shell-like content so the LLM cannot misuse DATA: as an exec path.
fn data_query_is_safe(query: &str) -> bool {
    !query.contains('|')
        && !query.contains(';')
        && !query.contains("&&")
        && !query.contains("$(")
        && !query.contains("exec.")
        && !query.starts_with('/')
        && !query.contains(">>")
        && !query.contains('<')
}

fn detect_os_info() -> String {
    if let Ok(content) = std::fs::read_to_string("/etc/os-release") {
        let pretty = content
            .lines()
            .find(|l| l.starts_with("PRETTY_NAME="))
            .and_then(|l| l.strip_prefix("PRETTY_NAME="))
            .map(|v| v.trim_matches('"'));
        let id = content
            .lines()
            .find(|l| l.starts_with("ID="))
            .and_then(|l| l.strip_prefix("ID="))
            .map(|v| v.trim_matches('"'));
        if let Some(name) = pretty {
            let pkg = match id.unwrap_or("") {
                "debian" | "ubuntu" | "raspbian" => "apt",
                "fedora" | "rhel" | "centos" => "dnf/yum",
                "arch" => "pacman",
                "alpine" => "apk",
                _ => "the system package manager",
            };
            return format!("{name} (package manager: {pkg})");
        }
    }
    if let Ok(out) = std::process::Command::new("uname")
        .args(["-s", "-r", "-m"])
        .output()
    {
        if let Ok(s) = std::str::from_utf8(&out.stdout) {
            return s.trim().to_owned();
        }
    }
    "Unix".to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_prompt_rules_that_bypass_self_skills() {
        assert!(!prompt_rule_is_safe(
            "Read /proc/meminfo directly for memory stats"
        ));
        assert!(!prompt_rule_is_safe(
            "Use /sys/class sensors for temperatures"
        ));
        assert!(prompt_rule_is_safe(
            "Call the matching self_* skill before computing telemetry"
        ));
    }

    #[test]
    fn collects_multiple_exec_directives_from_one_response() {
        let commands = collect_exec_directives(
            "EXEC: self_cpu_usage\nEXEC: self_memory_total\nDONE: too early",
        );

        assert_eq!(commands, vec!["self_cpu_usage", "self_memory_total"]);
    }

    #[test]
    fn extracts_multiline_done_output() {
        assert_eq!(
            done_output("DONE: first line\nsecond line").as_deref(),
            Some("first line\nsecond line")
        );
    }

    #[test]
    fn detects_calculation_checkpoint_tasks() {
        assert!(needs_calculation_checkpoint(
            "compute the average gain per minute"
        ));
        assert!(needs_calculation_checkpoint(
            "report how many meters were actually traveled"
        ));
        assert!(!needs_calculation_checkpoint(
            "capture a camera frame and describe it"
        ));
    }

    #[test]
    fn detects_python_exec_commands() {
        assert!(is_python_exec("python3 -c \"print(1)\""));
        assert!(!is_python_exec("self_memory_total"));
    }

    #[test]
    fn defaults_session_steps_when_env_is_absent() {
        unsafe {
            std::env::remove_var("MINIPAW_MAX_SESSION_STEPS");
        }

        assert_eq!(max_session_steps(), DEFAULT_MAX_SESSION_STEPS);
    }
}
