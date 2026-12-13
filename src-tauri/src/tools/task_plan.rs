//! План задач текущего диалога (инструмент task_plan).
//!
//! План хранится в поле `plan` чата; операции — чтение, добавление, смена
//! статуса, удаление и полная замена. Действия по тексту плана сами
//! не запускаются — это просто список с текстами и статусами.

use serde_json::{json, Value};

pub const PLAN_MAX_ITEMS: usize = 50;
pub const PLAN_TEXT_CAP: usize = 500;
const STATUSES: [&str; 3] = ["pending", "in_progress", "done"];

/// Нормализация поля `plan` чата: массив {text, status} с лимитами.
pub fn normalize_plan(raw: &Value) -> Value {
    let mut items: Vec<Value> = Vec::new();
    if let Some(list) = raw.as_array() {
        for item in list {
            if items.len() >= PLAN_MAX_ITEMS {
                break;
            }
            let text = item
                .get("text")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if text.is_empty() {
                continue;
            }
            let status = item
                .get("status")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| STATUSES.contains(s))
                .unwrap_or("pending");
            items.push(json!({
                "text": text.chars().take(PLAN_TEXT_CAP).collect::<String>(),
                "status": status
            }));
        }
    }
    Value::Array(items)
}

fn parse_status(raw: Option<&str>) -> Result<&'static str, String> {
    let status = raw.map(str::trim).unwrap_or("pending");
    STATUSES
        .iter()
        .find(|s| **s == status)
        .copied()
        .ok_or_else(|| {
            format!("неизвестный статус: {status} (доступны pending, in_progress, done)")
        })
}

/// Применить операцию task_plan к массиву плана (без сохранения — это делает хост).
pub fn apply_op(plan: &Value, args: &Value) -> Result<Value, String> {
    let op = args
        .get("op")
        .and_then(Value::as_str)
        .ok_or_else(|| "не указан op".to_string())?;
    let mut items: Vec<Value> = normalize_plan(plan).as_array().cloned().unwrap_or_default();

    match op {
        "read" => {}
        "add" => {
            let text = args
                .get("text")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .ok_or_else(|| "не указан text".to_string())?;
            if items.len() >= PLAN_MAX_ITEMS {
                return Err(format!("в плане уже максимум пунктов ({PLAN_MAX_ITEMS})"));
            }
            let status = parse_status(args.get("status").and_then(Value::as_str))?;
            items.push(json!({
                "text": text.chars().take(PLAN_TEXT_CAP).collect::<String>(),
                "status": status
            }));
        }
        "set_status" => {
            let index = args
                .get("index")
                .and_then(Value::as_u64)
                .ok_or_else(|| "не указан index".to_string())? as usize;
            let status = parse_status(Some(
                args.get("status")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "не указан status".to_string())?,
            ))?;
            let item = items
                .get_mut(index)
                .ok_or_else(|| format!("пункта с номером {index} нет"))?;
            item["status"] = json!(status);
        }
        "remove" => {
            let index = args
                .get("index")
                .and_then(Value::as_u64)
                .ok_or_else(|| "не указан index".to_string())? as usize;
            if index >= items.len() {
                return Err(format!("пункта с номером {index} нет"));
            }
            items.remove(index);
        }
        "replace" => {
            let incoming = args
                .get("items")
                .and_then(Value::as_array)
                .ok_or_else(|| "для op=replace нужен массив items".to_string())?;
            let replacement = normalize_plan(&Value::Array(incoming.clone()));
            items = replacement.as_array().cloned().unwrap_or_default();
        }
        other => return Err(format!("неизвестная операция: {other}")),
    }

    Ok(Value::Array(items))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_plan_caps_and_cleans() {
        let raw = json!([
            { "text": "  сделать X  ", "status": "weird" },
            { "text": "" },
            { "text": "готово", "status": "done" }
        ]);
        let plan = normalize_plan(&raw);
        let items = plan.as_array().unwrap();
        assert_eq!(
            items.len(),
            2,
            "пустые пункты выброшены, статусы выправлены"
        );
        assert_eq!(items[0]["status"], "pending");
        assert_eq!(items[1]["status"], "done");

        let mut many = Vec::new();
        for i in 0..80 {
            many.push(json!({ "text": format!("task {i}") }));
        }
        assert_eq!(
            normalize_plan(&Value::Array(many))
                .as_array()
                .unwrap()
                .len(),
            PLAN_MAX_ITEMS
        );

        let long = "x".repeat(600);
        let capped = normalize_plan(&json!([{ "text": long }]))
            .as_array()
            .unwrap()[0]["text"]
            .as_str()
            .unwrap()
            .len();
        assert_eq!(capped, PLAN_TEXT_CAP);
    }

    #[test]
    fn ops_modify_plan() {
        let empty = json!([]);
        let added = apply_op(&empty, &json!({ "op": "add", "text": "первая" })).unwrap();
        let added = apply_op(
            &added,
            &json!({ "op": "add", "text": "вторая", "status": "in_progress" }),
        )
        .unwrap();
        assert_eq!(added.as_array().unwrap().len(), 2);

        let advanced = apply_op(
            &added,
            &json!({ "op": "set_status", "index": 0, "status": "done" }),
        )
        .unwrap();
        assert_eq!(advanced[0]["status"], "done");

        let removed = apply_op(&advanced, &json!({ "op": "remove", "index": 0 })).unwrap();
        assert_eq!(removed[0]["text"], "вторая");

        let replaced = apply_op(
            &removed,
            &json!({ "op": "replace", "items": [{ "text": "новая" }] }),
        )
        .unwrap();
        assert_eq!(replaced.as_array().unwrap().len(), 1);

        let read = apply_op(&replaced, &json!({ "op": "read" })).unwrap();
        assert_eq!(read, replaced);
    }

    #[test]
    fn op_errors() {
        let empty = json!([]);
        assert!(apply_op(
            &empty,
            &json!({ "op": "set_status", "index": 9, "status": "done" })
        )
        .is_err());
        assert!(apply_op(&empty, &json!({ "op": "remove", "index": 0 })).is_err());
        assert!(apply_op(&empty, &json!({ "op": "add", "text": " " })).is_err());
        assert!(apply_op(&empty, &json!({ "op": "explode" })).is_err());
        assert!(apply_op(
            &empty,
            &json!({ "op": "add", "text": "x", "status": "zzz" })
        )
        .is_err());
    }
}
