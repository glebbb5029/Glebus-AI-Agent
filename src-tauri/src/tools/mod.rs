//! Инструментальный слой агента: реестр, права, согласие, исполнители и хост.
//!
//! Слой не зависит от Tauri: конвейер (`pipeline`) и исполнители общаются
//! с миром через трейт `ToolHost`. Продакшн-реализация (TauriHost) живёт
//! в lib.rs и читает config.json/chats.json; тестовые — в модуле тестов.

pub mod consent;
pub mod fs_boundary;
pub mod fs_tools;
pub mod permission;
pub mod pipeline;
pub mod registry;
pub mod run_command;
pub mod task_plan;
pub mod web_tools;

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use serde_json::{json, Value};

use consent::{ConsentRequest, ConsentStore};
use permission::Permission;
use run_command::AllowlistEntry;

/// Среда, в которой исполняются инструменты. Всё, что трогает приложение
/// (конфиг, диалоги, чаты), — через этот трейт; всё прочее — чистые функции.
pub trait ToolHost: Send + Sync {
    /// Право «агент × инструмент» из актуального конфига.
    fn permission(&self, agent_id: &str, tool: &str) -> Permission;
    /// Корень файловых операций, выбранный человеком для агента.
    fn tool_root(&self, agent_id: &str) -> Option<PathBuf>;
    /// Белый список команд.
    fn allowlist(&self) -> Vec<AllowlistEntry>;
    /// Ключ Brave из настроек (литерал или env:ИМЯ).
    fn brave_key(&self) -> Option<String>;
    /// Показать нативный диалог согласия; true — человек разрешил один раз.
    /// Реализация обязана при согласии записать grant в consent_store().
    fn request_consent(&self, request: &ConsentRequest) -> bool;
    /// Хранилище согласий: атомарное потребление из конвейера.
    fn consent_store(&self) -> &ConsentStore;
    /// Прочитать значение чата (для task_plan).
    fn load_chat(&self, chat_id: &str) -> Option<Value>;
    /// Сохранить план чата (точечная запись поля plan).
    fn save_chat_plan(&self, chat_id: &str, plan: &Value) -> Result<(), String>;
    /// Флаг отмены: «Стоп», скрытие, удаление чата или остановка агента.
    /// Держится живым до конца конвейера; исполнители проверяют его
    /// и завершают работу (процессы — целиком группой).
    fn cancel_flag(&self) -> std::sync::Arc<AtomicBool>;
    /// Защищённые каталоги (данные и установка) для файловых границ.
    fn protected_dirs(&self) -> fs_boundary::ProtectedDirs;
}

/// Контекст одного вызова инструмента.
pub struct ToolCallContext<'a> {
    pub host: &'a dyn ToolHost,
    pub agent_id: &'a str,
    pub chat_id: Option<&'a str>,
    /// Модель текущего диалога (для web_search: нативный поиск провайдера).
    pub model: &'a str,
}

/// Валидация аргументов против схемы реестра (типы и обязательные поля).
/// Глубокая проверка границ остаётся в исполнителях.
fn validate_args(spec: &registry::ToolSpec, args: &Value) -> Result<(), String> {
    let Some(object) = args.as_object() else {
        return Err("аргументы должны быть объектом".to_string());
    };
    let required = spec
        .parameters
        .get("required")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for field in required {
        let name = field.as_str().unwrap_or_default();
        if !object.contains_key(name) {
            return Err(format!("нет обязательного поля {name}"));
        }
    }
    let properties = spec
        .parameters
        .get("properties")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for (name, schema) in properties {
        let Some(value) = object.get(name.as_str()) else {
            continue;
        };
        let expected = schema.get("type").and_then(Value::as_str);
        let ok = match expected {
            Some("string") => value.is_string(),
            Some("boolean") => value.is_boolean(),
            Some("integer") => value.is_i64() || value.is_u64(),
            Some("array") => value.is_array(),
            Some("object") => value.is_object(),
            _ => true,
        };
        if !ok {
            return Err(format!("поле {name} не соответствует типу {expected:?}"));
        }
    }
    Ok(())
}

/// Короткое описание цели вызова для диалога согласия и журнала событий.
pub fn describe_target(tool: &str, args: &Value) -> String {
    match tool {
        "read_file" | "create_file" | "edit_file" | "find_files" | "search_code" => args
            .get("path")
            .or_else(|| args.get("pattern"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        "run_command" => {
            let exe = args.get("exe").and_then(Value::as_str).unwrap_or("");
            let argv: Vec<&str> = args
                .get("args")
                .and_then(Value::as_array)
                .map(|items| items.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            format!("{exe} {}", argv.join(" "))
        }
        "web_search" => args
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        "web_fetch" => args
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        "task_plan" => args
            .get("op")
            .and_then(Value::as_str)
            .map(|op| format!("op={op}"))
            .unwrap_or_default(),
        _ => String::new(),
    }
}

/// Исполнение одного валидированного вызова. Возвращает JSON-результат
/// для сообщения role:"tool" (ok:false — отказ или ошибка исполнения).
pub fn execute_tool(ctx: &ToolCallContext<'_>, tool: &str, args: &Value) -> Value {
    let Some(spec) = registry::tool_spec(tool) else {
        return json!({ "ok": false, "error": "unknown_tool" });
    };
    if let Err(error) = validate_args(spec, args) {
        return json!({ "ok": false, "error": format!("invalid_arguments: {error}") });
    }

    // Права проверяет Rust до исполнения; отказ — тоже результат для модели.
    match ctx.host.permission(ctx.agent_id, tool) {
        Permission::Deny => {
            return json!({ "ok": false, "error": "denied_by_permission" });
        }
        Permission::Ask => {
            let target = describe_target(tool, args);
            let args_json = serde_json::to_string(args).unwrap_or_default();
            let request = ConsentRequest {
                agent_id: ctx.agent_id.to_string(),
                tool: spec.name,
                action: spec.action.to_string(),
                target,
                data_recipient: spec.data_recipient.to_string(),
                fingerprint: consent::consent_fingerprint(ctx.agent_id, tool, &args_json),
            };
            let now = run_command::now_ms();
            // Согласие потребляется атомарно до исполнения; истёкшее или
            // не подтверждённое — ноль исполнений.
            let granted = ctx.host.request_consent(&request)
                && ctx.host.consent_store().consume(request.fingerprint, now);
            if !granted {
                return json!({ "ok": false, "error": "consent_denied_or_expired" });
            }
        }
        Permission::Allow => {}
    }

    if ctx
        .host
        .cancel_flag()
        .load(std::sync::atomic::Ordering::Relaxed)
    {
        return json!({ "ok": false, "error": "cancelled" });
    }

    let root: Option<PathBuf> = ctx.host.tool_root(ctx.agent_id);
    let result: Result<Value, String> = match tool {
        "read_file" => fs_tools::read_file(root.as_deref(), args),
        "find_files" => fs_tools::find_files(root.as_deref(), args),
        "search_code" => fs_tools::search_code(root.as_deref(), args),
        "create_file" => fs_tools::create_file(root.as_deref(), args),
        "edit_file" => fs_tools::edit_file(root.as_deref(), args),
        "run_command" => run_command::run(
            &ctx.host.allowlist(),
            root.as_deref(),
            &ctx.host.cancel_flag(),
            args,
        ),
        "web_search" => web_tools::web_search(ctx.host.brave_key().as_deref(), ctx.model, args),
        "web_fetch" => web_tools::web_fetch(args),
        "task_plan" => task_plan_op(ctx, args),
        _ => Err("unknown_tool".to_string()),
    };

    match result {
        Ok(mut value) => {
            if let Some(object) = value.as_object_mut() {
                object.entry("ok".to_string()).or_insert(json!(true));
            }
            value
        }
        Err(error) => json!({ "ok": false, "error": error }),
    }
}

fn task_plan_op(ctx: &ToolCallContext<'_>, args: &Value) -> Result<Value, String> {
    let chat_id = ctx
        .chat_id
        .ok_or_else(|| "plan_requires_chat: план доступен только в диалоге".to_string())?;
    let chat = ctx
        .host
        .load_chat(chat_id)
        .ok_or_else(|| "chat_not_found".to_string())?;
    let current = chat.get("plan").cloned().unwrap_or_else(|| json!([]));
    let updated = task_plan::apply_op(&current, args)?;
    ctx.host.save_chat_plan(chat_id, &updated)?;
    Ok(json!({ "plan": updated }))
}

/// Путь файла (для тестов и диагностики), отображаемый относительно корня.
pub fn display_relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .display()
        .to_string()
}

// Публичный модуль для интеграционных тестов (tests/): компилируется всегда.
pub mod test_support {
    //! Тестовый хост: всё в памяти, согласие управляется флажками.

    use super::*;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    pub struct TestHost {
        pub permissions: permission::PermissionTable,
        pub roots: HashMap<String, PathBuf>,
        pub allowlist: Vec<AllowlistEntry>,
        pub brave_key: Option<String>,
        pub consent_answer: Mutex<bool>,
        pub consent_calls: Mutex<usize>,
        pub store: ConsentStore,
        pub chats: Mutex<HashMap<String, Value>>,
        cancel: Arc<AtomicBool>,
        pub protected: fs_boundary::ProtectedDirs,
    }

    impl Default for TestHost {
        fn default() -> Self {
            TestHost {
                permissions: permission::PermissionTable::default(),
                roots: HashMap::new(),
                allowlist: Vec::new(),
                brave_key: None,
                consent_answer: Mutex::new(true),
                consent_calls: Mutex::new(0),
                store: ConsentStore::new(),
                chats: Mutex::new(HashMap::new()),
                cancel: Arc::new(AtomicBool::new(false)),
                protected: fs_boundary::ProtectedDirs::default(),
            }
        }
    }

    impl ToolHost for TestHost {
        fn permission(&self, agent_id: &str, tool: &str) -> Permission {
            self.permissions.permission(agent_id, tool)
        }
        fn tool_root(&self, agent_id: &str) -> Option<PathBuf> {
            self.roots.get(agent_id).cloned()
        }
        fn allowlist(&self) -> Vec<AllowlistEntry> {
            self.allowlist.clone()
        }
        fn brave_key(&self) -> Option<String> {
            self.brave_key.clone()
        }
        fn request_consent(&self, request: &ConsentRequest) -> bool {
            *self.consent_calls.lock().unwrap() += 1;
            let granted = *self.consent_answer.lock().unwrap();
            if granted {
                // Продакшн-семантика: принятие диалога записывает грант с TTL.
                self.store
                    .grant(request.fingerprint, 10_000, run_command::now_ms());
            }
            granted
        }
        fn consent_store(&self) -> &ConsentStore {
            &self.store
        }
        fn load_chat(&self, chat_id: &str) -> Option<Value> {
            self.chats.lock().unwrap().get(chat_id).cloned()
        }
        fn save_chat_plan(&self, chat_id: &str, plan: &Value) -> Result<(), String> {
            self.chats
                .lock()
                .unwrap()
                .entry(chat_id.to_string())
                .or_insert_with(|| json!({ "id": chat_id }))
                .as_object_mut()
                .unwrap()
                .insert("plan".to_string(), plan.clone());
            Ok(())
        }
        fn cancel_flag(&self) -> Arc<AtomicBool> {
            self.cancel.clone()
        }

        fn protected_dirs(&self) -> fs_boundary::ProtectedDirs {
            self.protected.clone()
        }
    }

    impl TestHost {
        pub fn set_cancelled(&self, value: bool) {
            self.cancel
                .store(value, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::AtomicU32;

    static SEQ: AtomicU32 = AtomicU32::new(0);

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "glebus-dispatch-{}-{}-{}",
            tag,
            std::process::id(),
            SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn unknown_tool_is_denied_without_execution() {
        let host = test_support::TestHost::default();
        let ctx = ToolCallContext {
            model: "gpt-4o-mini",
            host: &host,
            agent_id: "main",
            chat_id: None,
        };
        let result = execute_tool(&ctx, "not_a_tool", &json!({}));
        assert_eq!(result["ok"], false);
        assert_eq!(result["error"], "unknown_tool");
    }

    #[test]
    fn invalid_args_do_not_execute() {
        let host = test_support::TestHost::default();
        let ctx = ToolCallContext {
            model: "gpt-4o-mini",
            host: &host,
            agent_id: "main",
            chat_id: None,
        };
        // read_file без path — обязательное поле.
        let result = execute_tool(&ctx, "read_file", &json!({ "offset_line": 1 }));
        assert_eq!(result["ok"], false);
        assert!(result["error"]
            .as_str()
            .unwrap()
            .contains("invalid_arguments"));
        // Неверный тип поля.
        let result = execute_tool(&ctx, "read_file", &json!({ "path": 42 }));
        assert_eq!(result["ok"], false);
        assert!(result["error"]
            .as_str()
            .unwrap()
            .contains("invalid_arguments"));
    }

    #[test]
    fn deny_returns_failure_without_side_effects() {
        let mut host = test_support::TestHost::default();
        let root = temp_root("deny");
        host.roots.insert("main".to_string(), root.clone());
        // create_file по умолчанию ask — ставим deny явно.
        host.permissions = permission::PermissionTable::from_config(&json!([
            { "id": "main", "tool_permissions": { "create_file": "deny" } }
        ]));
        let ctx = ToolCallContext {
            model: "gpt-4o-mini",
            host: &host,
            agent_id: "main",
            chat_id: None,
        };
        let result = execute_tool(
            &ctx,
            "create_file",
            &json!({ "path": "x.txt", "content": "1" }),
        );
        assert_eq!(result["error"], "denied_by_permission");
        assert!(!root.join("x.txt").exists(), "файл при deny не создаётся");
        assert_eq!(
            *host.consent_calls.lock().unwrap(),
            0,
            "диалог согласия при deny не показывается"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ask_grants_once_and_executes() {
        let mut host = test_support::TestHost::default();
        let root = temp_root("ask");
        host.roots.insert("main".to_string(), root.clone());
        let ctx = ToolCallContext {
            model: "test-model",
            host: &host,
            agent_id: "main",
            chat_id: None,
        };
        let args = json!({ "path": "note.txt", "content": "привет" });
        let result = execute_tool(&ctx, "create_file", &args);
        assert_eq!(
            result["ok"], true,
            "согласие выдано → файл создан: {result}"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("note.txt")).unwrap(),
            "привет"
        );
        assert_eq!(*host.consent_calls.lock().unwrap(), 1);

        // Повтор — НОВЫЙ вызов: человек спрашивается заново, выдаётся новый грант,
        // исполнение происходит по другой цели (create_file не перезаписывает
        // существующий файл — это граница, а не согласие). Одноразовость — про то,
        // что старый грант нельзя потребить дважды (см. тесты consent.rs).
        let second = execute_tool(
            &ctx,
            "create_file",
            &json!({ "path": "note3.txt", "content": "3" }),
        );
        assert_eq!(second["ok"], true, "новое согласие → новый файл: {second}");
        assert_eq!(*host.consent_calls.lock().unwrap(), 2);

        // Отказ в новом диалоге — ноль исполнений.
        *host.consent_answer.lock().unwrap() = false;
        let third = execute_tool(
            &ctx,
            "create_file",
            &json!({ "path": "note2.txt", "content": "2" }),
        );
        assert_eq!(third["error"], "consent_denied_or_expired");
        assert!(!root.join("note2.txt").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ask_declined_executes_nothing() {
        let mut host = test_support::TestHost::default();
        let root = temp_root("ask-declined");
        host.roots.insert("main".to_string(), root.clone());
        *host.consent_answer.lock().unwrap() = false;
        let ctx = ToolCallContext {
            model: "test-model",
            host: &host,
            agent_id: "main",
            chat_id: None,
        };
        let result = execute_tool(
            &ctx,
            "create_file",
            &json!({ "path": "x.txt", "content": "1" }),
        );
        assert_eq!(result["error"], "consent_denied_or_expired");
        assert!(!root.join("x.txt").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn allow_runs_without_consent() {
        let mut host = test_support::TestHost::default();
        let root = temp_root("allow");
        host.roots.insert("main".to_string(), root.clone());
        let ctx = ToolCallContext {
            model: "gpt-4o-mini",
            host: &host,
            agent_id: "main",
            chat_id: None,
        };
        let result = execute_tool(&ctx, "read_file", &json!({ "path": "nothing.txt" }));
        // Файла нет, но диалога не было и это ошибка инструмента, а не согласия.
        assert_eq!(*host.consent_calls.lock().unwrap(), 0);
        assert!(result["error"].as_str().unwrap().contains("недоступен"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cancelled_host_blocks_execution() {
        let mut host = test_support::TestHost::default();
        let root = temp_root("cancelled");
        host.roots.insert("main".to_string(), root.clone());
        host.set_cancelled(true);
        let ctx = ToolCallContext {
            model: "gpt-4o-mini",
            host: &host,
            agent_id: "main",
            chat_id: None,
        };
        // allow-инструмент при отмене не исполняется.
        let result = execute_tool(&ctx, "read_file", &json!({ "path": "a.txt" }));
        assert_eq!(result["error"], "cancelled");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn task_plan_requires_chat() {
        let host = test_support::TestHost::default();
        let ctx = ToolCallContext {
            model: "gpt-4o-mini",
            host: &host,
            agent_id: "main",
            chat_id: None,
        };
        let result = execute_tool(&ctx, "task_plan", &json!({ "op": "read" }));
        assert!(result["error"]
            .as_str()
            .unwrap()
            .contains("plan_requires_chat"));
    }

    #[test]
    fn task_plan_roundtrip_through_host() {
        let host = test_support::TestHost::default();
        host.chats
            .lock()
            .unwrap()
            .insert("chat-1".to_string(), json!({ "id": "chat-1", "plan": [] }));
        let ctx = ToolCallContext {
            model: "gpt-4o-mini",
            host: &host,
            agent_id: "main",
            chat_id: Some("chat-1"),
        };
        let result = execute_tool(&ctx, "task_plan", &json!({ "op": "add", "text": "шаг 1" }));
        assert_eq!(result["ok"], true);
        let saved = host.load_chat("chat-1").unwrap();
        assert_eq!(saved["plan"][0]["text"], "шаг 1");
    }

    #[test]
    fn web_search_without_key_reports_not_configured() {
        let host = test_support::TestHost::default();
        let ctx = ToolCallContext {
            model: "gpt-4o-mini",
            host: &host,
            agent_id: "main",
            chat_id: None,
        };
        let result = execute_tool(&ctx, "web_search", &json!({ "query": "тест" }));
        assert_eq!(
            result["ok"], true,
            "not_configured — валидный результат для модели"
        );
        assert_eq!(result["status"], "not_configured");
    }

    #[test]
    fn native_search_model_returns_native_status() {
        let mut host = test_support::TestHost::default();
        host.brave_key = Some("ключ-есть".to_string());
        // Модель :online — встроенный поиск провайдера, ключ Brave не используется.
        let result = web_tools::web_search(
            host.brave_key().as_deref(),
            "openai/gpt-4o:online",
            &json!({ "query": "тест" }),
        )
        .unwrap();
        assert_eq!(result["status"], "native");
    }
}
