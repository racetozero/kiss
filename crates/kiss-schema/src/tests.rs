use super::Validator;
use serde_json::{Value, json};

/// The errors of `value`, or the reason why the schema is broken.
fn errors(schema: &Value, value: &Value) -> Result<Vec<String>, String> {
    let validator = Validator::new(schema).map_err(|error| error.to_string())?;
    let errors = validator.errors(value, 5);
    let texts = errors.iter().map(|error| match error.path() {
        "" => error.to_string(),
        path => format!("{path}: {error}"),
    });
    Ok(texts.collect())
}

#[track_caller]
fn check(schema: Value, value: Value, expected: &[&str]) {
    let expected = expected.iter().map(|text| (*text).to_owned()).collect();
    assert_eq!(errors(&schema, &value), Ok(expected), "{schema} on {value}");
}

#[test]
fn errors_name_the_path_and_the_rule() {
    let schema = json!({
        "type": "object",
        "properties": {"path": {"type": "string"}, "limit": {"type": "number"}},
        "required": ["path"]
    });
    let validator = Validator::new(&schema).unwrap();
    assert!(validator.errors(&json!({"path": "a"}), 5).is_empty());
    let missing = validator.error(&json!({"limit": 3})).unwrap();
    assert_eq!(missing.path(), "");
    assert_eq!(missing.to_string(), r#""path" is a required property"#);
    let wrong = validator.error(&json!({"path": 4})).unwrap();
    assert_eq!(wrong.path(), "/path");
    assert_eq!(wrong.to_string(), r#"4 is not of type "string""#);
}

#[test]
fn errors_come_in_the_order_of_the_crate_and_stop_at_the_limit() {
    check(
        json!({
            "required": ["z"], "additionalProperties": false,
            "properties": {"b": {"type": "null"}}, "maxProperties": 1
        }),
        json!({"a": 1, "b": 2}),
        &[
            r#"{"a":1,"b":2} has more than 1 property"#,
            r#""z" is a required property"#,
            r#"/b: 2 is not of type "null""#,
            "Additional properties are not allowed ('a' was unexpected)",
        ],
    );
    check(
        json!({"type": "array", "items": {"type": "string"}, "minItems": 9}),
        json!([1, 2, 3, 4, 5, 6]),
        &[
            "[1,2,3,4,5,6] has less than 9 items",
            r#"/0: 1 is not of type "string""#,
            r#"/1: 2 is not of type "string""#,
            r#"/2: 3 is not of type "string""#,
            r#"/3: 4 is not of type "string""#,
        ],
    );
    check(
        json!({"properties": {"a/b": {"properties": {"~": false}}}}),
        json!({"a/b": {"~": 1}}),
        &["/a~1b/~0: False schema does not allow 1"],
    );
}

#[test]
fn every_rule_has_its_words() {
    let seven = "http://json-schema.org/draft-07/schema#";
    for (schema, value, expected) in [
        (
            json!({"type": ["string", "null"]}),
            json!(1.5),
            r#"1.5 is not of types "null", "string""#,
        ),
        (
            json!({"enum": [1, "b", null]}),
            json!(9),
            r#"9 is not one of 1, "b" or null"#,
        ),
        (
            json!({"enum": [1, 2, 3, 4]}),
            json!(9),
            "9 is not one of 1, 2 or 2 other candidates",
        ),
        (
            json!({"const": {"a": 1}}),
            json!(9),
            r#"{"a":1} was expected"#,
        ),
        (
            json!({"minimum": 5}),
            json!(4.5),
            "4.5 is less than the minimum of 5",
        ),
        (
            json!({"exclusiveMaximum": 5}),
            json!(5),
            "5 is greater than or equal to the maximum of 5",
        ),
        (
            json!({"multipleOf": 0.1}),
            json!(0.35),
            "0.35 is not a multiple of 0.1",
        ),
        (
            json!({"maxLength": 1}),
            json!("éé"),
            r#""éé" is longer than 1 character"#,
        ),
        (
            json!({"format": "date", "$schema": seven}),
            json!("x"),
            r#""x" is not a "date""#,
        ),
        (
            json!({"uniqueItems": true}),
            json!([1, 1.0]),
            "[1,1.0] has non-unique elements",
        ),
        (
            json!({"contains": {"type": "null"}}),
            json!([1]),
            "None of [1] are valid under the given schema",
        ),
        (
            json!({"contains": true, "maxContains": 1}),
            json!([1, 2]),
            "[1,2] has more than 1 item valid under the given schema",
        ),
        (
            json!({"anyOf": [false, {"type": "null"}]}),
            json!(1),
            "1 is not valid under any of the schemas listed in the 'anyOf' keyword",
        ),
        (
            json!({"oneOf": [true, {"type": "integer"}]}),
            json!(1),
            "1 is valid under more than one of the schemas listed in the 'oneOf' keyword",
        ),
        (
            json!({"not": {"type": "integer"}}),
            json!(1),
            r#"{"type":"integer"} is not allowed for 1"#,
        ),
        (
            json!({"dependentRequired": {"a": ["b"]}}),
            json!({"a": 1}),
            r#""b" is a required property"#,
        ),
        (
            json!({"if": {"type": "integer"}, "then": {"minimum": 2}}),
            json!(1),
            "1 is less than the minimum of 2",
        ),
        (
            json!({"propertyNames": {"maxLength": 1}}),
            json!({"ab": 1}),
            r#""ab" is longer than 1 character"#,
        ),
        (
            json!({"$schema": seven, "contentEncoding": "base64"}),
            json!("aGk"),
            r#""aGk" is not compliant with "base64" content encoding"#,
        ),
        (
            json!({"$schema": seven, "contentEncoding": "base64", "contentMediaType": "application/json"}),
            json!("4oI="),
            "incomplete utf-8 byte sequence from index 0",
        ),
    ] {
        check(schema, value, &[expected]);
    }
}

#[test]
fn references_lead_to_schemas() {
    let tree = json!({
        "$defs": {"node": {"type": "object", "properties": {
            "next": {"$ref": "#/$defs/node"}, "v": {"type": "integer"}
        }}},
        "$ref": "#/$defs/node"
    });
    check(tree.clone(), json!({"v": 1, "next": {"v": 2}}), &[]);
    check(
        tree,
        json!({"next": {"next": {"v": "x"}}}),
        &[r#"/next/next/v: "x" is not of type "integer""#],
    );
    // A schema that refers to itself for the same value says everything once more.
    check(
        json!({"type": "string", "$ref": "#/$defs/a", "$defs": {"a": {"$ref": "#"}}}),
        json!(1),
        &[r#"1 is not of type "string""#; 2],
    );
    let circle = json!({"a": {"$ref": "#/$defs/b"}, "b": {"$ref": "#/$defs/a"}});
    check(json!({"$defs": circle, "$ref": "#/$defs/a"}), json!(1), &[]);
    check(
        json!({"$id": "http://a/b", "$defs": {"c": {"$id": "c", "$anchor": "q", "type": "null"}},
            "properties": {"x": {"$ref": "http://a/c"}, "y": {"$ref": "/c#q"}}}),
        json!({"x": 1, "y": 2}),
        &[
            r#"/x: 1 is not of type "null""#,
            r#"/y: 2 is not of type "null""#,
        ],
    );
    check(
        json!({"$ref": "http://json-schema.org/draft-07/schema#/definitions/nonNegativeInteger"}),
        json!(-1),
        &["-1 is less than the minimum of 0"],
    );
}

#[test]
fn dynamic_references_go_to_the_outermost_document() {
    let tree = json!({
        "$id": "https://example.com/extended", "$dynamicAnchor": "node", "$ref": "tree",
        "unevaluatedProperties": false,
        "$defs": {"tree": {"$id": "tree", "$dynamicAnchor": "node", "type": "object", "properties": {
            "data": true, "children": {"type": "array", "items": {"$dynamicRef": "#node"}}
        }}}
    });
    let recursive = json!({
        "$schema": "https://json-schema.org/draft/2019-09/schema",
        "$id": "https://example.com/strict", "$recursiveAnchor": true, "$ref": "tree",
        "unevaluatedProperties": false,
        "$defs": {"tree": {"$id": "tree", "$recursiveAnchor": true, "type": "object", "properties": {
            "data": true, "children": {"type": "array", "items": {"$recursiveRef": "#"}}
        }}}
    });
    for schema in [tree, recursive] {
        check(
            schema.clone(),
            json!({"children": [{"data": 1, "children": []}]}),
            &[],
        );
        // The tree does not hold, so it has not looked at `children` either.
        check(
            schema,
            json!({"children": [{"daat": 1}]}),
            &[
                "Unevaluated properties are not allowed ('children' was unexpected)",
                "/children/0: Unevaluated properties are not allowed ('daat' was unexpected)",
            ],
        );
    }
}

#[test]
fn a_broken_schema_says_why() {
    for (schema, expected) in [
        (json!(5), r#"5 is not of types "boolean", "object""#),
        (
            json!({"$ref": "#/$defs/none"}),
            "Pointer '/$defs/none' does not exist",
        ),
        (json!({"$ref": "#none"}), "Anchor 'none' does not exist"),
        (
            json!({"$ref": "http://example.com/x.json"}),
            "Resource 'http://example.com/x.json' is not present in a registry and retrieving it \
             failed: `resolve-http` feature or a custom resolver is required to resolve external \
             schemas via HTTP",
        ),
        (
            json!({"$ref": "x.json"}),
            "Resource 'x.json' is not present in a registry and retrieving it failed: No base URI \
             is available",
        ),
        (
            json!({"$ref": "a b"}),
            "Invalid URI reference 'a b': unexpected character at index 1",
        ),
        (
            json!({"type": "strin"}),
            r#""strin" is not valid under any of the schemas listed in the 'anyOf' keyword"#,
        ),
        (json!({"pattern": "("}), r#""(" is not a "regex""#),
        (json!({"minLength": -1}), "-1 is less than the minimum of 0"),
        (
            json!({"items": [true]}),
            r#"[true] is not of types "boolean", "object""#,
        ),
        (
            json!({"$schema": "https://example.com/own", "type": "null"}),
            "Unknown meta-schema: 'https://example.com/own'. Custom meta-schemas must be \
             registered in the registry before use",
        ),
    ] {
        assert_eq!(
            errors(&schema, &json!({})),
            Err(expected.to_owned()),
            "{schema}"
        );
    }
}

#[test]
fn every_draft_reads_its_own_keywords() {
    let four = "http://json-schema.org/draft-04/schema#";
    let seven = "http://json-schema.org/draft-07/schema#";
    check(
        json!({"$schema": four, "type": "integer"}),
        json!(1.0),
        &[r#"1.0 is not of type "integer""#],
    );
    check(
        json!({"$schema": four, "maximum": 5, "exclusiveMaximum": true}),
        json!(5),
        &["5 is greater than or equal to the maximum of 5"],
    );
    check(json!({"format": "date"}), json!("x"), &[]);
    check(
        json!({"$schema": seven, "items": [true], "additionalItems": false}),
        json!([1, 2, 3]),
        &["Additional items are not allowed (2, 3 were unexpected)"],
    );
    check(
        json!({"allOf": [{"properties": {"a": true}}], "unevaluatedProperties": false}),
        json!({"a": 1, "b": 2}),
        &["Unevaluated properties are not allowed ('b' was unexpected)"],
    );
    // In the old drafts a reference replaces what stands beside it.
    check(
        json!({"$schema": seven, "$ref": "#/definitions/a", "type": "null",
            "definitions": {"a": {"type": "string"}}}),
        json!(1),
        &[r#"1 is not of type "string""#],
    );
    // A schema of another draft inside keeps its own rules.
    check(
        json!({"properties": {"old": {"$schema": four, "id": "http://o/", "minimum": 2,
            "exclusiveMinimum": true}}}),
        json!({"old": 2}),
        &["/old: 2 is less than or equal to the minimum of 2"],
    );
}

#[test]
fn a_dialect_chooses_its_vocabulary() {
    let dialect = |vocabulary: Value| {
        json!({"$schema": "https://example.com/m", "maxProperties": 0, "properties": {"a": false},
            "$defs": {"m": {"$id": "https://example.com/m", "$vocabulary": vocabulary}}})
    };
    check(
        dialect(json!({"https://json-schema.org/draft/2020-12/vocab/applicator": true})),
        json!({"a": 1}),
        &["/a: False schema does not allow 1"],
    );
    check(
        dialect(json!({"https://json-schema.org/draft/2020-12/vocab/validation": true})),
        json!({"a": 1}),
        &[r#"{"a":1} has more than 0 properties"#],
    );
    let unknown = dialect(json!({"https://example.com/vocab": true}));
    assert!(
        errors(&unknown, &json!(1))
            .unwrap_err()
            .starts_with("Unknown vocabulary")
    );
}

/// Runs `test` with the stack that a debug build needs for schemas at the limit of depth. A release
/// build stays far below the 2 MiB of a thread.
fn with_large_stack(test: impl FnOnce() + Send + 'static) {
    let thread = std::thread::Builder::new().stack_size(32 << 20);
    thread.spawn(test).unwrap().join().unwrap();
}

#[test]
fn long_chains_of_schemas_do_not_exhaust_the_stack() {
    with_large_stack(|| {
        for (open, close) in [
            ("", ""),
            (r#""allOf": [{"#, "}]"),
            (r#""if": true, "then": {"#, "}"),
            (r#""dependentSchemas": {"a": {"#, "}}"),
            (r#""properties": {"a": {"#, "}}"),
        ] {
            let mut text =
                r##"{"anyOf": [{"unevaluatedProperties": false, "$ref": "#/$defs/d0"}, true],
                "$ref": "#/$defs/d0", "$defs": {"##
                    .to_owned();
            for i in 0..3_000 {
                let next = i + 1;
                text += &format!(r##""d{i}": {{{open}"$ref": "#/$defs/d{next}"{close}}}, "##);
            }
            text += r#""d3000": {"type": "null"}}}"#;
            // Past the depth where the check stops, nothing is reported.
            check(
                serde_json::from_str(&text).unwrap(),
                json!({"a": {"a": 1}}),
                &[],
            );
        }
    });
}

#[test]
fn deep_schemas_do_not_exhaust_the_stack() {
    with_large_stack(|| {
        // Each definition nests about as deep as the parser allows, and refers to the next one.
        let (open, close) = (r#"{"allOf": ["#.repeat(55), "]}".repeat(55));
        let mut text =
            r##"{"unevaluatedProperties": false, "$ref": "#/$defs/d0", "$defs": {"##.to_owned();
        for i in 0..40 {
            let next = i + 1;
            text += &format!(r##""d{i}": {open}{{"$ref": "#/$defs/d{next}"}}{close}, "##);
        }
        text += r#""d40": {"properties": {"a": true}}}}"#;
        check(serde_json::from_str(&text).unwrap(), json!(1), &[]);
    });
}
