//! JSON-RPC messages as an MCP client writes and reads them, for the protocol tests and the
//! binary tests. Written by hand rather than with `rmcp`'s client, so the tests check what
//! is on the wire and not the SDK against itself.
#![allow(dead_code, reason = "each test file uses a part of the helpers")]

use serde_json::{Value, json};

/// The newest protocol revision with an `initialize` handshake, as current clients send it.
pub const PROTOCOL: &str = "2025-11-25";

/// Every tool, in the order `tools/list` returns them.
pub const TOOLS: [&str; 4] = ["get_day", "get_entries", "get_status", "list_days"];

/// The only resource, and the file it serves.
pub const SCHEMA_URI: &str = "worklog://schema/activity-export-v1";
pub const SCHEMA_FILE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../docs/schema/activity-export-v1.md"
);

pub fn initialize(protocol: &str) -> Value {
    json!({
        "protocolVersion": protocol,
        "capabilities": {},
        "clientInfo": { "name": "test-client", "version": "1.0" }
    })
}

pub fn request(id: i64, method: &str, params: &Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

pub fn initialized() -> Value {
    json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })
}

pub fn call(tool: &str, arguments: &Value) -> Value {
    json!({ "name": tool, "arguments": arguments })
}

pub fn draft_worklogs(arguments: &Value) -> Value {
    json!({ "name": "draft_worklogs", "arguments": arguments })
}

/// The text of a prompt with one user message.
pub fn prompt_text(response: &Value) -> String {
    let messages = response["result"]["messages"].as_array().expect("messages");
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["role"], "user");
    assert_eq!(messages[0]["content"]["type"], "text");
    messages[0]["content"]["text"]
        .as_str()
        .expect("text")
        .to_owned()
}

/// The structured content of a successful call, after checking that the text is the same
/// JSON.
pub fn structured(response: &Value) -> Value {
    let result = &response["result"];
    assert_ne!(result["isError"], true, "{response}");
    let content = result["content"].as_array().expect("content");
    assert_eq!(content.len(), 1);
    assert_eq!(content[0]["type"], "text");
    let text: Value = serde_json::from_str(content[0]["text"].as_str().expect("text")).unwrap();
    assert_eq!(text, result["structuredContent"]);
    text
}

/// The text of a tool error (`isError: true`).
pub fn tool_error(response: &Value) -> String {
    let result = &response["result"];
    assert_eq!(result["isError"], true, "{response}");
    assert!(result.get("structuredContent").is_none(), "{response}");
    result["content"][0]["text"]
        .as_str()
        .expect("text")
        .to_owned()
}

/// The message of an `invalid_params` protocol error.
pub fn invalid_params(response: &Value) -> String {
    assert_eq!(response["error"]["code"], -32602, "{response}");
    assert!(response.get("result").is_none(), "{response}");
    response["error"]["message"]
        .as_str()
        .expect("message")
        .to_owned()
}

/// Checks `value` against a JSON Schema: the keywords `schemars` writes for our types, and
/// a panic on any other, so nothing is skipped silently. Clients refuse structured content
/// that does not match the published output schema.
pub fn assert_matches(schema: &Value, value: &Value) {
    if let Err(problem) = check(schema, schema, value, "$") {
        panic!("{problem}\n{value}");
    }
}

fn check(root: &Value, schema: &Value, value: &Value, at: &str) -> Result<(), String> {
    let object = match schema {
        Value::Bool(true) => return Ok(()),
        Value::Object(object) => object,
        other => return Err(format!("{at}: unexpected schema {other}")),
    };
    for (keyword, rule) in object {
        match keyword.as_str() {
            "$schema" | "$defs" | "title" | "description" | "format" | "default" => {}
            "$ref" => {
                let pointer = rule.as_str().unwrap().trim_start_matches('#');
                let target = root.pointer(pointer).expect("a known $ref");
                check(root, target, value, at)?;
            }
            "type" => {
                let allowed: Vec<&str> = match rule {
                    Value::Array(types) => types.iter().filter_map(Value::as_str).collect(),
                    one => vec![one.as_str().unwrap()],
                };
                if !allowed.iter().any(|t| is_type(t, value)) {
                    return Err(format!("{at}: not {allowed:?}"));
                }
            }
            "required" => {
                for name in rule.as_array().unwrap().iter().filter_map(Value::as_str) {
                    if value.is_object() && value.get(name).is_none() {
                        return Err(format!("{at}: {name} is missing"));
                    }
                }
            }
            "properties" => {
                let rules = rule.as_object().unwrap();
                for (name, inner) in value.as_object().into_iter().flatten() {
                    // Stricter than JSON Schema: a field the schema does not mention is a
                    // mistake in ours.
                    let rule = rules
                        .get(name)
                        .ok_or_else(|| format!("{at}: {name} is not in the schema"))?;
                    check(root, rule, inner, &format!("{at}.{name}"))?;
                }
            }
            "items" => {
                for (i, inner) in value.as_array().into_iter().flatten().enumerate() {
                    check(root, rule, inner, &format!("{at}[{i}]"))?;
                }
            }
            "enum" => {
                if !rule.as_array().unwrap().contains(value) {
                    return Err(format!("{at}: not one of {rule}"));
                }
            }
            "const" => {
                if rule != value {
                    return Err(format!("{at}: not {rule}"));
                }
            }
            "minimum" => {
                if value.as_f64().is_some_and(|n| n < rule.as_f64().unwrap()) {
                    return Err(format!("{at}: below {rule}"));
                }
            }
            "anyOf" | "oneOf" => {
                let matching = rule
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|option| check(root, option, value, at).is_ok())
                    .count();
                if matching == 0 || (keyword == "oneOf" && matching > 1) {
                    return Err(format!("{at}: {matching} matches in {keyword}"));
                }
            }
            other => panic!("{at}: the test does not know the schema keyword {other}"),
        }
    }
    Ok(())
}

fn is_type(name: &str, value: &Value) -> bool {
    match name {
        "null" => value.is_null(),
        "boolean" => value.is_boolean(),
        "integer" => value.is_i64() || value.is_u64(),
        "number" => value.is_number(),
        "string" => value.is_string(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        other => panic!("unknown type {other}"),
    }
}
