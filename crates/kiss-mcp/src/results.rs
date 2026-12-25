//! What a server may answer, and what kiss keeps of it.
//!
//! A result has no name: its kind is the first one in [`KINDS`] that it fits. The order matters,
//! because a result of an earlier kind is refused where a later one was asked for. Members that the
//! protocol does not know are dropped and the others come in a fixed order, because the model reads
//! some results as they are.

use Kind::*;
use serde::Deserialize;
use serde_json::{Map, Value};

/// The type of one member.
enum Kind {
    Text,
    Flag,
    Count,
    /// A number that is kept as an `f32`.
    Fraction,
    /// Milliseconds. A number out of range counts as 0.
    Duration,
    OneOf(&'static [&'static str]),
    /// `private`, `public`, or an empty text, which counts as absent.
    CacheScope,
    Any,
    /// Any value, and `null` is one.
    Given,
    Object,
    /// An object whose members are all of one type.
    MapOf(&'static Kind),
    Struct(&'static [Member]),
    List(&'static Kind),
    /// A block of a tool result or a prompt. Its `type` says which.
    Block,
    /// The text or the bytes of a resource.
    Contents,
}

struct Member {
    name: &'static str,
    kind: Kind,
    required: bool,
}

const fn needs(name: &'static str, kind: Kind) -> Member {
    Member {
        name,
        kind,
        required: true,
    }
}

/// `null` counts as absent.
const fn may(name: &'static str, kind: Kind) -> Member {
    Member {
        name,
        kind,
        required: false,
    }
}

static ROLES: [&str; 2] = ["user", "assistant"];
static ROLE: Kind = OneOf(&ROLES);
static TEXT: Kind = Text;
static OBJECT: Kind = Object;
static ICON: Kind = Struct(&[
    needs("src", Text),
    may("mimeType", Text),
    may("sizes", List(&TEXT)),
    may("theme", OneOf(&["light", "dark"])),
]);
static ANNOTATIONS: [Member; 3] = [
    may("audience", List(&ROLE)),
    may("priority", Fraction),
    may("lastModified", Text),
];
static TOOL: Kind = Struct(&[
    needs("name", Text),
    may("title", Text),
    may("description", Text),
    needs("inputSchema", Object),
    may("outputSchema", Object),
    may(
        "annotations",
        Struct(&[
            may("title", Text),
            may("readOnlyHint", Flag),
            may("destructiveHint", Flag),
            may("idempotentHint", Flag),
            may("openWorldHint", Flag),
        ]),
    ),
    may("icons", List(&ICON)),
    may("_meta", Object),
]);
static RESOURCE_LINK: [Member; 9] = [
    needs("uri", Text),
    needs("name", Text),
    may("title", Text),
    may("description", Text),
    may("mimeType", Text),
    may("size", Count),
    may("icons", List(&ICON)),
    may("_meta", Object),
    may("annotations", Struct(&ANNOTATIONS)),
];
static RESOURCE: Kind = Struct(&RESOURCE_LINK);
static TEMPLATE: Kind = Struct(&[
    needs("uriTemplate", Text),
    needs("name", Text),
    may("title", Text),
    may("description", Text),
    may("mimeType", Text),
    may("icons", List(&ICON)),
    may("_meta", Object),
    may("annotations", Struct(&ANNOTATIONS)),
]);
static PROMPT_ARGUMENT: Kind = Struct(&[
    needs("name", Text),
    may("title", Text),
    may("description", Text),
    may("required", Flag),
]);
static PROMPT: Kind = Struct(&[
    needs("name", Text),
    may("title", Text),
    may("description", Text),
    may("arguments", List(&PROMPT_ARGUMENT)),
    may("icons", List(&ICON)),
    may("_meta", Object),
]);
static PROMPT_MESSAGE: Kind = Struct(&[needs("role", OneOf(&ROLES)), needs("content", Block)]);
static SKILL_MEMBERS: [Member; 4] = [
    needs("uri", Text),
    needs(
        "frontmatter",
        Struct(&[needs("name", Text), needs("description", Text)]),
    ),
    needs("resources", Any),
    may("_meta", Object),
];
static SKILL: Kind = Struct(&SKILL_MEMBERS);

static TEXT_BLOCK: [Member; 3] = [
    needs("text", Text),
    may("_meta", Object),
    may("annotations", Struct(&ANNOTATIONS)),
];
static MEDIA_BLOCK: [Member; 4] = [
    needs("data", Text),
    needs("mimeType", Text),
    may("_meta", Object),
    may("annotations", Struct(&ANNOTATIONS)),
];
static RESOURCE_BLOCK: [Member; 3] = [
    needs("resource", Contents),
    may("_meta", Object),
    may("annotations", Struct(&ANNOTATIONS)),
];
static TEXT_CONTENTS: [Member; 4] = [
    needs("uri", Text),
    may("mimeType", Text),
    needs("text", Text),
    may("_meta", Object),
];
static BLOB_CONTENTS: [Member; 4] = [
    needs("uri", Text),
    may("mimeType", Text),
    needs("blob", Text),
    may("_meta", Object),
];
static BLOCK: Kind = Block;
static CONTENTS: Kind = Contents;

static LIST_CHANGES: [Member; 2] = [may("subscribe", Flag), may("listChanged", Flag)];
static CAPABILITIES: [Member; 7] = [
    may("experimental", MapOf(&OBJECT)),
    may("extensions", MapOf(&OBJECT)),
    may("logging", Object),
    may("completions", Object),
    may("prompts", Struct(&LIST_CHANGES)),
    may("resources", Struct(&LIST_CHANGES)),
    may("tools", Struct(&LIST_CHANGES)),
];

/// The members of a page of a list, whose items come last.
const fn page(items: &'static str, kind: &'static Kind) -> [Member; 6] {
    [
        may("resultType", Text),
        may("_meta", Object),
        may("nextCursor", Text),
        may("ttlMs", Duration),
        may("cacheScope", CacheScope),
        needs(items, List(kind)),
    ]
}

static DISCOVERY: [Member; 7] = [
    needs("resultType", Text),
    needs("supportedVersions", List(&TEXT)),
    needs("capabilities", Struct(&CAPABILITIES)),
    may("instructions", Text),
    needs("ttlMs", Duration),
    needs("cacheScope", CacheScope),
    may("_meta", Object),
];
static INITIALIZATION: [Member; 5] = [
    needs("protocolVersion", Text),
    needs("capabilities", Struct(&CAPABILITIES)),
    needs(
        "serverInfo",
        Struct(&[
            needs("name", Text),
            may("title", Text),
            needs("version", Text),
            may("description", Text),
            may("icons", List(&ICON)),
            may("websiteUrl", Text),
        ]),
    ),
    may("instructions", Text),
    may("_meta", Object),
];
static COMPLETION: [Member; 3] = [
    may("resultType", Text),
    needs(
        "completion",
        Struct(&[
            needs("values", List(&TEXT)),
            may("total", Count),
            may("hasMore", Flag),
        ]),
    ),
    may("_meta", Object),
];
static PROMPT_TEXT: [Member; 4] = [
    may("resultType", Text),
    may("description", Text),
    needs("messages", List(&PROMPT_MESSAGE)),
    may("_meta", Object),
];
static PROMPTS: [Member; 6] = page("prompts", &PROMPT);
static RESOURCES: [Member; 6] = page("resources", &RESOURCE);
static TEMPLATES: [Member; 6] = page("resourceTemplates", &TEMPLATE);
static RESOURCE_TEXT: [Member; 5] = [
    may("resultType", Text),
    may("ttlMs", Duration),
    may("cacheScope", CacheScope),
    needs("contents", List(&CONTENTS)),
    may("_meta", Object),
];
static SUBSCRIPTION: [Member; 2] = [needs("resultType", Text), needs("_meta", Object)];
static TOOLS: [Member; 6] = page("tools", &TOOL);
static SKILLS: [Member; 6] = page("skills", &SKILL);
static ONE_SKILL: [Member; 5] = [
    may("resultType", Text),
    may("ttlMs", Duration),
    may("cacheScope", CacheScope),
    needs("skill", Struct(&SKILL_MEMBERS)),
    may("_meta", Object),
];
static ELICITATION: [Member; 1] = [needs("action", OneOf(&["accept", "decline", "cancel"]))];
static TASK: [Member; 7] = [
    needs("taskId", Text),
    needs("status", Text),
    may("statusMessage", Text),
    needs("createdAt", Text),
    needs("lastUpdatedAt", Text),
    may("ttlMs", Count),
    may("pollIntervalMs", Count),
];
static CALL: [Member; 5] = [
    may("resultType", OneOf(&["complete"])),
    may("content", List(&BLOCK)),
    may("structuredContent", Given),
    may("isError", Flag),
    may("_meta", Object),
];
static INPUT_REQUEST: Kind = Struct(&[
    needs(
        "method",
        OneOf(&["sampling/createMessage", "elicitation/create", "roots/list"]),
    ),
    may("params", Object),
]);
static INPUT_REQUIRED: [Member; 4] = [
    needs("resultType", OneOf(&["input_required"])),
    may("inputRequests", MapOf(&INPUT_REQUEST)),
    may("requestState", Text),
    may("_meta", Object),
];
static ACKNOWLEDGEMENT: [Member; 2] = [
    needs("resultType", OneOf(&["complete"])),
    may("_meta", Object),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ResultKind {
    Discovery,
    Initialization,
    Completion,
    Prompt,
    Prompts,
    Resources,
    Templates,
    Resource,
    Subscription,
    Tools,
    Skills,
    Skill,
    Elicitation,
    NewTask,
    Task,
    Call,
    InputRequired,
    Acknowledgement,
    Empty,
    Custom,
}

/// Each kind with its members, and what else must hold.
type Shape = (
    ResultKind,
    &'static [Member],
    fn(&Map<String, Value>) -> bool,
);

static KINDS: [Shape; 19] = [
    (ResultKind::Discovery, &DISCOVERY, |_| true),
    (ResultKind::Initialization, &INITIALIZATION, |_| true),
    (ResultKind::Completion, &COMPLETION, |_| true),
    (ResultKind::Prompt, &PROMPT_TEXT, |_| true),
    (ResultKind::Prompts, &PROMPTS, |_| true),
    (ResultKind::Resources, &RESOURCES, |_| true),
    (ResultKind::Templates, &TEMPLATES, |_| true),
    (ResultKind::Resource, &RESOURCE_TEXT, |_| true),
    (ResultKind::Subscription, &SUBSCRIPTION, |result| {
        let id = &result["_meta"]["io.modelcontextprotocol/subscriptionId"];
        id.is_string() || id.is_i64()
    }),
    (ResultKind::Tools, &TOOLS, |_| true),
    (ResultKind::Skills, &SKILLS, |_| true),
    (ResultKind::Skill, &ONE_SKILL, |_| true),
    (ResultKind::Elicitation, &ELICITATION, |_| true),
    (ResultKind::NewTask, &TASK, |result| {
        is_task_type(result) && is_task(result)
    }),
    (ResultKind::Task, &TASK, is_task),
    (ResultKind::Call, &CALL, |result| {
        let has = |name| result.get(name).is_some_and(|value| !value.is_null());
        has("content") || has("isError") || result.contains_key("structuredContent")
    }),
    (ResultKind::InputRequired, &INPUT_REQUIRED, |result| {
        ["inputRequests", "requestState"]
            .iter()
            .any(|name| result.get(*name).is_some_and(|value| !value.is_null()))
    }),
    (ResultKind::Acknowledgement, &ACKNOWLEDGEMENT, |result| {
        result
            .keys()
            .all(|name| name == "resultType" || name == "_meta")
    }),
    (ResultKind::Empty, &[], Map::is_empty),
];

fn is_task_type(result: &Map<String, Value>) -> bool {
    result.get("resultType").is_some_and(|kind| kind == "task")
}

fn is_task(result: &Map<String, Value>) -> bool {
    let has = |name| is_task_type(result) || result.get(name).is_some_and(Value::is_object);
    match result["status"].as_str() {
        Some("working" | "cancelled") => true,
        Some("input_required") => has("inputRequests"),
        Some("completed") => has("result"),
        Some("failed") => has("error"),
        _ => false,
    }
}

/// Finds the kind of a result and drops what the kind does not know. A result of no known kind stays
/// as it is.
pub(crate) fn read(result: Value) -> (ResultKind, Value) {
    let members = match result {
        Value::Object(members) => members,
        // Some languages write an empty map as an empty list.
        Value::Array(items) if items.is_empty() => Map::new(),
        _ => return (ResultKind::Custom, result),
    };
    for (kind, shape, holds) in &KINDS {
        if fits_all(&members, shape) && holds(&members) {
            return (*kind, Value::Object(keep_all(members, shape)));
        }
    }
    (ResultKind::Custom, Value::Object(members))
}

fn fits_all(object: &Map<String, Value>, members: &[Member]) -> bool {
    members.iter().all(|member| match object.get(member.name) {
        None => !member.required,
        Some(Value::Null) if !member.required => true,
        Some(value) => member.kind.fits(value),
    })
}

/// The `members` of an object that [`fits_all`], in their order.
fn keep_all(mut object: Map<String, Value>, members: &[Member]) -> Map<String, Value> {
    members
        .iter()
        .filter_map(|member| {
            let value = object.swap_remove(member.name)?;
            let is_absent = match member.kind {
                Given => false,
                CacheScope => value.is_null() || value == "",
                _ => value.is_null() && !member.required,
            };
            (!is_absent).then(|| (member.name.to_string(), member.kind.keep(value)))
        })
        .collect()
}

/// The members of a content block, by its `type`.
fn block_members(block: &Map<String, Value>) -> Option<&'static [Member]> {
    Some(match block.get("type")?.as_str()? {
        "text" => &TEXT_BLOCK,
        "image" | "audio" => &MEDIA_BLOCK,
        "resource" => &RESOURCE_BLOCK,
        "resource_link" => &RESOURCE_LINK,
        _ => return None,
    })
}

impl Kind {
    fn fits(&self, value: &Value) -> bool {
        match self {
            Text => value.is_string(),
            Flag => value.is_boolean(),
            Count => value.is_u64(),
            Fraction | Duration => value.is_number(),
            OneOf(names) => value.as_str().is_some_and(|text| names.contains(&text)),
            CacheScope => matches!(value.as_str(), Some("" | "public" | "private")),
            Any | Given => true,
            Object => value.is_object(),
            MapOf(kind) => value
                .as_object()
                .is_some_and(|object| object.values().all(|member| kind.fits(member))),
            Struct(members) => value
                .as_object()
                .is_some_and(|object| fits_all(object, members)),
            List(kind) => value
                .as_array()
                .is_some_and(|items| items.iter().all(|item| kind.fits(item))),
            Block => value.as_object().is_some_and(|block| {
                block_members(block).is_some_and(|members| fits_all(block, members))
            }),
            Contents => value.as_object().is_some_and(|object| {
                fits_all(object, &TEXT_CONTENTS) || fits_all(object, &BLOB_CONTENTS)
            }),
        }
    }

    /// Rebuilds a value that fits.
    fn keep(&self, value: Value) -> Value {
        match (self, value) {
            (Fraction, value) => (value.as_f64().unwrap_or_default() as f32).into(),
            (Duration, value) => value
                .as_u64()
                .or_else(|| {
                    let number = value.as_f64()?;
                    (number < u64::MAX as f64).then_some(number as u64)
                })
                .unwrap_or(0)
                .into(),
            (Struct(members), Value::Object(object)) => keep_all(object, members).into(),
            (List(kind), Value::Array(items)) => {
                items.into_iter().map(|item| kind.keep(item)).collect()
            }
            (Block, Value::Object(mut block)) => {
                let members = block_members(&block).unwrap_or_default();
                let tag = block.swap_remove("type").unwrap_or_default();
                let mut kept = Map::from_iter([("type".to_string(), tag)]);
                kept.extend(keep_all(block, members));
                kept.into()
            }
            (Contents, Value::Object(object)) => {
                let members = if fits_all(&object, &TEXT_CONTENTS) {
                    &TEXT_CONTENTS
                } else {
                    &BLOB_CONTENTS
                };
                keep_all(object, members).into()
            }
            (_, value) => value,
        }
    }
}

/// What a tool call answered.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CallToolResult {
    pub content: Vec<ContentBlock>,
    pub structured_content: Option<Value>,
    pub is_error: Option<bool>,
    #[serde(rename = "_meta")]
    pub meta: Option<Map<String, Value>>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    Text(TextContent),
    Image(MediaContent),
    Audio(MediaContent),
    /// A resource with its text or bytes, as the server wrote it.
    Resource(Map<String, Value>),
    ResourceLink {
        uri: String,
        name: String,
    },
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct TextContent {
    pub text: String,
}

/// An image or a sound. `data` is base64.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaContent {
    pub data: String,
    pub mime_type: String,
}

impl ContentBlock {
    pub fn as_text(&self) -> Option<&TextContent> {
        match self {
            Self::Text(text) => Some(text),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_result_is_of_the_first_kind_that_it_fits() {
        let kind = |result: Value| read(result).0;
        assert_eq!(kind(json!({"tools": []})), ResultKind::Tools);
        assert_eq!(
            kind(json!({"tools": [], "prompts": []})),
            ResultKind::Prompts
        );
        assert_eq!(kind(json!({"tools": [{"name": "x"}]})), ResultKind::Custom);
        assert_eq!(kind(json!({"content": []})), ResultKind::Call);
        assert_eq!(kind(json!({"structuredContent": null})), ResultKind::Call);
        assert_eq!(kind(json!({"content": null})), ResultKind::Custom);
        assert_eq!(
            kind(json!({"content": [], "resultType": ""})),
            ResultKind::Custom
        );
        assert_eq!(
            kind(json!({"content": [{"type": "x"}]})),
            ResultKind::Custom
        );
        assert_eq!(
            kind(json!({"resultType": "input_required", "requestState": "s"})),
            ResultKind::InputRequired
        );
        let mut task =
            json!({"taskId": "t", "status": "completed", "createdAt": "a", "lastUpdatedAt": "b"});
        assert_eq!(kind(task.clone()), ResultKind::Custom);
        task["resultType"] = "task".into();
        assert_eq!(kind(task), ResultKind::NewTask);
        assert_eq!(
            kind(json!({"resultType": "complete"})),
            ResultKind::Acknowledgement
        );
        assert_eq!(kind(json!({})), ResultKind::Empty);
        assert_eq!(kind(json!([])), ResultKind::Empty);
        assert_eq!(kind(json!("text")), ResultKind::Custom);
    }

    #[test]
    fn only_known_members_stay_and_in_a_fixed_order() {
        let (_, result) = read(json!({
            "contents": [{"zz": 1, "text": "t", "uri": "a:b"}, {"blob": "AA==", "uri": "x"}],
            "cacheScope": "", "ttlMs": -5, "more": true, "_meta": null,
        }));
        assert_eq!(
            result.to_string(),
            r#"{"ttlMs":0,"contents":[{"uri":"a:b","text":"t"},{"uri":"x","blob":"AA=="}]}"#
        );
    }
}
