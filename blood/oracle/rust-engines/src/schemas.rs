//! Requests for the schema engine: fixed schemas for each rule that is easy to get wrong, texts for
//! every format, patterns, and random schemas of every draft.

use crate::generate::Rng;
use serde_json::{Map, Value, json};

const DRAFTS: [&str; 9] = [
    "",
    "http://json-schema.org/draft-04/schema#",
    "http://json-schema.org/draft-06/schema#",
    "http://json-schema.org/draft-07/schema#",
    "https://json-schema.org/draft/2019-09/schema",
    "https://json-schema.org/draft/2020-12/schema",
    "https://json-schema.org/draft-07/schema",
    "https://json-schema.org/draft/2020-12/meta/validation",
    "https://example.com/custom",
];

const KINDS: [&str; 7] = ["object", "array", "string", "number", "integer", "boolean", "null"];

const PATTERNS: [&str; 78] = [
    "", "^a", "b$", "^[0-9]+$", "^(foo|bar)$", r"^\S*$", r"^\d{3}-\d{2}$", r"\w+\s\w+", "a.c", r"^\/api\/",
    r"[\w-]+@[\w-]+", r"\p{L}+", r"\p{Lu}", r"^\p{Script=Greek}+$", r"[^\d]", r"^[\s\S]*$", r"\bword\b", r"\Bx",
    r"^(?!foo).*$", r"^(?=.*\d)(?=.*[a-z]).{4,}$", r"(?<=a)b", r"(?<!a)b", r"(a)\1", r"(?<n>a|b)\k<n>",
    r"(?:a|b)+c", r"^(a+)+$", r"\cA", r"\x41", r"A", r"\u{41}", r"[A-C]", r"\0", r"\a", r"[\b]",
    r"[a&&b]", r"[[a]", r"[a-z--x]", r"[~~]", r"\-", r"\_", r"\e", r"\1", r"(", r")", r"[", r"]", r"a{2,1}", r"a{,3}",
    r"a**", r"*a", r"(?i)abc", r"(?i:abc)", r"(?P<x>a)", r"(?<x>a)(?<x>b)", r"(?<x>a)|(?<x>b)", r"\k<y>", r"^$",
    r"^\.$", r"^a-b_c/d$", r"^.{0,2}$", r"\d+(\.\d+)?", r"^\w{1,3}$", r"[^\w\s]", r"\D\S\W", r"a|", r"(?:)",
    r"^(?=a)b", r"(?=a)*", r"a(?!b)", r"(?<=\d{2})x", r"(?<=a|bc)x", r"^(?:(?!ab).)*$", r"^(\w)(\w)?\2\1$", r"(?s).",
    r"(?-u)a", r"\Aabc\z", r"^é+$", r"[😀-😂]",
];

const TEXTS: [&str; 44] = [
    "", "a", "b", "ab", "abc", "ba", "aa", "aba", "abba", "foo", "bar", "foobar", "123", "123-45", "12", "7", "a1b2", "word",
    "a word here", "a b", "/api/x", "x@y.z", "a\nb", "a\n", "\n", "\t", "\u{1}", "\u{8}", "\u{a0}", "\u{2028}", "é", "éé",
    "Ω", "ABC", "A", "]", "[", "&", "-", "a-b_c/d", "😁", "99x", "bcx", "a.c",
];

const FORMATS: [(&str, &[&str]); 21] = [
    ("date", &["2026-12-24", "2026-02-29", "2024-02-29", "2026-13-01", "26-1-1", "2026-12-2x", "2026-00-10", "2026-04-31"]),
    ("time", &["10:00:00Z", "10:00:00", "10:00:00+01:00", "23:59:60Z", "22:59:60Z", "00:59:60+01:00", "24:00:00Z", "10:00:00.5z", "10:00:00.Z", "10:00:00+1:00", "10:00:00+24:00"]),
    ("date-time", &["2026-12-24T10:00:00Z", "2026-12-24 10:00:00Z", "2026-12-24t10:00:00.123+02:30", "T", "é2026-12-24T10:00:00Z"]),
    ("duration", &["P1D", "P", "PT1H", "P1W2D", "P1Y2D", "PT1H2S", "P1D1Y"]),
    ("email", &["a@b.co", "a.b@c", "\"a b\"@c.d", "a@", "@b", "a@b@c", "a@[127.0.0.1]", "a@[IPv6:::1]", "Name <a@b.co>", "<a@b.co>", "a..b@c.d", "é@b.co", "\"\"@b.co", "a@-b.co", "a@b.co ", "a@b..co", "x+y@z-w.org", "a <b@c.d> e"]),
    ("hostname", &["example.com", "a_b.com", "-a.com", "a-.com", "", "a..b", "xn--nxasmq6b", "ab--cd.com", "xn--a", "xn--mnchen-3ya", "xn--zckzah", "a.", "xn--l-0ga4d"]),
    ("idn-hostname", &["münchen.de", "a b"]),
    ("idn-email", &["é@b.co", "a"]),
    ("ipv4", &["127.0.0.1", "1.2.3", "256.1.1.1", "01.1.1.1", "1.2.3.4.5"]),
    ("ipv6", &["::1", "1::2::3", "1:2:3:4:5:6:7:8", "::ffff:1.2.3.4", "g::", "1:2:3:4:5:6:7::", "::1%eth0"]),
    ("uri", &["http://a.b/c?d#e", "a", "http://[::1]/", "http://a b", "urn:x:y", "http://a/%zz", "http://é", "//a", "http://u@h:8/", "http://[v1.x]/", "a:"]),
    ("uri-reference", &["a/b", "a:b c", "#x", "", "1:a", "//h/p", "?q=ü"]),
    ("iri", &["http://é/ü", "é", "http://a/\u{e000}", "http://a?\u{e000}"]),
    ("iri-reference", &["é/ü", "a b", "#é"]),
    ("uri-template", &["/a/{b}", "/a/{b", "{+x,y*}", "{x:3}", "{x:0}", "}", "{a.b}", "{}", "a b", "{x:12345}", "%4", "{?q,p:2*}"]),
    ("json-pointer", &["", "/a/b", "a", "/~0~1", "/~2", "/~"]),
    ("relative-json-pointer", &["0", "0#", "1/a", "01", "a", "12#x", "0/~"]),
    ("regex", &["a+", "(", r"\p{L}", r"\a", r"(?<x>a)\k<x>", r"(?<!a)b", "a{1", r"\-", "[b-a]"]),
    ("uuid", &["123e4567-e89b-12d3-a456-426614174000", "123"]),
    ("unknown", &["x"]),
    ("", &["x"]),
];

fn with_draft(schema: Value, draft: &str) -> Value {
    let Value::Object(members) = schema else { return schema };
    if draft.is_empty() {
        return Value::Object(members);
    }
    let mut out = Map::new();
    out.insert("$schema".into(), json!(draft));
    out.extend(members);
    Value::Object(out)
}

fn fixed() -> Vec<(Value, Value)> {
    let tree = json!({
        "$defs": {"node": {
            "type": "object",
            "properties": {"value": {"type": "integer"}, "left": {"$ref": "#/$defs/node"}, "right": {"$ref": "#/$defs/node"}},
            "additionalProperties": false
        }},
        "$ref": "#/$defs/node"
    });
    let mut chain = Map::new();
    for i in 0..40 {
        chain.insert(format!("d{i}"), json!({"$ref": format!("#/$defs/d{}", i + 1), "maxLength": 100 - i}));
    }
    chain.insert("d40".into(), json!({"type": "integer", "properties": {"x": {"$ref": "#/$defs/d3"}}}));
    let mut wide = Map::new();
    let mut wide_value = Map::new();
    for i in 0..20 {
        wide.insert(format!("p{i}"), json!({"type": "string"}));
        wide_value.insert(format!("p{}", 19 - i), json!(i));
    }
    let extended = json!({
        "$id": "https://example.com/extended", "$dynamicAnchor": "node",
        "$ref": "tree", "unevaluatedProperties": false,
        "$defs": {"tree": {"$id": "tree", "$dynamicAnchor": "node", "type": "object",
            "properties": {"data": true, "children": {"type": "array", "items": {"$dynamicRef": "#node"}}}}}
    });
    let recursive = json!({
        "$schema": "https://json-schema.org/draft/2019-09/schema",
        "$id": "https://example.com/strict", "$recursiveAnchor": true, "$ref": "tree", "unevaluatedProperties": false,
        "$defs": {"tree": {"$id": "tree", "$recursiveAnchor": true, "type": "object",
            "properties": {"data": true, "children": {"type": "array", "items": {"$recursiveRef": "#"}}}}}
    });
    let seven = "http://json-schema.org/draft-07/schema#";
    let four = "http://json-schema.org/draft-04/schema#";
    let nineteen = "https://json-schema.org/draft/2019-09/schema";
    vec![
        (json!(true), json!(1)),
        (json!(false), json!({"a": 1})),
        (json!({}), json!(null)),
        (json!(5), json!(1)),
        (json!({"items": [{"type": "string"}], "additionalItems": false, "$schema": seven}), json!(["a", 1, 2])),
        (json!({"items": [{"type": "string"}], "additionalItems": {"type": "null"}, "$schema": nineteen}), json!([1, 1, 2])),
        (json!({"$schema": four, "maximum": 5, "exclusiveMaximum": true}), json!(5)),
        (json!({"$schema": four, "minimum": 5, "exclusiveMinimum": true}), json!(5)),
        (json!({"$schema": four, "type": "integer"}), json!(1.0)),
        (json!({"$schema": four, "type": ["integer", "string"]}), json!(1e20)),
        (json!({"$schema": four, "id": "http://x/y", "definitions": {"a": {"id": "#foo", "type": "null"}}, "properties": {"z": {"$ref": "#foo"}}}), json!({"z": 1})),
        (json!({"$defs": {"n": {"type": "number"}}, "properties": {"a": {"$ref": "#/$defs/n"}}}), json!({"a": "x"})),
        (json!({"$defs": {"n": {"$anchor": "num", "type": "number"}}, "properties": {"a": {"$ref": "#num"}}}), json!({"a": "x"})),
        (json!({"$defs": {"a/b~c": {"type": "number"}}, "$ref": "#/$defs/a~1b~0c"}), json!("x")),
        (json!({"$defs": {"a b": {"type": "number"}}, "$ref": "#/$defs/a%20b"}), json!("x")),
        (json!({"$ref": "#/$defs/none"}), json!("x")),
        (json!({"$ref": "other.json"}), json!("x")),
        (json!({"$defs": {"unused": {"$ref": "http://nowhere/x"}}, "type": "null"}), json!("x")),
        (json!({"then": {"$ref": "http://nowhere/x"}, "type": "null"}), json!("x")),
        (json!({"$id": "http://a/b", "$defs": {"c": {"$id": "c", "type": "null"}}, "properties": {"x": {"$ref": "http://a/c"}, "y": {"$ref": "/c#"}}}), json!({"x": 1, "y": 2})),
        (json!({"$id": "http://a/b#frag", "type": "null"}), json!(1)),
        (json!({"$id": "a b", "type": "null"}), json!(1)),
        (json!({"$id": "urn:x:y", "$defs": {"c": {"$anchor": "q", "type": "null"}}, "$ref": "#q"}), json!(1)),
        (json!({"$ref": "https://json-schema.org/draft/2020-12/schema"}), json!({"type": 5})),
        (json!({"$ref": "http://json-schema.org/draft-07/schema#"}), json!({"type": 5, "properties": []})),
        (json!({"properties": {"s": {"$ref": "http://json-schema.org/draft-07/schema#/definitions/nonNegativeInteger"}}}), json!({"s": -1})),
        (json!({"type": "string", "$ref": "#"}), json!(1)),
        (json!({"allOf": [{"$ref": "#"}], "type": "string"}), json!(1)),
        (json!({"properties": {"a": {"$ref": "#"}}, "type": "object"}), json!({"a": {"a": {"a": 3}}})),
        (json!({"$defs": {"a": {"type": "null", "$ref": "#/$defs/b"}, "b": {"type": "string", "$ref": "#/$defs/a"}}, "$ref": "#/$defs/a"}), json!(1)),
        (json!({"$defs": {"a": {"allOf": [{"$ref": "#/$defs/a"}, {"type": "null"}]}}, "properties": {"p": {"$ref": "#/$defs/a"}, "q": {"$ref": "#/$defs/a/allOf/1"}}}), json!({"p": 1, "q": 2})),
        (tree.clone(), json!({"value": 1, "left": {"value": "x", "right": {"other": 1}}, "right": 4})),
        (tree, json!({"value": 1, "left": {"value": 2}})),
        (json!({"$defs": chain, "$ref": "#/$defs/d0"}), json!("text")),
        (json!({"$defs": {"a": {"$ref": "#/$defs/b"}, "b": {"$ref": "#/$defs/a"}}, "$ref": "#/$defs/a"}), json!(1)),
        (extended.clone(), json!({"data": 1, "children": [{"daat": 1}]})),
        (extended, json!({"children": [{"data": 1, "children": []}]})),
        (recursive.clone(), json!({"data": 1, "children": [{"daat": 1}]})),
        (recursive, json!({"children": [{"data": 1}]})),
        (json!({"$schema": seven, "$ref": "#/definitions/a", "type": "null", "definitions": {"a": {"type": "string"}}}), json!(1)),
        (json!({"$schema": seven, "definitions": {"a": {"$id": "#x", "type": "string"}}, "properties": {"q": {"$ref": "#x"}}}), json!({"q": 1})),
        (json!({"properties": {"old": {"$schema": seven, "$id": "http://o/", "items": [{"type": "null"}], "additionalItems": false}}}), json!({"old": [1, 2]})),
        (json!({"properties": {"old": {"$schema": four, "id": "http://o/", "exclusiveMinimum": true, "minimum": 2}}}), json!({"old": 2})),
        (json!({"properties": {"old": {"$schema": four, "minimum": "x"}}}), json!({"old": 2})),
        (json!({"if": {"type": "string"}, "then": {"minLength": 3}, "else": {"minimum": 10}}), json!("ab")),
        (json!({"if": {"type": "string"}, "then": {"minLength": 3}, "else": {"minimum": 10}}), json!(4)),
        (json!({"if": {"type": "string"}, "then": {"minLength": 3}}), json!(4)),
        (json!({"dependentRequired": {"a": ["b", "c"], "x": ["y"]}}), json!({"a": 1, "x": 2})),
        (json!({"dependentSchemas": {"a": {"required": ["z"]}, "b": false}}), json!({"a": 1, "b": 2})),
        (json!({"$schema": seven, "dependencies": {"a": ["b", "c"], "b": {"type": "null"}}}), json!({"a": 1})),
        (json!({"dependencies": {"a": ["b", "c"], "b": {"type": "null"}}}), json!({"a": 1, "b": 1})),
        (json!({"prefixItems": [{"type": "string"}], "items": false}), json!(["a", 1, 2])),
        (json!({"prefixItems": [{"type": "string"}], "items": {"type": "null"}}), json!([1, 1, null])),
        (json!({"contains": {"type": "string"}, "minContains": 2}), json!(["a", 1])),
        (json!({"contains": {"type": "string"}, "minContains": 0}), json!([1])),
        (json!({"contains": {"type": "string"}, "maxContains": 1}), json!(["a", "b"])),
        (json!({"contains": {"type": "string"}, "maxContains": 1}), json!([1])),
        (json!({"contains": {"type": "string"}, "minContains": 2, "maxContains": 1}), json!(["a", "b"])),
        (json!({"contains": {"type": "string"}, "minContains": 2.0}), json!(["a"])),
        (json!({"contains": {"type": "string"}}), json!([])),
        (json!({"properties": {"a": true}, "unevaluatedProperties": false}), json!({"a": 1, "b": 2, "c": 3})),
        (json!({"properties": {"a": {"type": "null"}}, "unevaluatedProperties": {"type": "string"}}), json!({"a": 1, "b": 2, "c": "x"})),
        (json!({"allOf": [{"properties": {"a": true}}, {"patternProperties": {"^b": true}}], "unevaluatedProperties": false}), json!({"a": 1, "b": 2, "c": 3})),
        (json!({"anyOf": [{"properties": {"a": {"type": "string"}}, "required": ["a"]}, {"properties": {"b": true}}], "unevaluatedProperties": false}), json!({"a": 1, "b": 2})),
        (json!({"oneOf": [{"properties": {"a": true}, "required": ["a"]}, {"properties": {"b": true}, "required": ["b"]}], "unevaluatedProperties": false}), json!({"a": 1, "b": 2})),
        (json!({"if": {"properties": {"a": {"const": 1}}, "required": ["a"]}, "then": {"properties": {"b": true}}, "else": {"properties": {"c": true}}, "unevaluatedProperties": false}), json!({"a": 1, "b": 2, "c": 3})),
        (json!({"if": {"properties": {"a": {"const": 1}}, "required": ["a"]}, "unevaluatedProperties": false}), json!({"a": 1, "b": 2})),
        (json!({"dependentSchemas": {"a": {"properties": {"b": true}}}, "properties": {"a": true}, "unevaluatedProperties": false}), json!({"a": 1, "b": 2, "c": 3})),
        (json!({"$defs": {"x": {"properties": {"a": true}}}, "$ref": "#/$defs/x", "unevaluatedProperties": false}), json!({"a": 1, "b": 2})),
        (json!({"allOf": [{"unevaluatedProperties": true}], "unevaluatedProperties": false}), json!({"a": 1})),
        (json!({"allOf": [{"additionalProperties": true}], "unevaluatedProperties": false}), json!({"a": 1})),
        (json!({"not": {"properties": {"a": {"type": "string"}}}, "unevaluatedProperties": false}), json!({"a": 1})),
        (json!({"prefixItems": [true], "unevaluatedItems": false}), json!([1, "x", {"a": 1}])),
        (json!({"allOf": [{"prefixItems": [true, true]}], "contains": {"type": "null"}, "unevaluatedItems": false}), json!([1, 2, null, 3])),
        (json!({"unevaluatedItems": {"type": "string"}}), json!([1, "a"])),
        (json!({"items": true, "unevaluatedItems": false}), json!([1])),
        (json!({"$schema": nineteen, "items": [true], "unevaluatedItems": false}), json!([1, 2])),
        (json!({"$schema": nineteen, "items": [true], "additionalItems": true, "unevaluatedItems": false}), json!([1, 2])),
        (json!({"$schema": nineteen, "contains": {"type": "null"}, "unevaluatedItems": false}), json!([null, 2])),
        (json!({"type": "object", "properties": {"a": {"type": "string"}, "b": {"type": "string"}}, "required": ["a", "b"]}), json!({"b": 1, "c": 2, "d": 3, "e": 4, "f": 5, "g": 6, "h": 7, "i": 8, "j": 9})),
        (json!({"type": "object", "properties": {"a": {"type": "string"}, "b": {"type": "string"}}, "required": ["a", "b"]}), json!({"c": 1, "b": 1})),
        (json!({"properties": {"a": {"type": "string"}, "b": {"type": "string"}}, "required": ["c", "d"], "uniqueItems": true}), json!({"b": 1, "a": 1})),
        (json!({"properties": wide, "required": ["x", "y"], "additionalProperties": false}), Value::Object(wide_value.clone())),
        (json!({"properties": {"p1": {"type": "null"}, "p0": {"type": "null"}}}), Value::Object(wide_value.clone())),
        (json!({"properties": {"p1": {"type": "null"}, "p0": {"type": "null"}}, "additionalProperties": {"minimum": 18}}), Value::Object(wide_value)),
        (json!({"patternProperties": {"^a": {"type": "null"}, "b": {"type": "string"}}}), json!({"ab": 1, "b": 2, "a": 3})),
        (json!({"patternProperties": {"^a": {"type": "null"}, "b": {"type": "string"}}, "additionalProperties": false, "properties": {"ab": {"type": "array"}}}), json!({"ab": 1, "b": 2, "c": 3})),
        (json!({"patternProperties": {"(": true}}), json!({"ab": 1})),
        (json!({"propertyNames": {"maxLength": 1, "pattern": "^a"}}), json!({"ab": 1, "bcd": 2, "a": 3})),
        (json!({"propertyNames": false}), json!({"ab": 1})),
        (json!({"type": "array", "items": {"type": "string"}, "minItems": 2, "maxItems": 3}), json!([1])),
        (json!({"type": "array", "items": {"type": "string"}, "minItems": 3, "maxItems": 1}), json!([1, 2])),
        (json!({"type": "array", "items": {"type": "string"}}), json!("x")),
        (json!({"type": "array", "items": false}), json!([1, 2])),
        (json!({"minLength": 5, "maxLength": 2}), json!("abc")),
        (json!({"maxLength": 1}), json!("éé")),
        (json!({"enum": [1, 2, 3, 4, 5]}), json!(9)),
        (json!({"enum": [1, "b", null]}), json!(9)),
        (json!({"enum": [1, "b"]}), json!(9)),
        (json!({"enum": []}), json!(9)),
        (json!({"enum": [{"a": 1, "b": 2}, 3]}), json!({"b": 2, "a": 1.0})),
        (json!({"const": {"a": [1.0]}}), json!({"a": [1]})),
        (json!({"const": 1}), json!(true)),
        (json!({"type": ["string", "integer", "null"]}), json!(1.5)),
        (json!({"type": ["string"]}), json!(1.5)),
        (json!({"type": []}), json!(1.5)),
        (json!({"type": "strin"}), json!(1.5)),
        (json!({"not": {"type": "string"}}), json!("a")),
        (json!({"uniqueItems": true}), json!([{"a": 1, "b": 2}, {"b": 2, "a": 1}])),
        (json!({"uniqueItems": true}), json!([1, 1.0])),
        (json!({"uniqueItems": true}), Value::from((0..40).map(|i| json!(i % 39)).collect::<Vec<_>>())),
        (json!({"uniqueItems": true}), Value::from((0..40).map(|i| json!([i, {"k": -i}])).collect::<Vec<_>>())),
        (json!({"$schema": seven, "contentEncoding": "base64"}), json!("aGk")),
        (json!({"$schema": seven, "contentEncoding": "base64"}), json!("aGk=")),
        (json!({"$schema": seven, "contentEncoding": "base64"}), json!("aGl=")),
        (json!({"$schema": seven, "contentEncoding": "base64"}), json!("aGk=aGk=")),
        (json!({"$schema": seven, "contentEncoding": "base64"}), json!("a=k=")),
        (json!({"$schema": seven, "contentEncoding": "base64"}), json!("")),
        (json!({"$schema": seven, "contentEncoding": "base64url"}), json!("-_8=")),
        (json!({"$schema": seven, "contentEncoding": "base32"}), json!("NBUQ====")),
        (json!({"$schema": seven, "contentEncoding": "base32"}), json!("NB======")),
        (json!({"$schema": seven, "contentEncoding": "base32"}), json!("NBU=====")),
        (json!({"$schema": seven, "contentEncoding": "base32hex"}), json!("D1KG====")),
        (json!({"$schema": seven, "contentEncoding": "base16"}), json!("6a6B")),
        (json!({"$schema": seven, "contentEncoding": "base16"}), json!("6g")),
        (json!({"$schema": seven, "contentEncoding": "base16"}), json!("6")),
        (json!({"$schema": seven, "contentEncoding": "other"}), json!("6")),
        (json!({"$schema": seven, "contentMediaType": "application/json"}), json!("{")),
        (json!({"$schema": seven, "contentMediaType": "text/plain"}), json!("{")),
        (json!({"$schema": seven, "contentMediaType": "application/json", "contentEncoding": "base64"}), json!("e30=")),
        (json!({"$schema": seven, "contentMediaType": "application/json", "contentEncoding": "base64"}), json!("e30")),
        (json!({"$schema": seven, "contentMediaType": "application/json", "contentEncoding": "base64"}), json!("aGk=")),
        (json!({"$schema": seven, "contentMediaType": "application/json", "contentEncoding": "base64"}), json!("/w==")),
        (json!({"$schema": seven, "contentMediaType": "application/json", "contentEncoding": "base64"}), json!("4oI=")),
        (json!({"$schema": seven, "contentMediaType": "application/json", "contentEncoding": "base64"}), json!("4kEK")),
        (json!({"$schema": seven, "contentMediaType": "application/json", "contentEncoding": "x"}), json!("4kEK")),
        (json!({"$schema": seven, "contentMediaType": "text/plain", "contentEncoding": "base64"}), json!("4kE")),
        (json!({"contentEncoding": "base64"}), json!("aGk")),
        (json!({"format": "date"}), json!("aGk")),
        (json!({"$schema": "https://example.com/m", "$defs": {"m": {"$id": "https://example.com/m", "$vocabulary": {"https://json-schema.org/draft/2020-12/vocab/core": true, "https://json-schema.org/draft/2020-12/vocab/applicator": true}}}, "properties": {"a": {"type": "null"}}, "maxProperties": 0}), json!({"a": 1})),
        (json!({"$schema": "https://example.com/m", "$defs": {"m": {"$id": "https://example.com/m", "$vocabulary": {"https://json-schema.org/draft/2020-12/vocab/validation": true, "https://json-schema.org/draft/2020-12/vocab/format-assertion": true}}}, "format": "date"}), json!("x")),
        (json!({"$schema": "https://example.com/m", "$defs": {"m": {"$id": "https://example.com/m", "$vocabulary": {"https://example.com/vocab": true}}}, "type": "null"}), json!("x")),
        (json!({"properties": {"a/b": {"properties": {"~": {"type": "null"}}}}}), json!({"a/b": {"~": 1}})),
        (json!({"type": "object", "properties": {"x": {"type": ["integer", "null"], "minimum": 1}}, "required": ["x"]}), json!({"x": null})),
        (json!({"type": "object", "properties": {"x": {"type": "integer"}}, "required": ["y"]}), json!({"x": null, "z": null})),
        (json!({"type": "integer"}), json!("99999999999999999999")),
        (json!({"type": "integer"}), json!("-1e400")),
        (json!({"type": "number"}), json!("\u{a0}-0 ")),
        (json!({"type": "integer"}), json!("1e30")),
        (json!({"type": "string"}), json!(1e21)),
        (json!({"type": "boolean"}), json!(1.0)),
        (json!({"type": "null"}), json!(-0.0)),
        (json!({"allOf": [{"properties": {"a": {"type": "integer"}}}, {"properties": {"b": {"type": "array"}}}]}), json!({"a": "5", "b": "x"})),
    ]
}

const NUMBERS: [&str; 26] = [
    "0", "1", "2", "3", "-3", "7", "10", "0.1", "0.3", "0.01", "1.1", "2.5", "0.5", "1.0", "1e2", "1e300", "1.5e300", "1e-7",
    "9007199254740992", "9007199254740993", "9007199254740993.0", "18446744073709551615", "-9223372036854775808", "1e19", "-0.0", "3.0000000000000004",
];

fn value(rng: &mut Rng, depth: usize) -> Value {
    match rng.below(if depth == 0 { 11 } else { 15 }) {
        0 => Value::Null,
        1 => json!(rng.below(2) == 0),
        2 | 3 => json!(rng.below(6)),
        4 => serde_json::from_str(rng.pick(&NUMBERS)).unwrap(),
        5 => json!(1.5),
        6..=8 => json!(rng.pick(&TEXTS)),
        9 => json!("12"),
        10 => json!("true"),
        11 | 12 => (0..rng.below(4)).map(|_| value(rng, depth - 1)).collect(),
        _ => Value::Object((0..rng.below(5)).map(|_| (rng.pick(&["a", "b", "c", "ab", "d/e"]).to_string(), value(rng, depth - 1))).collect()),
    }
}

/// A reference that is often good, and sometimes leads nowhere.
fn reference(rng: &mut Rng) -> Value {
    json!(rng.pick(&[
        "#", "#/$defs/x", "#/$defs/x", "#/$defs/y", "#/$defs/y", "#/definitions/z", "#/properties/a", "#named", "#dyn", "sub", "sub#/properties/a",
        "sub#inner", "#/$defs/x/properties/a", "#/allOf/0", "",
    ]))
}

fn schema(rng: &mut Rng, depth: usize) -> Value {
    if depth == 0 || rng.below(12) == 0 {
        return match rng.below(9) {
            0 => json!(true),
            1 => json!(false),
            2 => json!({}),
            3 if rng.below(12) == 0 => json!(5),
            4 => json!({"$ref": reference(rng)}),
            _ => json!({"type": rng.pick(&KINDS)}),
        };
    }
    let mut out = Map::new();
    for _ in 0..1 + rng.below(5) {
        let child = |rng: &mut Rng| schema(rng, depth - 1);
        let (keyword, rule): (&str, Value) = match rng.below(62) {
            0..=3 => ("type", json!(rng.pick(&KINDS))),
            4 => ("type", json!([rng.pick(&KINDS), rng.pick(&KINDS)])),
            5 => ("enum", json!([value(rng, 1), "a", 1, value(rng, 0), "b"])),
            6 => ("enum", json!(["a", "b"])),
            7 => ("const", value(rng, 1)),
            8 => ("required", json!([rng.pick(&["a", "b", "c"])])),
            9 | 10 => ("required", json!(["a", "b"])),
            11 => ("required", json!(["a", "c", "ab"])),
            12..=16 => ("properties", json!({"a": child(rng), "b": child(rng)})),
            17 => ("properties", json!({"a": child(rng), "b": child(rng), "c": child(rng), "ab": child(rng)})),
            18 | 19 => ("additionalProperties", child(rng)),
            20 => ("additionalProperties", json!(false)),
            21..=23 => ("items", child(rng)),
            24 => ("items", json!([child(rng), child(rng)])),
            25 => ("additionalItems", child(rng)),
            26 | 27 => ("prefixItems", json!([child(rng), child(rng)])),
            28 => ("minLength", json!(rng.below(4))),
            29 => ("maxLength", json!(rng.below(4))),
            30 => ("pattern", json!(rng.pick(&["^a", "b$", "^[0-9]+$", "^(?!a)", "."]))),
            31 => ("minimum", serde_json::from_str(rng.pick(&NUMBERS)).unwrap()),
            32 => ("maximum", serde_json::from_str(rng.pick(&NUMBERS)).unwrap()),
            33 => ("exclusiveMinimum", serde_json::from_str(rng.pick(&NUMBERS)).unwrap()),
            34 => ("exclusiveMaximum", if rng.below(3) == 0 { json!(true) } else { json!(3) }),
            35 => ("multipleOf", serde_json::from_str(rng.pick(&NUMBERS)).unwrap()),
            36 => ("minItems", json!(1 + rng.below(2))),
            37 => ("maxItems", json!(rng.below(2))),
            38 => ("uniqueItems", json!(rng.below(4) != 0)),
            39 => ("minProperties", json!(1)),
            40 => ("maxProperties", json!(1)),
            41 | 42 => ("anyOf", json!([child(rng), child(rng)])),
            43 | 44 => ("oneOf", json!([child(rng), child(rng)])),
            45 => ("not", child(rng)),
            46 | 47 => ("allOf", json!([child(rng), child(rng)])),
            48 => ("contains", child(rng)),
            49 => ("minContains", json!(rng.below(3))),
            50 => ("maxContains", json!(rng.below(3))),
            51 => ("patternProperties", json!({"^a": child(rng), "b": child(rng)})),
            52 => ("propertyNames", if rng.below(2) == 0 { json!({"maxLength": 1}) } else { child(rng) }),
            53 => ("if", child(rng)),
            54 => ("then", child(rng)),
            55 => ("else", child(rng)),
            56 => ("dependentRequired", json!({"a": ["b", "c"]})),
            57 => ("dependentSchemas", json!({"a": child(rng), "b": child(rng)})),
            58 => ("dependencies", json!({"a": ["b"], "b": child(rng)})),
            59 => ("unevaluatedProperties", if rng.below(2) == 0 { json!(false) } else { child(rng) }),
            60 => ("unevaluatedItems", if rng.below(2) == 0 { json!(false) } else { child(rng) }),
            _ => (*rng.pick(&["$ref", "$ref", "$ref", "$dynamicRef", "$recursiveRef"]), reference(rng)),
        };
        out.insert(keyword.into(), rule);
    }
    Value::Object(out)
}

/// A random schema whose references mostly lead somewhere.
fn document(rng: &mut Rng) -> Value {
    let mut root = schema(rng, 3);
    let Value::Object(members) = &mut root else { return root };
    if rng.below(2) == 0 {
        return root;
    }
    if rng.below(3) == 0 {
        members.insert("$id".into(), json!("https://example.com/root"));
    }
    if rng.below(4) == 0 {
        members.insert("$recursiveAnchor".into(), json!(true));
    }
    let mut named = schema(rng, 1);
    if let Value::Object(o) = &mut named {
        o.insert("$anchor".into(), json!("named"));
    }
    let mut dynamic = schema(rng, 1);
    if let Value::Object(o) = &mut dynamic {
        o.insert("$dynamicAnchor".into(), json!("dyn"));
    }
    let mut sub = schema(rng, 2);
    if let Value::Object(o) = &mut sub {
        o.insert("$id".into(), json!("sub"));
        o.insert("$dynamicAnchor".into(), json!("dyn"));
        o.insert("$recursiveAnchor".into(), json!(true));
        o.insert("$defs".into(), json!({"i": {"$anchor": "inner", "type": "string"}}));
    }
    members.insert("$defs".into(), json!({"x": schema(rng, 2), "y": schema(rng, 2), "named": named, "dynamic": dynamic, "sub": sub}));
    members.insert("definitions".into(), json!({"z": schema(rng, 1)}));
    root
}

/// Removes most of what makes a random schema break the rules of its draft, so that more of them
/// say something about values.
fn repair(value: &mut Value, draft: &str, has_defs: bool) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(|item| repair(item, draft, has_defs)),
        Value::Object(members) => {
            let is_four = draft.contains("draft-04");
            let is_new = draft.is_empty() || draft.contains("2020");
            if is_new && members.get("items").is_some_and(Value::is_array) {
                let items = members.remove("items").unwrap_or_default();
                members.insert("prefixItems".into(), items);
            }
            members.retain(|key, rule| match key.as_str() {
                "exclusiveMaximum" | "exclusiveMinimum" => rule.is_boolean() == is_four,
                "multipleOf" => rule.as_f64().is_some_and(|x| x > 0.0),
                "type" => rule.as_array().is_none_or(|kinds| kinds[0] != kinds[1]),
                _ => true,
            });
            for (key, child) in members.iter_mut() {
                if is_four && child.is_boolean() && !matches!(key.as_str(), "uniqueItems" | "exclusiveMaximum" | "exclusiveMinimum") {
                    *child = json!({});
                }
                if !has_defs && matches!(key.as_str(), "$ref" | "$dynamicRef" | "$recursiveRef") {
                    *child = json!("#");
                }
                if !matches!(key.as_str(), "enum" | "const") {
                    repair(child, draft, has_defs);
                }
            }
        }
        _ => {}
    }
}

const URI_PARTS: [&str; 34] = [
    "#", "/", "%", "%2", "%41", "%7e", "%c3%a9", ":", "http://", "https://", "HTTP://A.b:80", "urn:", "é", "[", "]", "[::1]", "..", ".", "?", "a", "b",
    "~", "~1", "~0", "@", "//", "$defs", "x", " ", "1", "\u{e000}", "json-schema.org", "draft-07/schema", "&",
];

const PATTERN_PARTS: [&str; 62] = [
    "a", "b", "c", "x", "1", " ", "é", ".", "^", "$", "|", "(", ")", "(?:", "(?=", "(?!", "(?<=", "(?<!", "(?<n>", "(?i)", "(?i:", "*", "+", "?", "{2}",
    "{1,2}", "{0,}", "{", "}", "[", "]", "[^", "-", "a-c", "&&", "~~", "--", "\\d", "\\D", "\\w", "\\W", "\\s", "\\S", "\\b", "\\B", "\\1", "\\2", "\\k<n>", "\\cA",
    "\\x61", "\\u0062", "\\u{63}", "\\/", "\\.", "\\-", "\\n", "\\p{L}", "\\P{Lu}", "\\", "\\e", ")", ")",
];

const FORMAT_PARTS: [&str; 40] = [
    "1", "12", "2026", "24", "00", "60", "59", "-", ":", "T", "Z", "+", ".", "a", "b.c", "@", "\"", "\\", " ", "<", ">", "[", "]", "IPv6:", "::", "1::2", "255", "xn--",
    "é", "/", "~", "~1", "#", "%41", "%", "{", "}", ",", "P", "D",
];

fn text_of(rng: &mut Rng, parts: &[&str], most: usize) -> String {
    (0..rng.below(most + 1)).map(|_| *rng.pick(parts)).collect()
}

/// Texts that are put together from pieces, where the schema engine parses text of its own.
fn garbage(rng: &mut Rng) -> Vec<(Value, Value)> {
    let mut out = Vec::new();
    for _ in 0..6_000 {
        let draft = DRAFTS[rng.below(6)];
        let id = if draft.contains("draft-04") { "id" } else { "$id" };
        let (a, b, c) = (text_of(rng, &URI_PARTS, 5), text_of(rng, &URI_PARTS, 5), text_of(rng, &URI_PARTS, 3));
        let mut schema = json!({"$defs": {"x": {"type": "null"}, "a": {"a": {"type": "string"}}}, "definitions": {"d": {"type": "string"}}, "properties": {"p": {"type": "null"}}});
        match rng.below(6) {
            0 => schema["$ref"] = json!(a),
            1 => schema[id] = json!(a),
            2 => {
                schema[id] = json!(a);
                schema["definitions"]["d"][id] = json!(b);
                schema["properties"]["q"] = json!({"$ref": b});
            }
            3 => {
                schema[id] = json!("http://a.b/c/d");
                schema["definitions"]["d"][id] = json!(a);
                schema["properties"]["q"] = json!({"$ref": a.replace("%41", "A")});
            }
            4 => {
                schema["definitions"]["d"]["$anchor"] = json!(c);
                schema["properties"]["q"] = json!({"$ref": format!("#{c}")});
            }
            _ => schema["$schema"] = json!(a),
        }
        let schema = if schema.get("$schema").is_some() { schema } else { with_draft(schema, draft) };
        out.push((schema, json!({"q": 1, "p": 2})));
    }
    for _ in 0..12_000 {
        let pattern = text_of(rng, &PATTERN_PARTS, 7);
        // Known differences, all in patterns that JavaScript refuses: `a*+` gives nothing back in
        // `fancy-regex`, and what `a{1}{2}` means there depends on which of the crate's matchers
        // takes the pattern.
        let holds = |marks: [&str; 4]| marks.iter().any(|mark| pattern.contains(mark));
        if holds(["*+", "++", "?+", "}+"]) || (pattern.starts_with(['^', '(']) && holds(["*{", "+{", "?{", "}{"])) {
            continue;
        }
        let text = text_of(rng, &["a", "b", "c", "x", "1", " ", "é", "\n", "ab", "B"], 5);
        out.push((json!({"pattern": pattern}), json!(text)));
        if rng.below(4) == 0 {
            out.push((json!({"$schema": DRAFTS[3], "format": "regex"}), json!(pattern)));
        }
    }
    for _ in 0..12_000 {
        let format = rng.pick(&FORMATS).0;
        let parts = if format.contains("ur") || format.contains("ir") { &URI_PARTS[..] } else { &FORMAT_PARTS[..] };
        let text = text_of(rng, parts, 7);
        out.push((json!({"$schema": DRAFTS[2 + rng.below(2)], "format": format}), json!(text)));
    }
    out
}

pub fn requests() -> Vec<Value> {
    // Another seed gives other random schemas.
    let seed: u64 = std::env::var("ENGINES_SEED").map_or(0, |text| text.parse().expect("ENGINES_SEED is a number"));
    cases(seed).into_iter().map(|(schema, args)| json!({"op": "schema", "schema": schema, "args": args})).collect()
}

/// Schemas with a value for each. The seed changes only the random ones.
pub fn cases(seed: u64) -> Vec<(Value, Value)> {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15 ^ (seed << 20));
    let mut out: Vec<(Value, Value)> = fixed();
    for draft in DRAFTS {
        for (schema, args) in fixed().into_iter().filter(|(schema, _)| schema.get("$schema").is_none()) {
            out.push((with_draft(schema, draft), args));
        }
    }
    for (format, texts) in FORMATS {
        for text in texts {
            for draft in &DRAFTS[1..6] {
                out.push((with_draft(json!({"format": format}), draft), json!(text)));
            }
        }
    }
    for pattern in PATTERNS {
        for text in TEXTS {
            out.push((json!({"pattern": pattern}), json!(text)));
        }
        out.push((json!({"$schema": DRAFTS[3], "format": "regex"}), json!(pattern)));
        out.push((json!({"$schema": DRAFTS[3], "patternProperties": {pattern: {"type": "null"}}}), json!({"a": 1, "abc": 2, "12": 3, "": 4})));
    }
    for divisor in NUMBERS {
        for number in NUMBERS {
            let (divisor, number): (Value, Value) = (serde_json::from_str(divisor).unwrap(), serde_json::from_str(number).unwrap());
            out.push((json!({"multipleOf": divisor}), number.clone()));
            out.push((json!({"minimum": divisor, "exclusiveMaximum": divisor}), number.clone()));
            out.push((json!({"const": divisor, "maxLength": number}), json!("a")));
            out.push((json!({"const": divisor}), number));
        }
    }
    out.append(&mut garbage(&mut rng));
    for _ in 0..20_000 {
        let draft = if rng.below(3) == 0 { "" } else { DRAFTS[1 + rng.below(6)] };
        let mut schema = document(&mut rng);
        if rng.below(6) != 0 {
            let has_defs = schema.get("$defs").is_some();
            repair(&mut schema, draft, has_defs);
        }
        let schema = with_draft(schema, draft);
        out.push((schema, value(&mut rng, 3)));
    }
    out
}
