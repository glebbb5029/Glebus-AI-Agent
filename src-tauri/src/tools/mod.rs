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
    /// Корень файловых операций по умолчанию, выбранный человеком для агента.
    fn tool_root(&self, agent_id: &str) -> Option<PathBuf>;
    /// Эффективная рабочая папка: сначала папка текущего диалога (`chat.working_dir`),
    /// иначе папка агента по умолчанию (`agent.tool_root`).
    fn working_dir(&self, agent_id: &str, chat_id: Option<&str>) -> Option<PathBuf> {
        let _ = chat_id;
        self.tool_root(agent_id)
    }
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
    /// Живое уведомление интерфейса о действии агента (размышление, старт/завершение инструмента).
    fn on_activity(&self, _event: &Value) {}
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

/// Короткая английская метка инструмента для ленты действий в чате (как в OpenCode).
pub fn tool_display_label(tool: &str) -> &'static str {
    match tool {
        "read_file" => "Read",
        "find_files" => "Find",
        "search_code" => "Search",
        "create_file" => "Create",
        "edit_file" => "Edit",
        "run_command" => "Run",
        "web_search" => "Web Search",
        "web_fetch" => "Web Fetch",
        "task_plan" => "Plan",
        _ => "Tool",
    }
}

fn clip_str(text: &str, max_chars: usize) -> String {
    let mut out: String = text.chars().take(max_chars).collect();
    if text.chars().count() > max_chars {
        out.push_str("\n…[truncated]");
    }
    out
}

/// Формирует структурированное событие действия инструмента для ленты в чате
/// (с кратким итогом, выводом и diff-предпросмотром для правок, безопасно ограниченным по размеру).
pub fn build_tool_activity_event(
    call_id: &str,
    tool: &str,
    args: &Value,
    outcome: &Value,
    duration_ms: u64,
) -> Value {
    let ok = outcome.get("ok").and_then(Value::as_bool).unwrap_or(false);
    let err_str = outcome.get("error").and_then(Value::as_str).unwrap_or("");
    let status = if ok {
        "ok"
    } else if err_str == "cancelled" {
        "cancelled"
    } else if err_str.starts_with("denied_") || err_str == "consent_denied_or_expired" {
        "denied"
    } else {
        "error"
    };

    let mut summary = String::new();
    let mut output = String::new();
    let mut diff = Value::Null;

    if !ok {
        summary = clip_str(err_str, 140);
        output = clip_str(err_str, 2000);
    } else {
        match tool {
            "read_file" => {
                let content = outcome.get("content").and_then(Value::as_str).unwrap_or("");
                let total = outcome
                    .get("total_lines")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let shown = content.lines().count();
                summary = if total > shown as u64 {
                    format!("{shown} / {total} lines")
                } else {
                    format!("{total} lines")
                };
                output = clip_str(content, 2400);
            }
            "find_files" => {
                let matches = outcome
                    .get("matches")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                summary = format!("{} files", matches.len());
                let lines: Vec<String> = matches
                    .iter()
                    .take(40)
                    .filter_map(|m| m.get("path").and_then(Value::as_str).map(str::to_string))
                    .collect();
                output = clip_str(&lines.join("\n"), 2000);
            }
            "search_code" => {
                let matches = outcome
                    .get("matches")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                summary = format!("{} matches", matches.len());
                let lines: Vec<String> = matches
                    .iter()
                    .take(30)
                    .map(|m| {
                        format!(
                            "{}:{}: {}",
                            m.get("path").and_then(Value::as_str).unwrap_or(""),
                            m.get("line").and_then(Value::as_u64).unwrap_or(0),
                            m.get("snippet").and_then(Value::as_str).unwrap_or("")
                        )
                    })
                    .collect();
                output = clip_str(&lines.join("\n"), 2400);
            }
            "create_file" => {
                let bytes = outcome.get("bytes").and_then(Value::as_u64).unwrap_or(0);
                summary = format!("created ({bytes} B)");
                let content = args.get("content").and_then(Value::as_str).unwrap_or("");
                output = clip_str(content, 2000);
            }
            "edit_file" => {
                if let Some(d) = outcome.get("diff").filter(|v| v.is_object()) {
                    let added = d.get("added").and_then(Value::as_u64).unwrap_or(0);
                    let removed = d.get("removed").and_then(Value::as_u64).unwrap_or(0);
                    summary = format!("+{added} -{removed}");
                    diff = d.clone();
                } else {
                    let old_s = args.get("old_string").and_then(Value::as_str).unwrap_or("");
                    let new_s = args.get("new_string").and_then(Value::as_str).unwrap_or("");
                    summary = format!("+{} -{}", new_s.lines().count(), old_s.lines().count());
                    diff = json!({
                        "old": clip_str(old_s, 1400),
                        "new": clip_str(new_s, 1400)
                    });
                }
            }
            "run_command" => {
                let code = outcome
                    .get("exit_code")
                    .and_then(Value::as_i64)
                    .unwrap_or(-1);
                let timed_out = outcome
                    .get("timed_out")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                summary = if timed_out {
                    "timed out".to_string()
                } else {
                    format!("exit {code}")
                };
                let stdout = outcome.get("stdout").and_then(Value::as_str).unwrap_or("");
                let stderr = outcome.get("stderr").and_then(Value::as_str).unwrap_or("");
                let combined = match (stdout.trim().is_empty(), stderr.trim().is_empty()) {
                    (false, false) => format!("{stdout}\n--- stderr ---\n{stderr}"),
                    (false, true) => stdout.to_string(),
                    (true, false) => stderr.to_string(),
                    (true, true) => String::new(),
                };
                output = clip_str(&combined, 3000);
            }
            "web_search" => {
                let results = outcome
                    .get("results")
                    .and_then(Value::as_array)
                    .map(|a| a.len())
                    .unwrap_or(0);
                let st = outcome.get("status").and_then(Value::as_str).unwrap_or("");
                summary = if results > 0 {
                    format!("{results} results")
                } else if !st.is_empty() {
                    st.to_string()
                } else {
                    "done".to_string()
                };
            }
            "web_fetch" => {
                let text = outcome.get("text").and_then(Value::as_str).unwrap_or("");
                summary = format!("{} chars", text.chars().count());
                output = clip_str(text, 2000);
            }
            "task_plan" => {
                let count = outcome
                    .get("plan")
                    .and_then(Value::as_array)
                    .map(|a| a.len())
                    .unwrap_or(0);
                summary = format!("{count} items");
            }
            _ => {}
        }
    }

    json!({
        "kind": "tool",
        "callId": call_id,
        "tool": tool,
        "label": tool_display_label(tool),
        "status": status,
        "target": describe_target(tool, args),
        "durationMs": duration_ms,
        "summary": summary,
        "output": output,
        "diff": diff
    })
}

/// Короткое описание цели вызова для диалога согласия и журнала событий.
pub fn describe_target(tool: &str, args: &Value) -> String {
    match tool {
        "read_file" | "create_file" | "edit_file" => args
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        "find_files" | "search_code" => {
            let pattern = args.get("pattern").and_then(Value::as_str).unwrap_or("");
            let sub = args
                .get("root")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            match sub {
                Some(dir) => format!("{pattern} (в {dir})"),
                None => pattern.to_string(),
            }
        }
        "run_command" => {
            let exe = args.get("exe").and_then(Value::as_str).unwrap_or("");
            let argv: Vec<&str> = args
                .get("args")
                .and_then(Value::as_array)
                .map(|items| items.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            format!("{exe} {}", argv.join(" ")).trim().to_string()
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

enum CallScope {
    NonFs,
    InsideRoot,
    External(PathBuf),
}

fn classify_call_scope(
    ctx: &ToolCallContext<'_>,
    tool: &str,
    args: &Value,
    root: Option<&Path>,
    protected: &fs_boundary::ProtectedDirs,
) -> Result<CallScope, String> {
    match tool {
        "read_file" | "create_file" | "edit_file" => {
            let path = args
                .get("path")
                .and_then(Value::as_str)
                .ok_or_else(|| "не указан path".to_string())?;
            match fs_boundary::classify_target(root, path, false, protected)? {
                fs_boundary::PathScope::InsideRoot(_) => Ok(CallScope::InsideRoot),
                fs_boundary::PathScope::External(p) => Ok(CallScope::External(p)),
            }
        }
        "find_files" | "search_code" => {
            let sub = args
                .get("root")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            match sub {
                Some(dir) => match fs_boundary::classify_target(root, dir, true, protected)? {
                    fs_boundary::PathScope::InsideRoot(_) => Ok(CallScope::InsideRoot),
                    fs_boundary::PathScope::External(p) => Ok(CallScope::External(p)),
                },
                None => {
                    let root_path = root.ok_or_else(|| {
                        "root_not_configured: рабочая папка не выбрана — выберите её в чате или настройках"
                            .to_string()
                    })?;
                    let canon = root_path
                        .canonicalize()
                        .map_err(|e| format!("рабочая папка недоступна: {e}"))?;
                    if !canon.is_dir() {
                        return Err("рабочая папка не является каталогом".to_string());
                    }
                    if fs_boundary::is_protected_path(&canon, protected) {
                        return Err("каталог данных и каталог установки вне доступа".to_string());
                    }
                    Ok(CallScope::InsideRoot)
                }
            }
        }
        "run_command" => {
            let entries = ctx.host.allowlist();
            match run_command::inspect_command_scope(&entries, root, protected, args)? {
                fs_boundary::PathScope::InsideRoot(_) => Ok(CallScope::InsideRoot),
                fs_boundary::PathScope::External(p) => Ok(CallScope::External(p)),
            }
        }
        _ => Ok(CallScope::NonFs),
    }
}

/// Исполнение одного валидированного вызова. Возвращает JSON-результат
/// для сообщения role:"tool" (ok:false — отказ или ошибка исполнения).
///
/// Порядок проверки (без двойных диалогов и без обходов):
/// 1) Схема аргументов.
/// 2) Собственное право инструмента: `deny` сразу блокирует без обращения к ФС.
/// 3) Проверка отмены.
/// 4) Определение области цели (`InsideRoot` / `External`) и статических границ.
/// 5) Для `External`: пересечение `tool_perm.combine(external_directory)`.
///    При `external_directory == deny` — мгновенный отказ `denied_by_external_directory`.
/// 6) При итоговом `ask` — ровно один диалог согласия (с явной пометкой внешней папки).
/// 7) Исполнение с `allow_external` и `protected_dirs`.
pub fn execute_tool(ctx: &ToolCallContext<'_>, tool: &str, args: &Value) -> Value {
    let Some(spec) = registry::tool_spec(tool) else {
        return json!({ "ok": false, "error": "unknown_tool" });
    };
    if let Err(error) = validate_args(spec, args) {
        return json!({ "ok": false, "error": format!("invalid_arguments: {error}") });
    }

    // 1. Собственное право инструмента: явный `deny` всегда побеждает сразу.
    let tool_perm = ctx.host.permission(ctx.agent_id, tool);
    if tool_perm == Permission::Deny {
        return json!({ "ok": false, "error": "denied_by_permission" });
    }

    if ctx
        .host
        .cancel_flag()
        .load(std::sync::atomic::Ordering::Relaxed)
    {
        return json!({ "ok": false, "error": "cancelled" });
    }

    // 2. Определяем рабочую папку и область цели до показа диалога согласия.
    let root: Option<PathBuf> = ctx.host.working_dir(ctx.agent_id, ctx.chat_id);
    let protected = ctx.host.protected_dirs();
    let scope = match classify_call_scope(ctx, tool, args, root.as_deref(), &protected) {
        Ok(scope) => scope,
        Err(error) => return json!({ "ok": false, "error": error }),
    };

    // 3. Связываем право инструмента с политикой `external_directory`.
    let (effective_perm, external_path, ext_perm_opt) = match &scope {
        CallScope::External(ext_path) => {
            let ext_perm = ctx
                .host
                .permission(ctx.agent_id, permission::EXTERNAL_DIRECTORY_PERMISSION);
            if ext_perm == Permission::Deny {
                let message = if root.is_none() {
                    format!(
                        "denied_by_external_directory: рабочая папка не выбрана, а доступ вне рабочей папки запрещён ({})",
                        ext_path.display()
                    )
                } else {
                    format!(
                        "denied_by_external_directory: путь «{}» вне рабочей папки агента",
                        ext_path.display()
                    )
                };
                return json!({ "ok": false, "error": message });
            }
            (
                tool_perm.combine(ext_perm),
                Some(ext_path.as_path()),
                Some(ext_perm),
            )
        }
        CallScope::InsideRoot | CallScope::NonFs => (tool_perm, None, None),
    };

    // 4. При итоговом `ask` показываем одну inline-карточку согласия прямо в чате.
    if effective_perm == Permission::Ask {
        let base_target = describe_target(tool, args);
        let root_str = root.as_deref().map(|r| r.display().to_string());
        let (action, target) = if let Some(ext) = external_path {
            let action = format!("{} [ВНЕ РАБОЧЕЙ ПАПКИ — external_directory]", spec.action);
            let target = if tool == "run_command" {
                format!("{base_target}\n{}", ext.display())
            } else {
                ext.display().to_string()
            };
            (action, target)
        } else {
            (spec.action.to_string(), base_target)
        };
        let mut always_keys: Vec<String> = Vec::new();
        if tool_perm == Permission::Ask {
            always_keys.push(spec.name.to_string());
        }
        if ext_perm_opt == Some(Permission::Ask) {
            always_keys.push(permission::EXTERNAL_DIRECTORY_PERMISSION.to_string());
        }
        let root_key = root_str.as_deref().unwrap_or("");
        let args_json = serde_json::to_string(args).unwrap_or_default();
        let fp_payload = format!(
            "root={root_key}|ext={}|args={args_json}",
            external_path.is_some()
        );
        let request = ConsentRequest {
            agent_id: ctx.agent_id.to_string(),
            tool: spec.name,
            action,
            target,
            data_recipient: spec.data_recipient.to_string(),
            is_external: external_path.is_some(),
            working_dir: root_str,
            always_keys,
            fingerprint: consent::consent_fingerprint(ctx.agent_id, tool, &fp_payload),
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

    if ctx
        .host
        .cancel_flag()
        .load(std::sync::atomic::Ordering::Relaxed)
    {
        return json!({ "ok": false, "error": "cancelled" });
    }

    let allow_external = external_path.is_some();
    let result: Result<Value, String> = match tool {
        "read_file" => {
            fs_tools::read_file_with_policy(root.as_deref(), args, allow_external, &protected)
        }
        "find_files" => {
            fs_tools::find_files_with_policy(root.as_deref(), args, allow_external, &protected)
        }
        "search_code" => {
            fs_tools::search_code_with_policy(root.as_deref(), args, allow_external, &protected)
        }
        "create_file" => {
            fs_tools::create_file_with_policy(root.as_deref(), args, allow_external, &protected)
        }
        "edit_file" => {
            fs_tools::edit_file_with_policy(root.as_deref(), args, allow_external, &protected)
        }
        "run_command" => run_command::run_with_policy(
            &ctx.host.allowlist(),
            root.as_deref(),
            allow_external,
            &protected,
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
        pub chat_roots: HashMap<String, PathBuf>,
        pub allowlist: Vec<AllowlistEntry>,
        pub brave_key: Option<String>,
        pub consent_answer: Mutex<bool>,
        pub consent_calls: Mutex<usize>,
        pub last_consent: Mutex<Option<ConsentRequest>>,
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
                chat_roots: HashMap::new(),
                allowlist: Vec::new(),
                brave_key: None,
                consent_answer: Mutex::new(true),
                consent_calls: Mutex::new(0),
                last_consent: Mutex::new(None),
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
        fn working_dir(&self, agent_id: &str, chat_id: Option<&str>) -> Option<PathBuf> {
            if let Some(cid) = chat_id {
                if let Some(dir) = self.chat_roots.get(cid) {
                    return Some(dir.clone());
                }
            }
            self.tool_root(agent_id)
        }
        fn allowlist(&self) -> Vec<AllowlistEntry> {
            self.allowlist.clone()
        }
        fn brave_key(&self) -> Option<String> {
            self.brave_key.clone()
        }
        fn request_consent(&self, request: &ConsentRequest) -> bool {
            *self.consent_calls.lock().unwrap() += 1;
            *self.last_consent.lock().unwrap() = Some(request.clone());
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

    #[test]
    fn external_directory_deny_blocks_outside_without_consent_even_for_allow_and_ask_tools() {
        let mut host = test_support::TestHost::default();
        let root = temp_root("ext-deny-root");
        let outside = temp_root("ext-deny-outside");
        std::fs::write(outside.join("secret_note.txt"), "вне папки").unwrap();
        host.roots.insert("main".to_string(), root.clone());
        // По умолчанию external_directory == deny, read_file == allow, create_file == ask.
        let ctx = ToolCallContext {
            model: "test-model",
            host: &host,
            agent_id: "main",
            chat_id: None,
        };
        let r1 = execute_tool(
            &ctx,
            "read_file",
            &json!({ "path": outside.join("secret_note.txt").to_str().unwrap() }),
        );
        assert!(
            r1["error"]
                .as_str()
                .unwrap()
                .starts_with("denied_by_external_directory"),
            "получено: {r1}"
        );
        // create_file (ask) вне папки при external_directory=deny тоже НЕ показывает диалог!
        let r2 = execute_tool(
            &ctx,
            "create_file",
            &json!({ "path": outside.join("new.txt").to_str().unwrap(), "content": "x" }),
        );
        assert!(
            r2["error"]
                .as_str()
                .unwrap()
                .starts_with("denied_by_external_directory"),
            "получено: {r2}"
        );
        assert!(!outside.join("new.txt").exists());
        assert_eq!(
            *host.consent_calls.lock().unwrap(),
            0,
            "при external_directory=deny диалог согласия не показывается"
        );
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn external_directory_ask_combines_into_single_dialog_for_ask_and_allow_tools() {
        let mut host = test_support::TestHost::default();
        let root = temp_root("ext-ask-root");
        let outside = temp_root("ext-ask-outside");
        std::fs::write(outside.join("info.txt"), "внешний файл").unwrap();
        host.roots.insert("main".to_string(), root.clone());
        host.permissions = permission::PermissionTable::from_config(&json!([
            {
                "id": "main",
                "tool_permissions": {
                    "read_file": "allow",
                    "create_file": "ask",
                    "edit_file": "deny",
                    "external_directory": "ask"
                }
            }
        ]));
        let ctx = ToolCallContext {
            model: "test-model",
            host: &host,
            agent_id: "main",
            chat_id: None,
        };

        // 1) read_file (allow) + external_directory (ask) → 1 диалог с пометкой внешней папки.
        let r_read = execute_tool(
            &ctx,
            "read_file",
            &json!({ "path": outside.join("info.txt").to_str().unwrap() }),
        );
        assert_eq!(r_read["ok"], true, "read_file: {r_read}");
        assert_eq!(r_read["content"], "внешний файл");
        assert_eq!(*host.consent_calls.lock().unwrap(), 1);
        let last = host.last_consent.lock().unwrap().clone().unwrap();
        assert!(last.action.contains("ВНЕ РАБОЧЕЙ ПАПКИ"));

        // 2) create_file (ask) + external_directory (ask) → ровно ОДИН объединённый диалог!
        let r_create = execute_tool(
            &ctx,
            "create_file",
            &json!({ "path": outside.join("created.txt").to_str().unwrap(), "content": "ok" }),
        );
        assert_eq!(r_create["ok"], true, "create_file: {r_create}");
        assert_eq!(
            *host.consent_calls.lock().unwrap(),
            2,
            "ask + ask должен дать ровно один диалог, не два"
        );
        assert_eq!(
            std::fs::read_to_string(outside.join("created.txt")).unwrap(),
            "ok"
        );

        // 3) edit_file (deny) + external_directory (ask) → deny без диалога!
        let r_edit = execute_tool(
            &ctx,
            "edit_file",
            &json!({
                "path": outside.join("info.txt").to_str().unwrap(),
                "old_string": "внешний",
                "new_string": "новый"
            }),
        );
        assert_eq!(r_edit["error"], "denied_by_permission");
        assert_eq!(*host.consent_calls.lock().unwrap(), 2);

        // 4) Отказ пользователя в диалоге external_directory=ask → ноль исполнения.
        *host.consent_answer.lock().unwrap() = false;
        let r_declined = execute_tool(
            &ctx,
            "read_file",
            &json!({ "path": outside.join("info.txt").to_str().unwrap() }),
        );
        assert_eq!(r_declined["error"], "consent_denied_or_expired");

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn external_directory_allow_still_respects_tool_ask_tool_deny_and_protected_dirs() {
        let mut host = test_support::TestHost::default();
        let root = temp_root("ext-allow-root");
        let outside = temp_root("ext-allow-outside");
        let data_dir = temp_root("ext-allow-data");
        std::fs::write(outside.join("ok.txt"), "данные").unwrap();
        std::fs::write(outside.join(".env"), "API_KEY=secret").unwrap();
        std::fs::write(data_dir.join("config.json"), "{}").unwrap();

        host.roots.insert("main".to_string(), root.clone());
        host.protected.data_dir = Some(data_dir.clone());
        host.permissions = permission::PermissionTable::from_config(&json!([
            {
                "id": "main",
                "tool_permissions": {
                    "read_file": "allow",
                    "create_file": "ask",
                    "edit_file": "deny",
                    "external_directory": "allow"
                }
            }
        ]));
        let ctx = ToolCallContext {
            model: "test-model",
            host: &host,
            agent_id: "main",
            chat_id: None,
        };

        // allow + allow → без диалога.
        let r_read = execute_tool(
            &ctx,
            "read_file",
            &json!({ "path": outside.join("ok.txt").to_str().unwrap() }),
        );
        assert_eq!(r_read["ok"], true, "{r_read}");
        assert_eq!(*host.consent_calls.lock().unwrap(), 0);

        // ask + allow → всё равно спрашивает!
        let r_create = execute_tool(
            &ctx,
            "create_file",
            &json!({ "path": outside.join("c.txt").to_str().unwrap(), "content": "1" }),
        );
        assert_eq!(r_create["ok"], true);
        assert_eq!(*host.consent_calls.lock().unwrap(), 1);

        // deny + allow → всё равно запрещён!
        let r_edit = execute_tool(
            &ctx,
            "edit_file",
            &json!({
                "path": outside.join("ok.txt").to_str().unwrap(),
                "old_string": "данные",
                "new_string": "x"
            }),
        );
        assert_eq!(r_edit["error"], "denied_by_permission");

        // Секрет и защищённая папка Data запрещены даже при allow + allow!
        let r_env = execute_tool(
            &ctx,
            "read_file",
            &json!({ "path": outside.join(".env").to_str().unwrap() }),
        );
        assert_eq!(r_env["ok"], false);
        let r_data = execute_tool(
            &ctx,
            "read_file",
            &json!({ "path": data_dir.join("config.json").to_str().unwrap() }),
        );
        assert_eq!(r_data["ok"], false);

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn chat_working_dir_overrides_agent_default_root() {
        let mut host = test_support::TestHost::default();
        let agent_root = temp_root("wd-agent");
        let chat_root = temp_root("wd-chat");
        std::fs::write(agent_root.join("agent.txt"), "из папки агента").unwrap();
        std::fs::write(chat_root.join("chat.txt"), "из папки чата").unwrap();
        host.roots.insert("main".to_string(), agent_root.clone());
        host.chat_roots
            .insert("chat-special".to_string(), chat_root.clone());

        // В диалоге с переопределённой папкой видна только chat_root.
        let ctx_chat = ToolCallContext {
            model: "test-model",
            host: &host,
            agent_id: "main",
            chat_id: Some("chat-special"),
        };
        assert_eq!(
            execute_tool(&ctx_chat, "read_file", &json!({ "path": "chat.txt" }))["content"],
            "из папки чата"
        );
        // Путь к папке агента из этого чата — внешний (external_directory=deny)!
        let cross = execute_tool(
            &ctx_chat,
            "read_file",
            &json!({ "path": agent_root.join("agent.txt").to_str().unwrap() }),
        );
        assert!(cross["error"]
            .as_str()
            .unwrap()
            .starts_with("denied_by_external_directory"));

        // В другом диалоге без переопределения работает папка агента по умолчанию.
        let ctx_default = ToolCallContext {
            model: "test-model",
            host: &host,
            agent_id: "main",
            chat_id: Some("chat-other"),
        };
        assert_eq!(
            execute_tool(&ctx_default, "read_file", &json!({ "path": "agent.txt" }))["content"],
            "из папки агента"
        );

        let _ = std::fs::remove_dir_all(&agent_root);
        let _ = std::fs::remove_dir_all(&chat_root);
    }

    #[test]
    #[cfg(unix)]
    fn run_command_and_search_respect_external_directory_policy() {
        let mut host = test_support::TestHost::default();
        let root = temp_root("cmd-ext-root");
        let outside = temp_root("cmd-ext-outside");
        std::fs::write(root.join("ok.txt"), "needle inside").unwrap();
        std::fs::write(root.join(".env"), "needle secret").unwrap();
        std::fs::write(outside.join("ext.txt"), "needle outside").unwrap();

        host.roots.insert("main".to_string(), root.clone());
        host.allowlist = vec![AllowlistEntry {
            exe: "/bin/echo".to_string(),
            args: vec!["*".to_string()],
        }];
        host.permissions = permission::PermissionTable::from_config(&json!([
            {
                "id": "main",
                "tool_permissions": {
                    "run_command": "allow",
                    "search_code": "allow",
                    "find_files": "allow",
                    "external_directory": "deny"
                }
            }
        ]));
        let ctx = ToolCallContext {
            model: "test-model",
            host: &host,
            agent_id: "main",
            chat_id: None,
        };

        // search_code внутри root пропускает .env (секрет) и находит только ok.txt.
        let s_in = execute_tool(&ctx, "search_code", &json!({ "pattern": "needle" }));
        assert_eq!(s_in["ok"], true);
        let found: Vec<&str> = s_in["matches"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|m| m["path"].as_str())
            .collect();
        assert_eq!(found, vec!["ok.txt"]);

        // find_files с root вне рабочей папки при external_directory=deny → отказ.
        let f_out = execute_tool(
            &ctx,
            "find_files",
            &json!({ "pattern": "*.txt", "root": outside.to_str().unwrap() }),
        );
        assert!(f_out["error"]
            .as_str()
            .unwrap()
            .starts_with("denied_by_external_directory"));

        // run_command с внешним cwd или внешним путём в args → отказ при deny.
        let cmd_cwd = execute_tool(
            &ctx,
            "run_command",
            &json!({ "exe": "/bin/echo", "args": ["hi"], "cwd": outside.to_str().unwrap() }),
        );
        assert!(cmd_cwd["error"]
            .as_str()
            .unwrap()
            .starts_with("denied_by_external_directory"));
        let cmd_arg = execute_tool(
            &ctx,
            "run_command",
            &json!({ "exe": "/bin/echo", "args": [outside.join("ext.txt").to_str().unwrap()] }),
        );
        assert!(cmd_arg["error"]
            .as_str()
            .unwrap()
            .starts_with("denied_by_external_directory"));
        // Обычный запуск внутри рабочей папки проходит.
        let cmd_ok = execute_tool(
            &ctx,
            "run_command",
            &json!({ "exe": "/bin/echo", "args": ["v1.4..HEAD"] }),
        );
        assert_eq!(cmd_ok["ok"], true, "{cmd_ok}");

        // Переключаем external_directory на ask → внешний cwd и внешний find_files проходят с согласием.
        host.permissions = permission::PermissionTable::from_config(&json!([
            {
                "id": "main",
                "tool_permissions": {
                    "run_command": "allow",
                    "find_files": "allow",
                    "external_directory": "ask"
                }
            }
        ]));
        let ctx_ask = ToolCallContext {
            model: "test-model",
            host: &host,
            agent_id: "main",
            chat_id: None,
        };
        let cmd_ext_ok = execute_tool(
            &ctx_ask,
            "run_command",
            &json!({ "exe": "/bin/echo", "args": ["hi"], "cwd": outside.to_str().unwrap() }),
        );
        assert_eq!(cmd_ext_ok["ok"], true, "{cmd_ext_ok}");
        assert_eq!(*host.consent_calls.lock().unwrap(), 1);
        let f_ext_ok = execute_tool(
            &ctx_ask,
            "find_files",
            &json!({ "pattern": "*.txt", "root": outside.to_str().unwrap() }),
        );
        assert_eq!(f_ext_ok["ok"], true, "{f_ext_ok}");
        assert_eq!(f_ext_ok["matches"].as_array().unwrap().len(), 1);
        assert_eq!(*host.consent_calls.lock().unwrap(), 2);

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
    }
}
