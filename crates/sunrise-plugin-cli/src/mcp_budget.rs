#![forbid(unsafe_code)]
//! Recursive byte-budget bounding for MCP tool payloads.

use serde::Serialize;
use serde_json::{Map, Value, json};

const PROTECTED_KEYS: [&str; 4] = ["ok", "errors", "checks", "diagnostics"];
const PRIORITY_KEYS: [&str; 4] = ["stdout", "stderr", "locations", "messages"];
const TRUNCATION_RESERVE: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct TruncationInfo {
    pub truncated: bool,
    pub original_bytes: usize,
    pub returned_bytes: usize,
}

pub fn bound_json(value: Value, max_bytes: usize) -> (Value, TruncationInfo) {
    let original_bytes = serialized_len(&value);
    if original_bytes <= max_bytes {
        return (
            value,
            TruncationInfo {
                truncated: false,
                original_bytes,
                returned_bytes: original_bytes,
            },
        );
    }

    let mut value = value;
    let target = max_bytes.saturating_sub(TRUNCATION_RESERVE);
    let mut passes = 0usize;
    while serialized_len(&value) > target && passes < 4096 {
        passes += 1;
        if halve_general(&mut value) {
            continue;
        }
        if shrink_priority(&mut value, true) {
            continue;
        }
        if shrink_general(&mut value, true) {
            continue;
        }
        if shrink_protected(&mut value) {
            continue;
        }
        break;
    }

    let info = TruncationInfo {
        truncated: true,
        original_bytes,
        returned_bytes: 0,
    };
    let candidate = attach_truncation(value, info);
    let (candidate, info) = finalize_truncation(candidate, info);
    if serialized_len(&candidate) <= max_bytes {
        return (candidate, info);
    }
    minimal_truncated(&candidate, info, max_bytes)
}

fn finalize_truncation(mut candidate: Value, mut info: TruncationInfo) -> (Value, TruncationInfo) {
    for _ in 0..4 {
        let len = serialized_len(&candidate);
        if info.returned_bytes == len {
            break;
        }
        info.returned_bytes = len;
        let truncation = serde_json::to_value(info).unwrap_or_else(|_| json!({"truncated": true}));
        if let Value::Object(map) = &mut candidate {
            map.insert("_truncation".to_owned(), truncation);
        }
    }
    (candidate, info)
}

fn serialized_len(value: &Value) -> usize {
    serde_json::to_string(value).map_or(usize::MAX, |text| text.len())
}

fn attach_truncation(value: Value, info: TruncationInfo) -> Value {
    let truncation = serde_json::to_value(info).unwrap_or_else(|_| json!({"truncated": true}));
    match value {
        Value::Object(mut map) => {
            map.insert("_truncation".to_owned(), truncation);
            Value::Object(map)
        }
        other => json!({ "value": other, "_truncation": truncation }),
    }
}

fn minimal_truncated(
    candidate: &Value,
    info: TruncationInfo,
    max_bytes: usize,
) -> (Value, TruncationInfo) {
    let mut minimal = Map::new();
    if let Some(Value::Bool(ok)) = candidate.get("ok") {
        minimal.insert("ok".to_owned(), Value::Bool(*ok));
    }
    for key in ["errors", "checks", "diagnostics"] {
        if candidate.get(key).is_some() {
            minimal.insert(key.to_owned(), Value::Array(Vec::new()));
        }
    }
    let truncation = serde_json::to_value(info).unwrap_or_else(|_| json!({"truncated": true}));
    minimal.insert("_truncation".to_owned(), truncation);
    let (mut value, mut info) = finalize_truncation(Value::Object(minimal), info);
    if serialized_len(&value) <= max_bytes {
        return (value, info);
    }
    for key in ["diagnostics", "checks", "errors"] {
        if let Value::Object(map) = &mut value {
            map.remove(key);
        }
        let finalized = finalize_truncation(value, info);
        value = finalized.0;
        info = finalized.1;
        if serialized_len(&value) <= max_bytes {
            return (value, info);
        }
    }
    let truncation = serde_json::to_value(info).unwrap_or_else(|_| json!({"truncated": true}));
    let fallback = json!({ "_truncation": truncation });
    finalize_truncation(fallback, info)
}

fn shrink_priority(value: &mut Value, at_root: bool) -> bool {
    match value {
        Value::Object(map) => {
            let mut changed = false;
            for (key, entry) in map.iter_mut() {
                if at_root && PROTECTED_KEYS.contains(&key.as_str()) {
                    continue;
                }
                if PRIORITY_KEYS.contains(&key.as_str()) {
                    changed |= halve_any(entry);
                }
                changed |= shrink_priority(entry, false);
            }
            changed
        }
        Value::Array(items) => {
            let mut changed = false;
            for item in items.iter_mut() {
                changed |= shrink_priority(item, false);
            }
            changed
        }
        _ => false,
    }
}

fn shrink_general(value: &mut Value, at_root: bool) -> bool {
    match value {
        Value::Object(map) => {
            let mut changed = false;
            for (key, entry) in map.iter_mut() {
                if at_root && PROTECTED_KEYS.contains(&key.as_str()) {
                    continue;
                }
                changed |= halve_general(entry);
                changed |= shrink_general(entry, false);
            }
            changed
        }
        Value::Array(items) => {
            let mut changed = false;
            for item in items.iter_mut() {
                changed |= shrink_general(item, false);
            }
            changed
        }
        Value::String(text) => halve_string(text),
        _ => false,
    }
}

fn shrink_protected(value: &mut Value) -> bool {
    let Value::Object(map) = value else {
        return false;
    };
    let mut changed = false;
    for (key, entry) in map.iter_mut() {
        if PROTECTED_KEYS.contains(&key.as_str()) {
            changed |= shrink_subtree(entry);
        }
    }
    changed
}

fn shrink_subtree(value: &mut Value) -> bool {
    match value {
        Value::String(text) => halve_string(text),
        Value::Array(items) => {
            let mut changed = false;
            if items.len() > 1 {
                let keep = (items.len() / 2).max(1);
                items.truncate(keep);
                changed = true;
            }
            for item in items.iter_mut() {
                changed |= shrink_subtree(item);
            }
            changed
        }
        Value::Object(map) => {
            let mut changed = false;
            for entry in map.values_mut() {
                changed |= shrink_subtree(entry);
            }
            changed
        }
        _ => false,
    }
}

fn halve_any(value: &mut Value) -> bool {
    match value {
        Value::String(text) => halve_string(text),
        Value::Array(items) => {
            if items.len() > 1 {
                let keep = (items.len() / 2).max(1);
                items.truncate(keep);
                true
            } else if let Some(first) = items.first_mut() {
                halve_any(first)
            } else {
                false
            }
        }
        Value::Object(map) => {
            let mut changed = false;
            for entry in map.values_mut() {
                changed |= halve_any(entry);
            }
            changed
        }
        _ => false,
    }
}

fn halve_general(value: &mut Value) -> bool {
    match value {
        Value::String(text) => halve_string(text),
        Value::Array(items) if items.len() > 1 => {
            let keep = (items.len() / 2).max(1);
            items.truncate(keep);
            true
        }
        _ => false,
    }
}

fn halve_string(text: &mut String) -> bool {
    let len = text.len();
    if len <= 64 {
        return false;
    }
    let mut boundary = (len / 2).max(32);
    while boundary > 0 && !text.is_char_boundary(boundary) {
        boundary -= 1;
    }
    if boundary == 0 || boundary >= len {
        return false;
    }
    let removed = len - boundary;
    let suffix = format!("\n...[truncated {removed} bytes]");
    text.truncate(boundary);
    text.push_str(&suffix);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_values_pass_through_untouched() {
        let value = json!({"ok": true, "name": "demo"});
        let (bounded, info) = bound_json(value.clone(), 1024);
        assert_eq!(bounded, value);
        assert!(!info.truncated);
        assert_eq!(info.original_bytes, info.returned_bytes);
        assert!(bounded.get("_truncation").is_none());
    }

    #[test]
    fn truncates_priority_fields_before_protected_reports() {
        let big = "x".repeat(4000);
        let value = json!({
            "ok": true,
            "stdout": big,
            "locations": ["a", "b", "c", "d"],
            "diagnostics": [{"level": "error", "message": "keep me"}]
        });
        let (bounded, info) = bound_json(value, 700);
        assert!(info.truncated);
        assert!(info.original_bytes > info.returned_bytes);
        assert_eq!(bounded["ok"], true);
        assert_eq!(
            bounded["diagnostics"][0]["message"],
            Value::String("keep me".to_owned())
        );
        let stdout = bounded["stdout"].as_str().unwrap_or_default();
        assert!(stdout.contains("truncated"));
        let truncation = &bounded["_truncation"];
        assert_eq!(truncation["truncated"], true);
        assert_eq!(truncation["original_bytes"], info.original_bytes);
        assert_eq!(truncation["returned_bytes"], info.returned_bytes);
        assert!(serialized_len(&bounded) <= 700);
    }

    #[test]
    fn bounds_any_json_shape_and_marks_truncation() {
        let value = json!(["word ".repeat(2000), "other".to_owned()]);
        let (bounded, info) = bound_json(value, 300);
        assert!(info.truncated);
        assert_eq!(bounded["_truncation"]["truncated"], true);
        assert!(serialized_len(&bounded) <= 300);
    }

    #[test]
    fn falls_back_to_minimal_payload_for_tiny_budgets() {
        let value = json!({"ok": false, "errors": ["a".repeat(1000)], "checks": []});
        let (bounded, info) = bound_json(value, 180);
        assert!(info.truncated);
        assert_eq!(bounded["ok"], false);
        assert_eq!(bounded["_truncation"]["truncated"], true);
        assert!(serialized_len(&bounded) <= 180);
    }
}
