//! Schema documents and the addresses inside them.
//!
//! A place in a schema is the reference to its value, so its address in memory tells places apart.
//! Nothing is ever fetched: a reference leads into the schema itself or to a bundled meta-schema.

use crate::SchemaError;
use crate::metaschemas;
use crate::uri::{self, DEFAULT_BASE, UriError, percent_byte};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// The drafts of JSON Schema, oldest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Draft {
    Draft4,
    Draft6,
    Draft7,
    Draft201909,
    Draft202012,
    /// `$schema` names a dialect of its own. It is read as 2020-12.
    Unknown,
}

impl Draft {
    /// The drafts that are published, which bundle a meta-schema.
    const ALL: [Self; 5] = [
        Self::Draft4,
        Self::Draft6,
        Self::Draft7,
        Self::Draft201909,
        Self::Draft202012,
    ];

    pub(crate) fn of_uri(uri: &str) -> Self {
        let uri = uri.trim_end_matches('#');
        let name = uri
            .strip_prefix("https://json-schema.org/")
            .or_else(|| uri.strip_prefix("http://json-schema.org/"));
        match name.unwrap_or_default() {
            "draft/2020-12/schema" | "schema" => Self::Draft202012,
            "draft/2019-09/schema" => Self::Draft201909,
            "draft-07/schema" => Self::Draft7,
            "draft-06/schema" => Self::Draft6,
            "draft-04/schema" => Self::Draft4,
            _ => Self::Unknown,
        }
    }

    /// What `$schema` says, inside a schema of the draft `self`.
    pub(crate) fn of(self, schema: &Value) -> Self {
        text_at(schema, "$schema").map_or(self, Self::of_uri)
    }

    /// Whether the draft is older than 2019-09, where a `$ref` replaces what stands beside it.
    pub(crate) fn is_legacy(self) -> bool {
        self < Self::Draft201909
    }

    pub(crate) fn is_2020(self) -> bool {
        self >= Self::Draft202012
    }

    /// The keyword with which a schema names itself.
    fn id_keyword(self) -> &'static str {
        if self == Self::Draft4 { "id" } else { "$id" }
    }

    /// The address that `schema` gives itself, without a last `#`.
    pub(crate) fn id_of(self, schema: &Value) -> Option<&str> {
        let id = text_at(schema, self.id_keyword())?;
        let is_ignored = self.is_legacy() && (id.starts_with('#') || schema.get("$ref").is_some());
        (!is_ignored).then(|| id.trim_end_matches('#'))
    }

    /// The start of the addresses of this draft's meta-schemas.
    fn meta_prefix(self) -> &'static str {
        match self {
            Self::Draft4 => "http://json-schema.org/draft-04/",
            Self::Draft6 => "http://json-schema.org/draft-06/",
            Self::Draft7 => "http://json-schema.org/draft-07/",
            Self::Draft201909 => "https://json-schema.org/draft/2019-09/",
            Self::Draft202012 | Self::Unknown => "https://json-schema.org/draft/2020-12/",
        }
    }

    /// How the value of a keyword holds other schemas, for a walk over all of them.
    fn holds(self, keyword: &str, value: &Value) -> Holds {
        let is_middle = matches!(self, Self::Draft6 | Self::Draft7);
        match keyword {
            "allOf" | "anyOf" | "oneOf" => Holds::List,
            "properties" | "patternProperties" | "definitions" => Holds::Names,
            "not" | "contains" | "propertyNames" => Holds::Schema,
            "additionalProperties" | "additionalItems"
                if self == Self::Draft4 && !value.is_object() =>
            {
                Holds::Nothing
            }
            "additionalProperties" => Holds::Schema,
            "additionalItems" if !self.is_2020() => Holds::Schema,
            "items" if value.is_array() && !self.is_2020() => Holds::List,
            "items" => Holds::Schema,
            "dependencies" if !self.is_2020() => Holds::ObjectNames,
            "if" | "then" | "else" if self != Self::Draft6 => Holds::Schema,
            "contentSchema" | "unevaluatedItems" | "unevaluatedProperties" if !is_middle => {
                Holds::Schema
            }
            "$defs" | "dependentSchemas" if !is_middle => Holds::Names,
            "prefixItems" if self == Self::Draft4 || self.is_2020() => Holds::List,
            _ => Holds::Nothing,
        }
    }

    /// The schemas right below `schema`, each with the keyword that holds it.
    pub(crate) fn schemas_in(self, schema: &Value) -> impl Iterator<Item = (&str, &Value)> {
        let keywords = schema.as_object().into_iter().flatten();
        keywords.flat_map(move |(keyword, value)| {
            let holds = self.holds(keyword, value);
            let one = (holds == Holds::Schema).then_some(value);
            let list = value.as_array().filter(|_| holds == Holds::List);
            let named = value
                .as_object()
                .filter(|_| matches!(holds, Holds::Names | Holds::ObjectNames))
                .into_iter()
                .flat_map(serde_json::Map::values)
                .filter(move |schema| holds == Holds::Names || schema.is_object());
            one.into_iter()
                .chain(list.into_iter().flatten())
                .chain(named)
                .map(|schema| (keyword.as_str(), schema))
        })
    }

    /// Whether a schema has a schema at the end of these steps, and not a value such as `default`.
    /// A step into a list is `None`.
    fn is_schema_path(self, steps: &[Option<&str>], end: &Value) -> bool {
        let mut steps = steps.iter();
        while let Some(step) = steps.next() {
            let Some(keyword) = *step else { continue };
            if !self.is_2020() && matches!(keyword, "items" | "dependencies") && end.is_object() {
                return true;
            }
            let is_schema = match keyword {
                "additionalProperties" | "not" => true,
                "additionalItems" => !self.is_2020(),
                "contains" | "propertyNames" => self > Self::Draft4,
                "if" | "then" | "else" => self > Self::Draft6,
                "contentSchema" | "unevaluatedItems" | "unevaluatedProperties" => !self.is_legacy(),
                "items" => self.is_2020(),
                _ => false,
            };
            let is_holder = match keyword {
                "allOf" | "anyOf" | "oneOf" | "definitions" | "patternProperties"
                | "properties" => true,
                "$defs" | "dependentSchemas" => !self.is_legacy(),
                "prefixItems" => self.is_2020(),
                _ => false,
            };
            if !is_schema && !(is_holder && steps.next().is_some()) {
                return false;
            }
        }
        true
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Holds {
    Nothing,
    Schema,
    List,
    Names,
    /// Like `Names`, but only the members that are objects are schemas.
    ObjectNames,
}

pub(crate) fn text_at<'a>(schema: &'a Value, keyword: &str) -> Option<&'a str> {
    schema.get(keyword)?.as_str()
}

/// The number of an address, so that equal addresses are equal numbers.
pub(crate) type UriId = u32;

#[derive(Clone, Copy)]
struct Anchor<'a> {
    schema: &'a Value,
    draft: Draft,
    is_dynamic: bool,
}

/// Where a reference leads, and from where the schema there is read.
#[derive(Clone, Copy)]
pub(crate) struct Target<'a> {
    pub(crate) schema: &'a Value,
    pub(crate) draft: Draft,
    pub(crate) base: UriId,
    /// The document that was named, which can hold `base` as an embedded one.
    pub(crate) document: UriId,
    /// The name of the dynamic anchor, when it is one.
    pub(crate) dynamic: Option<&'a str>,
}

/// The address that references are relative to, and the addresses of the documents that led here,
/// the last one at the end. Only `$dynamicRef` and `$recursiveRef` look at those.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct Place {
    pub(crate) base: UriId,
    pub(crate) scopes: Vec<UriId>,
}

#[derive(Default)]
pub(crate) struct Registry<'a> {
    uris: Vec<String>,
    ids: HashMap<String, UriId>,
    /// Documents by address.
    resources: HashMap<UriId, (&'a Value, Draft)>,
    anchors: HashMap<(UriId, &'a str), Anchor<'a>>,
    loaded: Vec<Draft>,
    /// The schemas that [`Self::crawl`] or [`Self::scan`] has seen.
    seen: HashSet<*const Value>,
    /// Pointers in `$ref` that wait for [`Self::scan_target`].
    local: Vec<&'a str>,
    /// Addresses of other documents, with the references that name them.
    outside: Vec<(UriId, &'a str)>,
}

fn invalid(reference: &str, error: &UriError) -> SchemaError {
    SchemaError(format!("Invalid URI reference '{reference}': {error}"))
}

fn no_pointer(pointer: &str) -> SchemaError {
    SchemaError(format!("Pointer '{pointer}' does not exist"))
}

impl<'a> Registry<'a> {
    fn uri(&mut self, text: &str) -> UriId {
        if let Some(id) = self.ids.get(text) {
            return *id;
        }
        let id = self.uris.len() as UriId;
        self.uris.push(text.to_owned());
        self.ids.insert(text.to_owned(), id);
        id
    }

    pub(crate) fn text(&self, uri: UriId) -> &str {
        &self.uris[uri as usize]
    }

    pub(crate) fn document(&self, uri: UriId) -> Option<(&'a Value, Draft)> {
        self.resources.get(&uri).copied()
    }

    /// The address of a document that an `$id` or a `$schema` names. A relative one hangs below
    /// the default base.
    fn absolute(&mut self, text: &str) -> Result<UriId, SchemaError> {
        let uri = uri::resolve(DEFAULT_BASE, text).map_err(|error| invalid(text, &error))?;
        Ok(self.uri(&uri))
    }

    /// The document that `$schema` names with `dialect`, when it is there.
    pub(crate) fn dialect(&mut self, dialect: &str) -> Result<Option<&'a Value>, SchemaError> {
        let Ok(uri) = uri::resolve(DEFAULT_BASE, dialect) else {
            return Ok(None);
        };
        let uri = self.uri(before_fragment(&uri));
        self.knows(uri)?;
        Ok(self.document(uri).map(|(document, _)| document))
    }

    /// Checks that `reference` is one beside `base`, and answers the text that it names.
    pub(crate) fn resolved(&self, base: UriId, reference: &str) -> Result<String, SchemaError> {
        let base = self.text(base);
        uri::resolve(base, reference).map_err(|error| match error {
            UriError::OpaqueBase => SchemaError(format!(
                "Failed to resolve '{reference}' against '{}': {error}",
                before_fragment(base)
            )),
            _ => invalid(reference, &error),
        })
    }

    pub(crate) fn resolve(&mut self, base: UriId, reference: &str) -> Result<UriId, SchemaError> {
        if reference.is_empty() && !self.text(base).contains('#') {
            return Ok(base);
        }
        let uri = self.resolved(base, reference)?;
        Ok(self.uri(&uri))
    }

    /// The address of `schema` when it is `base` to the schema around it.
    fn base_below(
        &mut self,
        base: UriId,
        schema: &Value,
        draft: Draft,
    ) -> Result<UriId, SchemaError> {
        match draft.id_of(schema) {
            Some(id) => self.resolve(base, id),
            None => Ok(base),
        }
    }

    /// Adds a document under its own address, or the default one, and everything that it holds.
    /// Every document that it names must be known.
    pub(crate) fn add(&mut self, document: &'a Value, draft: Draft) -> Result<UriId, SchemaError> {
        let base = self.absolute(draft.id_of(document).unwrap_or(DEFAULT_BASE))?;
        let dialect = text_at(document, "$schema").filter(|_| draft == Draft::Unknown);
        if let Some(dialect) = dialect.filter(|dialect| !dialect.starts_with('#')) {
            self.absolute(dialect)?;
        }
        self.insert(base, document, draft)?;
        // A reference can lead to a place that no keyword knows. What lies there counts too.
        while let Some(pointer) = self.local.pop() {
            self.scan_target(base, document, draft, pointer)?;
        }
        for (uri, reference) in std::mem::take(&mut self.outside) {
            if !self.knows(uri)? {
                return Err(self.not_retrieved(uri, reference));
            }
        }
        if let Some(dialect) = dialect
            && self.dialect(dialect)?.is_none()
        {
            return Err(SchemaError(format!(
                "Unknown meta-schema: '{dialect}'. Custom meta-schemas must be registered in the \
                 registry before use"
            )));
        }
        Ok(base)
    }

    /// Why the document at `uri` is not there, as the crate says it without its features for that.
    fn not_retrieved(&self, uri: UriId, reference: &str) -> SchemaError {
        let uri = self.text(uri);
        let scheme = uri.split(':').next().unwrap_or_default();
        let feature = |name: &str, over: &str| {
            format!(
                "`{name}` feature or a custom resolver is required to resolve external schemas \
                 via {over}"
            )
        };
        let (name, reason) = match scheme {
            "json-schema" => (reference, "No base URI is available".to_owned()),
            "http" | "https" => (uri, feature("resolve-http", "HTTP")),
            "file" => (uri, feature("resolve-file", "files")),
            _ => (uri, format!("Unknown scheme {scheme}")),
        };
        SchemaError(format!(
            "Resource '{name}' is not present in a registry and retrieving it failed: {reason}"
        ))
    }

    fn insert(
        &mut self,
        base: UriId,
        document: &'a Value,
        draft: Draft,
    ) -> Result<(), SchemaError> {
        self.resources.insert(base, (document, draft));
        self.index_anchors(base, document, draft);
        self.seen.insert(document);
        let own = self.base_below(base, document, draft)?;
        if own != base {
            self.resources.insert(own, (document, draft));
            self.index_anchors(own, document, draft);
        }
        self.note_reference(own, document)?;
        self.crawl_below(own, document, draft, false)
    }

    fn index_anchors(&mut self, base: UriId, schema: &'a Value, draft: Draft) {
        let mut add = |name, is_dynamic| {
            let anchor = Anchor {
                schema,
                draft,
                is_dynamic,
            };
            self.anchors.insert((base, name), anchor);
        };
        if draft.is_legacy() {
            let id = text_at(schema, draft.id_keyword());
            if let Some(name) = id.and_then(|id| id.strip_prefix('#')) {
                add(name, false);
            }
            return;
        }
        if let Some(name) = text_at(schema, "$anchor") {
            add(name, false);
        }
        if draft.is_2020()
            && let Some(name) = text_at(schema, "$dynamicAnchor")
        {
            add(name, true);
        }
    }

    /// Indexes the schemas below `schema` and collects the addresses that they refer to.
    fn crawl_below(
        &mut self,
        base: UriId,
        schema: &'a Value,
        draft: Draft,
        is_unused: bool,
    ) -> Result<(), SchemaError> {
        for (keyword, child) in draft.schemas_in(schema) {
            if !child.is_object() {
                continue;
            }
            self.seen.insert(child);
            let own = draft.of(child);
            let next = self.base_below(base, child, own)?;
            if next != base {
                self.resources.insert(next, (child, own));
            }
            self.index_anchors(next, child, own);
            // What `then` and `else` refer to does not matter without `if`.
            let is_unused = is_unused || is_idle_branch(schema, keyword);
            if !is_unused {
                self.note_reference(next, child)?;
            }
            self.crawl_below(next, child, own, is_unused)?;
        }
        Ok(())
    }

    fn note_reference(&mut self, base: UriId, schema: &'a Value) -> Result<(), SchemaError> {
        let Some(reference) = text_at(schema, "$ref") else {
            return Ok(());
        };
        if let Some(fragment) = reference.strip_prefix('#') {
            self.local.push(fragment);
        } else {
            let uri = self.resolved(base, reference)?;
            let document = self.uri(before_fragment(&uri));
            self.outside.push((document, reference));
        }
        Ok(())
    }

    /// Collects the references below a place that the crawl did not reach.
    fn scan_target(
        &mut self,
        mut base: UriId,
        mut schema: &'a Value,
        mut draft: Draft,
        pointer: &str,
    ) -> Result<(), SchemaError> {
        let Some(path) = pointer.strip_prefix('/') else {
            return Ok(());
        };
        for part in path.split('/') {
            let next = match schema {
                Value::Array(items) => part.parse().ok().and_then(|at: usize| items.get(at)),
                _ => schema.get(unescaped(part)),
            };
            let Some(next) = next else { return Ok(()) };
            schema = next;
            draft = draft.of(schema);
            base = self.base_below(base, schema, draft)?;
        }
        self.scan(base, schema, draft)
    }

    fn scan(&mut self, base: UriId, schema: &'a Value, draft: Draft) -> Result<(), SchemaError> {
        if !schema.is_object() || !self.seen.insert(schema) {
            return Ok(());
        }
        if !self.text(base).starts_with("urn:") {
            self.note_reference(base, schema)?;
        }
        for (keyword, child) in draft.schemas_in(schema) {
            if !is_idle_branch(schema, keyword) {
                let own = draft.of(child);
                let next = self.base_below(base, child, own)?;
                self.scan(next, child, own)?;
            }
        }
        Ok(())
    }

    /// Whether a document has this address. The meta-schemas are read when something names them.
    fn knows(&mut self, uri: UriId) -> Result<bool, SchemaError> {
        if self.resources.contains_key(&uri) {
            return Ok(true);
        }
        let text = self.text(uri);
        let named = Draft::ALL
            .into_iter()
            .find(|draft| text.starts_with(draft.meta_prefix()));
        if let Some(draft) = named {
            self.load(draft)?;
        }
        Ok(self.resources.contains_key(&uri))
    }

    /// Adds the meta-schemas of `draft` and answers the address of the main one.
    pub(crate) fn load(&mut self, draft: Draft) -> Result<UriId, SchemaError> {
        let documents = metaschemas::documents(draft);
        if !self.loaded.contains(&draft) {
            self.loaded.push(draft);
            for document in documents {
                let uri = self.absolute(draft.id_of(document).unwrap_or_default())?;
                if !self.resources.contains_key(&uri) {
                    self.insert(uri, document, draft)?;
                }
            }
            // They refer only to each other.
            self.outside.clear();
            self.local.clear();
        }
        self.absolute(draft.id_of(&documents[0]).unwrap_or_default())
    }

    /// Where `reference` leads from `base`.
    pub(crate) fn lookup(
        &mut self,
        base: UriId,
        reference: &'a str,
    ) -> Result<Target<'a>, SchemaError> {
        let (document, fragment) = reference.rsplit_once('#').unwrap_or((reference, ""));
        let mut uri = base;
        // A fragment that has a `#` itself stays whole.
        let fragment = reference.strip_prefix('#').unwrap_or(fragment);
        if !reference.starts_with('#') {
            uri = self.resolve(base, document)?;
        }
        if !self.knows(uri)? {
            return Err(SchemaError(format!(
                "Resource '{}' is not present in a registry and retrieving it failed: Retrieving \
                 external resources is not supported once the registry is populated",
                self.text(uri)
            )));
        }
        let (schema, draft) = self.resources[&uri];
        // The document can call itself by another address, which then is the base for what it holds.
        let own = self.base_below(uri, schema, draft)?;
        if self
            .document(own)
            .is_some_and(|(there, _)| std::ptr::eq(there, schema))
        {
            uri = own;
        }
        let target = Target {
            schema,
            draft,
            base: uri,
            document: uri,
            dynamic: None,
        };
        if fragment.is_empty() {
            return Ok(target);
        }
        if fragment.starts_with('/') {
            return self.follow(target, fragment);
        }
        let anchor = self.anchor(uri, fragment)?.ok_or_else(|| {
            let fault = if fragment.contains('/') {
                "is invalid"
            } else {
                "does not exist"
            };
            SchemaError(format!("Anchor '{fragment}' {fault}"))
        })?;
        Ok(Target {
            schema: anchor.schema,
            draft: anchor.draft,
            dynamic: anchor.is_dynamic.then_some(fragment),
            ..target
        })
    }

    /// The anchor `name` of the document at `uri`, or at the address that it gives itself.
    fn anchor(&mut self, uri: UriId, name: &'a str) -> Result<Option<Anchor<'a>>, SchemaError> {
        if let Some(anchor) = self.anchors.get(&(uri, name)) {
            return Ok(Some(*anchor));
        }
        let own = match self.document(uri) {
            Some((schema, draft)) => draft.id_of(schema),
            None => None,
        };
        let Some(own) = own else { return Ok(None) };
        let own = self.absolute(own)?;
        Ok(self.anchors.get(&(own, name)).copied())
    }

    /// Walks a JSON pointer, minding the addresses and drafts of the schemas on the way.
    fn follow(&mut self, from: Target<'a>, pointer: &str) -> Result<Target<'a>, SchemaError> {
        let path = decode_percent(&pointer[1..]).ok_or_else(|| {
            SchemaError(format!(
                "Invalid percent encoding in pointer '{pointer}': the decoded bytes do not \
                 represent valid UTF-8"
            ))
        })?;
        let mut target = from;
        let mut steps = Vec::new();
        for part in path.split('/') {
            let name;
            target.schema = if let Value::Array(items) = target.schema {
                let index: usize = part.parse().map_err(|_| {
                    SchemaError(format!(
                        "Failed to parse array index '{part}' in pointer '{pointer}'"
                    ))
                })?;
                steps.push(None);
                items.get(index)
            } else {
                name = unescaped(part);
                let member = target
                    .schema
                    .as_object()
                    .and_then(|o| o.get_key_value(&name));
                steps.push(member.map(|(name, _)| name.as_str()));
                member.map(|(_, value)| value)
            }
            .ok_or_else(|| no_pointer(pointer))?;
            if !target.draft.is_schema_path(&steps, target.schema) {
                continue;
            }
            let own = target.draft.of(target.schema);
            let base = self.base_below(target.base, target.schema, own)?;
            if base != target.base || own != target.draft {
                steps.clear();
            }
            (target.base, target.draft) = (base, own);
        }
        Ok(target)
    }

    /// The place after a step to `base`. `leaves` says that the step goes to another document.
    fn moved(&self, from: &Place, base: UriId, leaves: bool) -> Place {
        let mut scopes = from.scopes.clone();
        if scopes.is_empty() || leaves {
            scopes.push(from.base);
        }
        Place { base, scopes }
    }

    /// The place of a schema below `from`, which can have an address of its own.
    pub(crate) fn below(
        &mut self,
        from: &Place,
        schema: &Value,
        draft: Draft,
    ) -> Result<Place, SchemaError> {
        let base = self.base_below(from.base, schema, draft)?;
        let mut scopes = from.scopes.clone();
        if base != from.base && scopes.last() != Some(&from.base) {
            scopes.push(from.base);
        }
        Ok(Place { base, scopes })
    }

    pub(crate) fn enter(&self, from: &Place, target: &Target<'_>) -> Place {
        let leaves = target.document != from.base || target.base != target.document;
        self.moved(from, target.base, leaves)
    }

    /// Follows `$dynamicRef`: a dynamic anchor can be taken over by a document that led here.
    pub(crate) fn enter_dynamic(
        &mut self,
        from: &Place,
        target: Target<'a>,
    ) -> Result<(Target<'a>, Place), SchemaError> {
        let Some(name) = target.dynamic else {
            return Ok((target, self.enter(from, &target)));
        };
        let mut found = target;
        for uri in std::iter::once(&from.base).chain(from.scopes.iter().rev()) {
            if let Some(anchor) = self.anchor(*uri, name)?.filter(|anchor| anchor.is_dynamic) {
                found.schema = anchor.schema;
                found.draft = anchor.draft;
                found.document = *uri;
            }
        }
        // A document without dynamic anchors of its own changes nothing for later references.
        let leaves = found.document != from.base && !self.declares_all(&from.scopes, from.base)?;
        let mut place = self.moved(from, found.document, leaves);
        place.base = self.base_below(place.base, found.schema, found.draft)?;
        found.base = place.base;
        Ok((found, place))
    }

    /// Whether the documents at `scopes` have every dynamic anchor of the document at `uri`.
    fn declares_all(&mut self, scopes: &[UriId], uri: UriId) -> Result<bool, SchemaError> {
        let own = match self.document(uri) {
            Some((schema, draft)) => draft.id_of(schema),
            None => None,
        };
        let own = own.map(|id| self.absolute(id)).transpose()?;
        let names: Vec<&str> = self
            .anchors
            .iter()
            .filter(|((at, _), anchor)| anchor.is_dynamic && (*at == uri || Some(*at) == own))
            .map(|((_, name), _)| *name)
            .collect();
        for name in names {
            let mut is_declared = false;
            for scope in scopes {
                let anchor = self.anchor(*scope, name)?;
                is_declared |= anchor.is_some_and(|anchor| anchor.is_dynamic);
            }
            if !is_declared {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Whether a schema that was entered through `outer` means the same when it is entered through
    /// `scopes`: the documents in between add no dynamic anchor.
    pub(crate) fn binds_alike(
        &mut self,
        scopes: &[UriId],
        outer: &[UriId],
    ) -> Result<bool, SchemaError> {
        let Some(added) = scopes.strip_prefix(outer) else {
            return Ok(false);
        };
        for uri in added {
            if !outer.contains(uri) && !self.declares_all(outer, *uri)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Follows `$recursiveRef`: to the outermost document that led here and allows it.
    pub(crate) fn enter_recursive(
        &mut self,
        from: &Place,
    ) -> Result<(Target<'a>, Place), SchemaError> {
        let is_recursive =
            |schema: &Value| schema.get("$recursiveAnchor").and_then(Value::as_bool) == Some(true);
        let mut target = self.lookup(from.base, "#")?;
        let mut place = self.enter(from, &target);
        if is_recursive(target.schema) {
            for uri in place.scopes.clone().into_iter().rev() {
                let next = self.lookup(uri, "#")?;
                if is_recursive(next.schema) {
                    place = self.enter(from, &next);
                    target = next;
                }
            }
        }
        Ok((target, place))
    }
}

/// `then` and `else` say nothing without `if`.
fn is_idle_branch(schema: &Value, keyword: &str) -> bool {
    matches!(keyword, "then" | "else") && schema.get("if").is_none()
}

fn before_fragment(uri: &str) -> &str {
    uri.split_once('#').map_or(uri, |(document, _)| document)
}

/// One part of a JSON pointer as the name that it stands for.
fn unescaped(part: &str) -> String {
    part.replace("~1", "/").replace("~0", "~")
}

/// `text` without its `%xx`, or `None` when the result is not UTF-8.
fn decode_percent(text: &str) -> Option<String> {
    let mut out = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let [first, after @ ..] = rest {
        (rest, _) = match percent_byte(rest) {
            Some(byte) => (&rest[3..], out.push(byte)),
            None => (after, out.push(*first)),
        };
    }
    String::from_utf8(out).ok()
}
