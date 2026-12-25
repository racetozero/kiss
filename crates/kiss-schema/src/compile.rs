//! Turns a schema into checks, in the order in which the crate `jsonschema` runs them.
//!
//! Which keywords merge into one check, and when, decides the order of the errors. So the merges
//! here are those of the crate, also where they save nothing.

use crate::SchemaError;
use crate::document::{Draft, Place, Registry, Target, text_at};
use crate::number::size_limit;
use crate::pattern::Pattern;
use crate::{format, metaschemas};
use serde_json::{Map, Number, Value};
use std::collections::{HashMap, HashSet, VecDeque};

pub(crate) type NodeId = u32;
pub(crate) type PatternId = u32;

/// A step to another schema.
#[derive(Clone, Copy)]
pub(crate) struct Link {
    pub(crate) node: NodeId,
    /// The target was still being built, so the link closes a loop. It is followed once for each
    /// value.
    pub(crate) is_loop: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Size {
    Length,
    Items,
    Properties,
}

#[derive(Clone, Copy)]
pub(crate) enum Bound {
    Minimum,
    Maximum,
    ExclusiveMinimum,
    ExclusiveMaximum,
}

/// The least and the most count that a schema allows.
#[derive(Clone, Copy, Default)]
pub(crate) struct Limits {
    pub(crate) least: Option<u64>,
    pub(crate) most: Option<u64>,
}

/// The names of the types, in the order in which an error lists them.
pub(crate) const TYPES: [&str; 7] = [
    "null", "boolean", "integer", "number", "string", "array", "object",
];

/// The schemas of `properties` by name, in the order of the schema or, when they are many, sorted.
pub(crate) struct Properties<'a>(pub(crate) Vec<(&'a str, NodeId)>);

/// Fewer properties than this are looked through one by one, and then their order counts.
pub(crate) const MANY_PROPERTIES: usize = 15;

impl<'a> Properties<'a> {
    fn new(mut properties: Vec<(&'a str, NodeId)>) -> Self {
        if properties.len() >= MANY_PROPERTIES {
            properties.sort_unstable();
        }
        Self(properties)
    }

    pub(crate) fn get(&self, name: &str) -> Option<NodeId> {
        let found = if self.0.len() >= MANY_PROPERTIES {
            self.0
                .binary_search_by(|(known, _)| (*known).cmp(name))
                .ok()
        } else {
            self.0.iter().position(|(known, _)| *known == name)
        };
        found.map(|at| self.0[at].1)
    }
}

pub(crate) enum Check<'a> {
    Types {
        /// One bit for each of [`TYPES`].
        allowed: u8,
        /// The schema lists types, and not one alone.
        is_list: bool,
        is_draft4: bool,
    },
    Const(&'a Value),
    Enum(&'a [Value]),
    Bound {
        kind: Bound,
        limit: &'a Number,
    },
    MultipleOf(&'a Number),
    Least(Size, u64),
    Most(Size, u64),
    Required(Vec<&'a str>),
    DependentRequired(Vec<(&'a str, Vec<&'a str>)>),
    Pattern {
        pattern: PatternId,
        source: &'a str,
    },
    Format {
        name: &'a str,
        draft: Draft,
    },
    /// `contentEncoding` and `contentMediaType`.
    Content {
        encoding: Option<&'a str>,
        is_json: bool,
    },
    Unique,
    /// With the names of `required` when there are two, because the crate checks them together.
    Properties {
        properties: Properties<'a>,
        required: Vec<&'a str>,
    },
    PatternProperties(Vec<(PatternId, NodeId)>),
    /// `additionalProperties` with its siblings `properties` and `patternProperties`. Without
    /// `rest` no other member is allowed.
    Closed {
        properties: Properties<'a>,
        patterns: Vec<(PatternId, NodeId)>,
        rest: Option<NodeId>,
    },
    PropertyNames(NodeId),
    /// `items` after the first `skip` elements.
    Items {
        node: NodeId,
        skip: usize,
    },
    /// `type: array` with `items`, `minItems` and `maxItems`.
    ArrayOf {
        node: NodeId,
        limits: Limits,
    },
    Tuple(Vec<NodeId>),
    NoItemsAfter(usize),
    Contains {
        node: NodeId,
        limits: Limits,
    },
    /// Schemas for the whole object, each when a member is there.
    Dependent(Vec<(&'a str, NodeId)>),
    AllOf(Vec<NodeId>),
    AnyOf(Vec<NodeId>),
    OneOf(Vec<NodeId>),
    Not {
        node: NodeId,
        source: &'a Value,
    },
    If {
        condition: NodeId,
        then: Option<NodeId>,
        otherwise: Option<NodeId>,
    },
    UnevaluatedProperties(NodeId),
    UnevaluatedItems(NodeId),
    Ref(Link),
}

/// The parts of a value that `unevaluatedProperties` and `unevaluatedItems` ask about.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part {
    Member,
    Item,
}

/// Which members or elements a schema has looked at.
#[derive(Default)]
pub(crate) struct Reach<'a> {
    pub(crate) names: HashSet<&'a str>,
    pub(crate) patterns: Vec<PatternId>,
    pub(crate) has_additional: bool,
    /// The first elements that it looks at.
    pub(crate) items: usize,
    pub(crate) contains: Option<NodeId>,
    pub(crate) unevaluated: Option<NodeId>,
    pub(crate) links: Vec<Link>,
    pub(crate) dependent: Vec<(&'a str, NodeId)>,
    pub(crate) condition: Option<NodeId>,
    pub(crate) then: Option<NodeId>,
    pub(crate) otherwise: Option<NodeId>,
    pub(crate) all_of: Vec<NodeId>,
    pub(crate) any_of: Vec<NodeId>,
    pub(crate) one_of: Vec<NodeId>,
}

#[derive(Default)]
pub(crate) struct Node<'a> {
    /// `false` as a schema.
    pub(crate) is_never: bool,
    pub(crate) checks: Vec<Check<'a>>,
    /// The [`Reach`] for each [`Part`] that something asks about.
    pub(crate) reach: [Option<Box<Reach<'a>>>; 2],
}

/// The checks of a schema.
pub(crate) struct Compiled<'a> {
    pub(crate) nodes: Vec<Node<'a>>,
    pub(crate) patterns: Vec<Pattern>,
    pub(crate) root: NodeId,
}

/// The groups of keywords that are in force.
#[derive(Clone, Copy)]
struct Vocabulary {
    applicator: bool,
    unevaluated: bool,
    validation: bool,
    asserts_formats: bool,
}

/// The rules that hold where a schema is.
#[derive(Clone)]
struct Context {
    place: Place,
    draft: Draft,
    vocabulary: Vocabulary,
}

/// A schema that a reference leads to while it is built.
#[derive(Clone)]
struct Pending<'a> {
    schema: &'a Value,
    alias: &'a str,
    scopes: Vec<u32>,
    node: NodeId,
}

/// A target whose node is built in a later round.
struct Deferred<'a> {
    schema: &'a Value,
    key: Key<'a>,
    context: Context,
    node: NodeId,
    pending: Vec<Pending<'a>>,
}

/// What makes two uses of a schema the same: the schema, its alias and its place. The alias is the
/// pointer of a reference that tells more than its target does: one into a document inside another
/// one, or one of a `$recursiveRef`, which leads to the root all the same.
type Key<'a> = (*const Value, &'a str, Place);

/// A node that is built, for its next use.
#[derive(Clone, Copy)]
struct Known {
    node: NodeId,
    round: usize,
    /// No loop goes through the node, and it reaches nothing that is still to build.
    is_settled: bool,
}

struct Compiler<'a> {
    registry: Registry<'a>,
    nodes: Vec<Node<'a>>,
    patterns: Vec<Pattern>,
    pattern_ids: HashMap<&'a str, PatternId>,
    known: HashMap<Key<'a>, Known>,
    /// The nodes that were built for a reference.
    targets: HashMap<Key<'a>, Known>,
    pending: Vec<Pending<'a>>,
    deferred: VecDeque<Deferred<'a>>,
    /// How many references are being followed inside each other.
    nested: usize,
    /// The schema is built in round 0, and each deferred target in a round of its own.
    round: usize,
    /// The node that is being built reaches one that is not yet built, or that does so itself.
    reaches_unsettled: bool,
    /// Where each node comes from.
    origins: Vec<Option<(&'a Value, Context)>>,
}

/// References inside references are built later past this depth, to spare the stack.
const MAX_NESTED: usize = 8;

type Result<T> = std::result::Result<T, SchemaError>;

/// Compiles `schema`, which satisfies the meta-schema of `draft`.
pub(crate) fn compile(schema: &Value, draft: Draft) -> Result<Compiled<'_>> {
    let mut registry = Registry::default();
    let base = registry.add(schema, draft)?;
    Compiler::new(registry).run(schema, draft, base)
}

/// Compiles the meta-schema of `draft`.
pub(crate) fn compile_meta(draft: Draft) -> Result<Compiled<'static>> {
    let mut registry = Registry::default();
    let base = registry.load(draft)?;
    Compiler::new(registry).run(&metaschemas::documents(draft)[0], draft, base)
}

fn wrong_type(value: &Value, expected: &str) -> SchemaError {
    SchemaError(format!(r#"{value} is not of type "{expected}""#))
}

fn text(value: &Value) -> Result<&str> {
    value.as_str().ok_or_else(|| wrong_type(value, "string"))
}

fn list(value: &Value) -> Result<&[Value]> {
    let items = value.as_array().ok_or_else(|| wrong_type(value, "array"))?;
    Ok(items)
}

fn members(value: &Value) -> Result<&Map<String, Value>> {
    value.as_object().ok_or_else(|| wrong_type(value, "object"))
}

fn number(value: &Value) -> Result<&Number> {
    value.as_number().ok_or_else(|| wrong_type(value, "number"))
}

fn names(value: &Value) -> Result<Vec<&str>> {
    list(value)?.iter().map(text).collect()
}

fn size(value: &Value, draft: Draft) -> Result<u64> {
    size_limit(value, draft == Draft::Draft4).ok_or_else(|| {
        if value.is_i64() {
            SchemaError(format!("{value} is less than the minimum of 0"))
        } else {
            wrong_type(value, "integer")
        }
    })
}

/// Whether the value is an object or `false`, which are the schemas that can refuse something. The
/// meta-schema has not seen what only a reference finds, so anything can stand there.
fn can_refuse(schema: &Value) -> bool {
    schema.is_object() || *schema == Value::Bool(false)
}

/// The keywords of one schema that the merges depend on.
#[derive(Default)]
struct Siblings<'a> {
    properties: Option<&'a Value>,
    patterns: Option<&'a Value>,
    /// `additionalProperties` is `false` or an object, and checks its siblings too.
    is_absorbed: bool,
    /// `required` has two items and leaves them to `properties`.
    required: Option<Vec<&'a str>>,
    /// `items` checks the type and the size of the array too.
    is_array_shape: bool,
}

impl<'a> Siblings<'a> {
    fn new(schema: &'a Map<String, Value>, context: &Context) -> Self {
        let vocabulary = context.vocabulary;
        let has = |keywords: &[&str]| keywords.iter().any(|k| schema.contains_key(*k));
        let mut siblings = Self {
            properties: schema.get("properties"),
            patterns: schema.get("patternProperties"),
            ..Self::default()
        };
        siblings.is_absorbed =
            vocabulary.applicator && schema.get("additionalProperties").is_some_and(can_refuse);
        if let Some(Value::Object(properties)) = siblings.properties
            && let Some(Value::Array(required)) = schema.get("required")
            && required.len() == 2
            && properties.len() < MANY_PROPERTIES
            && vocabulary.applicator
            && vocabulary.validation
            && !siblings.is_absorbed
            && !has(&[
                "patternProperties",
                "dependentRequired",
                "pattern",
                "format",
                "contentEncoding",
                "contentMediaType",
                "contentSchema",
                "uniqueItems",
            ])
        {
            let names = required.iter().map(Value::as_str).collect::<Option<_>>();
            siblings.required = Some(names.unwrap_or_default());
        }
        siblings.is_array_shape = schema.get("type").and_then(Value::as_str) == Some("array")
            && schema.get("items").is_some_and(can_refuse)
            && vocabulary.applicator
            && vocabulary.validation
            && !has(&[
                "prefixItems",
                "additionalItems",
                "contains",
                "unevaluatedItems",
                "uniqueItems",
            ])
            && ["minItems", "maxItems"].iter().all(|keyword| {
                let limit = schema.get(*keyword);
                limit.is_none_or(|limit| size(limit, context.draft).is_ok())
            });
        siblings
    }
}

/// When a keyword is checked, or `None` when it says nothing in this draft.
fn priority_of(keyword: &str, draft: Draft, vocabulary: Vocabulary) -> Option<u32> {
    let is_past_4 = draft > Draft::Draft4;
    let is_new = !draft.is_legacy();
    let unevaluated = if draft == Draft::Draft201909 {
        vocabulary.applicator
    } else {
        vocabulary.unevaluated
    };
    let (priority, is_in_force) = match keyword {
        "type" => (1, vocabulary.validation),
        "const" => (5, vocabulary.validation && is_past_4),
        "enum" => (6, vocabulary.validation),
        "minimum" => (10, vocabulary.validation),
        "maximum" => (11, vocabulary.validation),
        "exclusiveMinimum" => (12, vocabulary.validation && is_past_4),
        "exclusiveMaximum" => (13, vocabulary.validation && is_past_4),
        "multipleOf" => (14, vocabulary.validation),
        "minLength" => (20, vocabulary.validation),
        "maxLength" => (21, vocabulary.validation),
        "minItems" => (22, vocabulary.validation),
        "maxItems" => (23, vocabulary.validation),
        "minProperties" => (24, vocabulary.validation),
        "maxProperties" => (25, vocabulary.validation),
        "required" => (26, vocabulary.validation),
        "dependentRequired" => (27, vocabulary.validation && is_new),
        "pattern" => (30, vocabulary.validation),
        "format" => (31, true),
        "contentEncoding" => (32, draft == Draft::Draft7),
        "contentMediaType" => (33, draft == Draft::Draft7),
        "uniqueItems" => (35, vocabulary.validation),
        "properties" => (40, vocabulary.applicator),
        "patternProperties" => (41, vocabulary.applicator),
        "additionalProperties" => (42, vocabulary.applicator),
        "propertyNames" => (43, vocabulary.applicator && is_past_4),
        "items" => (44, vocabulary.applicator),
        "prefixItems" => (45, vocabulary.applicator && draft.is_2020()),
        "additionalItems" => (46, vocabulary.applicator),
        "contains" => (47, vocabulary.applicator && is_past_4),
        "dependencies" => (48, vocabulary.applicator),
        "dependentSchemas" => (49, vocabulary.applicator && is_new),
        "allOf" => (50, vocabulary.applicator),
        "anyOf" => (51, vocabulary.applicator),
        "oneOf" => (52, vocabulary.applicator),
        "not" => (53, vocabulary.applicator),
        "if" => (54, vocabulary.applicator && draft > Draft::Draft6),
        "unevaluatedProperties" => (60, unevaluated && is_new),
        "unevaluatedItems" => (61, unevaluated && is_new),
        "$ref" => (70, true),
        "$recursiveRef" => (71, draft == Draft::Draft201909),
        "$dynamicRef" => (71, draft.is_2020()),
        _ => return None,
    };
    is_in_force.then_some(priority)
}

impl<'a> Compiler<'a> {
    fn new(registry: Registry<'a>) -> Self {
        Self {
            registry,
            nodes: Vec::new(),
            patterns: Vec::new(),
            pattern_ids: HashMap::new(),
            known: HashMap::new(),
            targets: HashMap::new(),
            pending: Vec::new(),
            deferred: VecDeque::new(),
            nested: 0,
            round: 0,
            reaches_unsettled: false,
            origins: Vec::new(),
        }
    }

    /// Builds the document `schema`, whose address is `base`, and everything that it refers to.
    fn run(mut self, schema: &'a Value, draft: Draft, base: u32) -> Result<Compiled<'a>> {
        let mut place = Place {
            base,
            scopes: Vec::new(),
        };
        // The address counts from itself, as in the crate, which matters for a relative one.
        if let Some(id) = draft.id_of(schema) {
            place.base = self.registry.resolve(base, id)?;
        }
        let vocabulary = self.vocabulary(&place, schema, draft)?;
        // References reach the root through itself.
        let target = Target {
            schema,
            draft,
            base: place.base,
            document: place.base,
            dynamic: None,
        };
        let through = (
            std::ptr::from_ref(schema),
            "",
            self.registry.enter(&place, &target),
        );
        let context = Context {
            place,
            draft,
            vocabulary,
        };
        let root = self.reserve();
        self.build_target(schema, context, through, root)?;
        while let Some(next) = self.deferred.pop_front() {
            self.round += 1;
            self.pending = next.pending;
            if let Some(known) = self.known.get(&next.key).copied() {
                let link = self.reuse(known);
                self.nodes[next.node as usize].checks.push(Check::Ref(link));
                self.origins[next.node as usize] = Some((next.schema, next.context));
            } else {
                self.build_target(next.schema, next.context, next.key, next.node)?;
            }
        }
        let mut index = 0;
        while index < self.nodes.len() {
            let parts = self.nodes[index]
                .checks
                .iter()
                .filter_map(|check| match check {
                    Check::UnevaluatedProperties(_) => Some(Part::Member),
                    Check::UnevaluatedItems(_) => Some(Part::Item),
                    _ => None,
                });
            for part in parts.collect::<Vec<_>>() {
                self.find_reach(index as NodeId, part)?;
            }
            index += 1;
        }
        Ok(Compiled {
            nodes: self.nodes,
            patterns: self.patterns,
            root,
        })
    }

    fn reserve(&mut self) -> NodeId {
        self.nodes.push(Node::default());
        self.origins.push(None);
        self.nodes.len() as NodeId - 1
    }

    /// A link to a node that is built. A loop may go through one of an earlier round.
    fn reuse(&mut self, known: Known) -> Link {
        self.reaches_unsettled |= !known.is_settled;
        Link {
            node: known.node,
            is_loop: !self.may_own(known),
        }
    }

    fn may_own(&self, known: Known) -> bool {
        known.is_settled || known.round == self.round
    }

    /// Builds `schema` as `node` and notes it under `key`.
    fn build_known(
        &mut self,
        schema: &'a Value,
        context: Context,
        key: Key<'a>,
        node: NodeId,
    ) -> Result<Known> {
        let outer = std::mem::take(&mut self.reaches_unsettled);
        self.build(schema, context, node)?;
        let known = Known {
            node,
            round: self.round,
            is_settled: !self.reaches_unsettled,
        };
        self.reaches_unsettled |= outer;
        self.known.insert(key, known);
        Ok(known)
    }

    /// The same for a schema that a reference leads to. References back to it close a loop.
    fn build_target(
        &mut self,
        schema: &'a Value,
        context: Context,
        key: Key<'a>,
        node: NodeId,
    ) -> Result<()> {
        self.pending.push(Pending {
            schema,
            alias: key.1,
            scopes: key.2.scopes.clone(),
            node,
        });
        let known = self.build_known(schema, context, key.clone(), node)?;
        self.pending.pop();
        self.targets.insert(key, known);
        Ok(())
    }

    /// The keyword groups that are in force for `schema`.
    fn vocabulary(&mut self, place: &Place, schema: &Value, draft: Draft) -> Result<Vocabulary> {
        let all = Vocabulary {
            applicator: true,
            unevaluated: true,
            validation: true,
            asserts_formats: draft.is_legacy(),
        };
        let mut dialect = text_at(schema, "$schema");
        if schema.get("$schema").is_none()
            && let Some((document, _)) = self.registry.document(place.base)
        {
            dialect = text_at(document, "$schema");
        }
        let own = dialect.filter(|uri| !draft.is_legacy() && Draft::of_uri(uri) == Draft::Unknown);
        let own = match own {
            Some(uri) => self.registry.dialect(uri)?,
            None => None,
        };
        let Some(Value::Object(listed)) = own.and_then(|own| own.get("$vocabulary")) else {
            return Ok(all);
        };
        let mut vocabulary = Vocabulary {
            applicator: false,
            unevaluated: false,
            validation: false,
            asserts_formats: false,
        };
        for (uri, is_on) in listed {
            let name = ["2020-12", "2019-09"].iter().find_map(|year| {
                uri.strip_prefix("https://json-schema.org/draft/")?
                    .strip_prefix(year)?
                    .strip_prefix("/vocab/")
            });
            if name == Some("format-assertion") {
                vocabulary.asserts_formats = true;
            }
            if *is_on != Value::Bool(true) {
                continue;
            }
            match name {
                Some("applicator") => vocabulary.applicator = true,
                Some("unevaluated") => vocabulary.unevaluated = true,
                Some("validation") => vocabulary.validation = true,
                Some("format") => vocabulary.asserts_formats = true,
                Some(
                    "core" | "meta-data" | "format-annotation" | "format-assertion" | "content",
                ) => {}
                _ => {
                    return Err(SchemaError(format!(
                        "Unknown vocabulary: '{uri}' is required by the meta-schema. Adjust \
                         configuration to declare support for it"
                    )));
                }
            }
        }
        Ok(vocabulary)
    }

    /// Builds `schema`, which the schema of `outer` holds.
    fn child(&mut self, outer: &Context, schema: &'a Value) -> Result<NodeId> {
        let draft = outer.draft.of(schema);
        let place = self.registry.below(&outer.place, schema, draft)?;
        let key = (std::ptr::from_ref(schema), "", place);
        if let Some(known) = self.known.get(&key).copied().filter(|k| self.may_own(*k)) {
            return Ok(self.reuse(known).node);
        }
        let place = key.2.clone();
        let vocabulary = if draft == outer.draft {
            outer.vocabulary
        } else {
            self.vocabulary(&place, schema, draft)?
        };
        let node = self.reserve();
        let context = Context {
            place,
            draft,
            vocabulary,
        };
        Ok(self.build_known(schema, context, key, node)?.node)
    }

    /// Where a reference in the schema `parent` leads, the place there, and the alias for its
    /// [`Key`]. `None` when it leads back to `parent` itself.
    fn target(
        &mut self,
        from: &Place,
        parent: &Value,
        keyword: &str,
        reference: &'a str,
    ) -> Result<Option<(Target<'a>, Place, &'a str)>> {
        let (_, fragment) = reference.split_once('#').unwrap_or((reference, ""));
        let pointer = Some(fragment).filter(|fragment| fragment.starts_with('/'));
        let pointer = pointer.unwrap_or_default();
        if keyword == "$recursiveRef" {
            if !reference.is_empty() {
                self.registry.resolved(from.base, reference)?;
            }
            let (target, place) = self.registry.enter_recursive(from)?;
            return Ok(Some((target, place, pointer)));
        }
        if reference.is_empty() {
            return Ok(None);
        }
        self.registry.resolved(from.base, reference)?;
        let found = self.registry.lookup(from.base, reference)?;
        let (target, place) = if keyword == "$dynamicRef" {
            self.registry.enter_dynamic(from, found)?
        } else {
            (found, self.registry.enter(from, &found))
        };
        if pointer.is_empty() && !fragment.is_empty() {
            // For an anchor the crate looks for the document again. It is not there when its
            // address has a fragment, as the `$id` of an old draft can.
            self.registry.lookup(place.base, "")?;
        }
        if std::ptr::eq(target.schema, parent) && parent.is_object() {
            return Ok(None);
        }
        let is_inside = found.base != found.document;
        Ok(Some((target, place, if is_inside { pointer } else { "" })))
    }

    /// The step to the schema that a reference in `parent` leads to, which is built when it is not
    /// yet.
    fn link(
        &mut self,
        from: &Context,
        parent: &'a Value,
        keyword: &str,
        reference: &'a Value,
    ) -> Result<Option<Link>> {
        let found = self.target(&from.place, parent, keyword, text(reference)?)?;
        let Some((target, place, alias)) = found else {
            return Ok(None);
        };
        let key = (std::ptr::from_ref(target.schema), alias, place);
        if let Some(known) = self.targets.get(&key).copied() {
            return Ok(Some(self.reuse(known)));
        }
        for index in (0..self.pending.len()).rev() {
            let pending = &self.pending[index];
            if std::ptr::eq(pending.schema, target.schema)
                && pending.alias == alias
                && self.registry.binds_alike(&key.2.scopes, &pending.scopes)?
            {
                self.reaches_unsettled = true;
                return Ok(Some(Link {
                    node: pending.node,
                    is_loop: true,
                }));
            }
        }
        // The crate follows a `$recursiveRef` at once, however deep it is.
        let can_wait = keyword != "$recursiveRef";
        let deferred = self.deferred.iter().find(|deferred| deferred.key == key);
        if let Some(node) = deferred.filter(|_| can_wait).map(|deferred| deferred.node) {
            self.reaches_unsettled = true;
            return Ok(Some(Link {
                node,
                is_loop: false,
            }));
        }
        let is_deferred = can_wait && self.nested >= MAX_NESTED;
        if !is_deferred && let Some(known) = self.known.get(&key).copied() {
            return Ok(Some(self.reuse(known)));
        }
        let node = self.reserve();
        let context = Context {
            vocabulary: self.vocabulary(&key.2, target.schema, target.draft)?,
            place: key.2.clone(),
            draft: target.draft,
        };
        if is_deferred {
            self.reaches_unsettled = true;
            self.deferred.push_back(Deferred {
                schema: target.schema,
                key,
                context,
                node,
                pending: self.pending.clone(),
            });
        } else {
            self.nested += usize::from(can_wait);
            self.build_target(target.schema, context, key, node)?;
            self.nested -= usize::from(can_wait);
        }
        Ok(Some(Link {
            node,
            is_loop: false,
        }))
    }

    fn pattern(&mut self, source: &'a str) -> Result<PatternId> {
        if let Some(id) = self.pattern_ids.get(source) {
            return Ok(*id);
        }
        let pattern = Pattern::new(source)
            .ok_or_else(|| SchemaError(format!(r#"{} is not a "regex""#, Value::from(source))))?;
        let id = self.patterns.len() as PatternId;
        self.patterns.push(pattern);
        self.pattern_ids.insert(source, id);
        Ok(id)
    }

    fn children(&mut self, context: &Context, schemas: &'a Value) -> Result<Vec<NodeId>> {
        let schemas = list(schemas)?.iter();
        schemas.map(|schema| self.child(context, schema)).collect()
    }

    fn named(&mut self, context: &Context, schemas: &'a Value) -> Result<Vec<(&'a str, NodeId)>> {
        let schemas = members(schemas)?.iter();
        schemas
            .map(|(name, schema)| Ok((name.as_str(), self.child(context, schema)?)))
            .collect()
    }

    fn by_pattern(
        &mut self,
        context: &Context,
        schemas: &'a Value,
    ) -> Result<Vec<(PatternId, NodeId)>> {
        let schemas = members(schemas)?.iter();
        schemas
            .map(|(source, schema)| Ok((self.pattern(source)?, self.child(context, schema)?)))
            .collect()
    }

    fn optional(&mut self, context: &Context, schema: Option<&'a Value>) -> Result<Option<NodeId>> {
        schema.map(|schema| self.child(context, schema)).transpose()
    }

    fn build(&mut self, schema: &'a Value, context: Context, node: NodeId) -> Result<()> {
        let keywords = match schema {
            Value::Object(keywords) => keywords,
            Value::Bool(accepts) => {
                self.nodes[node as usize].is_never = !accepts;
                return Ok(());
            }
            other => {
                return Err(SchemaError(format!(
                    r#"{other} is not of types "boolean", "object""#
                )));
            }
        };
        let mut found = Vec::with_capacity(keywords.len());
        if context.draft.is_legacy()
            && let Some(reference) = keywords.get("$ref")
        {
            // In the old drafts a reference replaces what stands beside it.
            let link = self.link(&context, schema, "$ref", reference)?;
            found.extend(link.map(|link| (0, Check::Ref(link))));
        } else {
            let siblings = Siblings::new(keywords, &context);
            for (keyword, value) in keywords {
                let Some(priority) = priority_of(keyword, context.draft, context.vocabulary) else {
                    continue;
                };
                let check = self.check(schema, &context, &siblings, keyword, value)?;
                found.extend(check.map(|check| (priority, check)));
            }
            // The order of equal priorities stays.
            found.sort_by_key(|(priority, _)| *priority);
        }
        self.nodes[node as usize].checks = found.into_iter().map(|(_, check)| check).collect();
        self.origins[node as usize] = Some((schema, context));
        Ok(())
    }

    /// The check for one keyword, or `None` when a sibling does its work or nothing is to check.
    fn check(
        &mut self,
        schema: &'a Value,
        context: &Context,
        siblings: &Siblings<'a>,
        keyword: &str,
        value: &'a Value,
    ) -> Result<Option<Check<'a>>> {
        let draft = context.draft;
        let is_draft4 = draft == Draft::Draft4;
        let is_exclusive =
            |keyword| is_draft4 && schema.get(keyword).and_then(Value::as_bool) == Some(true);
        Ok(Some(match keyword {
            "type" | "minItems" | "maxItems" if siblings.is_array_shape => return Ok(None),
            "type" => Check::Types {
                allowed: types(value)?,
                is_list: value.as_array().is_some_and(|names| names.len() != 1),
                is_draft4,
            },
            "const" => Check::Const(value),
            "enum" => Check::Enum(list(value)?),
            "minimum" => Check::Bound {
                kind: if is_exclusive("exclusiveMinimum") {
                    Bound::ExclusiveMinimum
                } else {
                    Bound::Minimum
                },
                limit: number(value)?,
            },
            "maximum" => Check::Bound {
                kind: if is_exclusive("exclusiveMaximum") {
                    Bound::ExclusiveMaximum
                } else {
                    Bound::Maximum
                },
                limit: number(value)?,
            },
            "exclusiveMinimum" => Check::Bound {
                kind: Bound::ExclusiveMinimum,
                limit: number(value)?,
            },
            "exclusiveMaximum" => Check::Bound {
                kind: Bound::ExclusiveMaximum,
                limit: number(value)?,
            },
            "multipleOf" => Check::MultipleOf(number(value)?),
            "minLength" => Check::Least(Size::Length, size(value, draft)?),
            "maxLength" => Check::Most(Size::Length, size(value, draft)?),
            "minItems" => Check::Least(Size::Items, size(value, draft)?),
            "maxItems" => Check::Most(Size::Items, size(value, draft)?),
            "minProperties" => Check::Least(Size::Properties, size(value, draft)?),
            "maxProperties" => Check::Most(Size::Properties, size(value, draft)?),
            "required" if siblings.required.is_some() => return Ok(None),
            "required" => Check::Required(names(value)?),
            "dependentRequired" => Check::DependentRequired(dependent_names(value)?),
            "pattern" => {
                let source = text(value)?;
                Check::Pattern {
                    pattern: self.pattern(source)?,
                    source,
                }
            }
            "format" => {
                let name = text(value)?;
                if !context.vocabulary.asserts_formats {
                    return Ok(None);
                }
                if !format::is_known(name, draft) {
                    // A dialect that asserts formats cannot leave one unchecked.
                    return if draft.is_legacy() {
                        Ok(None)
                    } else {
                        Err(SchemaError(format!(
                            "Unknown format: '{name}'. The meta-schema asserts formats, so \
                             unrecognized ones cannot be ignored. Register a check for it or \
                             disable format validation"
                        )))
                    };
                }
                Check::Format { name, draft }
            }
            "contentEncoding" => {
                let encoding = text(value)?;
                // With a media type that is known, that keyword checks both.
                if text_at(schema, "contentMediaType") == Some("application/json")
                    || !format::is_known_encoding(encoding)
                {
                    return Ok(None);
                }
                Check::Content {
                    encoding: Some(encoding),
                    is_json: false,
                }
            }
            "contentMediaType" => {
                if text(value)? != "application/json" {
                    return Ok(None);
                }
                let encoding = schema.get("contentEncoding").map(text).transpose()?;
                if encoding.is_some_and(|encoding| !format::is_known_encoding(encoding)) {
                    return Ok(None);
                }
                Check::Content {
                    encoding,
                    is_json: true,
                }
            }
            "uniqueItems" if *value == Value::Bool(true) => Check::Unique,
            "properties" | "patternProperties" if siblings.is_absorbed => return Ok(None),
            "properties" => Check::Properties {
                properties: Properties::new(self.named(context, value)?),
                required: siblings.required.clone().unwrap_or_default(),
            },
            "patternProperties" => Check::PatternProperties(self.by_pattern(context, value)?),
            "additionalProperties" => return self.closed(context, siblings, value),
            "propertyNames" if can_refuse(value) => {
                Check::PropertyNames(self.child(context, value)?)
            }
            "items" => return self.items(schema, context, siblings, value),
            "prefixItems" => Check::Tuple(self.children(context, value)?),
            "additionalItems" => {
                let Some(Value::Array(items)) = schema.get("items") else {
                    return Ok(None);
                };
                match value {
                    Value::Bool(true) => return Ok(None),
                    Value::Bool(false) => Check::NoItemsAfter(items.len()),
                    _ => Check::Items {
                        node: self.child(context, value)?,
                        skip: items.len(),
                    },
                }
            }
            "contains" => {
                let limits = if draft.is_legacy() || !context.vocabulary.validation {
                    Limits::default()
                } else {
                    limits(schema, "minContains", "maxContains", draft)?
                };
                Check::Contains {
                    node: self.child(context, value)?,
                    limits,
                }
            }
            "dependencies" => {
                let mut rows = Vec::new();
                for (name, schema) in members(value)? {
                    let node = if schema.is_array() {
                        let node = self.reserve();
                        let required = Check::Required(names(schema)?);
                        self.nodes[node as usize].checks.push(required);
                        node
                    } else {
                        self.child(context, schema)?
                    };
                    rows.push((name.as_str(), node));
                }
                Check::Dependent(rows)
            }
            "dependentSchemas" => Check::Dependent(self.named(context, value)?),
            "allOf" => Check::AllOf(self.children(context, value)?),
            "anyOf" => Check::AnyOf(self.children(context, value)?),
            "oneOf" => Check::OneOf(self.children(context, value)?),
            "not" => Check::Not {
                node: self.child(context, value)?,
                source: value,
            },
            "if" => {
                let (then, otherwise) = (schema.get("then"), schema.get("else"));
                if then.is_none() && otherwise.is_none() {
                    return Ok(None);
                }
                Check::If {
                    condition: self.child(context, value)?,
                    then: self.optional(context, then)?,
                    otherwise: self.optional(context, otherwise)?,
                }
            }
            "unevaluatedProperties" if *value != Value::Bool(true) => {
                Check::UnevaluatedProperties(self.child(context, value)?)
            }
            "unevaluatedItems" if *value != Value::Bool(true) => {
                Check::UnevaluatedItems(self.child(context, value)?)
            }
            "$ref" | "$recursiveRef" | "$dynamicRef" => {
                let link = self.link(context, schema, keyword, value)?;
                return Ok(link.map(Check::Ref));
            }
            _ => return Ok(None),
        }))
    }

    /// `additionalProperties`, with what it takes over from its siblings.
    fn closed(
        &mut self,
        context: &Context,
        siblings: &Siblings<'a>,
        value: &'a Value,
    ) -> Result<Option<Check<'a>>> {
        let patterns = match siblings.patterns {
            Some(patterns) => self.by_pattern(context, patterns)?,
            None => Vec::new(),
        };
        if *value == Value::Bool(true) {
            return Ok(None);
        }
        let rest = (*value != Value::Bool(false)).then_some(value);
        // With patterns the crate builds the schema for the rest first, which decides where loops
        // close.
        if !patterns.is_empty() {
            self.optional(context, rest)?;
        }
        let properties = match siblings.properties {
            Some(properties) => self.named(context, properties)?,
            None => Vec::new(),
        };
        Ok(Some(Check::Closed {
            properties: Properties::new(properties),
            patterns,
            rest: self.optional(context, rest)?,
        }))
    }

    fn items(
        &mut self,
        schema: &'a Value,
        context: &Context,
        siblings: &Siblings<'a>,
        value: &'a Value,
    ) -> Result<Option<Check<'a>>> {
        if value.is_array() {
            return Ok(Some(Check::Tuple(self.children(context, value)?)));
        }
        if !can_refuse(value) {
            return Ok(None);
        }
        if siblings.is_array_shape {
            return Ok(Some(Check::ArrayOf {
                limits: limits(schema, "minItems", "maxItems", context.draft)?,
                node: self.child(context, value)?,
            }));
        }
        let before = schema
            .get("prefixItems")
            .filter(|_| context.draft.is_2020());
        Ok(Some(Check::Items {
            node: self.child(context, value)?,
            skip: before.and_then(Value::as_array).map_or(0, Vec::len),
        }))
    }

    /// Finds out which parts the schema of `node` looks at, and every schema that speaks for the
    /// same value.
    fn find_reach(&mut self, node: NodeId, part: Part) -> Result<()> {
        let mut open = vec![node];
        while let Some(node) = open.pop() {
            if self.nodes[node as usize].reach[part as usize].is_some() {
                continue;
            }
            let Some((schema, context)) = self.origins[node as usize].clone() else {
                continue;
            };
            let checks = &self.nodes[node as usize].checks;
            let links = checks.iter().filter_map(|check| match check {
                Check::Ref(link) => Some(*link),
                _ => None,
            });
            let links = links.collect();
            let reach = self.reach(schema, &context, part, links)?;
            open.extend(reach.links.iter().map(|link| link.node));
            open.extend(reach.dependent.iter().map(|(_, node)| *node));
            open.extend(
                [reach.condition, reach.then, reach.otherwise]
                    .iter()
                    .flatten(),
            );
            open.extend(
                [&reach.all_of, &reach.any_of, &reach.one_of]
                    .into_iter()
                    .flatten(),
            );
            self.nodes[node as usize].reach[part as usize] = Some(Box::new(reach));
        }
        Ok(())
    }

    /// Which parts `schema` itself looks at, which has `links` to other schemas.
    fn reach(
        &mut self,
        schema: &'a Value,
        context: &Context,
        part: Part,
        links: Vec<Link>,
    ) -> Result<Reach<'a>> {
        let draft = context.draft;
        let unevaluated = match part {
            Part::Member => "unevaluatedProperties",
            Part::Item => "unevaluatedItems",
        };
        let mut reach = Reach {
            unevaluated: self.optional(context, schema.get(unevaluated))?,
            links,
            ..Reach::default()
        };
        // Here every draft knows both.
        for (keyword, is_followed) in [
            ("$dynamicRef", draft.is_2020()),
            ("$recursiveRef", draft == Draft::Draft201909),
        ] {
            if !is_followed && let Some(reference) = schema.get(keyword) {
                let link = self.link(context, schema, keyword, reference)?;
                reach.links.extend(link);
            }
        }
        if !context.vocabulary.applicator {
            return Ok(reach);
        }
        match part {
            Part::Member => {
                if let Some(properties) = schema.get("properties") {
                    reach.names = members(properties)?.keys().map(String::as_str).collect();
                }
                if let Some(patterns) = schema.get("patternProperties") {
                    let sources = members(patterns)?.keys();
                    reach.patterns = sources.map(|s| self.pattern(s)).collect::<Result<_>>()?;
                }
                reach.has_additional = schema.get("additionalProperties").is_some();
                if let Some(schemas) = schema.get("dependentSchemas") {
                    reach.dependent = self.named(context, schemas)?;
                }
            }
            Part::Item => {
                reach.items = match schema.get("items") {
                    Some(Value::Array(items))
                        if !draft.is_2020() && schema.get("additionalItems").is_none() =>
                    {
                        items.len()
                    }
                    Some(_) => usize::MAX,
                    None => 0,
                };
                if draft.is_2020() {
                    if let Some(Value::Array(items)) = schema.get("prefixItems") {
                        reach.items = reach.items.max(items.len());
                    }
                    reach.contains = self.optional(context, schema.get("contains"))?;
                }
            }
        }
        reach.condition = self.optional(context, schema.get("if"))?;
        if reach.condition.is_some() {
            reach.then = self.optional(context, schema.get("then"))?;
            reach.otherwise = self.optional(context, schema.get("else"))?;
        }
        for (keyword, nodes) in [
            ("allOf", &mut reach.all_of),
            ("anyOf", &mut reach.any_of),
            ("oneOf", &mut reach.one_of),
        ] {
            let schemas = schema.get(keyword).and_then(Value::as_array);
            // The crate leaves `true` out, also where it makes a second branch of `oneOf` hold.
            let schemas = schemas
                .into_iter()
                .flatten()
                .filter(|schema| schema.is_object());
            *nodes = schemas
                .map(|s| self.child(context, s))
                .collect::<Result<_>>()?;
        }
        Ok(reach)
    }
}

/// The value of `type` as bits.
fn types(value: &Value) -> Result<u8> {
    let named = |value: &Value| {
        let name = text(value)?;
        let at = TYPES.iter().position(|known| *known == name);
        at.map(|at| 1 << at).ok_or_else(|| {
            SchemaError(format!(
                r#"{value} is not one of "array", "boolean" or 5 other candidates"#
            ))
        })
    };
    match value {
        Value::Array(names) => names.iter().try_fold(0, |all, name| Ok(all | named(name)?)),
        one => named(one),
    }
}

fn limits(schema: &Value, least: &str, most: &str, draft: Draft) -> Result<Limits> {
    let limit = |keyword| schema.get(keyword).map(|v| size(v, draft)).transpose();
    Ok(Limits {
        least: limit(least)?,
        most: limit(most)?,
    })
}

fn dependent_names(value: &Value) -> Result<Vec<(&str, Vec<&str>)>> {
    let mut rows = Vec::new();
    for (name, needed) in members(value)? {
        let names = names(needed)?;
        let is_repeated = |(at, name)| names[..at].contains(name);
        if names.iter().enumerate().any(is_repeated) {
            return Err(SchemaError(format!("{needed} has non-unique elements")));
        }
        rows.push((name.as_str(), names));
    }
    Ok(rows)
}
