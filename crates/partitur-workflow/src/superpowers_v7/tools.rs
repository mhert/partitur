//! The superpowers workflow's report tools, the schemas of their arguments, how a call is
//! read as an [`Event`], and the module's guide, which tells an agent when to call them, with
//! what it adds for an orchestrator. The descriptions and the guide are the files under
//! `prompts/workflow/superpowers_v7/`.
//!
//! The fourteen tools follow the workflow's stages, each named `superpowers_v7_` and the stage
//! it reports, and each reports one kind of [`Event`]. None of them is a run-level tool, so
//! plain sessions and orchestrators are offered all of them. A call's arguments are read with
//! serde, whose message is the error result when they do not fit; a name that is none of the
//! tools is an unknown tool.

use std::path::PathBuf;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::superpowers_v7::{Event, ExecutionMode, Outcome, PlannedTask};
use crate::text::text;
use crate::{ParseError, WorkflowTool};

/// The tool that starts a session on a topic.
const START_SESSION: &str = "superpowers_v7_start_session";
/// The tool that reports the start of brainstorming.
const START_BRAINSTORMING: &str = "superpowers_v7_start_brainstorming";
/// The tool that asks for the design's approval.
const REQUEST_DESIGN_APPROVAL: &str = "superpowers_v7_request_design_approval";
/// The tool that reports the start of writing the plan.
const START_WRITING_PLAN: &str = "superpowers_v7_start_writing_plan";
/// The tool that asks for the plan's approval.
const REQUEST_PLAN_APPROVAL: &str = "superpowers_v7_request_plan_approval";
/// The tool that reports the start of the execution.
const START_EXECUTION: &str = "superpowers_v7_start_execution";
/// The tool that reports the start of a task.
const START_TASK: &str = "superpowers_v7_start_task";
/// The tool that reports a task's failing test.
const WRITE_FAILING_TEST: &str = "superpowers_v7_write_failing_test";
/// The tool that reports a task's passing test.
const MAKE_TEST_PASS: &str = "superpowers_v7_make_test_pass";
/// The tool that reports the start of a task's refactoring.
const START_REFACTORING: &str = "superpowers_v7_start_refactoring";
/// The tool that reports a finished task.
const FINISH_TASK: &str = "superpowers_v7_finish_task";
/// The tool that reports a checkpoint.
const REACH_CHECKPOINT: &str = "superpowers_v7_reach_checkpoint";
/// The tool that reports the start of finishing the branch.
const START_FINISHING_BRANCH: &str = "superpowers_v7_start_finishing_branch";
/// The tool that finishes the session.
const FINISH_SESSION: &str = "superpowers_v7_finish_session";

/// The module's guide, which every session reads: when to call the `superpowers_v7_*` tools
/// of Partitur's tool server, and that a gate ends the turn.
pub(super) const INSTRUCTIONS: &str = text!("workflow/superpowers_v7/guide.md");

/// What the guide adds for an orchestrator: which skills it runs itself, and what it gives
/// its children.
pub(super) const ORCHESTRATOR_NOTE: &str = text!("workflow/superpowers_v7/orchestrator.md");

/// The tools the module offers every session to report its workflow, in the order of the
/// workflow's stages. Each is the tool of one [`Event`].
pub(super) const TOOLS: &[WorkflowTool] = &[
    WorkflowTool {
        name: START_SESSION,
        description: text!("workflow/superpowers_v7/tools/start_session.md"),
        schema: topic_schema,
        run_level: false,
    },
    WorkflowTool {
        name: START_BRAINSTORMING,
        description: text!("workflow/superpowers_v7/tools/start_brainstorming.md"),
        schema: empty_schema,
        run_level: false,
    },
    WorkflowTool {
        name: REQUEST_DESIGN_APPROVAL,
        description: text!("workflow/superpowers_v7/tools/request_design_approval.md"),
        schema: design_schema,
        run_level: false,
    },
    WorkflowTool {
        name: START_WRITING_PLAN,
        description: text!("workflow/superpowers_v7/tools/start_writing_plan.md"),
        schema: empty_schema,
        run_level: false,
    },
    WorkflowTool {
        name: REQUEST_PLAN_APPROVAL,
        description: text!("workflow/superpowers_v7/tools/request_plan_approval.md"),
        schema: plan_schema,
        run_level: false,
    },
    WorkflowTool {
        name: START_EXECUTION,
        description: text!("workflow/superpowers_v7/tools/start_execution.md"),
        schema: mode_schema,
        run_level: false,
    },
    WorkflowTool {
        name: START_TASK,
        description: text!("workflow/superpowers_v7/tools/start_task.md"),
        schema: task_schema,
        run_level: false,
    },
    WorkflowTool {
        name: WRITE_FAILING_TEST,
        description: text!("workflow/superpowers_v7/tools/write_failing_test.md"),
        schema: task_schema,
        run_level: false,
    },
    WorkflowTool {
        name: MAKE_TEST_PASS,
        description: text!("workflow/superpowers_v7/tools/make_test_pass.md"),
        schema: task_schema,
        run_level: false,
    },
    WorkflowTool {
        name: START_REFACTORING,
        description: text!("workflow/superpowers_v7/tools/start_refactoring.md"),
        schema: task_schema,
        run_level: false,
    },
    WorkflowTool {
        name: FINISH_TASK,
        description: text!("workflow/superpowers_v7/tools/finish_task.md"),
        schema: task_schema,
        run_level: false,
    },
    WorkflowTool {
        name: REACH_CHECKPOINT,
        description: text!("workflow/superpowers_v7/tools/reach_checkpoint.md"),
        schema: checkpoint_schema,
        run_level: false,
    },
    WorkflowTool {
        name: START_FINISHING_BRANCH,
        description: text!("workflow/superpowers_v7/tools/start_finishing_branch.md"),
        schema: empty_schema,
        run_level: false,
    },
    WorkflowTool {
        name: FINISH_SESSION,
        description: text!("workflow/superpowers_v7/tools/finish_session.md"),
        schema: outcome_schema,
        run_level: false,
    },
];

impl Event {
    /// The name of the tool the agent reports this event with.
    pub fn tool_name(&self) -> &'static str {
        match self {
            Self::StartSession { .. } => START_SESSION,
            Self::StartBrainstorming => START_BRAINSTORMING,
            Self::RequestDesignApproval { .. } => REQUEST_DESIGN_APPROVAL,
            Self::StartWritingPlan => START_WRITING_PLAN,
            Self::RequestPlanApproval { .. } => REQUEST_PLAN_APPROVAL,
            Self::StartExecution { .. } => START_EXECUTION,
            Self::StartTask { .. } => START_TASK,
            Self::WriteFailingTest { .. } => WRITE_FAILING_TEST,
            Self::MakeTestPass { .. } => MAKE_TEST_PASS,
            Self::StartRefactoring { .. } => START_REFACTORING,
            Self::FinishTask { .. } => FINISH_TASK,
            Self::ReachCheckpoint { .. } => REACH_CHECKPOINT,
            Self::StartFinishingBranch => START_FINISHING_BRANCH,
            Self::FinishSession { .. } => FINISH_SESSION,
        }
    }
}

/// An integer argument of at least 1, described by `description`.
fn number(description: &str) -> Value {
    json!({ "type": "integer", "minimum": 1, "description": description })
}

/// The schema of the tool that starts a session: its topic.
fn topic_schema() -> Value {
    json!({
        "type": "object",
        "properties": { "topic": { "type": "string" } },
        "required": ["topic"],
    })
}

/// The schema of the tools without arguments.
fn empty_schema() -> Value {
    json!({ "type": "object", "properties": {} })
}

/// The schema of the tool that asks for the design's approval: the document's path.
fn design_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": {
                "type": "string",
                "description": "The design document, relative to your working folder",
            },
        },
        "required": ["path"],
    })
}

/// The schema of the tool that asks for the plan's approval: the document's path, its tasks
/// and its checkpoints.
fn plan_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": {
                "type": "string",
                "description": "The plan document, relative to your working folder",
            },
            "tasks": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "n": number("The task's number in the plan"),
                        "title": { "type": "string" },
                        "files": { "type": "array", "items": { "type": "string" } },
                    },
                    "required": ["n", "title", "files"],
                },
            },
            "checkpoints": {
                "type": "array",
                "items": { "type": "integer" },
                "description": "The task numbers after which you stop for the user",
            },
        },
        "required": ["path", "tasks", "checkpoints"],
    })
}

/// The schema of the tool that starts the execution: its mode.
fn mode_schema() -> Value {
    json!({
        "type": "object",
        "properties": { "mode": { "type": "string", "enum": ["subagent", "inline"] } },
        "required": ["mode"],
    })
}

/// The schema of the tools that report a step of one task: its number and a remark.
fn task_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "n": number("The task's number in the plan"),
            "note": { "type": "string", "description": "A short remark" },
        },
        "required": ["n"],
    })
}

/// The schema of the tool that reports a checkpoint: the task it follows.
fn checkpoint_schema() -> Value {
    json!({
        "type": "object",
        "properties": { "after_task": number("The task the checkpoint follows") },
        "required": ["after_task"],
    })
}

/// The schema of the tool that finishes the session: its outcome.
fn outcome_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "outcome": {
                "type": "string",
                "enum": ["merged", "pr_opened", "kept", "discarded"],
            },
        },
        "required": ["outcome"],
    })
}

/// The arguments of the tool that starts a session.
#[derive(Debug, Deserialize)]
struct TopicArguments {
    topic: String,
}

/// The arguments of the tool that asks for the design's approval.
#[derive(Debug, Deserialize)]
struct PathArguments {
    path: PathBuf,
}

/// The arguments of the tool that asks for the plan's approval.
#[derive(Debug, Deserialize)]
struct PlanArguments {
    path: PathBuf,
    tasks: Vec<PlannedTask>,
    checkpoints: Vec<u32>,
}

/// The arguments of the tool that starts the execution.
#[derive(Debug, Deserialize)]
struct ModeArguments {
    mode: ExecutionMode,
}

/// The arguments of the tools that report a step of one task.
#[derive(Debug, Deserialize)]
struct TaskArguments {
    n: u32,
    note: Option<String>,
}

/// The arguments of the tool that reports a checkpoint.
#[derive(Debug, Deserialize)]
struct CheckpointArguments {
    after_task: u32,
}

/// The arguments of the tool that finishes the session.
#[derive(Debug, Deserialize)]
struct OutcomeArguments {
    outcome: Outcome,
}

/// Reads a call of the tool `name` with `arguments` as an event.
///
/// # Errors
///
/// Returns [`ParseError::UnknownTool`] when `name` is none of the tools, and
/// [`ParseError::Arguments`] with serde's message when an argument is missing or of the wrong
/// type.
pub(super) fn parse(name: &str, arguments: Value) -> Result<Event, ParseError> {
    let event = match name {
        START_SESSION => {
            let TopicArguments { topic } = arguments_of(arguments)?;
            Event::StartSession { topic }
        }
        START_BRAINSTORMING => Event::StartBrainstorming,
        REQUEST_DESIGN_APPROVAL => {
            let PathArguments { path } = arguments_of(arguments)?;
            Event::RequestDesignApproval { path }
        }
        START_WRITING_PLAN => Event::StartWritingPlan,
        REQUEST_PLAN_APPROVAL => {
            let PlanArguments {
                path,
                tasks,
                checkpoints,
            } = arguments_of(arguments)?;
            Event::RequestPlanApproval {
                path,
                tasks,
                checkpoints,
            }
        }
        START_EXECUTION => {
            let ModeArguments { mode } = arguments_of(arguments)?;
            Event::StartExecution { mode }
        }
        START_TASK => {
            let TaskArguments { n, note } = arguments_of(arguments)?;
            Event::StartTask { n, note }
        }
        WRITE_FAILING_TEST => {
            let TaskArguments { n, note } = arguments_of(arguments)?;
            Event::WriteFailingTest { n, note }
        }
        MAKE_TEST_PASS => {
            let TaskArguments { n, note } = arguments_of(arguments)?;
            Event::MakeTestPass { n, note }
        }
        START_REFACTORING => {
            let TaskArguments { n, note } = arguments_of(arguments)?;
            Event::StartRefactoring { n, note }
        }
        FINISH_TASK => {
            let TaskArguments { n, note } = arguments_of(arguments)?;
            Event::FinishTask { n, note }
        }
        REACH_CHECKPOINT => {
            let CheckpointArguments { after_task } = arguments_of(arguments)?;
            Event::ReachCheckpoint { after_task }
        }
        START_FINISHING_BRANCH => Event::StartFinishingBranch,
        FINISH_SESSION => {
            let OutcomeArguments { outcome } = arguments_of(arguments)?;
            Event::FinishSession { outcome }
        }
        _ => return Err(ParseError::UnknownTool(name.to_owned())),
    };
    Ok(event)
}

/// Reads a tool's `arguments` into `T`.
///
/// # Errors
///
/// Returns [`ParseError::Arguments`] with serde's message when an argument is missing or of
/// the wrong type.
fn arguments_of<T: DeserializeOwned>(arguments: Value) -> Result<T, ParseError> {
    serde_json::from_value(arguments).map_err(|error| ParseError::Arguments(error.to_string()))
}
