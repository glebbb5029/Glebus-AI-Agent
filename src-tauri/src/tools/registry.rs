//! Реестр девяти инструментов агента: имя, JSON-схема аргументов, описание
//! действия для человека, границы и отдельное право по умолчанию.
//!
//! Реестр статический: добавление инструмента — правка этого файла, чтобы
//! схема, описание и умолчание не расходились между конвейером и настройками.

use super::permission::Permission;
use serde_json::{json, Value};
use std::sync::OnceLock;

pub struct ToolSpec {
    /// Имя, которое видит модель и которое хранится в `tool_permissions`.
    pub name: &'static str,
    /// Описание для человека: что именно сделает инструмент (диалог согласия, настройки).
    pub action: &'static str,
    /// Описание для модели в поле `tools`.
    pub description: &'static str,
    /// JSON-схема аргументов (передаётся провайдеру и служит для валидации).
    pub parameters: Value,
    /// Право по умолчанию, если агент не задал своё.
    pub default_permission: Permission,
    /// Кому уходят данные при исполнении (диалог согласия).
    pub data_recipient: &'static str,
}

fn build_specs() -> Vec<ToolSpec> {
    vec![
    ToolSpec {
        name: "read_file",
        action: "прочитать файл в корне агента",
        description: "Читает текстовый файл в рабочем корне агента; можно указать диапазон строк.",
        parameters: json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Путь внутри корня агента" },
                "offset_line": { "type": "integer", "minimum": 0, "description": "Начальная строка (0-based)" },
                "max_lines": { "type": "integer", "minimum": 1, "maximum": 400 }
            },
            "required": ["path"]
        }),
        default_permission: Permission::Allow,
        data_recipient: "модели (внутри текущего диалога)",
    },
    ToolSpec {
        name: "find_files",
        action: "найти файлы по имени в корне агента",
        description: "Ищет файлы по шаблону имени (поддерживаются * и ?) в рабочем корне агента.",
        parameters: json!({
            "type": "object",
            "properties": {
                "pattern": { "type": "string", "description": "Шаблон имени файла, например *.rs" },
                "root": { "type": "string", "description": "Подкаталог внутри корня агента" },
                "max_results": { "type": "integer", "minimum": 1, "maximum": 200 }
            },
            "required": ["pattern"]
        }),
        default_permission: Permission::Allow,
        data_recipient: "модели (внутри текущего диалога)",
    },
    ToolSpec {
        name: "search_code",
        action: "выполнить буквальный поиск текста в корне агента",
        description: "Буквальный (не регулярный) поиск строки по файлам корня агента; возвращает путь и номер строки.",
        parameters: json!({
            "type": "object",
            "properties": {
                "pattern": { "type": "string", "description": "Искомый текст" },
                "glob": { "type": "string", "description": "Фильтр имён файлов, например *.ts" },
                "root": { "type": "string", "description": "Подкаталог внутри корня агента" },
                "case_sensitive": { "type": "boolean" },
                "max_matches": { "type": "integer", "minimum": 1, "maximum": 50 }
            },
            "required": ["pattern"]
        }),
        default_permission: Permission::Allow,
        data_recipient: "модели (внутри текущего диалога)",
    },
    ToolSpec {
        name: "create_file",
        action: "создать новый файл в корне агента",
        description: "Создаёт новый файл. Существующий файл не перезаписывает — при его наличии возвращает ошибку.",
        parameters: json!({
            "type": "object",
            "properties": {
                "path": { "type": "string" },
                "content": { "type": "string", "description": "Полное содержимое нового файла" }
            },
            "required": ["path", "content"]
        }),
        default_permission: Permission::Ask,
        data_recipient: "файловой системе (запись в корень агента)",
    },
    ToolSpec {
        name: "edit_file",
        action: "заменить фрагмент в файле корня агента",
        description: "Правка файла однозначной заменой: old_string должен встречаться ровно один раз; подмена атомарная.",
        parameters: json!({
            "type": "object",
            "properties": {
                "path": { "type": "string" },
                "old_string": { "type": "string", "description": "Точный заменяемый фрагмент, ровно одно вхождение" },
                "new_string": { "type": "string" },
                "expected_version": {
                    "type": "object",
                    "description": "Ожидаемая версия файла из прошлого чтения (mtime_ms, size)",
                    "properties": {
                        "mtime_ms": { "type": "integer" },
                        "size": { "type": "integer" }
                    }
                }
            },
            "required": ["path", "old_string", "new_string"]
        }),
        default_permission: Permission::Ask,
        data_recipient: "файловой системе (запись в корень агента)",
    },
    ToolSpec {
        name: "run_command",
        action: "запустить команду из белого списка",
        description: "Запускает программу из белого списка пользователя (абсолютный путь + шаблон аргументов), без оболочки и скриптов.",
        parameters: json!({
            "type": "object",
            "properties": {
                "exe": { "type": "string", "description": "Абсолютный путь к исполняемому файлу" },
                "args": { "type": "array", "items": { "type": "string" } },
                "cwd": { "type": "string", "description": "Рабочий каталог внутри корня агента" },
                "timeout_sec": { "type": "integer", "minimum": 1, "maximum": 120 }
            },
            "required": ["exe", "args"]
        }),
        default_permission: Permission::Ask,
        data_recipient: "процессу; вывод возвращается модели",
    },
    ToolSpec {
        name: "web_search",
        action: "выполнить поиск в интернете",
        description: "Поиск в интернете. Если провайдер сам поддерживает поиск — используется его встроенный поиск; иначе результаты отдаёт Brave по ключу пользователя.",
        parameters: json!({
            "type": "object",
            "properties": {
                "query": { "type": "string" },
                "max_results": { "type": "integer", "minimum": 1, "maximum": 8 }
            },
            "required": ["query"]
        }),
        default_permission: Permission::Ask,
        data_recipient: "поисковому сервису (запрос уходит вовне)",
    },
    ToolSpec {
        name: "web_fetch",
        action: "прочитать страницу по готовой ссылке",
        description: "Скачивает одну публичную HTTPS-страницу без авторизации, cookies и редиректов и возвращает её текст (HTML разбирается без исполнения JS).",
        parameters: json!({
            "type": "object",
            "properties": {
                "url": { "type": "string" },
                "max_bytes": { "type": "integer", "minimum": 1, "maximum": 2000000 }
            },
            "required": ["url"]
        }),
        default_permission: Permission::Ask,
        data_recipient: "внешнему сайту (обычный HTTPS-запрос без авторизации)",
    },
    ToolSpec {
        name: "task_plan",
        action: "прочитать или изменить план задач текущего диалога",
        description: "Читает и меняет список задач (план) текущего диалога. Действия по тексту плана сами не запускаются.",
        parameters: json!({
            "type": "object",
            "properties": {
                "op": { "type": "string", "enum": ["read", "add", "set_status", "remove", "replace"] },
                "text": { "type": "string" },
                "status": { "type": "string", "enum": ["pending", "in_progress", "done"] },
                "index": { "type": "integer", "minimum": 0 },
                "items": {
                    "type": "array",
                    "description": "Полный список для op=replace",
                    "items": {
                        "type": "object",
                        "properties": {
                            "text": { "type": "string" },
                            "status": { "type": "string", "enum": ["pending", "in_progress", "done"] }
                        },
                        "required": ["text"]
                    }
                }
            },
            "required": ["op"]
        }),
        default_permission: Permission::Allow,
        data_recipient: "текущему диалогу (сохраняется в его данных)",
    },
]
}

static TOOL_SPECS: OnceLock<Vec<ToolSpec>> = OnceLock::new();

/// Полный список схем: JSON строится один раз при первом обращении.
pub fn all_specs() -> &'static [ToolSpec] {
    TOOL_SPECS.get_or_init(build_specs)
}

pub fn tool_spec(name: &str) -> Option<&'static ToolSpec> {
    all_specs().iter().find(|spec| spec.name == name)
}

pub(crate) fn tool_default_permission(name: &str) -> Option<Permission> {
    tool_spec(name).map(|spec| spec.default_permission)
}

/// Схемы в формате поля `tools` Chat Completions.
pub fn tools_payload() -> Vec<Value> {
    all_specs()
        .iter()
        .map(|spec| {
            json!({
                "type": "function",
                "function": {
                    "name": spec.name,
                    "description": spec.description,
                    "parameters": spec.parameters
                }
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::registry;

    #[test]
    fn registry_has_nine_unique_tools() {
        assert_eq!(registry::all_specs().len(), 9);
        let mut names: Vec<&str> = registry::all_specs().iter().map(|s| s.name).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), 9);
        for expected in [
            "read_file",
            "find_files",
            "search_code",
            "create_file",
            "edit_file",
            "run_command",
            "web_search",
            "web_fetch",
            "task_plan",
        ] {
            assert!(
                registry::tool_spec(expected).is_some(),
                "{expected} отсутствует в реестре"
            );
        }
    }

    #[test]
    fn defaults_match_specification() {
        for name in ["read_file", "find_files", "search_code", "task_plan"] {
            assert_eq!(
                registry::tool_default_permission(name),
                Some(Permission::Allow),
                "{name} должен быть allow"
            );
        }
        for name in [
            "create_file",
            "edit_file",
            "run_command",
            "web_search",
            "web_fetch",
        ] {
            assert_eq!(
                registry::tool_default_permission(name),
                Some(Permission::Ask),
                "{name} должен быть ask"
            );
        }
    }

    #[test]
    fn every_spec_has_schema_and_human_action() {
        for spec in registry::all_specs().iter() {
            assert!(
                spec.parameters.is_object(),
                "{}: схема не объект",
                spec.name
            );
            assert!(!spec.action.is_empty());
            assert!(!spec.description.is_empty());
            assert!(!spec.data_recipient.is_empty());
        }
    }

    #[test]
    fn tools_payload_matches_openai_shape() {
        let payload = registry::tools_payload();
        assert_eq!(payload.len(), 9);
        for tool in payload {
            assert_eq!(tool["type"], "function");
            assert!(tool["function"]["name"].is_string());
            assert!(tool["function"]["parameters"].is_object());
        }
    }
}
