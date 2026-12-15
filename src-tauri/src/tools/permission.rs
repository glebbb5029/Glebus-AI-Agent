//! Права агента на инструменты: deny / ask / allow на пару «агент × инструмент».
//!
//! Правило спецификации: неизвестное значение или неизвестный инструмент — `deny`;
//! наследования чужого `allow` нет; проверка выполняется строго в Rust до исполнения.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::registry::tool_default_permission;

/// Ключ политики доступа к путям вне выбранной рабочей директории.
/// Не является вызываемым инструментом модели — проверяется совместно с правом инструмента.
pub const EXTERNAL_DIRECTORY_PERMISSION: &str = "external_directory";

/// Право на инструмент для конкретного агента.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Permission {
    Deny,
    Ask,
    Allow,
}

impl Permission {
    /// Строгое чтение из конфига: любое постороннее значение — `None` (а значит deny).
    pub fn parse(raw: &str) -> Option<Permission> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "deny" => Some(Permission::Deny),
            "ask" => Some(Permission::Ask),
            "allow" => Some(Permission::Allow),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Permission::Deny => "deny",
            Permission::Ask => "ask",
            Permission::Allow => "allow",
        }
    }

    /// Композиция двух прав по строгости (`deny < ask < allow`):
    /// любое `deny` блокирует; при наличии `ask` требуется согласие;
    /// `allow` только когда оба права равны `allow`.
    pub fn combine(self, other: Permission) -> Permission {
        match (self, other) {
            (Permission::Deny, _) | (_, Permission::Deny) => Permission::Deny,
            (Permission::Ask, _) | (_, Permission::Ask) => Permission::Ask,
            (Permission::Allow, Permission::Allow) => Permission::Allow,
        }
    }
}

/// Известен ли ключ права (любой инструмент из реестра или политика `external_directory`).
pub fn is_known_permission_key(name: &str) -> bool {
    name == EXTERNAL_DIRECTORY_PERMISSION || super::registry::tool_spec(name).is_some()
}

/// Право по умолчанию для известного ключа (инструмент или политика).
pub fn default_permission(name: &str) -> Option<Permission> {
    if name == EXTERNAL_DIRECTORY_PERMISSION {
        return Some(Permission::Deny);
    }
    tool_default_permission(name)
}

/// Таблица прав «агент × инструмент/политика». Отсутствие записи трактуется как право
/// по умолчанию; неизвестные имена и значения — deny.
#[derive(Debug, Clone, Default)]
pub struct PermissionTable {
    agents: BTreeMap<String, BTreeMap<String, Permission>>,
}

impl PermissionTable {
    pub fn from_config(agents_value: &Value) -> PermissionTable {
        let mut table = PermissionTable::default();
        let Some(items) = agents_value.as_array() else {
            return table;
        };
        for item in items {
            let Some(agent_id) = item.get("id").and_then(Value::as_str) else {
                continue;
            };
            let Some(perms) = item.get("tool_permissions").and_then(Value::as_object) else {
                continue;
            };
            let entry = table.agents.entry(agent_id.trim().to_string()).or_default();
            for (tool, value) in perms {
                // Неизвестный ключ не заносим вовсе: lookup вернёт deny.
                if !is_known_permission_key(tool) {
                    continue;
                }
                // Неизвестное значение фиксируем как Deny (спецификация: неизвестное — deny).
                let permission = value
                    .as_str()
                    .and_then(Permission::parse)
                    .unwrap_or(Permission::Deny);
                entry.insert(tool.trim().to_string(), permission);
            }
        }
        table
    }

    /// Итоговое право. Порядок: явная запись агента → право по умолчанию ключа.
    /// Наследования от других агентов нет; неизвестный ключ — Deny.
    pub fn permission(&self, agent_id: &str, tool: &str) -> Permission {
        let explicit = self
            .agents
            .get(agent_id)
            .and_then(|perms| perms.get(tool))
            .copied();
        explicit
            .or_else(|| default_permission(tool))
            .unwrap_or(Permission::Deny)
    }
}

/// Нормализация `tool_permissions` одного агента: остаются только известные
/// ключи (9 инструментов + `external_directory`) с валидными значениями;
/// по каждому ключу значение присутствует всегда (явное или по умолчанию).
pub fn normalize_tool_permissions(raw: Option<&Value>) -> Value {
    let mut out = serde_json::Map::new();
    let explicit = raw.and_then(Value::as_object);
    for spec in super::registry::all_specs().iter() {
        let value = explicit
            .and_then(|obj| obj.get(spec.name))
            .and_then(Value::as_str)
            .and_then(Permission::parse)
            .unwrap_or(spec.default_permission);
        out.insert(
            spec.name.to_string(),
            Value::String(value.as_str().to_string()),
        );
    }
    let ext_value = explicit
        .and_then(|obj| obj.get(EXTERNAL_DIRECTORY_PERMISSION))
        .and_then(Value::as_str)
        .and_then(Permission::parse)
        .unwrap_or(Permission::Deny);
    out.insert(
        EXTERNAL_DIRECTORY_PERMISSION.to_string(),
        Value::String(ext_value.as_str().to_string()),
    );
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_known_values() {
        assert_eq!(Permission::parse("allow"), Some(Permission::Allow));
        assert_eq!(Permission::parse(" ASK "), Some(Permission::Ask));
        assert_eq!(Permission::parse("deny"), Some(Permission::Deny));
    }

    #[test]
    fn parse_unknown_value_is_none() {
        assert_eq!(Permission::parse(""), None);
        assert_eq!(Permission::parse("yes"), None);
        assert_eq!(Permission::parse("Allow All"), None);
        assert_eq!(Permission::parse("true"), None);
    }

    #[test]
    fn defaults_for_fresh_table_follow_registry() {
        let table = PermissionTable::default();
        assert_eq!(table.permission("a1", "read_file"), Permission::Allow);
        assert_eq!(table.permission("a1", "create_file"), Permission::Ask);
        assert_eq!(table.permission("a1", "run_command"), Permission::Ask);
        assert_eq!(table.permission("a1", "task_plan"), Permission::Allow);
    }

    #[test]
    fn unknown_tool_is_deny_even_with_allow_elsewhere() {
        let table = PermissionTable::from_config(&json!([
            { "id": "a1", "tool_permissions": { "read_file": "allow" } }
        ]));
        assert_eq!(table.permission("a1", "read_file"), Permission::Allow);
        assert_eq!(table.permission("a1", "rm_rf_everything"), Permission::Deny);
        assert_eq!(table.permission("a1", "delete_all"), Permission::Deny);
    }

    #[test]
    fn unknown_value_maps_to_deny() {
        let table = PermissionTable::from_config(&json!([
            { "id": "a1", "tool_permissions": { "read_file": "ВСЁ МОЖНО" } }
        ]));
        assert_eq!(table.permission("a1", "read_file"), Permission::Deny);
    }

    #[test]
    fn no_inheritance_between_agents() {
        let table = PermissionTable::from_config(&json!([
            { "id": "a1", "tool_permissions": { "create_file": "allow" } },
            { "id": "a2", "tool_permissions": {} }
        ]));
        assert_eq!(table.permission("a1", "create_file"), Permission::Allow);
        // У a2 явной записи нет — действует умолчание инструмента, а не allow соседа.
        assert_eq!(table.permission("a2", "create_file"), Permission::Ask);
        // Неизвестный агент — тоже без наследования.
        assert_eq!(table.permission("ghost", "create_file"), Permission::Ask);
    }

    #[test]
    fn normalization_fills_all_tools_and_drops_unknown() {
        let normalized = normalize_tool_permissions(Some(&json!({
            "read_file": "allow",
            "not_a_tool": "allow",
            "create_file": "не знаю",
            "external_directory": "ask"
        })));
        let obj = normalized.as_object().unwrap();
        assert_eq!(obj.len(), super::super::registry::all_specs().len() + 1);
        assert_eq!(obj.get("read_file").and_then(Value::as_str), Some("allow"));
        assert!(obj.get("not_a_tool").is_none());
        assert_eq!(obj.get("create_file").and_then(Value::as_str), Some("ask"));
        assert_eq!(
            obj.get("external_directory").and_then(Value::as_str),
            Some("ask")
        );
    }

    #[test]
    fn normalization_without_value_uses_defaults() {
        let normalized = normalize_tool_permissions(None);
        let obj = normalized.as_object().unwrap();
        assert_eq!(obj.get("web_search").and_then(Value::as_str), Some("ask"));
        assert_eq!(obj.get("find_files").and_then(Value::as_str), Some("allow"));
        assert_eq!(
            obj.get("external_directory").and_then(Value::as_str),
            Some("deny")
        );
    }

    #[test]
    fn external_directory_defaults_to_deny_and_is_per_agent() {
        let table = PermissionTable::from_config(&json!([
            { "id": "a1", "tool_permissions": { "external_directory": "ask" } },
            { "id": "a2", "tool_permissions": { "external_directory": "bad" } },
            { "id": "a3", "tool_permissions": {} }
        ]));
        assert_eq!(
            table.permission("a1", EXTERNAL_DIRECTORY_PERMISSION),
            Permission::Ask
        );
        assert_eq!(
            table.permission("a2", EXTERNAL_DIRECTORY_PERMISSION),
            Permission::Deny
        );
        assert_eq!(
            table.permission("a3", EXTERNAL_DIRECTORY_PERMISSION),
            Permission::Deny
        );
        assert_eq!(
            table.permission("ghost", EXTERNAL_DIRECTORY_PERMISSION),
            Permission::Deny
        );
    }

    #[test]
    fn permission_combine_follows_strict_meet() {
        use Permission::{Allow, Ask, Deny};
        assert_eq!(Deny.combine(Deny), Deny);
        assert_eq!(Deny.combine(Ask), Deny);
        assert_eq!(Deny.combine(Allow), Deny);
        assert_eq!(Ask.combine(Deny), Deny);
        assert_eq!(Allow.combine(Deny), Deny);
        assert_eq!(Ask.combine(Ask), Ask);
        assert_eq!(Ask.combine(Allow), Ask);
        assert_eq!(Allow.combine(Ask), Ask);
        assert_eq!(Allow.combine(Allow), Allow);
    }
}
