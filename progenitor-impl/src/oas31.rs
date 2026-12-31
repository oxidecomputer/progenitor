// Copyright 2026 Oxide Computer Company

//! Conversion of OpenAPI 3.1 documents to their OpenAPI 3.0 equivalent.
//!
//! The rest of this crate consumes [`openapiv3::OpenAPI`], which models only
//! OpenAPI 3.0. The 3.1 constructs that affect generated types have a 3.0
//! spelling; we rewrite those. A constraint that 3.0 can't express is dropped,
//! so that the converted schema may accept more than the original, but never
//! less.

use serde_json::{Map, Value, json};

/// Keywords that describe a schema rather than constrain it.
const ANNOTATIONS: &[&str] = &[
    "title",
    "description",
    "default",
    "deprecated",
    "readOnly",
    "writeOnly",
    "example",
    "examples",
    "externalDocs",
];

/// Keywords that constrain only instances of particular types.
const TYPED_KEYWORDS: &[(&str, &[&str])] = &[
    ("string", &["pattern", "minLength", "maxLength"]),
    ("number", NUMERIC),
    ("integer", NUMERIC),
    ("array", &["items", "minItems", "maxItems", "uniqueItems"]),
    (
        "object",
        &[
            "properties",
            "required",
            "additionalProperties",
            "minProperties",
            "maxProperties",
        ],
    ),
];
const NUMERIC: &[&str] = &[
    "multipleOf",
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
];

/// Rewrite an OpenAPI 3.1 document, in place, as an OpenAPI 3.0 document.
pub(crate) fn convert_document(document: &mut Value) {
    let Value::Object(root) = document else {
        return;
    };
    root.insert("openapi".to_string(), json!("3.0.3"));
    // Paths are optional in 3.1, e.g. for a document with only webhooks.
    root.entry("paths").or_insert_with(|| json!({}));
    each_value(root.get_mut("paths"), convert_object);

    if let Some(Value::Object(components)) = root.get_mut("components") {
        for (section, items) in components {
            match section.as_str() {
                "schemas" => each_value(Some(items), convert_schema),
                "examples" | "links" | "securitySchemes" => (),
                _ => each_value(Some(items), convert_object),
            }
        }
    }
}

/// Apply `f` to each value of an object whose keys are user-defined names.
fn each_value(map: Option<&mut Value>, f: fn(&mut Value)) {
    if let Some(Value::Object(map)) = map {
        map.values_mut().for_each(f);
    }
}

/// Convert the schemas nested within a non-schema object such as a path item,
/// operation, parameter, or response.
fn convert_object(value: &mut Value) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(convert_object),
        Value::Object(object) => {
            for (key, value) in object {
                match key.as_str() {
                    "schema" => convert_schema(value),
                    "content" => convert_content(value),
                    "headers" | "responses" | "callbacks" | "encoding" => {
                        each_value(Some(value), convert_object)
                    }
                    "example" | "examples" | "links" | "security" | "servers" => (),
                    key if key.starts_with("x-") => (),
                    _ => convert_object(value),
                }
            }
        }
        _ => (),
    }
}

fn convert_content(content: &mut Value) {
    if let Value::Object(content) = content {
        for (media_type, value) in content {
            // In 3.1, binary data is described by the absence of a schema.
            if let ("application/octet-stream", Value::Object(media)) =
                (media_type.as_str(), &mut *value)
                && media
                    .get("schema")
                    .is_none_or(|schema| *schema == json!({}))
            {
                media.insert(
                    "schema".to_string(),
                    json!({ "type": "string", "format": "binary" }),
                );
            }
            convert_object(value);
        }
    }
}

fn convert_schema(value: &mut Value) {
    let schema = match value {
        Value::Bool(true) => {
            *value = json!({});
            return;
        }
        Value::Bool(false) => {
            *value = json!({ "not": {} });
            return;
        }
        Value::Object(schema) => schema,
        _ => return,
    };

    for (key, value) in schema.iter_mut() {
        match key.as_str() {
            "properties" => each_value(Some(value), convert_schema),
            "allOf" | "anyOf" | "oneOf" => {
                if let Value::Array(schemas) = value {
                    schemas.iter_mut().for_each(convert_schema);
                }
            }
            "items" | "not" => convert_schema(value),
            // 3.0 permits a boolean here.
            "additionalProperties" if !value.is_boolean() => convert_schema(value),
            _ => (),
        }
    }

    // In 3.0, `items` describes every item and `additionalProperties` every
    // property not in `properties`. Keeping either would reject the items and
    // properties described by these 3.1 keywords.
    if schema.remove("prefixItems").is_some() {
        schema.remove("items");
    }
    if schema.remove("patternProperties").is_some() {
        schema.remove("additionalProperties");
    }

    if let Some(value) = schema.remove("const") {
        schema.insert("enum".to_string(), json!([value]));
        if let (false, Some(name)) = (schema.contains_key("type"), type_name(&value)) {
            schema.insert("type".to_string(), json!(name));
        }
    }

    if schema.get("contentMediaType") == Some(&json!("application/octet-stream"))
        && !schema.contains_key("contentEncoding")
    {
        schema.entry("format").or_insert_with(|| json!("binary"));
    }

    convert_exclusive_bound(schema, "minimum", "exclusiveMinimum", |a, b| a > b);
    convert_exclusive_bound(schema, "maximum", "exclusiveMaximum", |a, b| a < b);
    convert_ref(schema);
    convert_type(schema);
}

/// In 3.1 an exclusive bound is a number, independent of the inclusive bound;
/// in 3.0 it's a boolean that modifies the inclusive bound.
fn convert_exclusive_bound(
    schema: &mut Map<String, Value>,
    inclusive: &str,
    exclusive: &str,
    tighter: fn(f64, f64) -> bool,
) {
    let Some(bound) = schema.get(exclusive).and_then(Value::as_f64) else {
        return;
    };
    let value = schema.remove(exclusive).unwrap();
    let inclusive_bound = schema.get(inclusive).and_then(Value::as_f64);
    if !inclusive_bound.is_some_and(|other| tighter(other, bound)) {
        schema.insert(inclusive.to_string(), value);
        schema.insert(exclusive.to_string(), json!(true));
    }
}

/// In 3.1 the siblings of `$ref` apply; in 3.0 they're ignored.
fn convert_ref(schema: &mut Map<String, Value>) {
    if schema.len() == 1 {
        return;
    }
    let Some(reference) = schema.remove("$ref") else {
        return;
    };
    let (annotations, constraints) = split_annotations(schema);
    let mut all_of = vec![json!({ "$ref": reference })];
    if !constraints.is_empty() {
        let mut constraints = constraints;
        convert_type(&mut constraints);
        all_of.push(Value::Object(constraints));
    }
    *schema = annotations;
    schema.insert("allOf".to_string(), Value::Array(all_of));
}

/// In 3.1 `type` may be "null" or an array of types.
fn convert_type(schema: &mut Map<String, Value>) {
    let mut types = match schema.get("type") {
        Some(Value::String(name)) if name == "null" => vec![name.clone()],
        Some(Value::Array(types)) => types
            .iter()
            .filter_map(|name| name.as_str().map(String::from))
            .collect(),
        _ => return,
    };
    schema.remove("type");

    let mut nullable = types.iter().any(|name| name == "null");
    types.retain(|name| name != "null");
    // Every integer is a number.
    if types.iter().any(|name| name == "number") {
        types.retain(|name| name != "integer");
    }

    if let Some(Value::Array(values)) = schema.get_mut("enum") {
        nullable &= values.contains(&Value::Null);
        if !nullable {
            values.retain(|value| !value.is_null());
        }
    }

    match types.as_slice() {
        [] => {
            let (annotations, _) = split_annotations(schema);
            *schema = annotations;
            schema.insert("enum".to_string(), json!([null]));
        }
        [name] => {
            schema.insert("type".to_string(), json!(name));
            if nullable {
                schema.insert("nullable".to_string(), json!(true));
            }
        }
        types => {
            let (annotations, constraints) = split_annotations(schema);
            let mut one_of = types
                .iter()
                .filter_map(|name| restrict_to_type(&constraints, name))
                .collect::<Vec<_>>();
            if nullable {
                one_of.push(json!({ "enum": [null] }));
            }
            *schema = annotations;
            schema.insert("oneOf".to_string(), Value::Array(one_of));
        }
    }
}

/// The part of a multi-type schema that applies to a single type, or `None`
/// if its enumerated values include none of that type.
fn restrict_to_type(constraints: &Map<String, Value>, name: &str) -> Option<Value> {
    let applies = |keyword: &str| {
        let mut owners = TYPED_KEYWORDS
            .iter()
            .filter(|(_, keywords)| keywords.contains(&keyword))
            .peekable();
        owners.peek().is_none() || owners.any(|(owner, _)| *owner == name)
    };
    let mut schema = constraints
        .iter()
        .filter(|(keyword, _)| applies(keyword))
        .map(|(keyword, value)| (keyword.clone(), value.clone()))
        .collect::<Map<_, _>>();
    schema.insert("type".to_string(), json!(name));
    if let Some(Value::Array(values)) = schema.get_mut("enum") {
        values.retain(|value| match type_name(value) {
            Some("integer") => matches!(name, "integer" | "number"),
            value_type => value_type == Some(name),
        });
        if values.is_empty() {
            return None;
        }
    }
    Some(Value::Object(schema))
}

/// Split a schema into its annotations and extensions, and everything else.
fn split_annotations(schema: &mut Map<String, Value>) -> (Map<String, Value>, Map<String, Value>) {
    std::mem::take(schema)
        .into_iter()
        .partition(|(key, _)| ANNOTATIONS.contains(&key.as_str()) || key.starts_with("x-"))
}

fn type_name(value: &Value) -> Option<&'static str> {
    match value {
        Value::Null => Some("null"),
        Value::Bool(_) => Some("boolean"),
        Value::Number(n) if n.is_f64() => Some("number"),
        Value::Number(_) => Some("integer"),
        Value::String(_) => Some("string"),
        Value::Array(_) => Some("array"),
        Value::Object(_) => Some("object"),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{convert_document, convert_schema};

    #[track_caller]
    fn check(mut schema: Value, expected: Value) {
        convert_schema(&mut schema);
        assert_eq!(schema, expected);
        // The result must be a schema that openapiv3 understands.
        serde_json::from_value::<openapiv3::ReferenceOr<openapiv3::Schema>>(schema).unwrap();
    }

    #[test]
    fn test_unchanged() {
        for schema in [
            json!({ "type": "string", "format": "uuid" }),
            json!({ "$ref": "#/components/schemas/X" }),
            json!({ "type": "object", "additionalProperties": false }),
            // Names and values that look like keywords.
            json!({
                "type": "object",
                "properties": { "const": { "type": "string" }, "type": { "type": "string" } },
                "default": { "const": 1, "type": ["string", "null"] },
            }),
        ] {
            check(schema.clone(), schema);
        }
    }

    #[test]
    fn test_null() {
        check(
            json!({ "type": ["string", "null"], "description": "d" }),
            json!({ "type": "string", "nullable": true, "description": "d" }),
        );
        check(json!({ "type": "null" }), json!({ "enum": [null] }));
        check(json!({ "const": null }), json!({ "enum": [null] }));
        check(
            json!({ "oneOf": [{ "type": "null" }, { "$ref": "#/components/schemas/X" }] }),
            json!({ "oneOf": [{ "enum": [null] }, { "$ref": "#/components/schemas/X" }] }),
        );
    }

    #[test]
    fn test_null_enum() {
        check(
            json!({ "type": ["string", "null"], "enum": ["a", null] }),
            json!({ "type": "string", "enum": ["a", null], "nullable": true }),
        );
        // The type admits null, but the enumeration does not.
        check(
            json!({ "type": ["string", "null"], "enum": ["a"] }),
            json!({ "type": "string", "enum": ["a"] }),
        );
    }

    #[test]
    fn test_multiple_types() {
        check(
            json!({
                "type": ["string", "integer", "null"],
                "title": "T",
                "minLength": 1,
                "minimum": 2,
            }),
            json!({
                "title": "T",
                "oneOf": [
                    { "type": "string", "minLength": 1 },
                    { "type": "integer", "minimum": 2 },
                    { "enum": [null] },
                ],
            }),
        );
        check(
            json!({ "type": ["string", "integer", "boolean"], "enum": ["a", 1] }),
            json!({ "oneOf": [
                { "type": "string", "enum": ["a"] },
                { "type": "integer", "enum": [1] },
            ] }),
        );
        check(
            json!({ "type": ["integer", "number"] }),
            json!({ "type": "number" }),
        );
    }

    #[test]
    fn test_const() {
        check(
            json!({ "const": "a" }),
            json!({ "type": "string", "enum": ["a"] }),
        );
        check(
            json!({ "type": "integer", "const": 1 }),
            json!({ "type": "integer", "enum": [1] }),
        );
    }

    #[test]
    fn test_ref_siblings() {
        check(
            json!({ "$ref": "#/components/schemas/X", "description": "d" }),
            json!({ "description": "d", "allOf": [{ "$ref": "#/components/schemas/X" }] }),
        );
        check(
            json!({ "$ref": "#/components/schemas/X", "type": ["object", "null"] }),
            json!({ "allOf": [
                { "$ref": "#/components/schemas/X" },
                { "type": "object", "nullable": true },
            ] }),
        );
    }

    #[test]
    fn test_exclusive_bounds() {
        check(
            json!({ "type": "integer", "exclusiveMinimum": 0, "exclusiveMaximum": 9 }),
            json!({
                "type": "integer",
                "minimum": 0,
                "exclusiveMinimum": true,
                "maximum": 9,
                "exclusiveMaximum": true,
            }),
        );
        check(
            json!({ "type": "integer", "minimum": 5, "exclusiveMinimum": 0 }),
            json!({ "type": "integer", "minimum": 5 }),
        );
        check(
            json!({ "type": "integer", "minimum": 0, "exclusiveMinimum": 0 }),
            json!({ "type": "integer", "minimum": 0, "exclusiveMinimum": true }),
        );
    }

    #[test]
    fn test_unsupported_keywords_do_not_narrow() {
        check(
            json!({ "type": "array", "prefixItems": [{ "type": "string" }], "items": false }),
            json!({ "type": "array" }),
        );
        check(
            json!({
                "type": "object",
                "patternProperties": { "^x-": true },
                "additionalProperties": false,
            }),
            json!({ "type": "object" }),
        );
    }

    #[test]
    fn test_boolean_schemas() {
        check(
            json!({ "type": "array", "items": true }),
            json!({ "type": "array", "items": {} }),
        );
        check(json!(false), json!({ "not": {} }));
    }

    #[test]
    fn test_document() {
        let nullable = json!({ "type": ["string", "null"] });
        let mut document = json!({
            "openapi": "3.1.0",
            "info": { "title": "t", "version": "1" },
            "paths": { "/a": { "post": {
                "operationId": "a",
                "parameters": [{ "name": "q", "in": "query", "schema": nullable }],
                "requestBody": { "content": { "application/octet-stream": {} } },
                "responses": { "200": {
                    "description": "ok",
                    "content": { "application/json": {
                        "schema": nullable,
                        "example": { "schema": nullable },
                    } },
                } },
            } } },
            "components": {
                "schemas": { "schema": nullable },
                "parameters": { "schema": { "name": "p", "in": "query", "schema": nullable } },
            },
        });
        convert_document(&mut document);

        let converted = json!({ "type": "string", "nullable": true });
        let post = &document["paths"]["/a"]["post"];
        assert_eq!(document["openapi"], "3.0.3");
        assert_eq!(post["parameters"][0]["schema"], converted);
        assert_eq!(
            post["requestBody"]["content"]["application/octet-stream"]["schema"],
            json!({ "type": "string", "format": "binary" }),
        );
        let media = &post["responses"]["200"]["content"]["application/json"];
        assert_eq!(media["schema"], converted);
        assert_eq!(media["example"]["schema"], nullable);
        assert_eq!(document["components"]["schemas"]["schema"], converted);
        assert_eq!(
            document["components"]["parameters"]["schema"]["schema"],
            converted,
        );
        serde_json::from_value::<openapiv3::OpenAPI>(document).unwrap();
    }
}
