// The subset used by the zstack state and T3 receipt contracts.
use crate::{
    V,
    db::{list, s},
};
use anyhow::{Result, ensure};
use std::sync::LazyLock;

pub static STATE: LazyLock<V> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../schemas/task-state.schema.json")).unwrap()
});
pub static RECEIPT: LazyLock<V> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../schemas/worker-receipt.schema.json")).unwrap()
});

pub fn validate(v: &V, schema: &V, field: &str) -> Result<()> {
    let ty = match v {
        V::Null => "null",
        V::Bool(_) => "boolean",
        V::Number(_) => "number",
        V::String(_) => "string",
        V::Array(_) => "array",
        V::Object(_) => "object",
    };
    if let Some(t) = schema.get("type") {
        ensure!(
            t == ty
                || list(t).iter().any(|x| x == ty)
                || t == "integer" && (v.is_u64() || v.is_i64()),
            "invalid type at {field}"
        );
    }
    if let Some(value) = schema.get("const") {
        ensure!(value == v, "unexpected {field}")
    }
    if let Some(values) = schema.get("enum") {
        ensure!(list(values).contains(v), "invalid {field}")
    }
    if let Some(n) = schema["minimum"].as_f64() {
        ensure!(v.as_f64().is_some_and(|x| x >= n), "small {field}")
    }
    if let Some(n) = schema["minLength"].as_u64() {
        ensure!(s(v).chars().count() >= n as usize, "short {field}")
    }
    if let Some(options) = schema.get("anyOf") {
        ensure!(
            list(options).iter().any(|o| validate(v, o, field).is_ok()),
            "invalid {field}"
        )
    }
    if let Some(items) = v.as_array() {
        for (i, item) in items.iter().enumerate() {
            if schema["uniqueItems"] == true {
                ensure!(!items[..i].contains(item), "duplicate in {field}")
            }
            validate(item, &schema["items"], &format!("{field}[{i}]"))?;
        }
    }
    if let Some(map) = v.as_object() {
        for k in list(&schema["required"]) {
            ensure!(map.contains_key(s(k)), "missing {field}.{}", s(k))
        }
        for (k, item) in map {
            if let Some(sub) = schema["properties"].get(k) {
                validate(item, sub, &format!("{field}.{k}"))?
            } else {
                ensure!(
                    schema["additionalProperties"] != false,
                    "unexpected {field}.{k}"
                )
            }
        }
    }
    Ok(())
}
