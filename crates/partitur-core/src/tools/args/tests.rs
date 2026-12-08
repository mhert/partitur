#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    dead_code
)]

use schemars::JsonSchema;
use serde_json::json;

use super::{Place, schema, tidy};

/// A documented type, whose documentation must not become an argument's description.
#[derive(JsonSchema)]
struct Inner {
    /// The inner value
    value: u32,
}

/// A documented choice.
#[derive(JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Choice {
    One,
    Two,
}

/// The arguments of a tool to come.
#[derive(JsonSchema)]
struct Future {
    /// An optional struct
    inner: Option<Inner>,
    /// An optional choice
    choice: Option<Choice>,
    /// A list of structs
    list: Vec<Inner>,
}

#[test]
fn optional_fields_of_any_type_list_no_null_and_keep_their_own_description() {
    assert_eq!(
        schema::<Future>(),
        json!({
            "type": "object",
            "properties": {
                "inner": {
                    "description": "An optional struct",
                    "type": "object",
                    "properties": {"value": {"description": "The inner value", "type": "integer", "minimum": 0}},
                    "required": ["value"],
                },
                "choice": {
                    "description": "An optional choice",
                    "type": "string",
                    "enum": ["one", "two"],
                },
                "list": {
                    "description": "A list of structs",
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {"value": {"description": "The inner value", "type": "integer", "minimum": 0}},
                        "required": ["value"],
                    },
                },
            },
            "required": ["list"],
        })
    );
}

#[test]
fn a_union_keeps_several_members_and_tidies_each() {
    let mut value = json!({
        "anyOf": [
            {"type": "string", "title": "A", "description": "a type"},
            {"type": "integer", "format": "uint32"},
            {"type": "null"},
        ],
        "description": "the field",
    });
    tidy(&mut value, Place::Property);
    assert_eq!(
        value,
        json!({
            "anyOf": [{"type": "string"}, {"type": "integer"}],
            "description": "the field",
        })
    );
}

#[test]
fn a_single_member_never_overrides_the_field() {
    let mut value = json!({
        "oneOf": [{"type": "string", "description": "a type"}],
        "description": "the field",
    });
    tidy(&mut value, Place::Property);
    assert_eq!(value, json!({"type": "string", "description": "the field"}));
}

#[test]
fn a_map_tidies_its_values() {
    let mut value = json!({
        "type": "object",
        "description": "a type",
        "additionalProperties": {"type": ["string", "null"], "title": "V", "description": "a type"},
    });
    tidy(&mut value, Place::Type);
    assert_eq!(
        value,
        json!({"type": "object", "additionalProperties": {"type": "string"}})
    );
}

#[test]
fn configure_children_needs_a_child() {
    let result = crate::tools::parse(
        crate::tools::ToolName::ConfigureChildren,
        json!({"children": []}),
        crate::tool_call::ToolRole::Orchestrator,
    );
    assert!(
        matches!(result, Err(crate::tools::ArgumentsError::Malformed(_))),
        "{result:?}"
    );
}

#[test]
fn configure_children_parses_review() {
    let id = crate::ids::SessionId::new();
    let parsed = crate::tools::parse(
        crate::tools::ToolName::ConfigureChildren,
        json!({"children": [{"session_id": id.to_string(), "review": "each_unit"}]}),
        crate::tool_call::ToolRole::Orchestrator,
    )
    .unwrap();
    let crate::tool_call::PartiturTool::Orchestrator(
        crate::backend::OrchestratorTool::ConfigureChildren(children),
    ) = parsed
    else {
        panic!("not configure_children");
    };
    assert_eq!(children.len(), 1);
    assert_eq!(children[0].child, id);
    assert_eq!(
        children[0].suggested.review,
        Some(crate::review::ReviewMode::EachUnit)
    );
}
