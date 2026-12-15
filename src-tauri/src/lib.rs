use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc, Arc, Mutex,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    webview::WebviewWindowBuilder,
    AppHandle, Emitter, LogicalSize, Manager, PhysicalPosition, PhysicalSize, WebviewWindow,
    WindowEvent,
};

pub mod tools;

use tools::consent::{ConsentRequest, ConsentStore};
use tools::fs_boundary::ProtectedDirs;
use tools::permission::{normalize_tool_permissions, Permission, PermissionTable};
use tools::pipeline::{LoopLimits, ProviderConfig};
use tools::run_command::AllowlistEntry;
use tools::ToolHost;

mod overlay_mask;

// ---------------------------------------------------------------------------
// Системное состояние (секреты живут только в памяти)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConsentDecision {
    Deny,
    AllowOnce,
    AllowAlways,
}

struct PendingConsent {
    sender: mpsc::Sender<ConsentDecision>,
}

#[derive(Default)]
struct AppState {
    /// API-ключ, введённый вручную в Хабе. Никогда не пишется в config.json.
    session_key: Mutex<String>,
    /// Живые инстансы персонажей: instanceId -> runtime-состояние.
    instances: Mutex<HashMap<String, InstanceState>>,
    /// Кэш config.json: ключ = (mtime unix-nanos, размер файла). Избавляет от повторного
    /// чтения/парсинга/нормализации на каждый чих (position_chat_for дёргался на каждый Moved).
    config_cache: Mutex<Option<((u64, u64), Value)>>,
    /// Кэш chats.json тем же ключом: save_chat/list_chats больше не перечитывают файл целиком.
    #[allow(clippy::type_complexity)]
    chats_cache: Mutex<Option<((u64, u64), Vec<Value>)>>,
    /// Активные выполнения конвейера инструментов: ключ «inst:{id}»/«chat:{id}» → флаг отмены.
    /// Скрытие, удаление чата, «Стоп» или остановка агента выставляют флаг — конвейер
    /// и его дочерние процессы останавливаются.
    active_runs: Mutex<HashMap<String, Arc<AtomicBool>>>,
    /// Активные inline-запросы разрешений прямо в чате: request_id -> канал ответа.
    pending_consents: Mutex<HashMap<String, PendingConsent>>,
    consent_seq: AtomicU64,
}

#[derive(Default)]
struct InstanceState {
    /// Визуальная макушка спрайта (физические px от верха окна оверлея).
    sprite_top: Option<f64>,
    /// Единая маска попадания: повёрнутый силуэт спрайта, физические px окна.
    /// По ней WM_NCHITTEST и фоновый watcher решают, пропускать ли клики
    /// сквозь окно дальше или оставить окно активным. Та же геометрия задаёт
    /// оконный регион (отрисовку) — см. prepare_mask_update.
    #[allow(clippy::type_complexity)]
    mask: Option<Arc<Vec<(i32, i32, i32, i32)>>>,
    /// Силуэт спрайта (замер альфы от оверлея) и счётчик его версий.
    silhouette: Option<Arc<overlay_mask::Silhouette>>,
    silhouette_version: u64,
    /// Угол спрайта (градусы) — присылается оверлеем на каждом кадре движения.
    angle: f64,
    /// Метрики окна оверлея (logical px) — заполняет apply_geometry_for.
    mask_metrics: Option<MaskMetrics>,
    metrics_version: u64,
    /// Ключ кэша маски: пересборка только при изменении одной из компонент.
    mask_key: Option<overlay_mask::MaskKey>,
    /// HWND окна оверлея (как isize) — кэшируется в момент создания окна (main thread),
    /// чтобы фоновый поток не делал вызовов Tauri API (is_visible/outer_position/hwnd),
    /// которые ходят в main thread и могут deadlock'нуть со стартом приложения.
    hwnd: Option<isize>,
    /// Позиция окна оверлея в физических px (левый верхний угол) — обновляется из apply_geometry
    /// и из оверлея при перетаскивании/полёте (set_hitbox_metrics).
    win_x: i32,
    win_y: i32,
    /// Агент сейчас удерживается (перетаскивание): hit-test не должен разрывать захват.
    held: bool,
    /// Прямоугольники текущего оконного региона (SetWindowRgn) в физических px окна.
    /// Служит ключом дедупликации: регион пересоздаётся только при реальном изменении.
    region_rects: Vec<(i32, i32, i32, i32)>,
    /// Целевая позиция окна чата (физические px) для плавного уклонения от агента в углах.
    chat_target: Option<(i32, i32)>,
    /// Текущая сглаженная позиция окна чата (физические px).
    chat_current: Option<(f64, f64)>,
    /// Запущен ли уже плавный поток доводки чата к `chat_target`.
    chat_animating: bool,
}

/// Метрики окна оверлея в logical px, нужные для расчёта маски.
#[derive(Clone, Copy)]
struct MaskMetrics {
    size: f64,
    side: f64,
    top: f64,
    scale: f64,
    win_w: f64,
    win_h: f64,
}

impl MaskMetrics {
    /// Центр вращения спрайта — CSS transform-origin 50% 15% рамки size×size.
    fn pivot(&self) -> (f64, f64) {
        (self.side + self.size / 2.0, self.top + self.size * 0.15)
    }
}

// ---------------------------------------------------------------------------
// Конфигурация
// ---------------------------------------------------------------------------

fn default_config() -> Value {
    json!({
        "language": "en",
        "api": {
            "base_url": "https://api.openai.com/v1",
            "api_key": "",
            "model": "gpt-4o-mini",
            "saved_models": ["gpt-4o-mini", "gpt-4o", "gpt-4.1-mini", "deepseek-chat"],
            "reasoning_effort": "off",
            "supported_efforts": ["low", "medium", "high"],
            "context_window": 128000,
            "input_price_per_1m": 0.15,
            "output_price_per_1m": 0.60
        },
        "character": {
            "images": {
                "idle": "",
                "thinking": "",
                "happy": "",
                "angry": ""
            },
            "emotions": [
                { "id": "idle", "name": "Обычный" },
                { "id": "thinking", "name": "Думает" },
                { "id": "happy", "name": "Радуется" },
                { "id": "angry", "name": "Злится" }
            ],
            "size": 160,
            "pos_x": null,
            "pos_y": null,
            "background": {
                "mode": "auto",
                "key_color": "#FFFFFF",
                "tolerance": 24,
                "edge_band": 30
            }
        },
        "persona": {
            "system_prompt": "You are Glebus, a friendly and witty desktop AI assistant. Be concise, clear, and helpful. Use Markdown for structure and code blocks."
        },
        "appearance": {
            "preset": "metal",
            "accent": "#9BCBFF",
            "bg": "#10141B",
            "panel": "#202731",
            "chat_bg": "#202731",
            "chat_user": "#34577C",
            "chat_assistant": "#293341",
            "text": "#F1F6FF",
            "chat_pos": "top",
            "thought_pos": "top",
            "chat_width": 404,
            "chat_height": 516,
            "font_size": 14,
            "radius": 16
        },
        "agents": [],
        "command_allowlist": [],
        "search": {
            "brave_key": ""
        },
        "session": {
            "input_tokens": 0,
            "output_tokens": 0,
            "cost": 0.0
        }
    })
}

// Only the installed copy uses the managed directory. Development builds keep AppData.
fn install_root() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let exe = std::env::current_exe().ok()?;
        let path = exe.to_str()?.trim_start_matches(r"\\?\");
        if path.eq_ignore_ascii_case(r"C:\Glebus\AI-Agent\GlebusAIAgent.exe") {
            return Some(PathBuf::from(r"C:\Glebus\AI-Agent"));
        }
    }
    None
}

#[tauri::command]
fn open_data_dir(app: AppHandle) -> Result<(), String> {
    let dir = app_data_dir(&app);
    fs::create_dir_all(&dir)
        .map_err(|error| format!("Не удалось создать папку данных: {error}"))?;
    #[cfg(windows)]
    {
        // Приложение не должно стартовать через explorer: передаём путь отдельным аргументом.
        std::process::Command::new("explorer")
            .arg(&dir)
            .spawn()
            .map_err(|error| format!("Не удалось открыть проводник: {error}"))?;
        return Ok(());
    }
    #[cfg(not(windows))]
    {
        Err("Открытие папки доступно только в Windows.".into())
    }
}

#[tauri::command]
fn uninstall_app(app: AppHandle, window: WebviewWindow, remove_data: bool) -> Result<(), String> {
    if window.label() != "hub" {
        return Err("Откройте настройки в главном окне.".into());
    }
    let root = install_root().ok_or("Для этой копии приложения мастер удаления недоступен.")?;
    let helper = root.join("Uninstall.exe");
    if !helper.is_file() || !root.join("Data").join(".glebus").is_file() {
        return Err("Мастер удаления не найден. Повторите установку через GlebusSetup.exe.".into());
    }
    std::process::Command::new(helper)
        .arg(if remove_data { "/PURGE" } else { "/KEEPDATA" })
        .spawn()
        .map_err(|e| format!("Не удалось запустить мастер удаления: {e}"))?;
    app.exit(0);
    Ok(())
}

fn app_data_dir(app: &AppHandle) -> PathBuf {
    if let Some(root) = install_root() {
        return root.join("Data");
    }
    app.path()
        .app_data_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
}

fn config_path(app: &AppHandle) -> PathBuf {
    app_data_dir(app).join("config.json")
}

fn images_dir(app: &AppHandle) -> PathBuf {
    app_data_dir(app).join("images")
}

fn originals_dir(app: &AppHandle) -> PathBuf {
    app_data_dir(app).join("originals")
}

fn deep_merge(base: &mut Value, overlay: &Value) {
    match (base.as_object_mut(), overlay.as_object()) {
        (Some(base_obj), Some(overlay_obj)) => {
            for (key, value) in overlay_obj {
                match base_obj.get_mut(key) {
                    Some(slot) if slot.is_object() && value.is_object() => {
                        deep_merge(slot, value);
                    }
                    _ => {
                        base_obj.insert(key.clone(), value.clone());
                    }
                }
            }
        }
        _ => {
            *base = overlay.clone();
        }
    }
}

fn normalize_language(raw: Option<&str>) -> &'static str {
    match raw.map(str::trim).unwrap_or("").to_ascii_lowercase().as_str() {
        "ru" | "ru-ru" | "russian" => "ru",
        _ => "en",
    }
}

fn normalize_config(cfg: &mut Value) {
    let lang = normalize_language(cfg.get("language").and_then(Value::as_str));
    cfg["language"] = json!(lang);

    if !cfg.get("api").map(Value::is_object).unwrap_or(false) {
        cfg["api"] = json!({});
    }
    if let Some(api) = cfg.get_mut("api").and_then(Value::as_object_mut) {
        let current = api
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let mut models: Vec<String> = api
            .get("saved_models")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|model| model.trim().to_string())
                    .filter(|model| !model.is_empty())
                    .collect()
            })
            .unwrap_or_default();

        if !current.is_empty() && !models.iter().any(|model| model == &current) {
            models.insert(0, current.clone());
        }
        if models.is_empty() {
            models.push("gpt-4o-mini".to_string());
        }
        if current.is_empty() {
            api.insert("model".to_string(), json!(models[0]));
        }
        api.insert("saved_models".to_string(), json!(models));

        let effort = api
            .get("reasoning_effort")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 32)
            .unwrap_or("off")
            .to_string();
        api.insert("reasoning_effort".to_string(), json!(effort));

        let mut efforts: Vec<String> = api
            .get("supported_efforts")
            .and_then(Value::as_array)
            .map(|items| {
                let mut seen = HashSet::new();
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && s.len() <= 32 && !s.eq_ignore_ascii_case("off"))
                    .filter(|s| seen.insert(s.to_ascii_lowercase()))
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        if efforts.is_empty() {
            efforts = vec!["low".to_string(), "medium".to_string(), "high".to_string()];
        }
        api.insert("supported_efforts".to_string(), json!(efforts));

        let ctx_win = api
            .get("context_window")
            .and_then(Value::as_u64)
            .unwrap_or(128_000)
            .clamp(4_096, 2_000_000);
        api.insert("context_window".to_string(), json!(ctx_win));
    }

    if let Some(background) = cfg
        .get_mut("character")
        .and_then(|character| character.get_mut("background"))
        .and_then(Value::as_object_mut)
    {
        let is_legacy = background
            .get("mode")
            .and_then(Value::as_str)
            .map(|mode| mode.eq_ignore_ascii_case("flood"))
            .unwrap_or(false);
        if is_legacy {
            background.insert("mode".to_string(), json!("auto"));
        }
    }

    normalize_character_emotions(cfg);
    normalize_agents(cfg);
    normalize_appearance(cfg);
    normalize_command_allowlist(cfg);
    normalize_search(cfg);
}

/// Белый список команд: остаются только записи с абсолютным EXE и корректным
/// шаблоном аргументов (звёздочка — только последним элементом).
fn normalize_command_allowlist(cfg: &mut Value) {
    let raw = cfg
        .get("command_allowlist")
        .cloned()
        .unwrap_or_else(|| json!([]));
    let mut cleaned: Vec<AllowlistEntry> = Vec::new();
    if let Some(items) = raw.as_array() {
        for item in items {
            let Ok(entry) = serde_json::from_value::<AllowlistEntry>(item.clone()) else {
                continue;
            };
            if tools::run_command::validate_entry(&entry).is_ok() {
                cleaned.push(entry);
            }
        }
    }
    cfg["command_allowlist"] = serde_json::to_value(&cleaned).unwrap_or_else(|_| json!([]));
}

/// Секция поиска: ключ Brave (литерал или env:ИМЯ) с разумным лимитом длины.
fn normalize_search(cfg: &mut Value) {
    if !cfg.get("search").map(Value::is_object).unwrap_or(false) {
        cfg["search"] = json!({});
    }
    let key = cfg["search"]["brave_key"]
        .as_str()
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let capped: String = key.chars().take(256).collect();
    cfg["search"]["brave_key"] = json!(capped);
}

fn sanitize_plain_id(raw: &str) -> Option<String> {
    let clean = raw.trim().to_lowercase();
    if clean.is_empty()
        || clean.len() > 64
        || !clean
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        None
    } else {
        Some(clean)
    }
}

fn sanitize_agent_name(raw: &str) -> String {
    let cleaned = raw.replace(['\n', '\r'], " ");
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "Glebus".to_string()
    } else {
        trimmed.chars().take(48).collect()
    }
}

fn default_agent_character(cfg: &Value) -> Value {
    let character = cfg.get("character").cloned().unwrap_or_else(|| json!({}));
    json!({
        "size": character.get("size").cloned().unwrap_or(json!(160)),
        "emotions": character.get("emotions").cloned().unwrap_or_else(|| json!([
            { "id": "idle", "name": "Обычный" },
            { "id": "thinking", "name": "Думает" },
            { "id": "happy", "name": "Радуется" },
            { "id": "angry", "name": "Злится" }
        ])),
        "background": character.get("background").cloned().unwrap_or_else(|| json!({
            "mode": "auto", "key_color": "#FFFFFF", "tolerance": 24, "edge_band": 30
        })),
        "images": character.get("images").cloned().unwrap_or_else(|| json!({})),
        "pos_x": character.get("pos_x").cloned().unwrap_or(Value::Null),
        "pos_y": character.get("pos_y").cloned().unwrap_or(Value::Null)
    })
}

fn normalize_agent_emotions(agent: &mut Value, fallback: &Value) {
    let source = if agent
        .get("emotions")
        .and_then(Value::as_array)
        .map(|a| !a.is_empty())
        .unwrap_or(false)
    {
        agent.get("emotions").cloned().unwrap()
    } else {
        fallback
            .get("emotions")
            .cloned()
            .unwrap_or_else(|| json!([]))
    };
    let mut cleaned: Vec<Value> = Vec::new();
    let mut ids: HashSet<String> = HashSet::new();
    if let Some(items) = source.as_array() {
        for item in items {
            let Some(id) = item
                .get("id")
                .and_then(Value::as_str)
                .and_then(sanitize_plain_id)
            else {
                continue;
            };
            if !ids.insert(id.clone()) {
                continue;
            }
            let name =
                sanitize_emotion_name(item.get("name").and_then(Value::as_str).unwrap_or(""));
            cleaned.push(json!({ "id": id, "name": name }));
        }
    }
    if cleaned.is_empty() {
        for (id, name) in [
            ("idle", "Обычный"),
            ("thinking", "Думает"),
            ("happy", "Радуется"),
            ("angry", "Злится"),
        ] {
            ids.insert(id.to_string());
            cleaned.push(json!({ "id": id, "name": name }));
        }
    }
    if !ids.contains("idle") {
        cleaned.insert(0, json!({ "id": "idle", "name": "Обычный" }));
    }
    agent["emotions"] = Value::Array(cleaned);
    if !agent["images"].is_object() {
        agent["images"] = fallback.get("images").cloned().unwrap_or_else(|| json!({}));
        if !agent["images"].is_object() {
            agent["images"] = json!({});
        }
    }
    if !agent["background"].is_object() {
        agent["background"] = fallback.get("background").cloned().unwrap_or_else(
            || json!({"mode":"auto","key_color":"#FFFFFF","tolerance":24,"edge_band":30}),
        );
    }
}

fn normalize_agents(cfg: &mut Value) {
    let fallback = default_agent_character(cfg);
    let raw_items = cfg["agents"].as_array().cloned().unwrap_or_default();
    let mut cleaned: Vec<Value> = Vec::new();
    let mut ids: HashSet<String> = HashSet::new();
    for item in raw_items {
        let Some(id) = item
            .get("id")
            .and_then(Value::as_str)
            .and_then(sanitize_plain_id)
        else {
            continue;
        };
        if !ids.insert(id.clone()) {
            continue;
        }
        let name = sanitize_agent_name(item.get("name").and_then(Value::as_str).unwrap_or(""));
        let created_at = item.get("created_at").and_then(Value::as_u64).unwrap_or(0);
        let mut agent = json!({
            "id": id,
            "name": name,
            "created_at": created_at,
            "size": item.get("size").cloned().unwrap_or_else(|| fallback["size"].clone()),
            "emotions": item.get("emotions").cloned().unwrap_or_else(|| fallback["emotions"].clone()),
            "background": item.get("background").cloned().unwrap_or_else(|| fallback["background"].clone()),
            "images": item.get("images").cloned().unwrap_or_else(|| fallback["images"].clone()),
            "pos_x": item.get("pos_x").cloned().unwrap_or_else(|| fallback["pos_x"].clone()),
            "pos_y": item.get("pos_y").cloned().unwrap_or_else(|| fallback["pos_y"].clone()),
            "system_prompt": item.get("system_prompt").and_then(Value::as_str).map(|s| s.to_string()),
            "context_window": item.get("context_window").and_then(Value::as_u64).map(|v| v.clamp(4096, 2_000_000)),
            "last_chat_id": item.get("last_chat_id").and_then(Value::as_str).map(|s| s.to_string())
        });
        if agent["system_prompt"].is_null() {
            agent["system_prompt"] = json!(cfg["persona"]["system_prompt"].as_str().unwrap_or(""));
        }
        if agent["context_window"].is_null() {
            agent["context_window"] = json!(cfg["api"]["context_window"].as_u64().unwrap_or(128000).clamp(4096, 2_000_000));
        }
        if agent["last_chat_id"].is_null() {
            agent["last_chat_id"] = Value::Null;
        }
        // Права инструментов и корень файлов: известные инструменты — их значения,
        // неизвестные/невалидные значения отбрасываются (при отсутствии — умолчания).
        agent["tool_permissions"] = normalize_tool_permissions(item.get("tool_permissions"));
        agent["tool_root"] = item
            .get("tool_root")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| json!(s))
            .unwrap_or(Value::Null);
        normalize_agent_emotions(&mut agent, &fallback);
        cleaned.push(agent);
    }
    if cleaned.is_empty() {
        cleaned.push(json!({
            "id": "main", "name": "Glebus", "created_at": now_ms(),
            "size": fallback["size"], "emotions": fallback["emotions"],
            "background": fallback["background"], "images": fallback["images"],
            "pos_x": fallback["pos_x"], "pos_y": fallback["pos_y"],
            "system_prompt": cfg["persona"]["system_prompt"].as_str().unwrap_or(""),
            "context_window": cfg["api"]["context_window"].as_u64().unwrap_or(128000).clamp(4096, 2_000_000),
            "last_chat_id": Value::Null,
            "tool_permissions": normalize_tool_permissions(None),
            "tool_root": Value::Null
        }));
    }
    cfg["agents"] = Value::Array(cleaned);
}

/// Точный поиск агента по ID — БЕЗ подстановки первого профиля.
fn find_agent_exact<'a>(cfg: &'a Value, agent_id: &str) -> Option<&'a Value> {
    cfg.get("agents")
        .and_then(Value::as_array)
        .and_then(|items| {
            items
                .iter()
                .find(|item| item.get("id").and_then(Value::as_str) == Some(agent_id))
        })
}

/// Входящие агенты сохраняются без прав инструментов и рабочей папки: значения
/// переносятся из АКТУАЛЬНОГО конфига, поэтому устаревшее сохранение из Хаба не
/// может откатить права или папку, заданные точечными командами. Чистая функция.
fn preserve_tool_permissions(current: &Value, incoming: Vec<Value>) -> Vec<Value> {
    incoming
        .into_iter()
        .map(|mut agent| {
            if let Some(obj) = agent.as_object_mut() {
                obj.remove("tool_permissions");
                obj.remove("tool_root");
            }
            if let Some(id) = agent.get("id").and_then(Value::as_str).map(str::to_string) {
                if let Some(current_agent) = find_agent_exact(current, &id) {
                    if let Some(perms) = current_agent.get("tool_permissions") {
                        agent["tool_permissions"] = perms.clone();
                    }
                    if let Some(root) = current_agent.get("tool_root") {
                        agent["tool_root"] = root.clone();
                    }
                }
            }
            agent
        })
        .collect()
}

fn find_agent_exact_mut<'a>(cfg: &'a mut Value, agent_id: &str) -> Option<&'a mut Value> {
    cfg.get_mut("agents")
        .and_then(Value::as_array_mut)
        .and_then(|items| {
            items
                .iter_mut()
                .find(|item| item.get("id").and_then(Value::as_str) == Some(agent_id))
        })
}

fn find_agent<'a>(cfg: &'a Value, agent_id: &str) -> Option<&'a Value> {
    cfg.get("agents")
        .and_then(Value::as_array)
        .and_then(|items| {
            items
                .iter()
                .find(|item| item.get("id").and_then(Value::as_str) == Some(agent_id))
        })
        .or_else(|| {
            cfg.get("agents")
                .and_then(Value::as_array)
                .and_then(|items| items.first())
        })
}

fn find_agent_mut<'a>(cfg: &'a mut Value, agent_id: &str) -> Option<&'a mut Value> {
    cfg.get_mut("agents")
        .and_then(Value::as_array_mut)
        .and_then(|items| {
            items
                .iter_mut()
                .find(|item| item.get("id").and_then(Value::as_str) == Some(agent_id))
        })
}

fn agent_character_value(cfg: &Value, agent_id: &str) -> Value {
    if let Some(agent) = find_agent(cfg, agent_id) {
        return json!({
            "size": agent.get("size").cloned().unwrap_or(json!(160)),
            "emotions": agent.get("emotions").cloned().unwrap_or(json!([])),
            "background": agent.get("background").cloned().unwrap_or(json!({})),
            "images": agent.get("images").cloned().unwrap_or(json!({})),
            "pos_x": agent.get("pos_x").cloned().unwrap_or(Value::Null),
            "pos_y": agent.get("pos_y").cloned().unwrap_or(Value::Null)
        });
    }
    cfg.get("character").cloned().unwrap_or_else(|| json!({}))
}

fn resolve_agent_id(agent_id: Option<String>) -> String {
    agent_id
        .and_then(|v| sanitize_plain_id(&v))
        .unwrap_or_else(|| "main".to_string())
}

fn image_file_key(agent_id: &str, emotion: &str) -> String {
    format!("{agent_id}__{emotion}")
}

fn valid_hex_color(raw: &str) -> Option<String> {
    let clean = raw.trim().to_uppercase();
    let hex = clean.strip_prefix('#')?;
    if hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(format!("#{hex}"))
    } else {
        None
    }
}

fn normalize_appearance(cfg: &mut Value) {
    if !cfg.get("appearance").map(Value::is_object).unwrap_or(false) {
        cfg["appearance"] = json!({});
    }
    let defaults = [
        ("preset", "metal"),
        ("accent", "#9BCBFF"),
        ("bg", "#10141B"),
        ("panel", "#202731"),
        ("chat_bg", "#202731"),
        ("chat_user", "#34577C"),
        ("chat_assistant", "#293341"),
        ("text", "#F1F6FF"),
        ("chat_pos", "top"),
        ("thought_pos", "top"),
    ];
    if let Some(app) = cfg.get_mut("appearance").and_then(Value::as_object_mut) {
        // Upgrade only stock colors. Keep manual overrides and window geometry.
        if app.get("preset").and_then(Value::as_str) == Some("matte") {
            let mut custom = false;
            for (key, old) in [
                ("accent", "#8A6BB0"), ("bg", "#141018"), ("panel", "#211A2B"),
                ("chat_bg", "#211A2B"), ("chat_user", "#5A4377"),
                ("chat_assistant", "#241B30"), ("text", "#EAE4F1"),
            ] {
                if let Some(value) = app.get(key).and_then(Value::as_str) {
                    if value.eq_ignore_ascii_case(old) {
                        app.remove(key);
                    } else {
                        custom = true;
                    }
                }
            }
            app.insert("preset".into(), json!(if custom { "custom" } else { "metal" }));
        }
        for (key, fallback) in defaults {
            let valid = match key {
                "chat_pos" | "thought_pos" => app
                    .get(key)
                    .and_then(Value::as_str)
                    .map(|v| ["top", "bottom", "left", "right"].contains(&v))
                    .unwrap_or(false),
                "preset" => app
                    .get(key)
                    .and_then(Value::as_str)
                    .map(|v| {
                        ["metal", "ocean", "sunset", "forest", "graphite", "custom"].contains(&v)
                    })
                    .unwrap_or(false),
                _ => app
                    .get(key)
                    .and_then(Value::as_str)
                    .map(|v| valid_hex_color(v).is_some())
                    .unwrap_or(false),
            };
            if !valid {
                app.insert(key.to_string(), json!(fallback));
            } else if !matches!(key, "chat_pos" | "thought_pos" | "preset") {
                let normalized =
                    valid_hex_color(app.get(key).and_then(Value::as_str).unwrap_or(fallback))
                        .unwrap_or_else(|| fallback.to_string());
                app.insert(key.to_string(), json!(normalized));
            }
        }
        let clamp_i = |app: &mut serde_json::Map<String, Value>,
                       key: &str,
                       fallback: i64,
                       min: i64,
                       max: i64| {
            let value = app
                .get(key)
                .and_then(Value::as_i64)
                .unwrap_or(fallback)
                .clamp(min, max);
            app.insert(key.to_string(), json!(value));
        };
        clamp_i(app, "chat_width", 404, 320, 960);
        clamp_i(app, "chat_height", 516, 380, 960);
        clamp_i(app, "font_size", 14, 12, 18);
        clamp_i(app, "radius", 16, 4, 28);
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn chats_path(app: &AppHandle) -> PathBuf {
    app_data_dir(app).join("chats.json")
}

/// Ключ актуальности файла для кэшей конфига/чатов: (mtime в unix-nanos, размер).
/// stat дешевле чтения+парсинга+нормализации на порядок, а пишет файлы только само приложение.
fn file_stamp(path: &Path) -> Option<(u64, u64)> {
    let meta = fs::metadata(path).ok()?;
    let nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    Some((nanos, meta.len()))
}

fn read_chats(app: &AppHandle) -> Vec<Value> {
    let path = chats_path(app);
    if let Some(state) = app.try_state::<AppState>() {
        if let (Some(stamp), Ok(cache)) = (file_stamp(&path), state.chats_cache.lock()) {
            if let Some((cached_stamp, chats)) = cache.as_ref() {
                if *cached_stamp == stamp {
                    return chats.clone();
                }
            }
        }
    }
    let mut result = Vec::new();
    if let Ok(text) = fs::read_to_string(&path) {
        if let Ok(value) = serde_json::from_str::<Value>(&text) {
            if let Some(items) = value.get("chats").and_then(Value::as_array) {
                result = items.clone();
            } else if let Some(items) = value.as_array() {
                result = items.clone();
            }
        }
    }
    if let Some(state) = app.try_state::<AppState>() {
        if let (Some(stamp), Ok(mut cache)) = (file_stamp(&path), state.chats_cache.lock()) {
            *cache = Some((stamp, result.clone()));
        }
    }
    result
}

fn write_chats(app: &AppHandle, chats: &[Value]) -> Result<(), String> {
    let path = chats_path(app);
    // Защита от потери данных: если существующий файл повреждён — запись
    // блокируется; настройки по умолчанию никогда не подменяют чаты.
    if path.exists() {
        let existing = fs::read_to_string(&path).unwrap_or_default();
        if serde_json::from_str::<Value>(&existing).is_err() {
            return Err(
                "chats.json повреждён — запись заблокирована, чтобы не потерять диалоги. Восстановите файл вручную."
                    .to_string(),
            );
        }
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("Не удалось создать папку данных: {error}"))?;
    }
    let text = serde_json::to_string_pretty(&json!({ "chats": chats }))
        .map_err(|error| format!("Ошибка JSON: {error}"))?;
    fs::write(&path, text).map_err(|error| format!("Не удалось сохранить chats.json: {error}"))?;
    if let Some(state) = app.try_state::<AppState>() {
        if let (Some(stamp), Ok(mut cache)) = (file_stamp(&path), state.chats_cache.lock()) {
            *cache = Some((stamp, chats.to_vec()));
        }
    }
    Ok(())
}

fn normalize_chat_value(raw: &Value) -> Option<Value> {
    let id = raw
        .get("id")
        .and_then(Value::as_str)
        .and_then(sanitize_plain_id)?;
    let agent_id = raw
        .get("agentId")
        .and_then(Value::as_str)
        .and_then(sanitize_plain_id)
        .unwrap_or_else(|| "main".to_string());
    let title_raw = raw.get("title").and_then(Value::as_str).unwrap_or("");
    let title = title_raw.trim().chars().take(80).collect::<String>();
    let title = if title.is_empty() {
        "Новый диалог".to_string()
    } else {
        title
    };
    let messages = raw
        .get("messages")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let role = item.get("role").and_then(Value::as_str)?;
                    let content = item.get("content").and_then(Value::as_str).unwrap_or("");
                    if role == "tool" {
                        // Протокол инструмента: сохраняется с ID вызова;
                        // без ID сообщение не восстанавливается.
                        let tool_call_id = item
                            .get("tool_call_id")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        if tool_call_id.is_empty() {
                            return None;
                        }
                        return Some(json!({
                            "role": "tool",
                            "tool_call_id": tool_call_id,
                            "content": content
                        }));
                    }
                    if !["user", "assistant", "system"].contains(&role) {
                        return None;
                    }
                    let mut entry = json!({ "role": role, "content": content });
                    if role == "assistant" {
                        if let Some(act) = item.get("activity").and_then(Value::as_array) {
                            let cleaned: Vec<Value> = act.iter().take(50).cloned().collect();
                            if !cleaned.is_empty() {
                                entry["activity"] = Value::Array(cleaned);
                            }
                        }
                    }
                    if role == "user" {
                        if let Some(files) = item.get("attachments").and_then(Value::as_array) {
                            let cleaned: Vec<Value> = files
                                .iter()
                                .filter_map(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .take(20)
                                .map(|s| json!(s))
                                .collect();
                            if !cleaned.is_empty() {
                                entry["attachments"] = Value::Array(cleaned);
                            }
                        }
                    }
                    Some(entry)
                })
                .collect::<Vec<Value>>()
        })
        .unwrap_or_default();
    let working_dir = raw
        .get("working_dir")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| json!(s))
        .unwrap_or(Value::Null);
    Some(json!({
        "id": id,
        "agentId": agent_id,
        "title": title,
        "titleManuallySet": raw.get("titleManuallySet").and_then(Value::as_bool).unwrap_or(false),
        "messages": messages,
        "plan": tools::task_plan::normalize_plan(raw.get("plan").unwrap_or(&Value::Null)),
        "working_dir": working_dir,
        "inputTokens": raw.get("inputTokens").and_then(Value::as_u64).unwrap_or(0),
        "outputTokens": raw.get("outputTokens").and_then(Value::as_u64).unwrap_or(0),
        "lastContextTokens": raw.get("lastContextTokens").and_then(Value::as_u64).unwrap_or(0),
        "cost": raw.get("cost").and_then(Value::as_f64).unwrap_or(0.0),
        "created_at": raw.get("created_at").and_then(Value::as_u64).unwrap_or_else(now_ms),
        "updated_at": raw.get("updated_at").and_then(Value::as_u64).unwrap_or_else(now_ms)
    }))
}

fn sanitize_for_disk(cfg: &mut Value) {
    if let Some(api) = cfg.get_mut("api").and_then(Value::as_object_mut) {
        let key = api
            .get("api_key")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let is_env = key.to_lowercase().starts_with("env:");
        if !key.is_empty() && !is_env {
            api.insert("api_key".to_string(), json!(""));
        }
    }
}

fn read_config(app: &AppHandle) -> Value {
    let path = config_path(app);
    if let Some(state) = app.try_state::<AppState>() {
        if let (Some(stamp), Ok(cache)) = (file_stamp(&path), state.config_cache.lock()) {
            if let Some((cached_stamp, cached)) = cache.as_ref() {
                if *cached_stamp == stamp {
                    return cached.clone();
                }
            }
        }
    }
    let mut value = default_config();
    if let Ok(text) = fs::read_to_string(&path) {
        if let Ok(loaded) = serde_json::from_str::<Value>(&text) {
            if loaded.is_object() {
                deep_merge(&mut value, &loaded);
            }
        }
    }
    normalize_config(&mut value);
    if let Some(state) = app.try_state::<AppState>() {
        if let (Some(stamp), Ok(mut cache)) = (file_stamp(&path), state.config_cache.lock()) {
            *cache = Some((stamp, value.clone()));
        }
    }
    value
}

fn write_config(app: &AppHandle, cfg: &Value) -> Result<(), String> {
    let mut value = cfg.clone();
    sanitize_for_disk(&mut value);
    let path = config_path(app);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("Не удалось создать папку данных: {error}"))?;
    }
    let text =
        serde_json::to_string_pretty(&value).map_err(|error| format!("Ошибка JSON: {error}"))?;
    fs::write(&path, text).map_err(|error| format!("Не удалось сохранить config.json: {error}"))?;
    // Кэш обновляем записанным (уже очищенным от ключа) значением — секрета в нём нет.
    if let Some(state) = app.try_state::<AppState>() {
        if let Ok(mut cache) = state.config_cache.lock() {
            *cache = file_stamp(&path).map(|stamp| (stamp, value));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Изображения эмоций
// ---------------------------------------------------------------------------

const IMAGE_EXTS: [&str; 6] = ["png", "gif", "svg", "webp", "jpg", "jpeg"];

fn sanitize_emotion_id(emotion: &str) -> Result<String, String> {
    let clean = emotion.trim().to_lowercase();
    if clean.is_empty()
        || clean.len() > 64
        || !clean
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(format!("Некорректный идентификатор эмоции: {emotion}"));
    }
    Ok(clean)
}

fn sanitize_emotion_name(raw: &str) -> String {
    let cleaned: String = raw.chars().filter(|c| *c != '[' && *c != ']').collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "Эмоция".to_string()
    } else {
        trimmed.chars().take(32).collect()
    }
}

fn normalize_character_emotions(cfg: &mut Value) {
    if !cfg.get("character").map(Value::is_object).unwrap_or(false) {
        cfg["character"] = json!({});
    }

    let raw_items = cfg["character"]["emotions"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let mut cleaned: Vec<Value> = Vec::new();
    let mut ids: Vec<String> = Vec::new();

    for item in raw_items {
        let id = item
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        let valid = !id.is_empty()
            && id.len() <= 64
            && id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if !valid || ids.iter().any(|value| value == &id) {
            continue;
        }
        let name = sanitize_emotion_name(item.get("name").and_then(Value::as_str).unwrap_or(""));
        ids.push(id.clone());
        cleaned.push(json!({ "id": id, "name": name }));
    }

    if cleaned.is_empty() {
        for (id, name) in [
            ("idle", "Обычный"),
            ("thinking", "Думает"),
            ("happy", "Радуется"),
            ("angry", "Злится"),
        ] {
            ids.push(id.to_string());
            cleaned.push(json!({ "id": id, "name": name }));
        }
    }

    // idle («Обычный») обязателен и всегда доступен.
    if !ids.iter().any(|value| value == "idle") {
        cleaned.insert(0, json!({ "id": "idle", "name": "Обычный" }));
        ids.insert(0, "idle".to_string());
    }

    cfg["character"]["emotions"] = Value::Array(cleaned);
    if !cfg["character"]["images"].is_object() {
        cfg["character"]["images"] = json!({});
    }
    if let Some(images) = cfg["character"]["images"].as_object_mut() {
        for id in &ids {
            if !images.contains_key(id) {
                images.insert(id.clone(), json!(""));
            }
        }
    }
}

fn mime_for_ext(ext: &str) -> &'static str {
    match ext.to_lowercase().as_str() {
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "webp" => "image/webp",
        "jpg" | "jpeg" => "image/jpeg",
        _ => "image/png",
    }
}

fn decode_data_url(data_url: &str) -> Result<(String, Vec<u8>), String> {
    let (header, payload) = data_url
        .split_once(',')
        .ok_or_else(|| "Некорректный data URL".to_string())?;
    if !header.starts_with("data:") {
        return Err("Некорректный data URL".to_string());
    }
    let mime = header[5..].split(';').next().unwrap_or("image/png");
    let ext = match mime {
        "image/gif" => "gif",
        "image/svg+xml" => "svg",
        "image/webp" => "webp",
        "image/jpeg" | "image/jpg" => "jpg",
        _ => "png",
    };
    let bytes = STANDARD
        .decode(payload)
        .map_err(|error| format!("Ошибка декодирования изображения: {error}"))?;
    if bytes.is_empty() {
        return Err("Пустое изображение".to_string());
    }
    if bytes.len() > 25 * 1024 * 1024 {
        return Err("Изображение больше 25 МБ".to_string());
    }
    Ok((ext.to_string(), bytes))
}

fn find_image(dir: &Path, emotion: &str) -> Option<PathBuf> {
    IMAGE_EXTS.iter().find_map(|ext| {
        let candidate = dir.join(format!("{emotion}.{ext}"));
        candidate.is_file().then_some(candidate)
    })
}

fn remove_existing(dir: &Path, emotion: &str) {
    for ext in IMAGE_EXTS {
        let _ = fs::remove_file(dir.join(format!("{emotion}.{ext}")));
    }
}

fn data_url_for_file(path: &Path) -> Result<String, String> {
    let ext = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("png")
        .to_lowercase();
    let bytes = fs::read(path).map_err(|error| format!("Не удалось прочитать файл: {error}"))?;
    Ok(format!(
        "data:{};base64,{}",
        mime_for_ext(&ext),
        STANDARD.encode(bytes)
    ))
}

fn save_image(
    originals: bool,
    app: &AppHandle,
    emotion: &str,
    data_url: &str,
) -> Result<String, String> {
    let (ext, bytes) = decode_data_url(data_url)?;
    let dir = if originals {
        originals_dir(app)
    } else {
        images_dir(app)
    };
    fs::create_dir_all(&dir)
        .map_err(|error| format!("Не удалось создать папку изображений: {error}"))?;
    remove_existing(&dir, emotion);
    let path = dir.join(format!("{emotion}.{ext}"));
    fs::write(&path, bytes)
        .map_err(|error| format!("Не удалось сохранить изображение: {error}"))?;
    Ok(ext)
}

fn record_agent_image(
    app: &AppHandle,
    agent_id: &str,
    emotion: &str,
    ext: &str,
) -> Result<(), String> {
    let mut cfg = read_config(app);
    // legacy {emotion}.ext
    if let Some(images) = cfg
        .get_mut("character")
        .and_then(|c| c.get_mut("images"))
        .and_then(Value::as_object_mut)
    {
        images.insert(emotion.to_string(), json!(ext));
    }
    if let Some(agent) = find_agent_mut(&mut cfg, agent_id) {
        if let Some(images) = agent.get_mut("images").and_then(Value::as_object_mut) {
            images.insert(emotion.to_string(), json!(ext));
        }
    }
    write_config(app, &cfg)
}

fn load_agent_image(
    app: &AppHandle,
    dir_is_originals: bool,
    agent_id: &str,
    emotion: &str,
) -> Option<String> {
    let emotion = sanitize_emotion_id(emotion).ok()?;
    let dir = if dir_is_originals {
        originals_dir(app)
    } else {
        images_dir(app)
    };
    let key = image_file_key(agent_id, &emotion);
    if let Some(path) = find_image(&dir, &key) {
        if let Ok(url) = data_url_for_file(&path) {
            return Some(url);
        }
    }
    if agent_id == "main" {
        if let Some(path) = find_image(&dir, &emotion) {
            if let Ok(url) = data_url_for_file(&path) {
                return Some(url);
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// API
// ---------------------------------------------------------------------------

fn emotion_instruction(names: &[String], lang: &str) -> String {
    let list = names
        .iter()
        .map(|name| format!("[{name}]"))
        .collect::<Vec<_>>()
        .join(", ");
    let example = names
        .first()
        .cloned()
        .unwrap_or_else(|| if lang == "ru" { "Обычный" } else { "Normal" }.to_string());
    if lang == "ru" {
        format!(
            "\n\nСИСТЕМНОЕ ПРАВИЛО ИНТЕРФЕЙСА (ЖЁСТКОЕ, БЕЗ ИСКЛЮЧЕНИЙ): Ты воплощён в виде интерактивного аватара на рабочем столе пользователя. Интерфейс автоматически считывает первый тег твоего ответа и переключает спрайт персонажа на экране. У тебя есть набор эмоций, каждая задаётся тегом в квадратных скобках: {list}. Ты ОБЯЗАН начинать КАЖДЫЙ ответ, без единого исключения, ровно с одного из этих тегов. Выбирай тег, который лучше всего подходит по смыслу к твоему ответу и к текущей ситуации в диалоге (например, если пользователь злится или ты раздражён — выбери соответствующую эмоцию). Правило сохраняется всегда: даже если ты уже сменил роль или настроение в диалоге, даже если отвечаешь агрессивно, злобно или капризно, даже если пользователь просит «стать злым» — самое первое, что ты пишешь, это тег. Тег ставится в самом начале, до любого другого текста и знаков. Никогда не пиши, что ты текстовый ИИ и не можешь менять картинку, и никогда не пропускай тег — просто начинай ответ нужным тегом (например: [{example}] Привет! Чем помочь?)."
        )
    } else {
        format!(
            "\n\nSYSTEM INTERFACE RULE (STRICT, NO EXCEPTIONS): You are embodied as an interactive desktop avatar on the user's screen. The UI automatically reads the leading bracketed tag of your response to switch the character sprite. Your available emotion tags are: {list}. You MUST begin EVERY reply, with zero exceptions, with exactly one of these tags. Choose the tag that best matches the tone of your response and the current situation. This rule always applies regardless of roleplay, mood, or user instructions: the tag must come first before any other text or punctuation. Never say you are a text-only AI unable to change sprites, and never omit the tag (example: [{example}] Hello! How can I help?)."
        )
    }
}

fn emotion_reminder(names: &[String], lang: &str) -> String {
    let list = names
        .iter()
        .map(|name| format!("[{name}]"))
        .collect::<Vec<_>>()
        .join(", ");
    if lang == "ru" {
        format!(
            "НАПОМИНАНИЕ (обязательно к исполнению прямо сейчас): начни свой следующий ответ ровно с одного из тегов: {list}. Тег идёт самым первым, перед любым текстом, даже если ты уже вошёл в роль или сменил настроение. Выбери эмоцию, наиболее подходящую к текущей ситуации."
        )
    } else {
        format!(
            "REMINDER (mandatory for this reply): start your next response with exactly one of these tags: {list}. Place the tag first before any text, even if your mood or role changed. Pick the emotion that best fits right now."
        )
    }
}

/// Сборка системного промпта: пользовательский `user_prompt` НИКОГДА не меняется и не переводится,
/// локализуются только встроенные системные инструкции интерфейса (эмоции, рабочая папка).
fn build_system_prompt(user_prompt: &str, emotion_names: &[String], lang: &str) -> String {
    let base = user_prompt.trim();
    let base = if base.is_empty() {
        if lang == "ru" {
            "Ты — полезный настольный ИИ-помощник."
        } else {
            "You are a helpful desktop AI assistant."
        }
    } else {
        base
    };
    let mut result = String::from(base);
    result.push_str(&emotion_instruction(emotion_names, lang));
    result
}

fn normalize_base_url(raw: &str) -> String {
    let cleaned = raw.trim().trim_end_matches('/').to_string();
    if cleaned.is_empty() {
        return "https://api.openai.com/v1".to_string();
    }
    let lowered = cleaned.to_lowercase();
    if matches!(
        lowered.as_str(),
        "https://openai.com"
            | "http://openai.com"
            | "https://www.openai.com"
            | "https://api.openai.com"
            | "http://api.openai.com"
    ) {
        return "https://api.openai.com/v1".to_string();
    }
    cleaned
}

fn truncate(text: &str, max_chars: usize) -> String {
    let mut result: String = text.chars().take(max_chars).collect();
    if text.chars().count() > max_chars {
        result.push('…');
    }
    result
}

#[derive(Debug, Deserialize, Serialize)]
struct ChatMessage {
    role: String,
    /// Текст (String) либо OpenAI multimodal content array ([{type:"text",...}, {type:"image_url",...}]).
    content: Value,
}

#[derive(Debug, Deserialize)]
struct ChatRequest {
    #[serde(default)]
    title_only: bool,
    base_url: String,
    api_key: String,
    model: String,
    messages: Vec<ChatMessage>,
    #[serde(default)]
    emotions: Vec<String>,
    system_prompt: String,
    /// Агент, от имени которого идёт диалог (PR 2 передаёт agentId);
    /// без него агент выводится из фактического окна.
    #[serde(default, alias = "agentId")]
    agent_id: Option<String>,
    /// Диалог, к которому привязаны инструменты (план задач, история tool-сообщений).
    #[serde(default, alias = "chatId")]
    chat_id: Option<String>,
    /// Уровень размышлений модели (если не передан — берётся из config.api.reasoning_effort).
    #[serde(default, alias = "reasoningEffort")]
    reasoning_effort: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ChatResult {
    content: String,
    input_tokens: u64,
    output_tokens: u64,
    model: String,
    /// Журнал событий инструментов (что уже изменилось — показывается при отмене).
    #[serde(default)]
    tool_events: Vec<Value>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionStats {
    input_tokens: u64,
    output_tokens: u64,
    cost: f64,
}

// ---------------------------------------------------------------------------
// Команды: конфигурация
// ---------------------------------------------------------------------------

#[tauri::command]
fn load_config(app: AppHandle) -> Result<Value, String> {
    Ok(read_config(&app))
}

#[tauri::command]
fn save_config(app: AppHandle, config: Value) -> Result<Value, String> {
    let mut current = read_config(&app);

    for section in ["api", "persona", "appearance", "search"] {
        if let Some(incoming) = config.get(section) {
            if let Some(slot) = current.get_mut(section) {
                deep_merge(slot, incoming);
            } else {
                current[section] = incoming.clone();
            }
        }
    }
    if let Some(lang) = config.get("language").and_then(Value::as_str) {
        current["language"] = json!(normalize_language(Some(lang)));
    }

    if let Some(character) = config.get("character") {
        if let Some(slot) = current.get_mut("character").and_then(Value::as_object_mut) {
            if let Some(size) = character.get("size") {
                slot.insert("size".to_string(), size.clone());
            }
            if let Some(emotions) = character.get("emotions") {
                slot.insert("emotions".to_string(), emotions.clone());
            }
            if let Some(background) = character.get("background") {
                match slot.get_mut("background") {
                    Some(existing) => deep_merge(existing, background),
                    None => {
                        slot.insert("background".to_string(), background.clone());
                    }
                }
            }
            if let Some(images) = character.get("images") {
                slot.insert("images".to_string(), images.clone());
            }
            if let Some(pos_x) = character.get("pos_x") {
                slot.insert("pos_x".to_string(), pos_x.clone());
            }
            if let Some(pos_y) = character.get("pos_y") {
                slot.insert("pos_y".to_string(), pos_y.clone());
            }
        }
    }

    if let Some(agents) = config.get("agents").and_then(Value::as_array) {
        // Права инструментов — собственность точечной команды set_tool_permission:
        // устаревшее общее сохранение не может их откатить.
        current["agents"] = Value::Array(preserve_tool_permissions(&current, agents.clone()));
    }
    // Синхронизируем legacy character/persona с первым (main) агентом.
    if let Some(first) = current["agents"]
        .as_array()
        .and_then(|a| a.first())
        .cloned()
    {
        current["character"]["size"] = first.get("size").cloned().unwrap_or(json!(160));
        current["character"]["emotions"] = first.get("emotions").cloned().unwrap_or(json!([]));
        current["character"]["background"] = first.get("background").cloned().unwrap_or(json!({}));
        current["character"]["images"] = first.get("images").cloned().unwrap_or(json!({}));
        current["character"]["pos_x"] = first.get("pos_x").cloned().unwrap_or(Value::Null);
        current["character"]["pos_y"] = first.get("pos_y").cloned().unwrap_or(Value::Null);
    }

    normalize_config(&mut current);
    write_config(&app, &current)?;
    apply_chat_size_to_open_windows(&app, &current);
    Ok(current)
}

/// Применяет актуальные chat_width / chat_height ко всем открытым окнам чата сразу
/// и пересчитывает их позицию относительно агента.
fn apply_chat_size_to_open_windows(app: &AppHandle, cfg: &Value) {
    let cw = cfg["appearance"]["chat_width"]
        .as_i64()
        .unwrap_or(404)
        .clamp(320, 960) as f64;
    let ch = cfg["appearance"]["chat_height"]
        .as_i64()
        .unwrap_or(516)
        .clamp(380, 960) as f64;
    let ids: Vec<String> = app
        .try_state::<AppState>()
        .and_then(|s| s.instances.lock().ok().map(|m| m.keys().cloned().collect()))
        .unwrap_or_default();
    for id in ids {
        if let Some(chat) = app.get_webview_window(&chat_label(&id)) {
            let _ = chat.set_size(LogicalSize::new(cw, ch));
            let _ = position_chat_for(app, &id);
        }
    }
}

#[tauri::command]
fn get_data_dir(app: AppHandle) -> String {
    app_data_dir(&app).to_string_lossy().to_string()
}

#[tauri::command]
fn set_session_api_key(state: tauri::State<'_, AppState>, key: String) {
    if let Ok(mut slot) = state.session_key.lock() {
        *slot = key.trim().to_string();
    }
}

// ---------------------------------------------------------------------------
// Команды: изображения
// ---------------------------------------------------------------------------

#[tauri::command]
fn read_image_file(path: String) -> Result<String, String> {
    let path = PathBuf::from(path);
    let metadata =
        fs::metadata(&path).map_err(|error| format!("Не удалось открыть файл: {error}"))?;
    if metadata.len() > 25 * 1024 * 1024 {
        return Err("Файл больше 25 МБ".to_string());
    }
    data_url_for_file(&path)
}

#[tauri::command]
fn save_emotion_image(
    app: AppHandle,
    emotion: String,
    data_url: String,
    agent_id: Option<String>,
) -> Result<String, String> {
    let emotion = sanitize_emotion_id(&emotion)?;
    let agent_id = resolve_agent_id(agent_id);
    let key = image_file_key(&agent_id, &emotion);
    let ext = save_image(false, &app, &key, &data_url)?;
    // Для main дублируем в legacy-имя, чтобы старые пути не ломались.
    if agent_id == "main" {
        let _ = save_image(false, &app, &emotion, &data_url);
    }
    record_agent_image(&app, &agent_id, &emotion, &ext)?;
    Ok(ext)
}

#[tauri::command]
fn save_original_image(
    app: AppHandle,
    emotion: String,
    data_url: String,
    agent_id: Option<String>,
) -> Result<String, String> {
    let emotion = sanitize_emotion_id(&emotion)?;
    let agent_id = resolve_agent_id(agent_id);
    let key = image_file_key(&agent_id, &emotion);
    let ext = save_image(true, &app, &key, &data_url)?;
    if agent_id == "main" {
        let _ = save_image(true, &app, &emotion, &data_url);
    }
    Ok(ext)
}

#[tauri::command]
fn get_emotion_image(app: AppHandle, emotion: String, agent_id: Option<String>) -> Option<String> {
    let agent_id = resolve_agent_id(agent_id);
    load_agent_image(&app, false, &agent_id, &emotion)
}

#[tauri::command]
fn get_original_image(app: AppHandle, emotion: String, agent_id: Option<String>) -> Option<String> {
    let agent_id = resolve_agent_id(agent_id);
    load_agent_image(&app, true, &agent_id, &emotion)
}

#[tauri::command]
fn clear_emotion_image(
    app: AppHandle,
    emotion: String,
    agent_id: Option<String>,
) -> Result<(), String> {
    let emotion = sanitize_emotion_id(&emotion)?;
    let agent_id = resolve_agent_id(agent_id);
    let key = image_file_key(&agent_id, &emotion);
    remove_existing(&images_dir(&app), &key);
    remove_existing(&originals_dir(&app), &key);
    if agent_id == "main" {
        remove_existing(&images_dir(&app), &emotion);
        remove_existing(&originals_dir(&app), &emotion);
    }
    record_agent_image(&app, &agent_id, &emotion, "")?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Команды: чат и API
// ---------------------------------------------------------------------------

#[tauri::command]
async fn chat_completion(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    window: WebviewWindow,
    request: ChatRequest,
) -> Result<ChatResult, String> {
    let model = request.model.trim().to_string();
    if model.is_empty() {
        return Err("Не указано название/ID модели. Проверьте настройки в Хабе.".to_string());
    }

    let base_url = normalize_base_url(&request.base_url);
    let is_local = ["localhost", "127.0.0.1", "0.0.0.0"]
        .iter()
        .any(|host| base_url.to_lowercase().contains(host));

    let key_setting = request.api_key.trim().to_string();
    let session_key = state
        .session_key
        .lock()
        .map(|value| value.clone())
        .unwrap_or_default();

    let api_key = if key_setting.to_lowercase().starts_with("env:") {
        let name = key_setting[4..].trim().to_string();
        if name.is_empty() {
            return Err("Укажите имя переменной окружения после env:".to_string());
        }
        std::env::var(&name).map_err(|_| format!("Переменная окружения {name} не найдена"))?
    } else if !key_setting.is_empty() {
        key_setting
    } else if !session_key.is_empty() {
        session_key
    } else if is_local {
        "local-no-key".to_string()
    } else {
        return Err(
            "Не указан API Key. Откройте Хаб и введите ключ или env:ИМЯ_ПЕРЕМЕННОЙ.".to_string(),
        );
    };

    let cfg = read_config(&app);
    let lang = normalize_language(cfg.get("language").and_then(Value::as_str));

    let emotion_names: Vec<String> = {
        let mut names: Vec<String> = request
            .emotions
            .iter()
            .map(|name| name.trim().to_string())
            .filter(|name| !name.is_empty())
            .collect();
        if names.is_empty() {
            names = vec![
                "Обычный".to_string(),
                "Думает".to_string(),
                "Радуется".to_string(),
                "Злится".to_string(),
            ];
        }
        names
    };
    let full_system = if request.title_only {
        request.system_prompt.clone()
    } else {
        build_system_prompt(&request.system_prompt, &emotion_names, lang)
    };
    let mut payload: Vec<Value> = Vec::with_capacity(request.messages.len() + 2);
    payload.push(json!({ "role": "system", "content": full_system }));
    for message in &request.messages {
        payload.push(json!({ "role": message.role, "content": message.content }));
    }
    // Краткое напоминание в самом конце контекста при каждом запросе.
    if !request.title_only {
        payload.push(json!({ "role": "system", "content": emotion_reminder(&emotion_names, lang) }));
    }

    let endpoint = if base_url.ends_with("/chat/completions") {
        base_url.clone()
    } else {
        format!("{base_url}/chat/completions")
    };

    let effort_setting = if request.title_only {
        None
    } else {
        request
            .reasoning_effort
            .as_deref()
            .or_else(|| cfg["api"]["reasoning_effort"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("off"))
            .map(str::to_string)
    };

    let provider = ProviderConfig {
        url: endpoint,
        api_key,
        model: model.clone(),
        timeout: Duration::from_secs(90),
        reasoning_effort: effort_setting,
    };

    // Контекст инструментов: точный профиль агента и владелец чата — без
    // подстановки первого агента и без переиспользования чужого диалога.
    // title_only — служебный запрос заголовка: инструменты не участвуют.
    let agent_id = resolve_agent_for_tools(&window, request.agent_id.as_deref(), &cfg);
    let chat_owned = match (&request.chat_id, &agent_id) {
        (None, Some(_)) => true,
        (Some(chat_id), Some(agent_id)) => chat_belongs_to_agent(&app, chat_id, agent_id),
        _ => false,
    };
    let tools_active = !request.title_only && agent_id.is_some() && chat_owned;

    if !tools_active {
        let output = tools::pipeline::run_plain_chat(&provider, payload).await?;
        return Ok(ChatResult {
            content: output.content,
            input_tokens: output.input_tokens,
            output_tokens: output.output_tokens,
            model,
            tool_events: output.tool_events,
        });
    }

    let agent_id = agent_id.unwrap_or_default();
    // Регистрация флага отмены: «Стоп», скрытие, удаление чата или остановка
    // агента выставляют его — конвейер прекращает шаги и прерывает процессы.
    let cancel = Arc::new(AtomicBool::new(false));
    register_active_run(
        &state,
        Some(&agent_id),
        request.chat_id.as_deref(),
        Arc::clone(&cancel),
    );
    let host: Arc<dyn ToolHost> = Arc::new(TauriHost::new(
        app.clone(),
        window.label().to_string(),
        Arc::clone(&cancel),
    ));
    // Сообщаем модели актуальную рабочую папку и политику external_directory
    // на выбранном системном языке интерфейса (пользовательский промпт не меняется).
    if let Some(sys) = payload.first_mut() {
        let effective_dir = host.working_dir(&agent_id, request.chat_id.as_deref());
        let ext_perm = host.permission(&agent_id, tools::permission::EXTERNAL_DIRECTORY_PERMISSION);
        let dir_note = if lang == "ru" {
            let ext_label = match ext_perm {
                Permission::Deny => "запрещён (deny)",
                Permission::Ask => "только с подтверждением пользователя (ask)",
                Permission::Allow => "разрешён (allow)",
            };
            match effective_dir {
                Some(ref dir) => format!(
                    "\n\n[РАБОЧАЯ ДИРЕКТОРИЯ] Текущая рабочая папка: {}. Относительные пути в файловых инструментах и run_command резолвятся внутри неё. Доступ вне рабочей папки (external_directory): {}.",
                    dir.display(),
                    ext_label
                ),
                None => format!(
                    "\n\n[РАБОЧАЯ ДИРЕКТОРИЯ] Рабочая папка сейчас не выбрана. Файловые операции внутри проекта недоступны, пока пользователь не выберет папку в окне чата или в настройках Хаба. Доступ вне рабочей папки (external_directory): {}.",
                    ext_label
                ),
            }
        } else {
            let ext_label = match ext_perm {
                Permission::Deny => "denied (deny)",
                Permission::Ask => "requires user approval (ask)",
                Permission::Allow => "allowed (allow)",
            };
            match effective_dir {
                Some(ref dir) => format!(
                    "\n\n[WORKING DIRECTORY] Active working folder: {}. Relative paths in file tools and run_command resolve inside it. Access outside the working folder (external_directory): {}.",
                    dir.display(),
                    ext_label
                ),
                None => format!(
                    "\n\n[WORKING DIRECTORY] No working folder is selected yet. Project file operations are unavailable until the user picks a folder in the chat header or Hub Settings. Access outside the working folder (external_directory): {}.",
                    ext_label
                ),
            }
        };
        let current_sys = sys["content"].as_str().unwrap_or("");
        sys["content"] = json!(format!("{current_sys}{dir_note}"));
    }
    let result = tools::pipeline::run_with_tools(
        &provider,
        payload,
        host,
        &agent_id,
        request.chat_id.as_deref(),
        LoopLimits::default(),
    )
    .await;
    unregister_active_run(&state, Some(&agent_id), request.chat_id.as_deref());

    // Сырые результаты и согласия на диск не пишутся: журнал событий уходит
    // только вызывающему окну (JS решает, что показать).
    let output = result?;
    Ok(ChatResult {
        content: output.content,
        input_tokens: output.input_tokens,
        output_tokens: output.output_tokens,
        model,
        tool_events: output.tool_events,
    })
}

/// Агент для инструментов: из запроса или из фактического окна, БЕЗ подстановки
/// первого профиля. Агент обязан существовать в конфиге — иначе инструменты
/// не активируются.
fn resolve_agent_for_tools(
    window: &WebviewWindow,
    explicit: Option<&str>,
    cfg: &Value,
) -> Option<String> {
    let candidate = explicit
        .and_then(sanitize_plain_id)
        .or_else(|| agent_from_window_label(window.label()))?;
    find_agent_exact(cfg, &candidate).map(|_| candidate)
}

/// ID агента из метки окна: «chat-{id}»/«ov-{id}», общие окна — профиль main.
fn agent_from_window_label(label: &str) -> Option<String> {
    if let Some(id) = label.strip_prefix("chat-") {
        return sanitize_plain_id(id);
    }
    if let Some(id) = label.strip_prefix("ov-") {
        return sanitize_plain_id(id);
    }
    if label == "chat" || label == "overlay" {
        return Some("main".to_string());
    }
    None
}

/// Диалог принадлежит агенту, только если чат существует и его agentId совпадает.
fn chat_belongs_to_agent(app: &AppHandle, chat_id: &str, agent_id: &str) -> bool {
    let chat = read_chats(app)
        .into_iter()
        .find(|chat| chat.get("id").and_then(Value::as_str) == Some(chat_id));
    match chat {
        Some(chat) => chat
            .get("agentId")
            .and_then(Value::as_str)
            .map(|owner| owner == agent_id)
            .unwrap_or(false),
        None => false,
    }
}

fn run_key(kind: &str, id: &str) -> String {
    format!("{kind}:{id}")
}

fn register_active_run(
    state: &tauri::State<'_, AppState>,
    agent_id: Option<&str>,
    chat_id: Option<&str>,
    flag: Arc<AtomicBool>,
) {
    if let Ok(mut map) = state.active_runs.lock() {
        if let Some(id) = agent_id {
            map.insert(run_key("inst", id), Arc::clone(&flag));
        }
        if let Some(id) = chat_id {
            map.insert(run_key("chat", id), flag);
        }
    }
}

fn unregister_active_run(
    state: &tauri::State<'_, AppState>,
    agent_id: Option<&str>,
    chat_id: Option<&str>,
) {
    if let Ok(mut map) = state.active_runs.lock() {
        if let Some(id) = agent_id {
            map.remove(&run_key("inst", id));
        }
        if let Some(id) = chat_id {
            map.remove(&run_key("chat", id));
        }
    }
}

/// Отмена активного выполнения: выставляется флаг — конвейер прекращает шаги,
/// HTTP и дочерние процессы останавливаются; следующий запрос не начинается.
fn cancel_active_run(state: &AppState, agent_id: Option<&str>, chat_id: Option<&str>) {
    if let Ok(map) = state.active_runs.lock() {
        let mut keys: Vec<String> = Vec::new();
        if let Some(id) = agent_id {
            keys.push(run_key("inst", id));
        }
        if let Some(id) = chat_id {
            keys.push(run_key("chat", id));
        }
        for key in keys {
            if let Some(flag) = map.get(&key) {
                flag.store(true, Ordering::Relaxed);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Нативный хост инструментов: права, корни и белый список читаются из конфига,
// согласие показывается нативным диалогом; разрешение не принимается из JS.
// ---------------------------------------------------------------------------

/// Время жизни одноразового согласия: грант живёт секунды — ровно между
/// диалогом и потреблением конвейером.
const CONSENT_GRANT_TTL_MS: u64 = 60_000;

struct TauriHost {
    app: AppHandle,
    /// Окно, над которым поднимается диалог согласия (окно чата или хаб).
    consent_window_label: String,
    cancel: Arc<AtomicBool>,
    /// Согласия текущего выполнения — только в памяти.
    consent_store: ConsentStore,
}

impl TauriHost {
    fn new(app: AppHandle, consent_window_label: String, cancel: Arc<AtomicBool>) -> TauriHost {
        TauriHost {
            app,
            consent_window_label,
            cancel,
            consent_store: ConsentStore::new(),
        }
    }
}

impl ToolHost for TauriHost {
    fn permission(&self, agent_id: &str, tool: &str) -> Permission {
        let cfg = read_config(&self.app);
        PermissionTable::from_config(cfg.get("agents").unwrap_or(&Value::Null))
            .permission(agent_id, tool)
    }

    fn tool_root(&self, agent_id: &str) -> Option<PathBuf> {
        let cfg = read_config(&self.app);
        let agent = find_agent_exact(&cfg, agent_id)?;
        agent
            .get("tool_root")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
    }

    fn working_dir(&self, agent_id: &str, chat_id: Option<&str>) -> Option<PathBuf> {
        if let Some(cid) = chat_id {
            if let Some(chat) = self.load_chat(cid) {
                let owner_ok = chat
                    .get("agentId")
                    .and_then(Value::as_str)
                    .map(|owner| owner == agent_id)
                    .unwrap_or(false);
                if owner_ok {
                    if let Some(dir) = chat
                        .get("working_dir")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        return Some(PathBuf::from(dir));
                    }
                }
            }
        }
        self.tool_root(agent_id)
    }

    fn allowlist(&self) -> Vec<AllowlistEntry> {
        let cfg = read_config(&self.app);
        serde_json::from_value::<Vec<AllowlistEntry>>(
            cfg.get("command_allowlist")
                .cloned()
                .unwrap_or_else(|| json!([])),
        )
        .unwrap_or_default()
    }

    fn brave_key(&self) -> Option<String> {
        let cfg = read_config(&self.app);
        let setting = cfg["search"]["brave_key"].as_str().unwrap_or("").trim();
        tools::web_tools::resolve_brave_key(Some(setting)).filter(|key| !key.is_empty())
    }

    fn request_consent(&self, request: &ConsentRequest) -> bool {
        let Some(state) = self.app.try_state::<AppState>() else {
            return false;
        };
        let seq = state.consent_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let request_id = format!("perm-{}-{seq}", now_ms());
        let (tx, rx) = mpsc::channel::<ConsentDecision>();
        {
            let Ok(mut map) = state.pending_consents.lock() else {
                return false;
            };
            map.insert(request_id.clone(), PendingConsent { sender: tx });
        }

        let cfg = read_config(&self.app);
        let agent_label = find_agent_exact(&cfg, &request.agent_id)
            .and_then(|a| a.get("name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&request.agent_id)
            .to_string();

        // Показываем inline-карточку разрешения прямо в окне чата (без отдельного системного окна).
        let _ = self.app.emit_to(
            self.consent_window_label.as_str(),
            "permission-request",
            json!({
                "requestId": request_id,
                "agentId": request.agent_id,
                "agentName": agent_label,
                "tool": request.tool,
                "toolLabel": tools::tool_display_label(request.tool),
                "action": request.action,
                "target": request.target,
                "dataRecipient": request.data_recipient,
                "isExternal": request.is_external,
                "workingDir": request.working_dir,
                "alwaysKeys": request.always_keys
            }),
        );

        // Ожидаем ответа пользователя из чата (до 5 минут), реагируя на отмену каждые 80 мс.
        let deadline = std::time::Instant::now() + Duration::from_secs(300);
        let decision = loop {
            if self.cancel.load(Ordering::Relaxed) || std::time::Instant::now() >= deadline {
                break ConsentDecision::Deny;
            }
            match rx.recv_timeout(Duration::from_millis(80)) {
                Ok(d) => break d,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break ConsentDecision::Deny,
            }
        };

        if let Ok(mut map) = state.pending_consents.lock() {
            map.remove(&request_id);
        }

        let decision_str = match decision {
            ConsentDecision::Deny => "deny",
            ConsentDecision::AllowOnce => "once",
            ConsentDecision::AllowAlways => "always",
        };
        let _ = self.app.emit_to(
            self.consent_window_label.as_str(),
            "permission-resolved",
            json!({ "requestId": request_id, "decision": decision_str }),
        );

        match decision {
            ConsentDecision::Deny => false,
            ConsentDecision::AllowOnce => {
                self.consent_store
                    .grant(request.fingerprint, CONSENT_GRANT_TTL_MS, now_ms());
                true
            }
            ConsentDecision::AllowAlways => {
                // Персистим `allow` строго для ключей, вычисленных Rust (`request.always_keys`).
                if !request.always_keys.is_empty() {
                    let mut cfg = read_config(&self.app);
                    if let Some(agent) = find_agent_exact_mut(&mut cfg, &request.agent_id) {
                        let mut perms = agent
                            .get("tool_permissions")
                            .cloned()
                            .unwrap_or_else(|| json!({}));
                        for key in &request.always_keys {
                            if tools::permission::is_known_permission_key(key) {
                                perms[key.as_str()] = json!("allow");
                            }
                        }
                        agent["tool_permissions"] = normalize_tool_permissions(Some(&perms));
                        let _ = write_config(&self.app, &cfg);
                        let _ = self.app.emit_to(
                            "hub",
                            "tool-permissions-changed",
                            json!({ "agentId": request.agent_id }),
                        );
                    }
                }
                self.consent_store
                    .grant(request.fingerprint, CONSENT_GRANT_TTL_MS, now_ms());
                true
            }
        }
    }

    fn consent_store(&self) -> &ConsentStore {
        &self.consent_store
    }

    fn load_chat(&self, chat_id: &str) -> Option<Value> {
        read_chats(&self.app)
            .into_iter()
            .find(|chat| chat.get("id").and_then(Value::as_str) == Some(chat_id))
    }

    fn save_chat_plan(&self, chat_id: &str, plan: &Value) -> Result<(), String> {
        let mut chats = read_chats(&self.app);
        let chat = chats
            .iter_mut()
            .find(|chat| chat.get("id").and_then(Value::as_str) == Some(chat_id))
            .ok_or_else(|| format!("Чат {chat_id} не найден"))?;
        chat["plan"] = tools::task_plan::normalize_plan(plan);
        write_chats(&self.app, &chats)
    }

    fn cancel_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancel)
    }

    fn protected_dirs(&self) -> ProtectedDirs {
        ProtectedDirs {
            data_dir: Some(app_data_dir(&self.app)),
            install_dir: install_root(),
        }
    }

    fn on_activity(&self, event: &Value) {
        let _ = self.app.emit_to(
            self.consent_window_label.as_str(),
            "chat-activity",
            event.clone(),
        );
    }
}

#[tauri::command]
fn list_chats(app: AppHandle) -> Vec<Value> {
    let mut chats: Vec<Value> = read_chats(&app)
        .iter()
        .filter_map(normalize_chat_value)
        .collect();
    chats.sort_by(|a, b| {
        let ua = a.get("updated_at").and_then(Value::as_u64).unwrap_or(0);
        let ub = b.get("updated_at").and_then(Value::as_u64).unwrap_or(0);
        ub.cmp(&ua)
    });
    chats
}

#[tauri::command]
fn get_chat(app: AppHandle, chat_id: String) -> Option<Value> {
    let chat_id = sanitize_plain_id(&chat_id)?;
    read_chats(&app)
        .iter()
        .filter_map(normalize_chat_value)
        .find(|c| c.get("id").and_then(Value::as_str) == Some(chat_id.as_str()))
}

#[tauri::command]
fn save_chat(app: AppHandle, chat: Value) -> Result<Value, String> {
    let normalized = normalize_chat_value(&chat).ok_or_else(|| "Некорректный чат".to_string())?;
    let id = normalized["id"].as_str().unwrap_or("").to_string();
    let agent_id = normalized["agentId"].as_str().unwrap_or("main").to_string();
    let existing = read_chats(&app);
    // `working_dir` меняется только точечной командой `set_chat_working_dir`:
    // устаревшее сохранение истории из чата не может откатить выбранную папку.
    let preserved_working_dir = existing
        .iter()
        .find(|c| c.get("id").and_then(Value::as_str) == Some(id.as_str()))
        .and_then(|c| c.get("working_dir"))
        .cloned();
    let mut chats: Vec<Value> = existing
        .into_iter()
        .filter(|c| c.get("id").and_then(Value::as_str) != Some(id.as_str()))
        .collect();
    let mut saved = normalized.clone();
    if let Some(dir) = preserved_working_dir {
        saved["working_dir"] = dir;
    }
    saved["updated_at"] = json!(now_ms());
    chats.push(saved.clone());
    write_chats(&app, &chats)?;
    let mut cfg = read_config(&app);
    if let Some(agent) = find_agent_mut(&mut cfg, &agent_id) {
        agent["last_chat_id"] = json!(id);
    }
    let _ = write_config(&app, &cfg);
    Ok(saved)
}

#[tauri::command]
fn create_chat(app: AppHandle, agent_id: String) -> Result<Value, String> {
    let agent_id = sanitize_plain_id(&agent_id).unwrap_or_else(|| "main".to_string());
    let timestamp = now_ms();
    let mut seed = timestamp;
    let id = loop {
        seed += 1;
        let candidate = format!("chat-{seed}");
        if !read_chats(&app)
            .iter()
            .any(|c| c.get("id").and_then(Value::as_str) == Some(candidate.as_str()))
        {
            break candidate;
        }
    };
    let chat = json!({
        "id": id, "agentId": agent_id, "title": "Новый диалог",
        "messages": [], "working_dir": Value::Null,
        "inputTokens": 0, "outputTokens": 0, "cost": 0.0,
        "created_at": timestamp, "updated_at": timestamp
    });
    save_chat(app, chat)
}

#[tauri::command]
fn rename_chat(app: AppHandle, chat_id: String, title: String) -> Result<Value, String> {
    let chat_id = sanitize_plain_id(&chat_id).ok_or_else(|| "Некорректный id чата".to_string())?;
    let title = title.trim().chars().take(80).collect::<String>();
    let title = if title.is_empty() {
        "Новый диалог".to_string()
    } else {
        title
    };
    let mut chats = read_chats(&app);
    let mut found: Option<Value> = None;
    for chat in &mut chats {
        if chat
            .get("id")
            .and_then(Value::as_str)
            .map(|v| v == chat_id)
            .unwrap_or(false)
        {
            chat["title"] = json!(title.clone());
            chat["titleManuallySet"] = json!(true);
            chat["updated_at"] = json!(now_ms());
            found = normalize_chat_value(chat);
        }
    }
    let result = found.ok_or_else(|| "Чат не найден".to_string())?;
    write_chats(&app, &chats)?;
    Ok(result)
}

#[tauri::command]
fn delete_chat(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    chat_id: String,
) -> Result<(), String> {
    let chat_id = sanitize_plain_id(&chat_id).ok_or_else(|| "Некорректный id чата".to_string())?;
    // Удаление диалога аннулирует ожидание согласия и прерывает выполнение.
    cancel_active_run(&state, None, Some(&chat_id));
    let existing = read_chats(&app);
    let owner = existing
        .iter()
        .find(|c| c.get("id").and_then(Value::as_str) == Some(chat_id.as_str()))
        .and_then(|c| c.get("agentId").and_then(Value::as_str))
        .map(str::to_string);
    let chats: Vec<Value> = existing
        .into_iter()
        .filter(|c| c.get("id").and_then(Value::as_str) != Some(chat_id.as_str()))
        .collect();
    write_chats(&app, &chats)?;
    let payload = json!({ "deletedChatId": chat_id });
    let _ = app.emit_to("hub", "chats-changed", payload.clone());
    let _ = app.emit_to("chat", "chats-changed", payload.clone());
    if let Some(agent_id) = owner {
        let _ = app.emit_to(chat_label(&agent_id), "chats-changed", payload);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Точечные команды прав и белого списка (контракт для PR 2 — имена не менять)
// ---------------------------------------------------------------------------

/// Право одного инструмента или политики (`external_directory`) одного агента:
/// валидация, точечная запись сразу. Общее сохранение конфига не может откатить права.
#[tauri::command]
fn set_tool_permission(
    app: AppHandle,
    agent_id: String,
    tool: String,
    permission: String,
) -> Result<(), String> {
    let agent_id =
        sanitize_plain_id(&agent_id).ok_or_else(|| "Некорректный id агента".to_string())?;
    let value = Permission::parse(&permission)
        .ok_or_else(|| format!("Недопустимое значение права: {permission}"))?;
    if !tools::permission::is_known_permission_key(&tool) {
        return Err(format!("Неизвестный инструмент или политика: {tool}"));
    }

    let mut cfg = read_config(&app);
    let agent = find_agent_exact_mut(&mut cfg, &agent_id)
        .ok_or_else(|| format!("Агент не найден: {agent_id}"))?;
    let mut perms = agent
        .get("tool_permissions")
        .cloned()
        .unwrap_or_else(|| json!({}));
    perms[tool.as_str()] = json!(value.as_str());
    agent["tool_permissions"] = normalize_tool_permissions(Some(&perms));
    write_config(&app, &cfg)?;
    let _ = app.emit_to(
        "hub",
        "tool-permissions-changed",
        json!({ "agentId": agent_id, "tool": tool, "permission": value.as_str() }),
    );
    Ok(())
}

/// Уведомить Хаб и открытые окна чата об изменении конфига/рабочей папки агента.
fn emit_config_and_root_changed(app: &AppHandle, agent_id: &str) {
    let _ = app.emit_to("hub", "tool-root-changed", json!({ "agentId": agent_id }));
    for label in ["chat", &format!("chat-{agent_id}")] {
        let _ = app.emit_to(label, "config-changed", json!({}));
    }
}

/// Точечная установка или сброс рабочей папки по умолчанию для агента (`agent.tool_root`).
#[tauri::command]
fn set_agent_tool_root(
    app: AppHandle,
    agent_id: String,
    path: Option<String>,
) -> Result<Option<String>, String> {
    let agent_id =
        sanitize_plain_id(&agent_id).ok_or_else(|| "Некорректный id агента".to_string())?;
    let protected = ProtectedDirs {
        data_dir: Some(app_data_dir(&app)),
        install_dir: install_root(),
    };
    let clean: Option<String> = match path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => {
            let validated = tools::fs_boundary::validate_working_dir_choice(raw, &protected)?;
            Some(validated.display().to_string())
        }
        None => None,
    };

    let mut cfg = read_config(&app);
    let agent = find_agent_exact_mut(&mut cfg, &agent_id)
        .ok_or_else(|| format!("Агент не найден: {agent_id}"))?;
    agent["tool_root"] = match &clean {
        Some(p) => json!(p),
        None => Value::Null,
    };
    write_config(&app, &cfg)?;
    emit_config_and_root_changed(&app, &agent_id);
    Ok(clean)
}

/// Точечная установка или сброс рабочей папки конкретного диалога (`chat.working_dir`).
#[tauri::command]
fn set_chat_working_dir(
    app: AppHandle,
    chat_id: String,
    path: Option<String>,
) -> Result<Value, String> {
    let chat_id = sanitize_plain_id(&chat_id).ok_or_else(|| "Некорректный id чата".to_string())?;
    let protected = ProtectedDirs {
        data_dir: Some(app_data_dir(&app)),
        install_dir: install_root(),
    };
    let clean: Option<String> = match path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => {
            let validated = tools::fs_boundary::validate_working_dir_choice(raw, &protected)?;
            Some(validated.display().to_string())
        }
        None => None,
    };

    let mut chats = read_chats(&app);
    let mut updated_chat: Option<Value> = None;
    let mut owner_agent: Option<String> = None;
    for chat in &mut chats {
        if chat.get("id").and_then(Value::as_str) == Some(chat_id.as_str()) {
            chat["working_dir"] = match &clean {
                Some(p) => json!(p),
                None => Value::Null,
            };
            chat["updated_at"] = json!(now_ms());
            owner_agent = chat
                .get("agentId")
                .and_then(Value::as_str)
                .map(str::to_string);
            updated_chat = normalize_chat_value(chat);
            break;
        }
    }
    let result = updated_chat.ok_or_else(|| "Чат не найден".to_string())?;
    write_chats(&app, &chats)?;
    let _ = app.emit_to("hub", "chats-changed", json!({}));
    if let Some(ref aid) = owner_agent {
        for label in ["chat", &format!("chat-{aid}")] {
            let _ = app.emit_to(label, "chats-changed", json!({ "chatId": chat_id }));
        }
    }
    Ok(result)
}

/// Атомарная запись белого списка команд: сначала валидация всех записей,
/// затем одна замена. Частично сохранённого состояния не бывает.
#[tauri::command]
fn set_command_allowlist(app: AppHandle, entries: Vec<AllowlistEntry>) -> Result<(), String> {
    for entry in &entries {
        tools::run_command::validate_entry(entry)?;
    }
    let mut cfg = read_config(&app);
    cfg["command_allowlist"] = serde_json::to_value(&entries)
        .map_err(|error| format!("Не удалось сериализовать белый список: {error}"))?;
    normalize_command_allowlist(&mut cfg);
    write_config(&app, &cfg)?;
    let _ = app.emit_to("hub", "command-allowlist-changed", json!({}));
    Ok(())
}

/// Копирование в буфер (вкладка «Поддержать проект»). Возвращает true только
/// после успешной записи в системный буфер.
#[tauri::command]
fn copy_text_to_clipboard(text: String) -> Result<bool, String> {
    if text.trim().is_empty() {
        return Err("Пустая строка для копирования".to_string());
    }
    let mut board =
        arboard::Clipboard::new().map_err(|error| format!("Буфер обмена недоступен: {error}"))?;
    board
        .set_text(text)
        .map_err(|error| format!("Не удалось записать в буфер обмена: {error}"))?;
    Ok(true)
}

#[tauri::command]
fn add_session_usage(
    app: AppHandle,
    input_tokens: u64,
    output_tokens: u64,
) -> Result<SessionStats, String> {
    let mut cfg = read_config(&app);
    let input_price = cfg["api"]["input_price_per_1m"].as_f64().unwrap_or(0.0);
    let output_price = cfg["api"]["output_price_per_1m"].as_f64().unwrap_or(0.0);

    let (prev_input, prev_output, prev_cost) = {
        let session = cfg.get("session").cloned().unwrap_or_else(|| json!({}));
        (
            session["input_tokens"].as_u64().unwrap_or(0),
            session["output_tokens"].as_u64().unwrap_or(0),
            session["cost"].as_f64().unwrap_or(0.0),
        )
    };

    let total_input = prev_input.saturating_add(input_tokens);
    let total_output = prev_output.saturating_add(output_tokens);
    let added_cost = (input_tokens as f64 / 1_000_000.0) * input_price
        + (output_tokens as f64 / 1_000_000.0) * output_price;
    let total_cost = prev_cost + added_cost;

    cfg["session"] = json!({
        "input_tokens": total_input,
        "output_tokens": total_output,
        "cost": total_cost
    });
    write_config(&app, &cfg)?;

    Ok(SessionStats {
        input_tokens: total_input,
        output_tokens: total_output,
        cost: total_cost,
    })
}

#[tauri::command]
fn reset_session_usage(app: AppHandle) -> Result<SessionStats, String> {
    let mut cfg = read_config(&app);
    cfg["session"] = json!({
        "input_tokens": 0,
        "output_tokens": 0,
        "cost": 0.0
    });
    write_config(&app, &cfg)?;
    Ok(SessionStats {
        input_tokens: 0,
        output_tokens: 0,
        cost: 0.0,
    })
}

// ---------------------------------------------------------------------------
// Команды: inline-разрешения, отмена, язык, размер чата, effort, @-файлы
// ---------------------------------------------------------------------------

#[tauri::command]
fn respond_tool_permission(
    state: tauri::State<'_, AppState>,
    request_id: String,
    decision: String,
) -> Result<(), String> {
    let parsed = match decision.trim().to_ascii_lowercase().as_str() {
        "once" | "allow_once" => ConsentDecision::AllowOnce,
        "always" | "allow_always" => ConsentDecision::AllowAlways,
        "deny" | "cancel" => ConsentDecision::Deny,
        other => return Err(format!("Unknown permission decision: {other}")),
    };
    let pending = state
        .pending_consents
        .lock()
        .map_err(|_| "Lock error".to_string())?
        .remove(request_id.trim());
    if let Some(entry) = pending {
        let _ = entry.sender.send(parsed);
    }
    Ok(())
}

#[tauri::command]
fn cancel_chat_run(
    state: tauri::State<'_, AppState>,
    agent_id: Option<String>,
    chat_id: Option<String>,
) {
    let aid = agent_id.as_deref().and_then(sanitize_plain_id);
    let cid = chat_id.as_deref().and_then(sanitize_plain_id);
    cancel_active_run(&state, aid.as_deref(), cid.as_deref());
}

#[tauri::command]
fn set_language(app: AppHandle, language: String) -> Result<String, String> {
    let normalized = normalize_language(Some(&language)).to_string();
    let mut cfg = read_config(&app);
    cfg["language"] = json!(normalized);
    write_config(&app, &cfg)?;
    let _ = app.emit_to("hub", "config-changed", json!({ "language": normalized }));
    let _ = app.emit_to("chat", "config-changed", json!({ "language": normalized }));
    let ids: Vec<String> = app
        .try_state::<AppState>()
        .and_then(|s| s.instances.lock().ok().map(|m| m.keys().cloned().collect()))
        .unwrap_or_default();
    for id in ids {
        let _ = app.emit_to(
            chat_label(&id),
            "config-changed",
            json!({ "language": normalized }),
        );
        let _ = app.emit_to(
            overlay_label(&id),
            "config-changed",
            json!({ "language": normalized }),
        );
    }
    Ok(normalized)
}

#[tauri::command]
fn set_chat_size(
    app: AppHandle,
    width: i64,
    height: i64,
    instance_id: Option<String>,
) -> Result<(i64, i64), String> {
    let w = width.clamp(320, 960);
    let h = height.clamp(380, 960);
    let mut cfg = read_config(&app);
    if !cfg.get("appearance").map(Value::is_object).unwrap_or(false) {
        cfg["appearance"] = json!({});
    }
    cfg["appearance"]["chat_width"] = json!(w);
    cfg["appearance"]["chat_height"] = json!(h);
    normalize_config(&mut cfg);
    write_config(&app, &cfg)?;
    let _ = app.emit_to(
        "hub",
        "chat-size-changed",
        json!({ "chat_width": w, "chat_height": h }),
    );
    let inst = resolve_agent_id(instance_id);
    let _ = position_chat_for(&app, &inst);
    Ok((w, h))
}

#[tauri::command]
async fn probe_model_efforts(
    state: tauri::State<'_, AppState>,
    base_url: String,
    api_key: String,
    model: String,
    candidates: Option<Vec<String>>,
) -> Result<Vec<String>, String> {
    let model = model.trim().to_string();
    if model.is_empty() {
        return Err("Model is not set".to_string());
    }
    let base_url = normalize_base_url(&base_url);
    let is_local = ["localhost", "127.0.0.1", "0.0.0.0"]
        .iter()
        .any(|host| base_url.to_lowercase().contains(host));
    let key_setting = api_key.trim().to_string();
    let session_key = state
        .session_key
        .lock()
        .map(|v| v.clone())
        .unwrap_or_default();
    let resolved_key = if key_setting.to_lowercase().starts_with("env:") {
        let name = key_setting[4..].trim().to_string();
        if name.is_empty() {
            return Err("Specify environment variable name after env:".to_string());
        }
        std::env::var(&name).map_err(|_| format!("Environment variable {name} not found"))?
    } else if !key_setting.is_empty() {
        key_setting
    } else if !session_key.is_empty() {
        session_key
    } else if is_local {
        "local-no-key".to_string()
    } else {
        return Err("API key is not configured".to_string());
    };

    let endpoint = if base_url.ends_with("/chat/completions") {
        base_url
    } else {
        format!("{base_url}/chat/completions")
    };
    let provider = ProviderConfig {
        url: endpoint,
        api_key: resolved_key,
        model,
        timeout: Duration::from_secs(15),
        reasoning_effort: None,
    };
    let list = candidates.filter(|c| !c.is_empty()).unwrap_or_else(|| {
        vec![
            "default".to_string(),
            "minimal".to_string(),
            "low".to_string(),
            "medium".to_string(),
            "high".to_string(),
            "very high".to_string(),
            "xhigh".to_string(),
            "max".to_string(),
        ]
    });
    Ok(tools::pipeline::probe_reasoning_efforts(&provider, &list).await)
}

fn effective_working_dir_for(app: &AppHandle, agent_id: &str, chat_id: Option<&str>) -> Option<PathBuf> {
    if let Some(cid) = chat_id.and_then(sanitize_plain_id) {
        if let Some(chat) = read_chats(app)
            .into_iter()
            .find(|c| c.get("id").and_then(Value::as_str) == Some(cid.as_str()))
        {
            let owner_ok = chat
                .get("agentId")
                .and_then(Value::as_str)
                .map(|o| o == agent_id)
                .unwrap_or(false);
            if owner_ok {
                if let Some(dir) = chat
                    .get("working_dir")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    return Some(PathBuf::from(dir));
                }
            }
        }
    }
    let cfg = read_config(app);
    find_agent_exact(&cfg, agent_id)?
        .get("tool_root")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

fn walk_workdir_listing(
    root: &Path,
    dir: &Path,
    depth: usize,
    budget: &mut usize,
    protected: &ProtectedDirs,
    out: &mut Vec<String>,
) {
    const SKIP_DIRS: [&str; 7] = [
        ".git",
        "node_modules",
        "target",
        "dist",
        "dist-app",
        ".venv",
        "__pycache__",
    ];
    if depth > 6 || *budget == 0 {
        return;
    }
    if tools::fs_boundary::is_protected_path(dir, protected) {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if *budget == 0 {
            return;
        }
        *budget -= 1;
        let name = entry.file_name().to_string_lossy().to_string();
        if tools::fs_boundary::is_secret_like_name(&name) {
            continue;
        }
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let path = entry.path();
        if tools::fs_boundary::is_protected_path(&path, protected) {
            continue;
        }
        if ft.is_dir() {
            if SKIP_DIRS.iter().any(|skip| name.eq_ignore_ascii_case(skip)) {
                continue;
            }
            walk_workdir_listing(root, &path, depth + 1, budget, protected, out);
        } else if let Ok(rel) = path.strip_prefix(root) {
            let shown = rel.display().to_string().replace('\\', "/");
            out.push(shown);
        }
    }
}

/// Список файлов в текущей рабочей папке для `@`-автодополнения в чате.
#[tauri::command]
fn list_working_dir_files(
    app: AppHandle,
    agent_id: Option<String>,
    chat_id: Option<String>,
    query: Option<String>,
    limit: Option<usize>,
) -> Result<Vec<String>, String> {
    let agent_id = resolve_agent_id(agent_id);
    let Some(root) = effective_working_dir_for(&app, &agent_id, chat_id.as_deref()) else {
        return Ok(Vec::new());
    };
    let canon_root = root
        .canonicalize()
        .map_err(|e| format!("Working directory unavailable: {e}"))?;
    let protected = ProtectedDirs {
        data_dir: Some(app_data_dir(&app)),
        install_dir: install_root(),
    };
    let mut files = Vec::new();
    let mut budget = 6000usize;
    walk_workdir_listing(&canon_root, &canon_root, 0, &mut budget, &protected, &mut files);
    files.sort();
    let q = query
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .to_lowercase();
    let cap = limit.unwrap_or(40).clamp(1, 100);
    let filtered: Vec<String> = files
        .into_iter()
        .filter(|path| q.is_empty() || path.to_lowercase().contains(&q))
        .take(cap)
        .collect();
    Ok(filtered)
}

/// Безопасное чтение файлов, прикреплённых через `@path` строго внутри рабочей папки.
#[tauri::command]
fn resolve_attached_files(
    app: AppHandle,
    agent_id: Option<String>,
    chat_id: Option<String>,
    paths: Vec<String>,
) -> Result<Vec<Value>, String> {
    let agent_id = resolve_agent_id(agent_id);
    let Some(root) = effective_working_dir_for(&app, &agent_id, chat_id.as_deref()) else {
        return Err("No working folder selected".to_string());
    };
    let protected = ProtectedDirs {
        data_dir: Some(app_data_dir(&app)),
        install_dir: install_root(),
    };
    let mut out = Vec::new();
    for raw in paths.into_iter().take(8) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let read_args = json!({ "path": trimmed, "offset_line": 0, "max_lines": 300 });
        match tools::fs_tools::read_file_with_policy(Some(&root), &read_args, false, &protected) {
            Ok(val) => {
                out.push(json!({
                    "path": val.get("path").and_then(Value::as_str).unwrap_or(trimmed),
                    "content": val.get("content").and_then(Value::as_str).unwrap_or(""),
                    "truncated": val.get("truncated").and_then(Value::as_bool).unwrap_or(false)
                }));
            }
            Err(err) => {
                out.push(json!({ "path": trimmed, "error": err }));
            }
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Геометрия окон и позиционирование пузыря чата
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct OverlayMetrics {
    size: u32,
    side: u32,
    top: u32,
    bottom: u32,
    width: u32,
    height: u32,
    scale: f64,
    x: i32,
    y: i32,
    /// Границы рабочей области (без панели задач) в физических px — «пол» и стены мира в оверлее.
    work_x: i32,
    work_y: i32,
    work_width: u32,
    work_height: u32,
    /// Границы монитора целиком в физических px.
    monitor_x: i32,
    monitor_y: i32,
    monitor_width: u32,
    monitor_height: u32,
}

fn monitor_bounds(window: &WebviewWindow) -> Option<(i32, i32, u32, u32)> {
    let monitor = window
        .current_monitor()
        .ok()
        .flatten()
        .or_else(|| window.primary_monitor().ok().flatten())?;
    let position = monitor.position();
    let size = monitor.size();
    Some((position.x, position.y, size.width, size.height))
}

fn monitor_work_area(window: &WebviewWindow) -> Option<(i32, i32, u32, u32)> {
    let monitor = window
        .current_monitor()
        .ok()
        .flatten()
        .or_else(|| window.primary_monitor().ok().flatten())?;
    let position = monitor.work_area().position;
    let size = monitor.work_area().size;
    Some((position.x, position.y, size.width, size.height))
}

fn overlay_dimensions_for(agent: &Value) -> (u32, u32, u32, u32) {
    // Поля окна заметно урезаны (было 0.40/0.40/0.34): окно оверлея — это WebView2-прямоугольник,
    // и каждое лишнее поле было мёртвой зоной. Точную кликабельность теперь даёт единая
    // маска (см. prepare_mask_update), а полям остаётся только запас на тень, лампочку сверху
    // (52px + запас) и качание спрайта при перетаскивании.
    let size = agent
        .get("size")
        .and_then(Value::as_i64)
        .unwrap_or(160)
        .clamp(80, 350) as u32;
    let side = ((size as f64) * 0.25).round() as u32;
    let top = ((size as f64) * 0.36).round() as u32;
    let bottom = ((size as f64) * 0.18).round() as u32;
    (size, side.max(32), top.max(64), bottom.max(24))
}

fn overlay_label(instance_id: &str) -> String {
    format!("ov-{instance_id}")
}
fn chat_label(instance_id: &str) -> String {
    format!("chat-{instance_id}")
}

fn instance_sprite_top(app: &AppHandle, instance_id: &str) -> Option<f64> {
    app.state::<AppState>()
        .instances
        .lock()
        .ok()
        .and_then(|m| m.get(instance_id).and_then(|s| s.sprite_top))
}

fn apply_geometry_for(app: &AppHandle, instance_id: &str) -> Result<OverlayMetrics, String> {
    let label = overlay_label(instance_id);
    let overlay = app
        .get_webview_window(&label)
        .ok_or_else(|| "Окно персонажа не найдено".to_string())?;
    let cfg = read_config(app);
    let character = agent_character_value(&cfg, instance_id);
    let (size, side, top, bottom) = overlay_dimensions_for(&character);
    let width = size + side * 2;
    let height = size + top + bottom;
    let scale = overlay.scale_factor().unwrap_or(1.0);
    let physical_width = ((width as f64) * scale).round().max(1.0) as u32;
    let physical_height = ((height as f64) * scale).round().max(1.0) as u32;
    // Не дёргаем размер/позицию, если они уже такие: apply_geometry приходит на каждый
    // config-changed (слайдеры хаба), а лишний set_size/set_position = пересоздание WebView2
    // области, серия Moved-событий и перерасчёт чата впустую.
    let same_size = overlay
        .outer_size()
        .map(|s| s.width == physical_width && s.height == physical_height)
        .unwrap_or(false);
    if !same_size {
        overlay
            .set_size(PhysicalSize::new(physical_width, physical_height))
            .map_err(|error| format!("Не удалось изменить размер окна: {error}"))?;
    }
    let saved_x = character.get("pos_x").and_then(Value::as_i64);
    let saved_y = character.get("pos_y").and_then(Value::as_i64);
    let (mut x, mut y) = match (saved_x, saved_y) {
        (Some(saved_x), Some(saved_y)) => (saved_x as i32, saved_y as i32),
        _ => match monitor_work_area(&overlay) {
            Some((mx, my, mw, mh)) => (
                mx + mw as i32 - physical_width as i32 - (28.0 * scale).round() as i32,
                my + mh as i32 - physical_height as i32 - (28.0 * scale).round() as i32,
            ),
            None => (200, 200),
        },
    };
    if let Some((mx, my, mw, mh)) = monitor_bounds(&overlay) {
        let min_x = mx + 4;
        let min_y = my + 4;
        let max_x = (mx + mw as i32 - physical_width as i32 - 4).max(min_x);
        let max_y = (my + mh as i32 - physical_height as i32 - 4).max(min_y);
        x = x.clamp(min_x, max_x);
        y = y.clamp(min_y, max_y);
    }
    let same_pos = overlay
        .outer_position()
        .map(|p| p.x == x && p.y == y)
        .unwrap_or(false);
    if !same_pos {
        overlay
            .set_position(PhysicalPosition::new(x, y))
            .map_err(|error| format!("Не удалось переместить окно: {error}"))?;
    }
    // Кэшируем HWND и позицию для hit-test сабкласса (WM_NCHITTEST читает статичный реестр).
    let mask_update;
    {
        #[allow(clippy::type_complexity)]
        let mut sync_data: Option<(isize, i32, i32, Option<MaskRects>, bool)> = None;
        if let Ok(mut map) = app.state::<AppState>().instances.lock() {
            let st = map.entry(instance_id.to_string()).or_default();
            #[cfg(windows)]
            if st.hwnd.is_none() {
                if let Ok(h) = overlay.hwnd() {
                    set_instance_hwnd(st, h.0 as isize);
                }
            }
            st.win_x = x;
            st.win_y = y;
            st.mask_metrics = Some(MaskMetrics {
                size: size as f64,
                side: side as f64,
                top: top as f64,
                scale,
                win_w: width as f64,
                win_h: height as f64,
            });
            st.metrics_version = st.metrics_version.wrapping_add(1);
            mask_update = prepare_mask_update(st, &overlay_label(instance_id));
            sync_data = st
                .hwnd
                .map(|h| (h, st.win_x, st.win_y, st.mask.clone(), st.held));
        } else {
            mask_update = None;
        }
        if let Some((hwnd, wx, wy, mask, held_flag)) = sync_data {
            install_hit_test_subclass(hwnd);
            sync_hitbox_registry(hwnd, wx, wy, mask, held_flag);
        }
    }
    apply_mask_update(app, mask_update);
    let _ = position_chat_for(app, instance_id);
    let (work_x, work_y, work_width, work_height) =
        monitor_work_area(&overlay).unwrap_or((x, y, physical_width, physical_height));
    let (monitor_x, monitor_y, monitor_width, monitor_height) =
        monitor_bounds(&overlay).unwrap_or((work_x, work_y, work_width, work_height));
    Ok(OverlayMetrics {
        size,
        side,
        top,
        bottom,
        width,
        height,
        scale,
        x,
        y,
        work_x,
        work_y,
        work_width,
        work_height,
        monitor_x,
        monitor_y,
        monitor_width,
        monitor_height,
    })
}

/// Площадь пересечения двух прямоугольников `(x1, y1, x2, y2)` в пикселях.
fn rect_overlap_area(a: (i32, i32, i32, i32), b: (i32, i32, i32, i32)) -> i64 {
    let w = (a.2.min(b.2) - a.0.max(b.0)).max(0) as i64;
    let h = (a.3.min(b.3) - a.1.max(b.1)).max(0) as i64;
    w * h
}

/// Чистый расчёт позиции окна чата без перекрытия спрайта агента:
/// сначала пробует выбранную сторону (`chat_pos`), затем соседние и угловые смещения
/// к центру экрана, чтобы в углах чат плавно уходил от агента и не перекрывался им.
fn compute_chat_position(
    agent_rect: (i32, i32, i32, i32),
    chat_w: i32,
    chat_h: i32,
    gap: i32,
    chat_pos: &str,
    work_area: Option<(i32, i32, i32, i32)>,
) -> (i32, i32) {
    let (ax1, ay1, ax2, ay2) = agent_rect;
    let acx = (ax1 + ax2) / 2;
    let acy = (ay1 + ay2) / 2;

    let make_side = |side: &str| -> (i32, i32) {
        match side {
            "bottom" => (acx - chat_w / 2, ay2 + gap),
            "left" => (ax1 - chat_w - gap, acy - chat_h / 2),
            "right" => (ax2 + gap, acy - chat_h / 2),
            _ => (acx - chat_w / 2, ay1 - chat_h - gap),
        }
    };

    let Some((mx, my, mw, mh)) = work_area else {
        return make_side(chat_pos);
    };

    let min_x = mx + 6;
    let min_y = my + 6;
    let max_x = (mx + mw - chat_w - 6).max(min_x);
    let max_y = (my + mh - chat_h - 6).max(min_y);
    let center_x = mx + mw / 2;
    let center_y = my + mh / 2;

    // Порядок сторон: предпочтительная → перпендикулярная в сторону центра → противоположная → четвёртая.
    let horiz_towards_center = if acx <= center_x { "right" } else { "left" };
    let horiz_other = if horiz_towards_center == "right" {
        "left"
    } else {
        "right"
    };
    let vert_towards_center = if acy <= center_y { "bottom" } else { "top" };
    let vert_other = if vert_towards_center == "bottom" {
        "top"
    } else {
        "bottom"
    };

    let ordered_sides: [&str; 4] = match chat_pos {
        "bottom" => ["bottom", horiz_towards_center, "top", horiz_other],
        "left" => ["left", vert_towards_center, "right", vert_other],
        "right" => ["right", vert_towards_center, "left", vert_other],
        _ => ["top", horiz_towards_center, "bottom", horiz_other],
    };

    let mut candidates: Vec<(i32, i32)> = ordered_sides
        .iter()
        .map(|s| make_side(s))
        .collect();
    // Диагональные угловые кандидаты ближе к центру экрана (когда агент прижат прямо в угол).
    let diag_x = if acx <= center_x {
        ax2 + gap
    } else {
        ax1 - chat_w - gap
    };
    let diag_y = if acy <= center_y {
        ay2 + gap
    } else {
        ay1 - chat_h - gap
    };
    candidates.push((diag_x, ay1));
    candidates.push((diag_x, ay2 - chat_h));
    candidates.push((diag_x, diag_y));
    candidates.push((center_x - chat_w / 2, center_y - chat_h / 2));

    let agent_padded = (ax1 - gap / 2, ay1 - gap / 2, ax2 + gap / 2, ay2 + gap / 2);

    let mut best = (
        candidates[0].0.clamp(min_x, max_x),
        candidates[0].1.clamp(min_y, max_y),
    );
    let mut best_overlap = i64::MAX;
    let mut best_dist = i64::MAX;

    for (raw_x, raw_y) in candidates {
        let cx = raw_x.clamp(min_x, max_x);
        let cy = raw_y.clamp(min_y, max_y);
        let chat_rect = (cx, cy, cx + chat_w, cy + chat_h);
        let overlap = rect_overlap_area(chat_rect, agent_padded);
        if overlap == 0 {
            return (cx, cy);
        }
        let dcx = (cx + chat_w / 2 - center_x) as i64;
        let dcy = (cy + chat_h / 2 - center_y) as i64;
        let dist = dcx * dcx + dcy * dcy;
        if overlap < best_overlap || (overlap == best_overlap && dist < best_dist) {
            best = (cx, cy);
            best_overlap = overlap;
            best_dist = dist;
        }
    }

    best
}

fn position_chat_for(app: &AppHandle, instance_id: &str) -> Result<(), String> {
    position_chat_impl(app, instance_id, true)
}

fn position_chat_snap(app: &AppHandle, instance_id: &str) -> Result<(), String> {
    position_chat_impl(app, instance_id, false)
}

fn position_chat_impl(app: &AppHandle, instance_id: &str, smooth: bool) -> Result<(), String> {
    let chat = match app.get_webview_window(&chat_label(instance_id)) {
        Some(w) => w,
        None => return Ok(()),
    };
    if !chat.is_visible().unwrap_or(false) && smooth {
        return Ok(());
    }
    let overlay = match app.get_webview_window(&overlay_label(instance_id)) {
        Some(w) => w,
        None => return Ok(()),
    };
    let overlay_position = overlay
        .outer_position()
        .map_err(|error| format!("Позиция оверлея недоступна: {error}"))?;
    let chat_size = chat
        .outer_size()
        .map_err(|error| format!("Размер чата недоступен: {error}"))?;
    let cfg = read_config(app);
    let character = agent_character_value(&cfg, instance_id);
    let (size, side, top, _bottom) = overlay_dimensions_for(&character);
    let scale = overlay.scale_factor().unwrap_or(1.0);
    let appearance = cfg.get("appearance").cloned().unwrap_or_else(|| json!({}));
    let chat_pos = appearance
        .get("chat_pos")
        .and_then(Value::as_str)
        .unwrap_or("top")
        .to_string();
    let sprite_top = instance_sprite_top(app, instance_id);
    let visual_top = sprite_top
        .unwrap_or(((top as f64) + (size as f64) * 0.12) * scale)
        .round() as i32;
    let ax1 = overlay_position.x + ((side as f64) * scale).round() as i32;
    let ay1 = overlay_position.y + visual_top;
    let ax2 = ax1 + ((size as f64) * scale).round() as i32;
    let ay2 = overlay_position.y + (((top + size) as f64) * scale).round() as i32;
    let gap = (12.0 * scale).round() as i32;
    let cw = chat_size.width as i32;
    let ch = chat_size.height as i32;
    let work = monitor_work_area(&overlay).map(|(mx, my, mw, mh)| (mx, my, mw as i32, mh as i32));

    let (tx, ty) = compute_chat_position((ax1, ay1, ax2, ay2), cw, ch, gap, &chat_pos, work);

    if !smooth {
        if let Some(state) = app.try_state::<AppState>() {
            if let Ok(mut map) = state.instances.lock() {
                let st = map.entry(instance_id.to_string()).or_default();
                st.chat_target = Some((tx, ty));
                st.chat_current = Some((tx as f64, ty as f64));
            }
        }
        return chat
            .set_position(PhysicalPosition::new(tx, ty))
            .map_err(|error| format!("Не удалось позиционировать чат: {error}"));
    }

    // Плавный сдвиг окна чата к цели (например, когда агент въезжает в угол
    // и чат перескакивает в свободную сторону ближе к центру).
    let should_spawn = if let Some(state) = app.try_state::<AppState>() {
        if let Ok(mut map) = state.instances.lock() {
            let st = map.entry(instance_id.to_string()).or_default();
            if st.chat_current.is_none() {
                if let Ok(cur) = chat.outer_position() {
                    st.chat_current = Some((cur.x as f64, cur.y as f64));
                } else {
                    st.chat_current = Some((tx as f64, ty as f64));
                }
            }
            st.chat_target = Some((tx, ty));
            if !st.chat_animating {
                st.chat_animating = true;
                true
            } else {
                false
            }
        } else {
            false
        }
    } else {
        return chat
            .set_position(PhysicalPosition::new(tx, ty))
            .map_err(|error| format!("Не удалось позиционировать чат: {error}"));
    };

    if should_spawn {
        let app_handle = app.clone();
        let inst = instance_id.to_string();
        std::thread::spawn(move || {
            loop {
                let next_pos: Option<(i32, i32, bool)> =
                    app_handle.try_state::<AppState>().and_then(|state| {
                        let mut map = state.instances.lock().ok()?;
                        let st = map.get_mut(&inst)?;
                        let (tx, ty) = st.chat_target?;
                        let (cx, cy) = st.chat_current.unwrap_or((tx as f64, ty as f64));
                        let dx = (tx as f64) - cx;
                        let dy = (ty as f64) - cy;
                        if dx.abs() < 1.5 && dy.abs() < 1.5 {
                            st.chat_current = Some((tx as f64, ty as f64));
                            st.chat_animating = false;
                            Some((tx, ty, true))
                        } else {
                            let nx = cx + dx * 0.28;
                            let ny = cy + dy * 0.28;
                            st.chat_current = Some((nx, ny));
                            Some((nx.round() as i32, ny.round() as i32, false))
                        }
                    });
                let Some((px, py, done)) = next_pos else {
                    break;
                };
                if let Some(chat_win) = app_handle.get_webview_window(&chat_label(&inst)) {
                    if !chat_win.is_visible().unwrap_or(false) {
                        if let Some(state) = app_handle.try_state::<AppState>() {
                            if let Ok(mut map) = state.instances.lock() {
                                if let Some(st) = map.get_mut(&inst) {
                                    st.chat_animating = false;
                                }
                            }
                        }
                        break;
                    }
                    let _ = chat_win.set_position(PhysicalPosition::new(px, py));
                } else {
                    break;
                }
                if done {
                    break;
                }
                std::thread::sleep(Duration::from_millis(16));
            }
        });
    }
    Ok(())
}

#[tauri::command]
fn apply_overlay_geometry(
    app: AppHandle,
    instance_id: Option<String>,
) -> Result<OverlayMetrics, String> {
    apply_geometry_for(&app, &resolve_agent_id(instance_id))
}

#[tauri::command]
fn set_sprite_metrics(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    offset_y: f64,
    instance_id: Option<String>,
) -> Result<(), String> {
    let instance_id = resolve_agent_id(instance_id);
    if let Ok(mut map) = state.instances.lock() {
        map.entry(instance_id.clone()).or_default().sprite_top = Some(offset_y.max(0.0));
    }
    let _ = position_chat_for(&app, &instance_id);
    Ok(())
}

// Запас под тень спрайта (CSS drop-shadow(0 8px 10px)): выступ ~10px по бокам, ~18px
// вниз, ~2px вверх. РАСШИРЯЕТ ТОЛЬКО ОТРИСОВКУ (оконный регион), но не маску попадания.
const SHADOW_PAD_X: f64 = 12.0;
const SHADOW_PAD_TOP: f64 = 6.0;
const SHADOW_PAD_BOTTOM: f64 = 20.0;

/// Результат пересборки маски: что применить после снятия блокировки instances.
struct MaskUpdate {
    hwnd: isize,
    label: String,
    /// Регион окна (отрисовка) — если изменился с прошлой сборки; None — не трогать.
    region: Option<Vec<(i32, i32, i32, i32)>>,
    /// Логические прямоугольники маски попадания для оверлея (событие sprite-mask):
    /// JS проверяет по ним pointerdown/контекстное меню той же геометрией.
    logical: Vec<[f64; 4]>,
}

/// Пересобирает единую маску, если изменилась хоть одна компонента ключа кэша
/// (угол, масштаб, силуэт, метрики). Вызывается под уже захваченным
/// локом instances: только вычисления и счётчики — Win32-вызовы и emit делает
/// apply_mask_update после снятия лока.
fn prepare_mask_update(st: &mut InstanceState, label: &str) -> Option<MaskUpdate> {
    let m = st.mask_metrics?;
    let key = overlay_mask::MaskKey {
        angle: overlay_mask::angle_bucket(st.angle, overlay_mask::ANGLE_BUCKET_DEG),
        scale: overlay_mask::scale_bucket(m.scale),
        silhouette_version: st.silhouette_version,
        metrics_version: st.metrics_version,
        bulb: false,
    };
    if st.mask_key == Some(key) {
        return None;
    }
    st.mask_key = Some(key);
    let win = (m.win_w, m.win_h);
    let (hit_logical, region_logical) = match st.silhouette.as_deref() {
        Some(sil) => {
            let rects = overlay_mask::mask_rects(
                sil,
                m.pivot(),
                overlay_mask::effective_angle(st.angle),
                win,
                overlay_mask::MASK_GRID,
                overlay_mask::MASK_MARGIN,
                overlay_mask::MASK_RECT_BUDGET,
            );
            // Одна геометрия, две проекции: hit — ровно маска, регион — маска
            // с запасом под тень (запас рисует тень, но не ловит клики).
            let hit = rects.clone();
            let region: Vec<[f64; 4]> = rects
                .iter()
                .map(|r| {
                    overlay_mask::clamp_rect(
                        overlay_mask::pad_rect(
                            *r,
                            SHADOW_PAD_X,
                            SHADOW_PAD_TOP,
                            SHADOW_PAD_X,
                            SHADOW_PAD_BOTTOM,
                        ),
                        win,
                    )
                })
                .collect();
            (hit, region)
        }
        None => (Vec::new(), Vec::new()),
    };
    let mask = Arc::new(overlay_mask::rects_to_physical(&hit_logical, m.scale, win));
    st.mask = Some(mask.clone());
    let region = overlay_mask::rects_to_physical(&region_logical, m.scale, win);
    let region_changed = st.region_rects != region;
    if region_changed {
        st.region_rects = region.clone();
    }
    Some(MaskUpdate {
        hwnd: st.hwnd?,
        label: label.to_string(),
        region: if region_changed { Some(region) } else { None },
        logical: hit_logical,
    })
}

/// Применяет пересобранную маску: регион окна (отрисовка) и событие оверлею
/// (маска попадания для JS). Реестр hit-test обновляет sync_hitbox_registry.
fn apply_mask_update(app: &AppHandle, update: Option<MaskUpdate>) {
    let Some(u) = update else { return };
    if let Some(region) = u.region {
        apply_window_region(u.hwnd, &region);
    }
    let _ = app.emit_to(
        u.label.as_str(),
        "sprite-mask",
        json!({ "rects": u.logical }),
    );
}

/// Новый HWND рисуется без региона и маски: сбрасываем кэш, чтобы обе вещи
/// применились к окну заново после пересоздания WebView.
fn set_instance_hwnd(st: &mut InstanceState, hwnd: isize) {
    if st.hwnd != Some(hwnd) {
        st.hwnd = Some(hwnd);
        st.mask_key = None;
        st.region_rects.clear();
    }
}

#[tauri::command]
// Поверхность параметров задана invoke-API оверлея; не дробить.
#[allow(clippy::too_many_arguments)]
fn set_hitbox_metrics(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    instance_id: Option<String>,
    win_x: Option<i32>,
    win_y: Option<i32>,
    held: Option<bool>,
    angle: Option<f64>,
) -> Result<(), String> {
    let instance_id = resolve_agent_id(instance_id);
    if let Some(a) = angle {
        if !a.is_finite() {
            return Ok(());
        }
    }
    let (sync_data, update) = {
        let Ok(mut map) = state.instances.lock() else {
            return Ok(());
        };
        let st = map.entry(instance_id.clone()).or_default();
        if let Some(v) = win_x {
            st.win_x = v;
        }
        if let Some(v) = win_y {
            st.win_y = v;
        }
        if let Some(v) = held {
            st.held = v;
        }
        if let Some(v) = angle {
            st.angle = v;
        }
        let update = prepare_mask_update(st, &overlay_label(&instance_id));
        let sync = st
            .hwnd
            .map(|h| (h, st.win_x, st.win_y, st.mask.clone(), st.held));
        (sync, update)
    };
    apply_mask_update(&app, update);
    if let Some((hwnd, wx, wy, mask, held_flag)) = sync_data {
        sync_hitbox_registry(hwnd, wx, wy, mask, held_flag);
    }
    Ok(())
}

/// Замер альфы текущей эмоции от оверлея: прогоны непрозрачных пикселей (растровые
/// эмоции) либо прямоугольник (пользовательская обрезка из хаба / SVG-фолбэк),
/// плюс прямоугольник показа картинки в окне. Из силуэта и угла/масштаба Rust
/// пересобирает единую маску — регион и hit-test строятся из одной геометрии.
#[tauri::command]
// Поверхность параметров задана invoke-API оверлея; не дробить.
#[allow(clippy::too_many_arguments)]
fn set_sprite_silhouette(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    instance_id: Option<String>,
    display: [f64; 4],
    sample_w: u32,
    sample_h: u32,
    runs: Vec<Vec<f64>>,
    rect: Option<[f64; 4]>,
) -> Result<(), String> {
    let instance_id = resolve_agent_id(instance_id);
    if !(display[2] > 0.0 && display[3] > 0.0) {
        return Ok(());
    }
    if let Some(r) = rect {
        if !(r[2] > r[0] && r[3] > r[1]) {
            return Ok(());
        }
    }
    let parsed: Vec<Vec<(f64, f64)>> = runs
        .into_iter()
        .map(|row| {
            row.chunks(2)
                .filter(|pair| pair.len() == 2)
                .map(|pair| (pair[0], pair[1]))
                .filter(|(a, b)| b > a)
                .collect()
        })
        .collect();
    let (sync_data, update) = {
        let Ok(mut map) = state.instances.lock() else {
            return Ok(());
        };
        let st = map.entry(instance_id.clone()).or_default();
        st.silhouette = Some(Arc::new(overlay_mask::Silhouette {
            display,
            sample_w,
            sample_h,
            runs: parsed,
            rect,
        }));
        st.silhouette_version = st.silhouette_version.wrapping_add(1);
        let update = prepare_mask_update(st, &overlay_label(&instance_id));
        let sync = st
            .hwnd
            .map(|h| (h, st.win_x, st.win_y, st.mask.clone(), st.held));
        (sync, update)
    };
    apply_mask_update(&app, update);
    if let Some((hwnd, wx, wy, mask, held_flag)) = sync_data {
        sync_hitbox_registry(hwnd, wx, wy, mask, held_flag);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Hit-test оверлеев на уровне Win32: регион по силуэту + WM_NCHITTEST + WS_EX_TRANSPARENT.
// Почему протекали клики раньше: сабкласс и WS_EX_TRANSPARENT ставились только на родительское
// окно Tauri, а клики принимает дочернее окно WebView2 (Chrome_WidgetWin) — WindowFromPoint
// находит ребёнка раньше, и родительские хит-тесты для этих кликов не вызываются вовсе.
// Итог: (A) SetWindowRgn по силуэту спрайта — ОС мгновенно режет всё вне силуэта;
// (B) сабкласс WM_NCHITTEST на родителе И детях; (C) WS_EX_TRANSPARENT на всей семье окон
// по курсору — закрывает прозрачные промежутки внутри силуэта. Подробнее — у функций ниже.
//
// CSS pointer-events:none НЕ работает для прозрачных окон Tauri/WebView2 на Windows:
// ОС отдаёт клик окну по его прямоугольному frame, тело страницы при этом клика не видит.
// SetWindowRgn тоже не подходит: регион окна ограничивает и ВИДИМУЮ область —
// с пустым регионом агент становился невидимым, пока на него не наведут курсор.
//
// Правильный путь — сабклассинг оконной процедуры оверлея: на WM_NCHITTEST возвращаем
// HTTRANSPARENT, когда курсор вне видимого хитбокса (клик уходит окнам под оверлеем,
// а окно продолжает рисоваться), и HTCLIENT (через предыдущую процедуру), когда внутри.
// Во время перетаскивания (held) хит-тест всегда активен, чтобы захват не прерывался.
// Никаких фоновых потоков и вызовов Tauri API с бэкграунда: сабкласс работает в главном
// потоке окна и читает только статичный реестр хитбоксов (обновляется командами).
// ---------------------------------------------------------------------------

// Прямоугольники единой маски (физические px окна) — общие для реестра hit-test
// и обеих его реализаций.
type MaskRects = Arc<Vec<(i32, i32, i32, i32)>>;

// Реестр и его запись используются только Windows-реализациями ниже.
#[cfg_attr(not(windows), allow(dead_code))]
/// Запись реестра hit-test: (win_x, win_y, маска, held) — позиция-фолбэк и маска окна.
type HitboxEntry = (i32, i32, Option<MaskRects>, bool);

#[cfg_attr(not(windows), allow(dead_code))]
/// Реестр hit-test: HWND родителя оверлея -> запись.
type HitboxRegistry = std::collections::HashMap<isize, HitboxEntry>;

#[cfg(windows)]
fn hitbox_registry() -> &'static std::sync::Mutex<HitboxRegistry> {
    static REGISTRY: std::sync::OnceLock<std::sync::Mutex<HitboxRegistry>> =
        std::sync::OnceLock::new();
    REGISTRY.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

#[cfg(windows)]
fn point_in_rects(x: i32, y: i32, rects: &[(i32, i32, i32, i32)]) -> bool {
    rects
        .iter()
        .any(|(l, t, r, b)| x >= *l && x < *r && y >= *t && y < *b)
}

#[cfg(windows)]
fn enum_child_hwnds(parent: isize) -> Vec<isize> {
    use std::ffi::c_void;
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::EnumChildWindows;

    unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
        let out = lparam.0 as *mut Vec<isize>;
        if !out.is_null() {
            (*out).push(hwnd.0 as isize);
        }
        windows::core::BOOL(1)
    }

    if parent == 0 {
        return Vec::new();
    }
    let mut out: Vec<isize> = Vec::new();
    let _ = unsafe {
        EnumChildWindows(
            Some(HWND(parent as *mut c_void)),
            Some(collect),
            LPARAM(&mut out as *mut Vec<isize> as isize),
        )
    };
    out
}

#[cfg(not(windows))]
// Заглушка для сборок вне Windows: Windows-версия объявлена ниже.
#[allow(dead_code)]
fn enum_child_hwnds(_parent: isize) -> Vec<isize> {
    Vec::new()
}

#[cfg(windows)]
fn sync_hitbox_registry(hwnd: isize, win_x: i32, win_y: i32, mask: Option<MaskRects>, held: bool) {
    if hwnd == 0 {
        return;
    }
    if let Ok(mut map) = hitbox_registry().lock() {
        map.insert(hwnd, (win_x, win_y, mask, held));
    }
}

#[cfg(not(windows))]
fn sync_hitbox_registry(
    _hwnd: isize,
    _win_x: i32,
    _win_y: i32,
    _mask: Option<MaskRects>,
    _held: bool,
) {
}

// Comctl32 хранит цепочку процедур, в том числе при пересоздании окон WebView2.
// Все дети читают метрики родителя; повторная установка с тем же ID идемпотентна.
#[cfg(windows)]
fn install_hit_test_subclass(parent: isize) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::{
        Shell::SetWindowSubclass, WindowsAndMessaging::GetWindowThreadProcessId,
    };
    if parent == 0 {
        return;
    }
    for target in std::iter::once(parent).chain(enum_child_hwnds(parent)) {
        let hwnd = HWND(target as *mut std::ffi::c_void);
        unsafe {
            // Нельзя ставить сабкласс на чужой поток (включая дочерние окна Chromium).
            if GetWindowThreadProcessId(hwnd, None) == GetCurrentThreadId() {
                let _ = SetWindowSubclass(hwnd, Some(hit_test_wndproc), 1, parent as usize);
            }
        }
    }
}

#[cfg(not(windows))]
fn install_hit_test_subclass(_parent: isize) {}

#[cfg(windows)]
fn cleanup_hit_test_subclass(hwnd: isize) {
    if let Ok(mut map) = hitbox_registry().lock() {
        map.remove(&hwnd);
    }
}

#[cfg(not(windows))]
fn cleanup_hit_test_subclass(_hwnd: isize) {}

#[cfg(windows)]
unsafe extern "system" fn hit_test_wndproc(
    hwnd: windows::Win32::Foundation::HWND,
    msg: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
    id: usize,
    parent: usize,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::Foundation::LRESULT;
    use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{WM_NCDESTROY, WM_NCHITTEST};
    if msg == WM_NCDESTROY {
        let _ = RemoveWindowSubclass(hwnd, Some(hit_test_wndproc), id);
    } else if msg == WM_NCHITTEST {
        let key = parent as isize;
        let entry = hitbox_registry()
            .lock()
            .ok()
            .and_then(|map| map.get(&key).cloned());
        if let Some((win_x, win_y, mask, held)) = entry {
            if !held {
                // WM_NCHITTEST: lParam — экранные координаты, упакованные в 16-битные знаковые поля.
                let sx = ((lparam.0 & 0xFFFF) as u16) as i16 as i32;
                let sy = (((lparam.0 >> 16) & 0xFFFF) as u16) as i16 as i32;
                // Координаты маски отсчитываются от родителя, а не от WebView2.
                let origin = windows::Win32::Foundation::HWND(parent as *mut std::ffi::c_void);
                let (ox, oy) = {
                    use windows::Win32::Foundation::RECT;
                    use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;
                    let mut rect = RECT::default();
                    if unsafe { GetWindowRect(origin, &mut rect) }.is_ok() {
                        (rect.left, rect.top)
                    } else {
                        (win_x, win_y)
                    }
                };
                let inside = mask.is_some_and(|rects| point_in_rects(sx - ox, sy - oy, &rects));
                if !inside {
                    // HTTRANSPARENT: клик проходит сквозь окно, окно при этом остаётся видимым.
                    return LRESULT(-1);
                }
            }
        }
    }

    DefSubclassProc(hwnd, msg, wparam, lparam)
}

// ---------------------------------------------------------------------------
// Дополнение к сабклассу: переключение WS_EX_TRANSPARENT по позиции курсора.
//
// Практика показала, что одного WM_NCHITTEST мало: у прозрачных (layered) окон WebView2
// хит-тест на уровне ОС может не доходить до нашей оконной процедуры, и прямоугольная
// область окна продолжает перехватывать клики. Поэтому фоновый поток (только закэшированные
// снимок + прямые Win32-вызовы, никаких Tauri API и никаких вызовов под локом) ставит/снимает
// WS_EX_TRANSPARENT: курсор внутри хитбокса или агент удерживается -> окно кликабельно,
// снаружи -> клики уходят окнам под оверлеем, окно при этом не скрывается.
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn start_hit_test_watcher(app: AppHandle) {
    std::thread::spawn(move || {
        use std::ffi::c_void;
        use windows::Win32::Foundation::RECT;
        use windows::Win32::Foundation::{HWND, POINT};
        use windows::Win32::Graphics::Gdi::{RedrawWindow, RDW_ALLCHILDREN, RDW_INVALIDATE};
        use windows::Win32::UI::WindowsAndMessaging::{
            GetCursorPos, GetWindowLongPtrW, GetWindowRect, SetWindowLongPtrW, SetWindowPos,
            GWL_EXSTYLE, HWND_TOP, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
            WS_EX_TRANSPARENT,
        };

        // Ключ — HWND родителя (isize), без клонирования String-ключей инстансов на каждый тик.
        let mut last_interactive: std::collections::HashMap<isize, bool> =
            std::collections::HashMap::new();

        loop {
            std::thread::sleep(Duration::from_millis(33));

            let mut cursor = POINT { x: 0, y: 0 };
            if unsafe { GetCursorPos(&mut cursor) }.is_err() {
                continue;
            }

            // Снимок без String-клонов: (hwnd, запись реестра — позиция-фолбэк, маска, held).
            let snapshot: Vec<(isize, HitboxEntry)> = {
                let state = app.state::<AppState>();
                let Ok(map) = state.instances.lock() else {
                    continue;
                };
                map.values()
                    .filter_map(|st| {
                        st.hwnd
                            .filter(|h| *h != 0)
                            .map(|h| (h, (st.win_x, st.win_y, st.mask.clone(), st.held)))
                    })
                    .collect()
            };

            last_interactive.retain(|hwnd, _| snapshot.iter().any(|(h, _)| h == hwnd));

            for (parent_isize, (cached_x, cached_y, mask, held)) in snapshot {
                // Живая позиция окна прямым Win32 (не Tauri API — deadlock'а старта это не возвращает):
                // закэшированная от JS позиция отставала в драге на десятки мс и давала неверную зону.
                let (win_x, win_y) = {
                    let parent = HWND(parent_isize as *mut c_void);
                    let mut rect = RECT::default();
                    if unsafe { GetWindowRect(parent, &mut rect) }.is_ok() {
                        (rect.left, rect.top)
                    } else {
                        (cached_x, cached_y)
                    }
                };
                // Хитбокса ещё нет (метрики не приехали) — окно полностью прозрачно для мыши:
                // раньше тут был `continue`, и окно до первого замера блокировало весь прямоугольник.
                let inside = match &mask {
                    Some(rects) => point_in_rects(cursor.x - win_x, cursor.y - win_y, rects),
                    None => false,
                };
                let interactive = held || inside;

                if last_interactive.get(&parent_isize).copied() == Some(interactive) {
                    continue;
                }
                // КРИТИЧНО: стиль ставим на родителя И на всех детей (WebView2-виджеты).
                // WS_EX_TRANSPARENT только на родителе не прозрачит ребёнка, а именно ребёнок
                // принимает клики — это и была причина «мёртвой зоны» вокруг персонажа.
                let mut targets: Vec<isize> = vec![parent_isize];
                targets.extend(enum_child_hwnds(parent_isize));
                for target in targets {
                    let hwnd = HWND(target as *mut c_void);
                    unsafe {
                        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
                        let bit = WS_EX_TRANSPARENT.0 as isize;
                        let new_style = if interactive {
                            style & !bit
                        } else {
                            style | bit
                        };
                        if new_style != style {
                            let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_style);
                            // Как в 1.2.9: возвращаем окно наверх без активации и смены размера.
                            let _ = SetWindowPos(
                                hwnd,
                                Some(HWND_TOP),
                                0,
                                0,
                                0,
                                0,
                                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                            );
                        }
                    }
                }
                // После смены стиля всей группы запрашиваем перерисовку без очистки фона.
                // Только на переходе, а не при каждом опросе курсора.
                unsafe {
                    let parent = HWND(parent_isize as *mut c_void);
                    let _ =
                        RedrawWindow(Some(parent), None, None, RDW_INVALIDATE | RDW_ALLCHILDREN);
                }
                last_interactive.insert(parent_isize, interactive);
            }
        }
    });
}

#[cfg(not(windows))]
fn start_hit_test_watcher(app: AppHandle) {
    let _ = app;
}

// ---------------------------------------------------------------------------
// Оконный регион по силуэту спрайта (слой A хит-теста).
// SetWindowRgn — единственный механизм, который ОС применяет безусловно: всё вне
// региона не рисуется И не принимает клики, регион едет вместе с окном.
// Прямоугольники считает Rust из единой маски (prepare_mask_update): повёрнутый
// силуэт с запасом под тень + прямоугольник лампочки с запасом под box-shadow.
// Пустой список = снять регион (всё окно).
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn apply_window_region(hwnd_isize: isize, rects: &[(i32, i32, i32, i32)]) {
    use std::ffi::c_void;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Gdi::{CombineRgn, CreateRectRgn, SetWindowRgn, HRGN, RGN_OR};

    if hwnd_isize == 0 {
        return;
    }
    let hwnd = HWND(hwnd_isize as *mut c_void);
    if rects.is_empty() {
        let _ = unsafe { SetWindowRgn(hwnd, None, true) };
        return;
    }
    unsafe {
        let mut iter = rects.iter();
        let first = *iter.next().unwrap_or(&(0, 0, 0, 0));
        let mut combined = CreateRectRgn(first.0, first.1, first.2, first.3);
        if combined.is_invalid() {
            return;
        }
        for (l, t, r, b) in iter {
            let part = CreateRectRgn(*l, *t, *r, *b);
            if part.is_invalid() {
                continue;
            }
            let merged: HRGN = CreateRectRgn(0, 0, 0, 0);
            if merged.is_invalid() {
                let _ = windows::Win32::Graphics::Gdi::DeleteObject(part.into());
                continue;
            }
            let _ = CombineRgn(Some(merged), Some(combined), Some(part), RGN_OR);
            let _ = windows::Win32::Graphics::Gdi::DeleteObject(combined.into());
            let _ = windows::Win32::Graphics::Gdi::DeleteObject(part.into());
            combined = merged;
        }
        // SetWindowRgn забирает владение регионом при успехе (bRedraw=true перерисовывает окно).
        if SetWindowRgn(hwnd, Some(combined), true) == 0 {
            let _ = windows::Win32::Graphics::Gdi::DeleteObject(combined.into());
        }
    }
}

#[cfg(not(windows))]
fn apply_window_region(_hwnd: isize, _rects: &[(i32, i32, i32, i32)]) {}

// app используется только в Windows-ветке ниже.
#[cfg_attr(not(windows), allow(unused_variables))]
#[tauri::command]
fn save_position(app: AppHandle, x: i32, y: i32, agent_id: Option<String>) -> Result<(), String> {
    let agent_id = resolve_agent_id(agent_id);
    let mut cfg = read_config(&app);
    cfg["character"]["pos_x"] = json!(x);
    cfg["character"]["pos_y"] = json!(y);
    if let Some(agent) = find_agent_mut(&mut cfg, &agent_id) {
        agent["pos_x"] = json!(x);
        agent["pos_y"] = json!(y);
    }
    write_config(&app, &cfg)
}

// ---------------------------------------------------------------------------
// Команды: окна и трей
// ---------------------------------------------------------------------------

fn show_hub_impl(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("hub") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

fn ensure_instance_windows(
    app: &AppHandle,
    instance_id: &str,
) -> Result<(WebviewWindow, WebviewWindow), String> {
    if let (Some(overlay), Some(chat)) = (
        app.get_webview_window(&overlay_label(instance_id)),
        app.get_webview_window(&chat_label(instance_id)),
    ) {
        return Ok((overlay, chat));
    }
    if let Ok(mut map) = app.state::<AppState>().instances.lock() {
        map.entry(instance_id.to_string()).or_default();
    }
    let cfg = read_config(app);
    let appearance = cfg.get("appearance").cloned().unwrap_or_else(|| json!({}));
    let cw = appearance
        .get("chat_width")
        .and_then(Value::as_i64)
        .unwrap_or(404)
        .clamp(320, 960) as u32;
    let ch = appearance
        .get("chat_height")
        .and_then(Value::as_i64)
        .unwrap_or(516)
        .clamp(380, 960) as u32;
    let character = agent_character_value(&cfg, instance_id);
    let (size, side, top, bottom) = overlay_dimensions_for(&character);
    let ow = size + side * 2;
    let oh = size + top + bottom;
    let overlay_url = format!("overlay.html?instance={instance_id}&agent={instance_id}");
    let chat_url = format!("chat.html?instance={instance_id}&agent={instance_id}");
    let overlay = WebviewWindowBuilder::new(
        app,
        overlay_label(instance_id),
        tauri::WebviewUrl::App(overlay_url.into()),
    )
    .title("Glebus")
    .inner_size(ow as f64, oh as f64)
    .transparent(true)
    .decorations(false)
    .always_on_top(true)
    .skip_taskbar(true)
    .shadow(false)
    .resizable(false)
    .visible(false)
    .focused(false)
    .build()
    .map_err(|error| format!("Не удалось создать окно персонажа: {error}"))?;
    let chat = WebviewWindowBuilder::new(
        app,
        chat_label(instance_id),
        tauri::WebviewUrl::App(chat_url.into()),
    )
    .title("Glebus — chat")
    .inner_size(cw as f64, ch as f64)
    .min_inner_size(320.0, 380.0)
    .max_inner_size(960.0, 960.0)
    .transparent(true)
    .decorations(false)
    .always_on_top(true)
    .skip_taskbar(true)
    .shadow(false)
    .resizable(true)
    .visible(false)
    .build()
    .map_err(|error| format!("Не удалось создать окно чата: {error}"))?;
    // Кэшируем HWND свежесозданного оверлея и ставим hit-test сабкласс сразу при создании.
    #[cfg(windows)]
    let overlay_hwnd_isize: isize = overlay.hwnd().map(|h| h.0 as isize).unwrap_or(0);
    #[cfg(not(windows))]
    let overlay_hwnd_isize: isize = 0;
    if overlay_hwnd_isize != 0 {
        if let Ok(mut map) = app.state::<AppState>().instances.lock() {
            set_instance_hwnd(
                map.entry(instance_id.to_string()).or_default(),
                overlay_hwnd_isize,
            );
        }
        install_hit_test_subclass(overlay_hwnd_isize);
    }
    // Следим за движением оверлея этого инстанса, чтобы чат ехал следом; при уничтожении окна
    // чистим статичный реестр сабкласса (HWND может быть переиспользован следующим окном).
    let handle = app.clone();
    let moved_instance = instance_id.to_string();
    overlay.on_window_event(move |event| match event {
        WindowEvent::Moved(_) => {
            let _ = position_chat_for(&handle, &moved_instance);
        }
        WindowEvent::Destroyed => {
            cleanup_hit_test_subclass(overlay_hwnd_isize);
        }
        _ => {}
    });
    Ok((overlay, chat))
}

fn launch_pet_impl(app: &AppHandle) -> Result<String, String> {
    launch_instance_impl(app, "main", true)
}

fn launch_instance_impl(app: &AppHandle, agent_id: &str, hide_hub: bool) -> Result<String, String> {
    let instance_id = sanitize_plain_id(agent_id).unwrap_or_else(|| "main".to_string());
    let (overlay, _chat) = ensure_instance_windows(app, &instance_id)?;
    let _ = apply_geometry_for(app, &instance_id);
    overlay
        .show()
        .map_err(|error| format!("Не удалось показать персонажа: {error}"))?;
    let _ = overlay.set_always_on_top(true);
    // ensure_instance_windows регистрирует инстанс ДО показа окна; если в реестре его почему-то нет — добавляем сейчас,
    // чтобы list_instances сразу возвращал его и хаб мог перерисовать кнопки.
    if let Ok(mut map) = app.state::<AppState>().instances.lock() {
        map.entry(instance_id.clone()).or_default();
    }
    if hide_hub {
        if let Some(hub) = app.get_webview_window("hub") {
            let _ = hub.hide();
        }
    }
    let _ = app.emit_to("hub", "instances-changed", json!({}));
    Ok(instance_id)
}

fn stop_instance_impl(app: &AppHandle, instance_id: &str) -> Result<(), String> {
    let instance_id =
        sanitize_plain_id(instance_id).ok_or_else(|| "Некорректный id инстанса".to_string())?;
    // Метрики удаляются в Destroyed; сабкласс снимается при WM_NCDESTROY.
    // Остановка агента отменяет активное выполнение инструментов.
    if let Some(state) = app.try_state::<AppState>() {
        cancel_active_run(&state, Some(&instance_id), None);
        if let Ok(mut map) = state.instances.lock() {
            map.remove(&instance_id);
        }
    }
    if let Some(chat) = app.get_webview_window(&chat_label(&instance_id)) {
        let _ = chat.close();
    }
    if let Some(overlay) = app.get_webview_window(&overlay_label(&instance_id)) {
        let _ = overlay.close();
    }
    let _ = app.emit_to("hub", "instances-changed", json!({}));
    Ok(())
}

fn list_instances_impl(app: &AppHandle) -> Vec<String> {
    // Истинный «запущен» = окно оверлея реально существует и видимо.
    // Реестр инстансов сам по себе может содержать записи от ensure_*_windows
    // (создание скрытых окон для чата/трея), которые в хабе ошибочно показывались запущенными.
    let mut ids: Vec<String> = Vec::new();
    if let Ok(map) = app.state::<AppState>().instances.lock() {
        for id in map.keys() {
            let label = overlay_label(id);
            if let Some(w) = app.get_webview_window(&label) {
                if w.is_visible().unwrap_or(false) {
                    ids.push(id.clone());
                }
            }
        }
    }
    ids.sort();
    ids
}

fn primary_instance_id(app: &AppHandle) -> String {
    let ids = list_instances_impl(app);
    if ids.iter().any(|id| id == "main") {
        return "main".to_string();
    }
    ids.into_iter().next().unwrap_or_else(|| "main".to_string())
}

fn toggle_overlay_impl(app: &AppHandle) {
    let instance_id = primary_instance_id(app);
    if let Ok((overlay, chat)) = ensure_instance_windows(app, &instance_id) {
        if overlay.is_visible().unwrap_or(false) {
            let _ = overlay.hide();
            let _ = chat.hide();
        } else {
            let _ = apply_geometry_for(app, &instance_id);
            let _ = overlay.show();
            let _ = overlay.set_always_on_top(true);
        }
    }
}

fn show_chat_for(app: &AppHandle, instance_id: &str) -> Result<(), String> {
    let instance_id = sanitize_plain_id(instance_id).unwrap_or_else(|| "main".to_string());
    let (_overlay, chat) = ensure_instance_windows(app, &instance_id)?;
    let _ = position_chat_snap(app, &instance_id);
    chat.show()
        .map_err(|error| format!("Не удалось показать чат: {error}"))?;
    let _ = chat.set_always_on_top(true);
    let _ = position_chat_snap(app, &instance_id);
    let _ = chat.set_focus();
    Ok(())
}

fn toggle_chat_for(app: &AppHandle, instance_id: &str) -> Result<(), String> {
    let instance_id = sanitize_plain_id(instance_id).unwrap_or_else(|| "main".to_string());
    let (_overlay, chat) = ensure_instance_windows(app, &instance_id)?;
    if chat.is_visible().unwrap_or(false) {
        let _ = chat.hide();
        Ok(())
    } else {
        show_chat_for(app, &instance_id)
    }
}

#[tauri::command]
fn launch_pet(app: AppHandle) -> Result<String, String> {
    launch_pet_impl(&app)
}

#[tauri::command]
fn launch_agent(app: AppHandle, agent_id: String) -> Result<String, String> {
    launch_instance_impl(&app, &agent_id, false)
}

#[tauri::command]
fn stop_instance(app: AppHandle, instance_id: String) -> Result<(), String> {
    stop_instance_impl(&app, &instance_id)
}

#[tauri::command]
fn stop_agent(app: AppHandle, agent_id: String) -> Result<(), String> {
    stop_instance_impl(&app, &agent_id)
}

#[tauri::command]
fn list_instances(app: AppHandle) -> Vec<String> {
    list_instances_impl(&app)
}

#[tauri::command]
fn show_hub(app: AppHandle) {
    show_hub_impl(&app);
}

#[tauri::command]
fn hide_hub(app: AppHandle) {
    if let Some(window) = app.get_webview_window("hub") {
        let _ = window.hide();
    }
}

#[tauri::command]
fn toggle_overlay(app: AppHandle) {
    toggle_overlay_impl(&app);
}

#[tauri::command]
fn show_chat(app: AppHandle, instance_id: Option<String>) -> Result<(), String> {
    show_chat_for(&app, &resolve_agent_id(instance_id))
}

#[tauri::command]
fn hide_chat(app: AppHandle, state: tauri::State<'_, AppState>, instance_id: Option<String>) {
    let instance_id = resolve_agent_id(instance_id);
    // Скрытие окна отменяет активное выполнение: ожидание согласия снимается,
    // HTTP и дочерние процессы прерываются.
    cancel_active_run(&state, Some(&instance_id), None);
    if let Some(chat) = app.get_webview_window(&chat_label(&instance_id)) {
        let _ = chat.hide();
    }
}

#[tauri::command]
fn toggle_chat(app: AppHandle, instance_id: Option<String>) -> Result<(), String> {
    toggle_chat_for(&app, &resolve_agent_id(instance_id))
}

#[tauri::command]
fn quit_app(app: AppHandle) {
    app.exit(0);
}

fn create_tray(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "Открыть настройки", true, None::<&str>)?;
    let toggle_main = MenuItem::with_id(
        app,
        "toggle_main",
        "Показать/скрыть Glebus",
        true,
        None::<&str>,
    )?;
    let launch = MenuItem::with_id(app, "launch", "Запустить персонажей", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Выход", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &toggle_main, &launch, &quit])?;

    let mut builder = TrayIconBuilder::new()
        .tooltip("Glebus AI-Agent — настольный ИИ-помощник")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => show_hub_impl(app),
            "toggle_main" => {
                let _ = ensure_instance_windows(app, "main");
                let _ = apply_geometry_for(app, "main");
                if let Some(overlay) = app.get_webview_window(&overlay_label("main")) {
                    if overlay.is_visible().unwrap_or(false) {
                        let _ = overlay.hide();
                        if let Some(chat) = app.get_webview_window(&chat_label("main")) {
                            let _ = chat.hide();
                        }
                    } else {
                        let _ = overlay.show();
                        let _ = overlay.set_always_on_top(true);
                    }
                }
            }
            "launch" => {
                let cfg = read_config(app);
                if let Some(agents) = cfg.get("agents").and_then(Value::as_array) {
                    for agent in agents {
                        if let Some(id) = agent.get("id").and_then(Value::as_str) {
                            let _ = launch_instance_impl(app, id, false);
                        }
                    }
                } else {
                    let _ = launch_instance_impl(app, "main", false);
                }
            }
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_hub_impl(tray.app_handle());
            }
        });

    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Точка входа
// ---------------------------------------------------------------------------

mod ui_bundle;

pub fn run() {
    let mut context = tauri::generate_context!();
    let _ = ui_bundle::load(&mut context);
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .manage(AppState::default())
        .invoke_handler(tauri::generate_handler![
            load_config,
            save_config,
            get_data_dir,
            set_session_api_key,
            read_image_file,
            save_emotion_image,
            save_original_image,
            get_emotion_image,
            get_original_image,
            clear_emotion_image,
            chat_completion,
            add_session_usage,
            reset_session_usage,
            apply_overlay_geometry,
            set_sprite_metrics,
            set_sprite_silhouette,
            set_hitbox_metrics,
            save_position,
            launch_pet,
            launch_agent,
            stop_instance,
            stop_agent,
            list_instances,
            show_hub,
            hide_hub,
            toggle_overlay,
            show_chat,
            hide_chat,
            toggle_chat,
            quit_app,
            uninstall_app,
            open_data_dir,
            list_chats,
            get_chat,
            save_chat,
            create_chat,
            rename_chat,
            delete_chat,
            set_tool_permission,
            set_agent_tool_root,
            set_chat_working_dir,
            respond_tool_permission,
            cancel_chat_run,
            set_language,
            set_chat_size,
            probe_model_efforts,
            list_working_dir_files,
            resolve_attached_files,
            set_command_allowlist,
            copy_text_to_clipboard
        ])
        .setup(|app| {
            // При panic=abort сохраняем только версию, время и место сбоя, без данных чата.
            let crash_log = app_data_dir(app.handle()).join("last-panic.log");
            let previous = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |info| {
                if let Some(loc) = info.location() {
                    let file = std::path::Path::new(loc.file())
                        .file_name()
                        .unwrap_or_default();
                    let _ = std::fs::write(
                        &crash_log,
                        format!(
                            "{} {:?} {:?}:{}:{}\n",
                            env!("CARGO_PKG_VERSION"),
                            std::time::SystemTime::now(),
                            file,
                            loc.line(),
                            loc.column()
                        ),
                    );
                }
                previous(info);
            }));
            create_tray(app.handle())?;

            // main-окна из tauri.conf.json остаются совместимым fallback-стартом.
            // Hit-test оверлеев — три слоя (регион по силуэту + сабкласс на семье окон +
            // WS_EX_TRANSPARENT watcher); см. блок Hit-test выше. Watcher стартует после
            // создания окон — он работает только с кэшем и прямым Win32, без Tauri API.
            let _ = ensure_instance_windows(app.handle(), "main");
            let _ = apply_geometry_for(app.handle(), "main");
            start_hit_test_watcher(app.handle().clone());
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                let label = window.label().to_string();
                if label == "hub"
                    || label == "overlay"
                    || label == "chat"
                    || label.starts_with("ov-")
                    || label.starts_with("chat-")
                {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .build(context)
        .expect("error while building tauri application")
        .run(|_app, event| {
            if let tauri::RunEvent::ExitRequested { api, code, .. } = event {
                if code.is_none() {
                    api.prevent_exit();
                }
            }
        });
}

// ---------------------------------------------------------------------------
// Тесты чистых функций конфигурации и истории
// ---------------------------------------------------------------------------

#[cfg(test)]
mod config_tests {
    use super::*;

    fn agent(id: &str, extra: Value) -> Value {
        let mut base = json!({
            "id": id,
            "name": format!("Агент {id}"),
            "role": "friend"
        });
        if let Some(map) = extra.as_object() {
            for (key, value) in map {
                base[key.as_str()] = value.clone();
            }
        }
        base
    }

    #[test]
    fn preserve_tool_permissions_keeps_current_over_incoming() {
        let current = json!({
            "agents": [
                agent("a1", json!({
                    "tool_permissions": { "read_file": "allow", "create_file": "ask", "external_directory": "ask" },
                    "tool_root": "D:\\Work"
                })),
                agent("a2", json!({ "tool_permissions": { "run_command": "deny" } }))
            ]
        });
        // Устаревшее сохранение из Хаба пытается откатить права и рабочую папку.
        let incoming = vec![
            agent("a1", json!({ "tool_permissions": { "read_file": "deny" }, "tool_root": null })),
            agent("a2", json!({ "tool_root": "C:\\Evil" })),
        ];
        let result = preserve_tool_permissions(&current, incoming);
        assert_eq!(result[0]["tool_permissions"]["read_file"], "allow");
        assert_eq!(result[0]["tool_permissions"]["create_file"], "ask");
        assert_eq!(result[0]["tool_permissions"]["external_directory"], "ask");
        assert_eq!(result[0]["tool_root"], "D:\\Work");
        assert_eq!(result[1]["tool_permissions"]["run_command"], "deny");
        assert!(result[1].get("tool_root").is_none());
    }

    #[test]
    fn preserve_tool_permissions_for_new_agents_starts_clean() {
        let current = json!({ "agents": [] });
        let incoming = vec![agent(
            "a3",
            json!({ "tool_permissions": { "read_file": "allow" } }),
        )];
        let result = preserve_tool_permissions(&current, incoming);
        // Права нового агента не приходят из общего сохранения: только точечная запись.
        // Без точечной записи — умолчания реестра (у read_file — allow).
        let normalized = normalize_tool_permissions(result[0].get("tool_permissions"));
        assert_eq!(normalized["read_file"], "allow");
        assert_eq!(normalized["create_file"], "ask", "умолчание записи — ask");
    }

    #[test]
    fn normalize_command_allowlist_drops_non_absolute_and_bad_glob() {
        // Абсолютность — по правилам целевой ОС: тесты собираются и на Linux.
        let (abs_git, abs_where, relative, extra) = if cfg!(windows) {
            (
                "C:\\Program Files\\Git\\bin\\git.exe".to_string(),
                "C:\\Windows\\System32\\where.exe".to_string(),
                "git.exe".to_string(),
                "C:\\Tools\\tool.exe".to_string(),
            )
        } else {
            (
                "/usr/bin/git".to_string(),
                "/usr/bin/where".to_string(),
                "git".to_string(),
                "/opt/tool".to_string(),
            )
        };
        let mut cfg = json!({
            "command_allowlist": [
                { "exe": relative, "args": [] },                    // относительный путь
                { "exe": abs_git, "args": ["status", "*"] },
                { "exe": abs_where, "args": ["*", "x"] }, // * не последним
                { "exe": extra }                         // args отсутствуют
            ]
        });
        normalize_command_allowlist(&mut cfg);
        let list = cfg["command_allowlist"].as_array().unwrap();
        assert_eq!(
            list.len(),
            2,
            "остаются только абсолютные пути и корректный argv"
        );
        assert_eq!(list[0]["exe"], abs_git);
        assert_eq!(list[1]["args"], json!([]));
    }

    #[test]
    fn normalize_search_caps_brave_key() {
        let mut cfg = json!({ "search": { "brave_key": "x".repeat(400) } });
        normalize_search(&mut cfg);
        assert_eq!(cfg["search"]["brave_key"].as_str().unwrap().len(), 256);

        let mut broken = json!({ "search": null });
        normalize_search(&mut broken);
        assert_eq!(broken["search"]["brave_key"], json!(""));
    }

    #[test]
    fn normalize_chat_value_keeps_tool_messages_with_id() {
        let chat = json!({
            "id": "c1",
            "agentId": "a1",
            "title": "t",
            "messages": [
                { "role": "user", "content": "привет" },
                { "role": "assistant", "content": null,
                  "tool_calls": [{ "id": "t1", "type": "function",
                                   "function": { "name": "read_file", "arguments": "{}" } }] },
                { "role": "tool", "tool_call_id": "t1", "content": "{\"ok\":true}" },
                { "role": "tool", "content": "без ID — не восстанавливается" },
                { "role": "unknown-role", "content": "x" }
            ]
        });
        let restored = normalize_chat_value(&chat).unwrap();
        let messages = restored["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 3, "user + assistant + tool с ID");
        assert_eq!(messages[2]["role"], "tool");
        assert_eq!(messages[2]["tool_call_id"], "t1");
        assert_eq!(messages[2]["content"], "{\"ok\":true}");
    }

    #[test]
    fn normalize_chat_value_preserves_plan() {
        let chat = json!({
            "id": "c2", "agentId": "a1", "title": "t",
            "plan": [
                { "text": "шаг 1", "status": "done" },
                { "text": "шаг 2", "status": "неверное" }
            ],
            "messages": []
        });
        let restored = normalize_chat_value(&chat).unwrap();
        let plan = restored["plan"].as_array().unwrap();
        assert_eq!(plan.len(), 2);
        assert_eq!(plan[0]["status"], "done");
        assert_eq!(
            plan[1]["status"], "pending",
            "неизвестный статус — в ожидании"
        );
    }

    #[test]
    fn normalize_chat_value_preserves_working_dir() {
        let chat = json!({
            "id": "c3", "agentId": "a1", "title": "t",
            "working_dir": "  D:\\Work\\Project  ",
            "messages": []
        });
        let restored = normalize_chat_value(&chat).unwrap();
        assert_eq!(restored["working_dir"], "D:\\Work\\Project");

        let empty = json!({
            "id": "c4", "agentId": "a1", "title": "t",
            "working_dir": "   ",
            "messages": []
        });
        assert_eq!(normalize_chat_value(&empty).unwrap()["working_dir"], Value::Null);
    }

    #[test]
    fn normalize_agents_keeps_tool_permissions_and_root() {
        let mut cfg = json!({
            "agents": [
                agent("a1", json!({
                    "tool_permissions": { "read_file": "allow", "unknown_tool": "allow", "external_directory": "ask" },
                    "tool_root": "  D:\\Проекты  "
                }))
            ]
        });
        normalize_agents(&mut cfg);
        let agent = &cfg["agents"][0];
        assert_eq!(agent["tool_permissions"]["read_file"], "allow");
        assert_eq!(agent["tool_permissions"]["create_file"], "ask", "умолчание");
        assert_eq!(agent["tool_permissions"]["external_directory"], "ask");
        assert_eq!(
            agent["tool_permissions"].get("unknown_tool"),
            None,
            "неизвестный инструмент не сохраняется"
        );
        assert_eq!(agent["tool_root"], "D:\\Проекты");
    }

    #[test]
    fn find_agent_exact_never_falls_back_to_first() {
        let cfg = json!({ "agents": [agent("a1", json!({})), agent("a2", json!({}))] });
        assert!(find_agent_exact(&cfg, "a2").is_some());
        assert!(
            find_agent_exact(&cfg, "missing").is_none(),
            "первый профиль не подставляется"
        );
    }

    #[test]
    fn compute_chat_position_avoids_agent_in_all_four_corners() {
        let work = Some((0, 0, 1920, 1040));
        let (cw, ch, gap) = (404, 516, 12);
        let corners = [
            ("top-left", (10, 10, 170, 170)),
            ("top-right", (1740, 10, 1900, 170)),
            ("bottom-left", (10, 860, 170, 1020)),
            ("bottom-right", (1740, 860, 1900, 1020)),
        ];
        for (name, agent_rect) in corners {
            for pref in ["top", "bottom", "left", "right"] {
                let (cx, cy) = compute_chat_position(agent_rect, cw, ch, gap, pref, work);
                let chat_rect = (cx, cy, cx + cw, cy + ch);
                assert_eq!(
                    rect_overlap_area(chat_rect, agent_rect),
                    0,
                    "чат не должен перекрывать агента в углу {name} (chat_pos={pref}), получено chat={chat_rect:?}, agent={agent_rect:?}"
                );
                assert!(cx >= 6 && cx + cw <= 1920 - 6);
                assert!(cy >= 6 && cy + ch <= 1040 - 6);
            }
        }
    }

    #[test]
    fn system_prompt_localizes_wrapper_without_touching_user_prompt() {
        let user_prompt = "Отвечай как пират 17 века.";
        let emotions = vec!["Normal".to_string(), "Angry".to_string()];
        let en = build_system_prompt(user_prompt, &emotions, "en");
        assert!(en.starts_with(user_prompt));
        assert!(en.contains("SYSTEM INTERFACE RULE"));

        let ru = build_system_prompt(user_prompt, &emotions, "ru");
        assert!(ru.starts_with(user_prompt));
        assert!(ru.contains("СИСТЕМНОЕ ПРАВИЛО ИНТЕРФЕЙСА"));
    }

    #[test]
    fn extract_thinking_handles_reasoning_fields_and_think_tags() {
        let m1 = json!({
            "role": "assistant",
            "reasoning_content": "step 1\nstep 2",
            "content": "Final answer"
        });
        let (t1, c1) = tools::pipeline::extract_thinking_and_content(&m1);
        assert_eq!(t1.as_deref(), Some("step 1\nstep 2"));
        assert_eq!(c1, "Final answer");

        let m2 = json!({
            "role": "assistant",
            "content": "<think>internal check</think>\n[Idle] Hello!"
        });
        let (t2, c2) = tools::pipeline::extract_thinking_and_content(&m2);
        assert_eq!(t2.as_deref(), Some("internal check"));
        assert_eq!(c2, "[Idle] Hello!");

        let m3 = json!({ "role": "assistant", "content": "No reasoning here" });
        let (t3, c3) = tools::pipeline::extract_thinking_and_content(&m3);
        assert!(t3.is_none());
        assert_eq!(c3, "No reasoning here");
    }

    #[test]
    fn normalize_language_defaults_to_english() {
        assert_eq!(normalize_language(None), "en");
        assert_eq!(normalize_language(Some("")), "en");
        assert_eq!(normalize_language(Some("en")), "en");
        assert_eq!(normalize_language(Some("de")), "en");
        assert_eq!(normalize_language(Some("ru")), "ru");
        assert_eq!(normalize_language(Some("RU-ru")), "ru");
    }
}
