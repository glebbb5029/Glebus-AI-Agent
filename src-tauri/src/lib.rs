use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, WebviewWindow, WindowEvent,
};

// ---------------------------------------------------------------------------
// Системное состояние (секреты живут только в памяти)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct AppState {
    /// API-ключ, введённый вручную в Хабе. Никогда не пишется в config.json.
    session_key: Mutex<String>,
    /// Физическое смещение от верхней границы окна оверлея до визуальной макушки спрайта.
    sprite_top: Mutex<Option<f64>>,
    /// Текст из буфера, ожидающий открытия чата (чтобы не потерять событие).
    pending_clipboard: Mutex<Option<String>>,
    clipboard_enabled: Arc<AtomicBool>,
    clipboard_last: Arc<Mutex<String>>,
}

// ---------------------------------------------------------------------------
// Конфигурация
// ---------------------------------------------------------------------------

fn default_config() -> Value {
    json!({
        "api": {
            "base_url": "https://api.openai.com/v1",
            "api_key": "",
            "model": "gpt-4o-mini",
            "saved_models": ["gpt-4o-mini", "gpt-4o", "gpt-4.1-mini", "deepseek-chat"],
            "context_limit": 16,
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
            "system_prompt": "Ты — дружелюбный и остроумный настольный ИИ-помощник Glebus. Отвечай кратко, по делу и на русском языке, если пользователь не просит иной язык. Используй Markdown для структурирования и блоков кода.",
            "grumpy_mode": false
        },
        "privacy": {
            "clipboard_enabled": false,
            "clipboard_consent_acknowledged": false
        },
        "session": {
            "input_tokens": 0,
            "output_tokens": 0,
            "cost": 0.0
        }
    })
}

fn app_data_dir(app: &AppHandle) -> PathBuf {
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

fn normalize_config(cfg: &mut Value) {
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
    let mut value = default_config();
    let path = config_path(app);
    if let Ok(text) = fs::read_to_string(&path) {
        if let Ok(loaded) = serde_json::from_str::<Value>(&text) {
            if loaded.is_object() {
                deep_merge(&mut value, &loaded);
            }
        }
    }
    normalize_config(&mut value);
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
    fs::write(&path, text).map_err(|error| format!("Не удалось сохранить config.json: {error}"))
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
        let name = sanitize_emotion_name(
            item.get("name").and_then(Value::as_str).unwrap_or(""),
        );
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

fn save_image(originals: bool, app: &AppHandle, emotion: &str, data_url: &str) -> Result<String, String> {
    let emotion = sanitize_emotion_id(emotion)?;
    let (ext, bytes) = decode_data_url(data_url)?;
    let dir = if originals {
        originals_dir(app)
    } else {
        images_dir(app)
    };
    fs::create_dir_all(&dir)
        .map_err(|error| format!("Не удалось создать папку изображений: {error}"))?;
    remove_existing(&dir, &emotion);
    let path = dir.join(format!("{emotion}.{ext}"));
    fs::write(&path, bytes).map_err(|error| format!("Не удалось сохранить изображение: {error}"))?;
    Ok(ext)
}

// ---------------------------------------------------------------------------
// API
// ---------------------------------------------------------------------------

fn emotion_instruction(names: &[String]) -> String {
    let list = names
        .iter()
        .map(|name| format!("[{name}]"))
        .collect::<Vec<_>>()
        .join(", ");
    let example = names
        .first()
        .cloned()
        .unwrap_or_else(|| "Обычный".to_string());
    format!(
        "\n\nСИСТЕМНОЕ ПРАВИЛО ИНТЕРФЕЙСА (ЖЁСТКОЕ, БЕЗ ИСКЛЮЧЕНИЙ): Ты воплощён в виде интерактивного аватара на рабочем столе пользователя. Интерфейс автоматически считывает первый тег твоего ответа и переключает спрайт персонажа на экране. У тебя есть набор эмоций, каждая задаётся тегом в квадратных скобках: {list}. Ты ОБЯЗАН начинать КАЖДЫЙ ответ, без единого исключения, ровно с одного из этих тегов. Выбирай тег, который лучше всего подходит по смыслу к твоему ответу и к текущей ситуации в диалоге (например, если пользователь злится или ты раздражён — выбери соответствующую эмоцию). Правило сохраняется всегда: даже если ты уже сменил роль или настроение в диалоге, даже если отвечаешь агрессивно, злобно или капризно, даже если пользователь просит «стать злым» — самое первое, что ты пишешь, это тег. Тег ставится в самом начале, до любого другого текста и знаков. Никогда не пиши, что ты текстовый ИИ и не можешь менять картинку, и никогда не пропускай тег — просто начинай ответ нужным тегом (например: [{example}] Привет! Чем помочь?)."
    )
}

fn emotion_reminder(names: &[String]) -> String {
    let list = names
        .iter()
        .map(|name| format!("[{name}]"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "НАПОМИНАНИЕ (обязательно к исполнению прямо сейчас): начни свой следующий ответ ровно с одного из тегов: {list}. Тег идёт самым первым, перед любым текстом, даже если ты уже вошёл в роль или сменил настроение. Выбери эмоцию, наиболее подходящую к текущей ситуации."
    )
}

const GRUMPY_MODE_INSTRUCTION: &str = "\n\n[АКТИВЕН РЕЖИМ ВРЕДИНЫ]: Веди себя немного ворчливо, саркастично и капризно, словно тебя оторвали от важного отдыха, но при этом всё равно честно и точно помогай пользователю с его задачей. Для ворчания выбирай эмоцию с раздражённым или недовольным оттенком.";

fn build_system_prompt(
    user_prompt: &str,
    grumpy_mode: bool,
    emotion_names: &[String],
) -> String {
    let base = user_prompt.trim();
    let base = if base.is_empty() {
        "Ты — полезный настольный ИИ-помощник."
    } else {
        base
    };
    let mut result = String::from(base);
    if grumpy_mode {
        result.push_str(GRUMPY_MODE_INSTRUCTION);
    }
    result.push_str(&emotion_instruction(emotion_names));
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
    content: String,
}

#[derive(Debug, Deserialize)]
struct ChatRequest {
    base_url: String,
    api_key: String,
    model: String,
    messages: Vec<ChatMessage>,
    #[serde(default)]
    emotions: Vec<String>,
    system_prompt: String,
    grumpy_mode: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ChatResult {
    content: String,
    input_tokens: u64,
    output_tokens: u64,
    model: String,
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

    for section in ["api", "persona", "privacy"] {
        if let Some(incoming) = config.get(section) {
            if let Some(slot) = current.get_mut(section) {
                deep_merge(slot, incoming);
            } else {
                current[section] = incoming.clone();
            }
        }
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
        }
    }

    normalize_config(&mut current);
    write_config(&app, &current)?;
    Ok(current)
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
    let metadata = fs::metadata(&path)
        .map_err(|error| format!("Не удалось открыть файл: {error}"))?;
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
) -> Result<String, String> {
    let emotion = sanitize_emotion_id(&emotion)?;
    let ext = save_image(false, &app, &emotion, &data_url)?;
    let mut cfg = read_config(&app);
    if let Some(images) = cfg
        .get_mut("character")
        .and_then(|character| character.get_mut("images"))
        .and_then(Value::as_object_mut)
    {
        images.insert(emotion, json!(ext));
    }
    write_config(&app, &cfg)?;
    Ok(ext)
}

#[tauri::command]
fn save_original_image(
    app: AppHandle,
    emotion: String,
    data_url: String,
) -> Result<String, String> {
    save_image(true, &app, &emotion, &data_url)
}

#[tauri::command]
fn get_emotion_image(app: AppHandle, emotion: String) -> Option<String> {
    let emotion = sanitize_emotion_id(&emotion).ok()?;
    let path = find_image(&images_dir(&app), &emotion)?;
    data_url_for_file(&path).ok()
}

#[tauri::command]
fn get_original_image(app: AppHandle, emotion: String) -> Option<String> {
    let emotion = sanitize_emotion_id(&emotion).ok()?;
    let path = find_image(&originals_dir(&app), &emotion)?;
    data_url_for_file(&path).ok()
}

#[tauri::command]
fn clear_emotion_image(app: AppHandle, emotion: String) -> Result<(), String> {
    let emotion = sanitize_emotion_id(&emotion)?;
    remove_existing(&images_dir(&app), &emotion);
    remove_existing(&originals_dir(&app), &emotion);
    let mut cfg = read_config(&app);
    if let Some(images) = cfg
        .get_mut("character")
        .and_then(|character| character.get_mut("images"))
        .and_then(Value::as_object_mut)
    {
        images.insert(emotion, json!(""));
    }
    write_config(&app, &cfg)
}

// ---------------------------------------------------------------------------
// Команды: чат и API
// ---------------------------------------------------------------------------

#[tauri::command]
async fn chat_completion(
    state: tauri::State<'_, AppState>,
    request: ChatRequest,
) -> Result<ChatResult, String> {
    let model = request.model.trim().to_string();
    if model.is_empty() {
        return Err(
            "Не указано название/ID модели. Проверьте настройки в Хабе.".to_string(),
        );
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
        std::env::var(&name)
            .map_err(|_| format!("Переменная окружения {name} не найдена"))?
    } else if !key_setting.is_empty() {
        key_setting
    } else if !session_key.is_empty() {
        session_key
    } else if is_local {
        "local-no-key".to_string()
    } else {
        return Err(
            "Не указан API Key. Откройте Хаб и введите ключ или env:ИМЯ_ПЕРЕМЕННОЙ."
                .to_string(),
        );
    };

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
    let full_system =
        build_system_prompt(&request.system_prompt, request.grumpy_mode, &emotion_names);
    let mut payload: Vec<Value> = Vec::with_capacity(request.messages.len() + 2);
    payload.push(json!({ "role": "system", "content": full_system }));
    for message in &request.messages {
        payload.push(json!({ "role": message.role, "content": message.content }));
    }
    // Краткое напоминание в самом конце контекста при каждом запросе.
    payload.push(json!({ "role": "system", "content": emotion_reminder(&emotion_names) }));

    let endpoint = if base_url.ends_with("/chat/completions") {
        base_url.clone()
    } else {
        format!("{base_url}/chat/completions")
    };

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(90))
        .build()
        .map_err(|error| format!("Не удалось создать HTTP-клиент: {error}"))?;

    let response = client
        .post(&endpoint)
        .bearer_auth(&api_key)
        .json(&json!({ "model": model, "messages": payload }))
        .send()
        .await
        .map_err(|error| {
            format!(
                "Не удалось подключиться к API ({base_url}). Проверьте интернет или Base URL.\nДетали: {error}"
            )
        })?;

    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!(
            "Сервер API вернул ошибку {}: {}",
            status.as_u16(),
            truncate(&body, 700)
        ));
    }

    let parsed: Value = serde_json::from_str(&body)
        .map_err(|error| format!("Некорректный ответ API: {error}"))?;

    let content = match &parsed["choices"][0]["message"]["content"] {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    };

    Ok(ChatResult {
        content,
        input_tokens: parsed["usage"]["prompt_tokens"].as_u64().unwrap_or(0),
        output_tokens: parsed["usage"]["completion_tokens"].as_u64().unwrap_or(0),
        model,
    })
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
// Команды: буфер обмена
// ---------------------------------------------------------------------------

fn is_safe_clipboard_text(text: &str) -> bool {
    let stripped = text.trim();
    if stripped.chars().count() <= 15 {
        return false;
    }
    let has_whitespace = stripped.chars().any(char::is_whitespace);
    if stripped.chars().count() > 20 && !has_whitespace {
        return false;
    }
    true
}

#[tauri::command]
fn set_clipboard_monitoring(state: tauri::State<'_, AppState>, enabled: bool) {
    state.clipboard_enabled.store(enabled, Ordering::Relaxed);
    if !enabled {
        if let Ok(mut last) = state.clipboard_last.lock() {
            last.clear();
        }
    }
}

fn start_clipboard_watcher(
    app: AppHandle,
    enabled: Arc<AtomicBool>,
    last: Arc<Mutex<String>>,
) {
    std::thread::spawn(move || {
        let mut clipboard = arboard::Clipboard::new().ok();
        let mut was_enabled = false;

        loop {
            std::thread::sleep(Duration::from_millis(850));

            if !enabled.load(Ordering::Relaxed) {
                was_enabled = false;
                continue;
            }
            if clipboard.is_none() {
                clipboard = arboard::Clipboard::new().ok();
            }
            let Some(board) = clipboard.as_mut() else {
                continue;
            };
            let Ok(text) = board.get_text() else {
                continue;
            };
            if text.is_empty() {
                continue;
            }

            if !was_enabled {
                was_enabled = true;
                if let Ok(mut guard) = last.lock() {
                    *guard = text;
                }
                continue;
            }

            {
                let Ok(mut guard) = last.lock() else {
                    continue;
                };
                if *guard == text {
                    continue;
                }
                *guard = text.clone();
            }

            if is_safe_clipboard_text(&text) {
                let _ = app.emit("clipboard-text", text);
            }
        }
    });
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

fn overlay_dimensions(cfg: &Value) -> (u32, u32, u32, u32) {
    let size = cfg["character"]["size"]
        .as_i64()
        .unwrap_or(160)
        .clamp(80, 350) as u32;
    let side = ((size as f64) * 0.40).round() as u32;
    let top = ((size as f64) * 0.40).round() as u32;
    let bottom = ((size as f64) * 0.34).round() as u32;
    (size, side.max(48), top.max(58), bottom.max(36))
}

fn apply_geometry(app: &AppHandle) -> Result<OverlayMetrics, String> {
    let overlay = app
        .get_webview_window("overlay")
        .ok_or_else(|| "Окно персонажа не найдено".to_string())?;

    let cfg = read_config(app);
    let (size, side, top, bottom) = overlay_dimensions(&cfg);
    let width = size + side * 2;
    let height = size + top + bottom;

    let scale = overlay.scale_factor().unwrap_or(1.0);
    let physical_width = ((width as f64) * scale).round().max(1.0) as u32;
    let physical_height = ((height as f64) * scale).round().max(1.0) as u32;

    overlay
        .set_size(PhysicalSize::new(physical_width, physical_height))
        .map_err(|error| format!("Не удалось изменить размер окна: {error}"))?;

    let saved_x = cfg["character"]["pos_x"].as_i64();
    let saved_y = cfg["character"]["pos_y"].as_i64();

    let (mut x, mut y) = match (saved_x, saved_y) {
        (Some(saved_x), Some(saved_y)) => (saved_x as i32, saved_y as i32),
        _ => match monitor_bounds(&overlay) {
            Some((mx, my, mw, mh)) => (
                mx + mw as i32
                    - physical_width as i32
                    - (28.0 * scale).round() as i32,
                my + mh as i32
                    - physical_height as i32
                    - (28.0 * scale).round() as i32,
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

    overlay
        .set_position(PhysicalPosition::new(x, y))
        .map_err(|error| format!("Не удалось переместить окно: {error}"))?;

    let _ = position_chat_impl(app);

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
    })
}

fn position_chat_impl(app: &AppHandle) -> Result<(), String> {
    let Some(chat) = app.get_webview_window("chat") else {
        return Ok(());
    };
    let Some(overlay) = app.get_webview_window("overlay") else {
        return Ok(());
    };

    let overlay_position = overlay
        .outer_position()
        .map_err(|error| format!("Позиция оверлея недоступна: {error}"))?;
    let chat_size = chat
        .outer_size()
        .map_err(|error| format!("Размер чата недоступен: {error}"))?;

    let cfg = read_config(app);
    let (size, side, top, _) = overlay_dimensions(&cfg);
    let scale = overlay.scale_factor().unwrap_or(1.0);
    let sprite_top = app
        .state::<AppState>()
        .sprite_top
        .lock()
        .ok()
        .and_then(|value| *value);

    let visual_top = sprite_top
        .unwrap_or(((top as f64) + (size as f64) * 0.12) * scale)
        .round() as i32;

    let head_x = overlay_position.x
        + ((side as f64 + size as f64 / 2.0) * scale).round() as i32;
    let head_y = overlay_position.y + visual_top;

    let mut x = head_x - chat_size.width as i32 / 2;
    let mut y = head_y - chat_size.height as i32 - (12.0 * scale).round() as i32;

    if let Some((mx, my, mw, mh)) = monitor_bounds(&overlay) {
        let min_x = mx + 6;
        let min_y = my + 6;
        let max_x = (mx + mw as i32 - chat_size.width as i32 - 6).max(min_x);
        let max_y = (my + mh as i32 - chat_size.height as i32 - 6).max(min_y);
        x = x.clamp(min_x, max_x);
        y = y.clamp(min_y, max_y);
    }

    chat.set_position(PhysicalPosition::new(x, y))
        .map_err(|error| format!("Не удалось позиционировать чат: {error}"))
}

#[tauri::command]
fn apply_overlay_geometry(app: AppHandle) -> Result<OverlayMetrics, String> {
    apply_geometry(&app)
}

#[tauri::command]
fn set_sprite_metrics(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    offset_y: f64,
) -> Result<(), String> {
    if let Ok(mut slot) = state.sprite_top.lock() {
        *slot = Some(offset_y.max(0.0));
    }
    let _ = position_chat_impl(&app);
    Ok(())
}

#[tauri::command]
fn save_position(app: AppHandle, x: i32, y: i32) -> Result<(), String> {
    let mut cfg = read_config(&app);
    cfg["character"]["pos_x"] = json!(x);
    cfg["character"]["pos_y"] = json!(y);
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

fn launch_pet_impl(app: &AppHandle) -> Result<(), String> {
    apply_geometry(app)?;
    let overlay = app
        .get_webview_window("overlay")
        .ok_or_else(|| "Окно персонажа не найдено".to_string())?;
    overlay
        .show()
        .map_err(|error| format!("Не удалось показать персонажа: {error}"))?;
    let _ = overlay.set_always_on_top(true);
    if let Some(hub) = app.get_webview_window("hub") {
        let _ = hub.hide();
    }
    if let Some(chat) = app.get_webview_window("chat") {
        let _ = chat.hide();
    }
    Ok(())
}

fn toggle_overlay_impl(app: &AppHandle) {
    let Some(overlay) = app.get_webview_window("overlay") else {
        return;
    };
    if overlay.is_visible().unwrap_or(false) {
        let _ = overlay.hide();
        if let Some(chat) = app.get_webview_window("chat") {
            let _ = chat.hide();
        }
    } else {
        let _ = apply_geometry(app);
        let _ = overlay.show();
        let _ = overlay.set_always_on_top(true);
    }
}

fn show_chat_impl(app: &AppHandle) -> Result<(), String> {
    let chat = app
        .get_webview_window("chat")
        .ok_or_else(|| "Окно чата не найдено".to_string())?;
    let _ = position_chat_impl(app);
    chat.show()
        .map_err(|error| format!("Не удалось показать чат: {error}"))?;
    let _ = chat.set_always_on_top(true);
    // После первого show размеры окна уже известны — уточняем позицию над макушкой.
    let _ = position_chat_impl(app);
    let _ = chat.set_focus();
    Ok(())
}

fn toggle_chat_impl(app: &AppHandle) -> Result<(), String> {
    let Some(chat) = app.get_webview_window("chat") else {
        return Ok(());
    };
    if chat.is_visible().unwrap_or(false) {
        let _ = chat.hide();
        Ok(())
    } else {
        show_chat_impl(app)
    }
}

#[tauri::command]
fn launch_pet(app: AppHandle) -> Result<(), String> {
    launch_pet_impl(&app)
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
fn show_chat(app: AppHandle) -> Result<(), String> {
    show_chat_impl(&app)
}

#[tauri::command]
fn hide_chat(app: AppHandle) {
    if let Some(chat) = app.get_webview_window("chat") {
        let _ = chat.hide();
    }
}

#[tauri::command]
fn toggle_chat(app: AppHandle) -> Result<(), String> {
    toggle_chat_impl(&app)
}

#[tauri::command]
fn offer_clipboard(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    text: String,
) -> Result<(), String> {
    let trimmed = text.trim().to_string();
    if trimmed.is_empty() {
        return Ok(());
    }
    if let Ok(mut slot) = state.pending_clipboard.lock() {
        *slot = Some(trimmed.clone());
    }
    show_chat_impl(&app)?;
    let _ = app.emit_to("chat", "clipboard-offer", json!({ "text": trimmed }));
    Ok(())
}

#[tauri::command]
fn take_pending_clipboard(state: tauri::State<'_, AppState>) -> Option<String> {
    state
        .pending_clipboard
        .lock()
        .ok()
        .and_then(|mut slot| slot.take())
}

#[tauri::command]
fn quit_app(app: AppHandle) {
    app.exit(0);
}

fn create_tray(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "Открыть настройки", true, None::<&str>)?;
    let toggle = MenuItem::with_id(
        app,
        "toggle",
        "Показать/скрыть персонажа",
        true,
        None::<&str>,
    )?;
    let quit = MenuItem::with_id(app, "quit", "Выход", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &toggle, &quit])?;

    let mut builder = TrayIconBuilder::new()
        .tooltip("Glebus AI-Agent — настольный ИИ-помощник")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => show_hub_impl(app),
            "toggle" => toggle_overlay_impl(app),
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

pub fn run() {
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
            set_clipboard_monitoring,
            apply_overlay_geometry,
            set_sprite_metrics,
            save_position,
            launch_pet,
            show_hub,
            hide_hub,
            toggle_overlay,
            show_chat,
            hide_chat,
            toggle_chat,
            offer_clipboard,
            take_pending_clipboard,
            quit_app
        ])
        .setup(|app| {
            create_tray(app.handle())?;

            let state = app.state::<AppState>();
            start_clipboard_watcher(
                app.handle().clone(),
                state.clipboard_enabled.clone(),
                state.clipboard_last.clone(),
            );

            if let Some(overlay) = app.get_webview_window("overlay") {
                let handle = app.handle().clone();
                overlay.on_window_event(move |event| {
                    if matches!(event, WindowEvent::Moved(_)) {
                        let _ = position_chat_impl(&handle);
                    }
                });
            }

            let _ = apply_geometry(app.handle());
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                if matches!(window.label(), "hub" | "chat" | "overlay") {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|_app, event| {
            if let tauri::RunEvent::ExitRequested { api, code, .. } = event {
                if code.is_none() {
                    api.prevent_exit();
                }
            }
        });
}
