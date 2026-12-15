//! Интеграционные тесты конвейера инструментов с подставным провайдером:
//! локальный TCP-сервер отвечает как Chat Completions API.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use glebus_ai_agent_lib::tools::consent::ConsentRequest;
use glebus_ai_agent_lib::tools::fs_boundary::ProtectedDirs;
use glebus_ai_agent_lib::tools::permission::Permission;
use glebus_ai_agent_lib::tools::pipeline::{run_with_tools, LoopLimits, ProviderConfig};
use glebus_ai_agent_lib::tools::registry;
use glebus_ai_agent_lib::tools::run_command::AllowlistEntry;
use glebus_ai_agent_lib::tools::ToolHost;
use serde_json::{json, Value};

// ---------------------------------------------------------------------------
// Подставной провайдер: один поток на соединение, сценарии по счётчику запросов.
// ---------------------------------------------------------------------------

struct StubServer {
    url: String,
    requests: AtomicUsize,
    bodies: Mutex<Vec<Value>>,
    /// Ответ на каждый шаг по номеру запроса (0-based).
    scenario: Mutex<Vec<StubResponse>>,
    /// Пауза перед ответом N-го запроса.
    delays: Mutex<HashMap<usize, u64>>,
}

enum StubResponse {
    Json(u16, Value),
    Raw(u16, String),
}

impl StubResponse {
    fn ok(value: Value) -> StubResponse {
        StubResponse::Json(200, value)
    }
    fn status(code: u16, body: &str) -> StubResponse {
        StubResponse::Raw(code, body.to_string())
    }
}

fn completion(content: Value) -> Value {
    json!({
        "choices": [{ "message": { "role": "assistant", "content": content }, "finish_reason": "stop" }],
        "usage": { "prompt_tokens": 10, "completion_tokens": 5 }
    })
}

fn tool_call_message(calls: Value) -> Value {
    json!({
        "choices": [{
            "message": { "role": "assistant", "content": null, "tool_calls": calls },
            "finish_reason": "tool_calls"
        }],
        "usage": { "prompt_tokens": 10, "completion_tokens": 5 }
    })
}

fn function_call(id: &str, name: &str, arguments: &str) -> Value {
    json!({
        "id": id,
        "type": "function",
        "function": { "name": name, "arguments": arguments }
    })
}

impl StubServer {
    /// Старт с задержками ответов, заданными ДО приёма соединений —
    /// иначе запрос успевает пройти раньше вставки (гонка в тесте).
    fn start_with(scenario: Vec<StubResponse>, delays: HashMap<usize, u64>) -> Arc<StubServer> {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = Arc::new(StubServer {
            url: format!("http://127.0.0.1:{port}/v1/chat/completions"),
            requests: AtomicUsize::new(0),
            bodies: Mutex::new(Vec::new()),
            scenario: Mutex::new(scenario),
            delays: Mutex::new(delays),
        });
        let server_for_thread = Arc::clone(&server);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let server = Arc::clone(&server_for_thread);
                std::thread::spawn(move || {
                    server.handle_connection(&mut stream);
                });
            }
        });
        server
    }

    fn start(scenario: Vec<StubResponse>) -> Arc<StubServer> {
        StubServer::start_with(scenario, HashMap::new())
    }

    fn handle_connection(&self, stream: &mut std::net::TcpStream) {
        // Читаем заголовки до пустой строки, затем тело по content-length.
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 4096];
        let header_end = loop {
            let read = stream.read(&mut chunk).unwrap_or(0);
            if read == 0 {
                return;
            }
            buffer.extend_from_slice(&chunk[..read]);
            if let Some(pos) = find_subslice(&buffer, b"\r\n\r\n") {
                break pos + 4;
            }
        };
        let header_text = String::from_utf8_lossy(&buffer[..header_end]).to_lowercase();
        let content_length: usize = header_text
            .lines()
            .find_map(|line| line.strip_prefix("content-length:"))
            .and_then(|value| value.trim().parse().ok())
            .unwrap_or(0);
        while buffer.len() < header_end + content_length {
            let read = stream.read(&mut chunk).unwrap_or(0);
            if read == 0 {
                break;
            }
            buffer.extend_from_slice(&chunk[..read]);
        }
        let body = String::from_utf8_lossy(&buffer[header_end..]).to_string();
        let parsed: Value = serde_json::from_str(&body).unwrap_or(Value::Null);

        let index = self.requests.fetch_add(1, Ordering::SeqCst);
        self.bodies.lock().unwrap().push(parsed);

        if let Some(delay) = self.delays.lock().unwrap().get(&index).copied() {
            std::thread::sleep(Duration::from_millis(delay));
        }

        let scenario = self.scenario.lock().unwrap();
        let Some(response) = scenario.get(index).or(scenario.last()) else {
            return;
        };
        let (status, payload) = match response {
            StubResponse::Json(code, value) => (*code, serde_json::to_string(value).unwrap()),
            StubResponse::Raw(code, text) => (*code, text.clone()),
        };
        let http_status = http_status_line(status);
        let response_text = format!(
            "HTTP/1.1 {http_status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            payload.len(),
            payload
        );
        let _ = stream.write_all(response_text.as_bytes());
        let _ = stream.flush();
    }

    fn request_count(&self) -> usize {
        self.requests.load(Ordering::SeqCst)
    }

    fn body(&self, index: usize) -> Value {
        self.bodies.lock().unwrap()[index].clone()
    }
}

fn http_status_line(code: u16) -> &'static str {
    match code {
        200 => "200 OK",
        400 => "400 Bad Request",
        429 => "429 Too Many Requests",
        500 => "500 Internal Server Error",
        _ => "500 Internal Server Error",
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

// ---------------------------------------------------------------------------
// Тестовый хост (с корнем во временной папке).
// ---------------------------------------------------------------------------

struct IntegrationHost {
    inner: glebus_ai_agent_lib::tools::test_support::TestHost,
    executed: AtomicUsize,
    /// Номер проверки права read_file, на которой хост включает отмену
    /// (детерминированная середина конвейера вместо гонки с опросом).
    cancel_after: AtomicUsize,
}

impl IntegrationHost {
    fn with_root(root: &Path) -> IntegrationHost {
        let mut inner = glebus_ai_agent_lib::tools::test_support::TestHost::default();
        inner.roots.insert("main".to_string(), root.to_path_buf());
        IntegrationHost {
            inner,
            executed: AtomicUsize::new(0),
            cancel_after: AtomicUsize::new(usize::MAX),
        }
    }

    fn executions(&self) -> usize {
        self.executed.load(Ordering::SeqCst)
    }
}

impl ToolHost for IntegrationHost {
    fn permission(&self, agent_id: &str, tool: &str) -> Permission {
        if tool == "read_file" {
            let done = self.executed.fetch_add(1, Ordering::SeqCst) + 1;
            if done >= self.cancel_after.load(Ordering::SeqCst) {
                self.inner.set_cancelled(true);
            }
        }
        self.inner.permission(agent_id, tool)
    }
    fn tool_root(&self, agent_id: &str) -> Option<PathBuf> {
        self.inner.tool_root(agent_id)
    }
    fn allowlist(&self) -> Vec<AllowlistEntry> {
        self.inner.allowlist()
    }
    fn brave_key(&self) -> Option<String> {
        self.inner.brave_key()
    }
    fn request_consent(&self, request: &ConsentRequest) -> bool {
        self.inner.request_consent(request)
    }
    fn consent_store(&self) -> &glebus_ai_agent_lib::tools::consent::ConsentStore {
        self.inner.consent_store()
    }
    fn load_chat(&self, chat_id: &str) -> Option<Value> {
        self.inner.load_chat(chat_id)
    }
    fn save_chat_plan(&self, chat_id: &str, plan: &Value) -> Result<(), String> {
        self.inner.save_chat_plan(chat_id, plan)
    }
    fn cancel_flag(&self) -> Arc<AtomicBool> {
        self.inner.cancel_flag()
    }
    fn protected_dirs(&self) -> ProtectedDirs {
        self.inner.protected_dirs()
    }
}

fn temp_root(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("glebus-int-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn provider(url: &str) -> ProviderConfig {
    ProviderConfig {
        url: url.to_string(),
        api_key: "test-key".to_string(),
        model: "test-model".to_string(),
        timeout: Duration::from_secs(10),
        reasoning_effort: None,
    }
}

fn limits() -> LoopLimits {
    LoopLimits::default()
}

#[test]
fn multiple_calls_answered_strictly_by_id() {
    let root = temp_root("multi");
    std::fs::write(root.join("a.txt"), "содержимое a").unwrap();
    let host = Arc::new(IntegrationHost::with_root(&root));

    let server = StubServer::start(vec![
        StubResponse::ok(tool_call_message(json!([
            function_call("call_1", "read_file", r#"{"path":"a.txt"}"#),
            function_call("call_2", "task_plan", r#"{"op":"read"}"#)
        ]))),
        StubResponse::ok(completion(json!("готово"))),
    ]);

    host.inner
        .chats
        .lock()
        .unwrap()
        .insert("chat-9".to_string(), json!({ "id": "chat-9", "plan": [] }));

    let result = tauri::async_runtime::block_on(run_with_tools(
        &provider(&server.url),
        vec![json!({ "role": "user", "content": "покажи" })],
        Arc::clone(&host) as Arc<dyn ToolHost>,
        "main",
        Some("chat-9"),
        limits(),
    ))
    .unwrap();
    assert_eq!(result.content, "готово");
    assert_eq!(result.tool_events.len(), 2);
    assert_eq!(result.tool_events[0]["tool"], "read_file");
    assert_eq!(result.tool_events[0]["status"], "ok");
    assert_eq!(result.tool_events[1]["tool"], "task_plan");

    // Второй запрос содержит ассистента с content:null и оба ответа строго по ID.
    let second = server.body(1);
    let messages = second["messages"].as_array().unwrap();
    let assistant = messages
        .iter()
        .find(|m| m["role"] == "assistant" && m.get("tool_calls").is_some())
        .unwrap();
    assert!(
        assistant["content"].is_null(),
        "content:null сохраняется в истории"
    );
    let tool_results: Vec<&Value> = messages.iter().filter(|m| m["role"] == "tool").collect();
    assert_eq!(tool_results.len(), 2, "два ответа role:tool");
    assert_eq!(tool_results[0]["tool_call_id"], "call_1");
    assert_eq!(tool_results[1]["tool_call_id"], "call_2");
    let first_result: Value =
        serde_json::from_str(tool_results[0]["content"].as_str().unwrap()).unwrap();
    assert_eq!(first_result["ok"], true);
    assert_eq!(first_result["content"], "содержимое a");
    // Схемы инструментов ушли в запрос.
    assert_eq!(
        second["tools"].as_array().unwrap().len(),
        registry::all_specs().len()
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn provider_500_is_error() {
    let host_root = temp_root("e500");
    let host = Arc::new(IntegrationHost::with_root(&host_root));
    let server = StubServer::start(vec![StubResponse::status(500, "boom")]);
    let error = tauri::async_runtime::block_on(run_with_tools(
        &provider(&server.url),
        vec![json!({ "role": "user", "content": "x" })],
        Arc::clone(&host) as Arc<dyn ToolHost>,
        "main",
        None,
        limits(),
    ))
    .unwrap_err();
    assert!(
        error.contains("500"),
        "ошибка провайдера доходит наверх: {error}"
    );
    let _ = std::fs::remove_dir_all(&host_root);
}

#[test]
fn provider_429_is_error() {
    let host_root = temp_root("e429");
    let host = Arc::new(IntegrationHost::with_root(&host_root));
    let server = StubServer::start(vec![StubResponse::status(429, "rate limited")]);
    let error = tauri::async_runtime::block_on(run_with_tools(
        &provider(&server.url),
        vec![json!({ "role": "user", "content": "x" })],
        Arc::clone(&host) as Arc<dyn ToolHost>,
        "main",
        None,
        limits(),
    ))
    .unwrap_err();
    assert!(error.contains("429"));
    let _ = std::fs::remove_dir_all(&host_root);
}

#[test]
fn provider_timeout_is_error() {
    let host_root = temp_root("etimeout");
    let host = Arc::new(IntegrationHost::with_root(&host_root));
    let server = StubServer::start_with(
        vec![StubResponse::ok(completion(json!("late")))],
        HashMap::from([(0usize, 2000u64)]), // ответ через 2 с — после тайм-аута 300 мс
    );
    let provider = ProviderConfig {
        url: server.url.clone(),
        api_key: "test-key".to_string(),
        model: "test-model".to_string(),
        timeout: Duration::from_millis(300),
        reasoning_effort: None,
    };
    let error = tauri::async_runtime::block_on(run_with_tools(
        &provider,
        vec![json!({ "role": "user", "content": "x" })],
        Arc::clone(&host) as Arc<dyn ToolHost>,
        "main",
        None,
        limits(),
    ))
    .unwrap_err();
    assert!(
        error.contains("тайм-аут"),
        "истёкший тайм-аут распознан: {error}"
    );
    let _ = std::fs::remove_dir_all(&host_root);
}

#[test]
fn provider_without_tools_support_falls_back_to_plain_chat() {
    let host_root = temp_root("notools");
    let host = Arc::new(IntegrationHost::with_root(&host_root));
    // Запрос СО схемами отклоняется 400; повтор без схем проходит.
    let server = StubServer::start(vec![
        StubResponse::status(400, "tools are not supported for this model"),
        StubResponse::ok(completion(json!("обычный ответ"))),
    ]);
    let result = tauri::async_runtime::block_on(run_with_tools(
        &provider(&server.url),
        vec![json!({ "role": "user", "content": "привет" })],
        Arc::clone(&host) as Arc<dyn ToolHost>,
        "main",
        None,
        limits(),
    ))
    .unwrap();
    assert_eq!(result.content, "обычный ответ");
    assert_eq!(server.request_count(), 2);
    // Повторный запрос НЕ содержит поля tools.
    let retry = server.body(1);
    assert!(retry.get("tools").is_none(), "повтор идёт без схем");
    let _ = std::fs::remove_dir_all(&host_root);
}

#[test]
fn step_limit_stops_the_loop() {
    let host_root = temp_root("steplimit");
    std::fs::write(host_root.join("a.txt"), "x").unwrap();
    let host = Arc::new(IntegrationHost::with_root(&host_root));
    // Модель бесконечно вызывает read_file.
    let mut scenario = Vec::new();
    for _ in 0..10 {
        scenario.push(StubResponse::ok(tool_call_message(json!([function_call(
            "loop",
            "read_file",
            r#"{"path":"a.txt"}"#
        )]))));
    }
    let server = StubServer::start(scenario);
    let limits = LoopLimits {
        max_steps: 3,
        ..LoopLimits::default()
    };
    let error = tauri::async_runtime::block_on(run_with_tools(
        &provider(&server.url),
        vec![json!({ "role": "user", "content": "x" })],
        Arc::clone(&host) as Arc<dyn ToolHost>,
        "main",
        None,
        limits,
    ))
    .unwrap_err();
    assert!(error.contains("лимит шагов"));
    assert_eq!(server.request_count(), 3, "остановлен ровно на лимите");
    assert_eq!(host.executions(), 3, "каждый шаг исполнился по одному разу");
    let _ = std::fs::remove_dir_all(&host_root);
}

#[test]
fn invalid_calls_get_error_results_without_execution() {
    let host_root = temp_root("invalid");
    let host = Arc::new(IntegrationHost::with_root(&host_root));
    let server = StubServer::start(vec![
        StubResponse::ok(tool_call_message(json!([
            function_call("bad_json", "read_file", "{not json"),
            function_call("unknown", "delete_everything", "{}"),
            function_call("dup", "read_file", r#"{"path":"a.txt"}"#),
            function_call("dup", "read_file", r#"{"path":"a.txt"}"#)
        ]))),
        StubResponse::ok(completion(json!("понял"))),
    ]);
    let result = tauri::async_runtime::block_on(run_with_tools(
        &provider(&server.url),
        vec![json!({ "role": "user", "content": "x" })],
        Arc::clone(&host) as Arc<dyn ToolHost>,
        "main",
        None,
        limits(),
    ))
    .unwrap();
    assert_eq!(result.content, "понял");
    // Ровно один валидный вызов исполнился (третий; четвёртый — дубликат ID).
    assert_eq!(host.executions(), 1);
    let second = server.body(1);
    let tool_results: Vec<&Value> = second["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "tool")
        .collect();
    assert_eq!(tool_results.len(), 4, "каждый вызов получил ответ");
    assert_eq!(tool_results[0]["tool_call_id"], "bad_json");
    assert_eq!(tool_results[1]["tool_call_id"], "unknown");
    assert_eq!(tool_results[3]["tool_call_id"], "dup");
    let invalid: Value =
        serde_json::from_str(tool_results[0]["content"].as_str().unwrap()).unwrap();
    assert_eq!(invalid["ok"], false);
    let _ = std::fs::remove_dir_all(&host_root);
}

#[test]
fn cancellation_stops_next_steps() {
    let host_root = temp_root("cancel");
    std::fs::write(host_root.join("a.txt"), "x").unwrap();
    let host = Arc::new(IntegrationHost::with_root(&host_root));
    let mut scenario = Vec::new();
    for i in 0..5 {
        scenario.push(StubResponse::ok(tool_call_message(json!([function_call(
            &format!("c{i}"),
            "read_file",
            r#"{"path":"a.txt"}"#
        )]))));
    }
    let server = StubServer::start(scenario);
    // Детерминированная отмена: третья проверка права включает флаг — вызов №3
    // не исполняется, конвейер прекращается без пятого шага. Гонка с опросом
    // здесь невозможна: обратные круги к локальному стабу — микросекунды.
    host.cancel_after.store(3, Ordering::SeqCst);
    let error = tauri::async_runtime::block_on(run_with_tools(
        &provider(&server.url),
        vec![json!({ "role": "user", "content": "x" })],
        Arc::clone(&host) as Arc<dyn ToolHost>,
        "main",
        None,
        LoopLimits {
            max_steps: 5,
            ..LoopLimits::default()
        },
    ))
    .unwrap_err();
    assert!(error.contains("Отменено"), "получено: {error}");
    assert_eq!(server.request_count(), 3, "остановлен на третьем шаге");
    assert_eq!(host.executions(), 3, "исполнились только первые два вызова");
    let _ = std::fs::remove_dir_all(&host_root);
}

#[test]
fn token_limit_stops_the_loop() {
    let host_root = temp_root("tokens");
    let host = Arc::new(IntegrationHost::with_root(&host_root));
    let mut scenario = Vec::new();
    for _ in 0..5 {
        scenario.push(StubResponse::ok(tool_call_message(json!([function_call(
            "t",
            "task_plan",
            r#"{"op":"read"}"#
        )]))));
    }
    let server = StubServer::start(scenario);
    let limits = LoopLimits {
        max_steps: 5,
        max_total_tokens: 20, // usage 10+5=15 за шаг: два шага дают 30 > 20
        max_result_chars: 1000,
    };
    let error = tauri::async_runtime::block_on(run_with_tools(
        &provider(&server.url),
        vec![json!({ "role": "user", "content": "x" })],
        Arc::clone(&host) as Arc<dyn ToolHost>,
        "main",
        None,
        limits,
    ))
    .unwrap_err();
    assert!(error.contains("лимит расхода"));
    let _ = std::fs::remove_dir_all(&host_root);
}
