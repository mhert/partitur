//! The arguments of Partitur's own tools: one struct per tool as a call carries them, before
//! the core checks them, and the JSON schema the tool server lists for them, derived from that
//! struct, so that what a tool is offered and what it reads cannot drift apart. A field's doc
//! comment is its description in the schema. Every tool's schema is an arm of one exhaustive
//! `match`, so a new tool does not compile without one.
//! `rename_session` has two shapes: an orchestrator may name a child with `session_id`, every
//! other role only gives a title.

use std::path::PathBuf;

use schemars::generate::SchemaSettings;
use schemars::{JsonSchema, Schema, json_schema};
use serde::Deserialize;
use serde_json::Value;

#[cfg(test)]
mod tests;

use super::ToolName;
use crate::backend::GateDecision;
use crate::proposal_settings::Suggested;
use crate::question::QuestionOption;
use crate::review::ReviewMode;
use crate::session::{BranchKind, Folder};
use crate::tool_call::ToolRole;

/// The arguments of `propose_children`, before the repositories are checked.
#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct ProposeChildrenArguments {
    #[schemars(length(min = 1))]
    pub(super) children: Vec<ChildArguments>,
}

/// One proposed child, before its repository is checked.
#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct ChildArguments {
    /// The repository's directory name
    pub(super) repository: String,
    pub(super) prompt: String,
    /// A short title for the child session
    pub(super) title: String,
    /// A local branch a new branch starts from
    pub(super) base: Option<String>,
    #[serde(flatten)]
    pub(super) suggested: SuggestedArguments,
}

/// The settings a proposal suggests, as `propose_session` and each child of `propose_children`
/// carry them. Left out, each follows the proposer.
#[derive(Debug, Default, Deserialize, JsonSchema)]
pub(super) struct SuggestedArguments {
    /// A backend name from Partitur's configuration; a suggestion the user can change
    pub(super) backend: Option<String>,
    /// The model's name as the agent lists it
    pub(super) model: Option<String>,
    /// The effort's name as the agent lists it
    pub(super) effort: Option<String>,
    /// When the session's commits are reviewed
    pub(super) review: Option<ReviewMode>,
    /// The folder the session works in
    pub(super) folder: Option<Folder>,
    /// Which branch the session works on
    pub(super) branch: Option<BranchKind>,
    /// The new branch's name, or the existing branch with `branch: existing`
    pub(super) branch_name: Option<String>,
}

impl From<SuggestedArguments> for Suggested {
    fn from(arguments: SuggestedArguments) -> Self {
        Self {
            backend: arguments.backend,
            model: arguments.model,
            effort: arguments.effort,
            review: arguments.review,
            folder: arguments.folder,
            branch: arguments.branch,
            branch_name: arguments.branch_name,
        }
    }
}

/// The arguments of `configure_children`, before the session ids are parsed.
#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct ConfigureChildrenArguments {
    #[schemars(length(min = 1))]
    pub(super) children: Vec<ConfigureArguments>,
}

/// New settings for one running child; the ones left out stay as the child has them.
#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct ConfigureArguments {
    /// The child's session id
    pub(super) session_id: String,
    /// A backend name from Partitur's configuration; a suggestion the user can change
    pub(super) backend: Option<String>,
    /// The model's name as the agent lists it
    pub(super) model: Option<String>,
    /// The effort's name as the agent lists it
    pub(super) effort: Option<String>,
    /// When the session's commits are reviewed
    pub(super) review: Option<ReviewMode>,
}

/// The arguments of `send_to_child`, before the session id is parsed.
#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct SendToChildArguments {
    pub(super) session_id: String,
    // The prompt; may be left out with an approval.
    #[serde(default)]
    pub(super) prompt: String,
    // The decision on the child's open gate, `approve` or `changes`.
    #[serde(default)]
    #[schemars(schema_with = "decision_schema")]
    pub(super) decision: Option<GateDecision>,
}

/// The arguments of `list_children` and `list_sessions`: none, listed with empty `properties`
/// as clients expect of an object schema.
#[derive(Debug, Deserialize, JsonSchema)]
#[schemars(extend("properties" = {}))]
pub(super) struct NoArguments {}

/// The arguments of `cancel_child` and `get_child_result`, before the session id is parsed.
#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct SessionArguments {
    pub(super) session_id: String,
}

/// The arguments of `propose_session`, before the repository is checked.
#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct ProposeSessionArguments {
    // Left out, the core derives the title from the prompt.
    /// A short title for the new session
    #[serde(default)]
    pub(super) title: String,
    pub(super) prompt: String,
    /// The repository's directory name; defaults to yours
    pub(super) repository: Option<String>,
    /// A local branch a new branch starts from
    pub(super) base: Option<String>,
    #[serde(flatten)]
    pub(super) suggested: SuggestedArguments,
}

/// The arguments of `read_session`, before the session id is parsed.
#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct ReadSessionArguments {
    pub(super) session_id: String,
    #[schemars(range(min = 1))]
    pub(super) page: Option<usize>,
}

/// The arguments of `rename_session`, before the session id is parsed. Every role's call is
/// read in this shape, so that a `session_id` from a session that is no orchestrator is refused
/// rather than ignored; only an orchestrator is offered this schema, every other role the one
/// of [`TitleArguments`].
#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct RenameArguments {
    pub(super) title: String,
    pub(super) session_id: Option<String>,
}

/// The arguments of `propose_title`, and of `rename_session` as a session that is no
/// orchestrator is offered it.
#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct TitleArguments {
    pub(super) title: String,
}

/// The arguments of `request_review`.
#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct RequestReviewArguments {
    /// One paragraph on what the commits do
    pub(super) summary: String,
}

/// The arguments of `report_workspace`, before the repository is checked.
#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct ReportWorkspaceArguments {
    /// The branch you created or switched to
    pub(super) branch: String,
    /// The repository's directory name; defaults to yours
    pub(super) repository: Option<String>,
    /// The path of a worktree you added
    pub(super) worktree: Option<String>,
}

/// The arguments of `show_svg`; the core checks the markup.
#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct SvgArguments {
    pub(super) svg: String,
}

/// The arguments of `show_html`; the core checks the markup.
#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct HtmlArguments {
    pub(super) html: String,
}

/// The arguments of `show_image`; the core and the files port check the file.
#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct ImageArguments {
    /// The path of the picture file, absolute or relative to your working folder
    pub(super) path: PathBuf,
}

/// The arguments of `ask_user`; the core checks the question and the options.
#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct AskUserArguments {
    pub(super) question: String,
    #[schemars(length(min = 2, max = 6))]
    pub(super) options: Vec<QuestionOption>,
}

/// The schema of a gate decision: one of its names. Written out, as the derived schema of
/// [`GateDecision`] would list its documented variants one by one.
fn decision_schema(_: &mut schemars::SchemaGenerator) -> Schema {
    json_schema!({ "type": "string", "enum": ["approve", "changes"] })
}

impl ToolName {
    /// The JSON schema of the tool's arguments as a session in `role` is offered them:
    /// `rename_session` takes a `session_id` from an orchestrator alone.
    #[must_use]
    pub fn input_schema(self, role: ToolRole) -> Value {
        match self {
            Self::ProposeChildren => schema::<ProposeChildrenArguments>(),
            Self::SendToChild => schema::<SendToChildArguments>(),
            Self::ConfigureChildren => schema::<ConfigureChildrenArguments>(),
            Self::ListChildren | Self::ListSessions => schema::<NoArguments>(),
            Self::CancelChild | Self::GetChildResult => schema::<SessionArguments>(),
            Self::ProposeSession => schema::<ProposeSessionArguments>(),
            Self::ReadSession => schema::<ReadSessionArguments>(),
            Self::RenameSession if role == ToolRole::Orchestrator => schema::<RenameArguments>(),
            Self::RenameSession | Self::ProposeTitle => schema::<TitleArguments>(),
            Self::RequestReview => schema::<RequestReviewArguments>(),
            Self::ReportWorkspace => schema::<ReportWorkspaceArguments>(),
            Self::ShowSvg => schema::<SvgArguments>(),
            Self::ShowHtml => schema::<HtmlArguments>(),
            Self::ShowImage => schema::<ImageArguments>(),
            Self::AskUser => schema::<AskUserArguments>(),
        }
    }
}

/// The JSON schema of `T` as the tool server lists it: draft-07 with every subschema inlined,
/// and nothing but types, constraints and the field descriptions ([`tidy`]).
fn schema<T: JsonSchema>() -> Value {
    let mut settings = SchemaSettings::draft07();
    settings.inline_subschemas = true;
    let mut value = settings
        .into_generator()
        .into_root_schema_for::<T>()
        .to_value();
    tidy(&mut value, Place::Type);
    value
}

/// Where a schema sits, which decides whether its `description` is an argument's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    /// A property's own schema, whose description is the field's doc comment, or the doc of
    /// its type when the field has none.
    Property,
    /// The schema of a type alone (the root, an array's items, a member of a union), whose
    /// description is the documentation of the Rust type and not of an argument.
    Type,
}

/// The keywords whose value is a list of schemas a value matches some or all of.
const UNIONS: [&str; 3] = ["anyOf", "oneOf", "allOf"];

/// Removes from `schema` and every schema nested in it what the tool server does not list: the
/// `$schema`, the type names (`title`), serde's defaults, the integer formats, the `null` an
/// optional field allows (leaving it out is how a call omits it), whether in its `type`, among
/// its `enum` values or as a member of a union, which a single remaining member then replaces, and the documentation of
/// a type at a [`Place::Type`]. A field of a documented struct or enum type should therefore
/// carry a doc comment of its own, or the type's documentation becomes its description.
fn tidy(schema: &mut Value, place: Place) {
    let Some(object) = schema.as_object_mut() else {
        return;
    };
    for key in ["$schema", "title", "default", "format"] {
        object.remove(key);
    }
    if let Some(Value::Array(types)) = object.get_mut("type") {
        types.retain(|kind| kind != "null");
        if let [kind] = types.as_slice() {
            let kind = kind.clone();
            object.insert("type".to_owned(), kind);
        }
    }
    if let Some(Value::Array(values)) = object.get_mut("enum") {
        values.retain(|value| !value.is_null());
    }
    if place == Place::Type {
        object.remove("description");
    }
    for key in UNIONS {
        if let Some(Value::Array(members)) = object.get_mut(key) {
            members.retain(|member| member.get("type").and_then(Value::as_str) != Some("null"));
            for member in members.iter_mut() {
                tidy(member, Place::Type);
            }
            if let [Value::Object(member)] = members.as_slice() {
                let member = member.clone();
                object.remove(key);
                for (name, value) in member {
                    object.entry(name).or_insert(value);
                }
            }
        }
    }
    if let Some(properties) = object.get_mut("properties").and_then(Value::as_object_mut) {
        properties
            .values_mut()
            .for_each(|property| tidy(property, Place::Property));
    }
    for key in ["items", "additionalProperties"] {
        if let Some(nested) = object.get_mut(key) {
            tidy(nested, Place::Type);
        }
    }
}
