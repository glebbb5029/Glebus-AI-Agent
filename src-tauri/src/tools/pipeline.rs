//! Конвейер вызова инструмента: запрос с полем `tools`, разбор структурированных
//! `assistant.tool_calls`, проверка прав, исполнение, ответы role:"tool" строго
//! по tool_call_id, цикл до финального текста с лимитами шагов и расхода.
//!
//! Модель без поддержки tools достаётся обычный чат: если провайдер отклонил
//! запрос со схемами (4xx), конвейер один раз повторяет его без `tools`.
//! Согласие для `ask` выдаёт нативный диалог из Rust; из событий JS разрешение
//! не принимается. Сырые результаты и согласия на диск не пишутся.

use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};

use super::consent::ConsentRequest;
use super::registry;
use super::{execute_tool, ToolCallContext, ToolHost};

/// Параметры провайдера для цикла (реальный HTTP или заглушка в тестах).
#[derive(Debug, Clone)]
pub struct ProviderConfig {
    pub url: String,
    pub api_key: String,
    pub model: String,
    pub timeout: Duration,
}

/// Лимиты цикла инструментов.
#[derive(Debug, Clone, Copy)]
pub struct LoopLimits {
    /// Максимум обращений к провайдеру в одном вызове chat_completion.
    pub max_steps: usize,
    /// Суммарный расход (input+output) по всем шагам.
    pub max_total_tokens: u64,
    /// Лимит одного результата инструмента (символы JSON-строки).
    pub max_result_chars: usize,
}

impl Default for LoopLimits {
    fn default() -> Self {
        LoopLimits {
            max_steps: 8,
            max_total_tokens: 200_000,
            max_result_chars: 24_000,
        }
    }
}

/// Итог конвейера: финальный текст, суммарный расход и журнал событий инструментов
/// (для интерфейса: что уже изменилось, если выполнение отменено).
#[derive(Debug, Clone, Default)]
pub struct TurnOutput {
    pub content: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub tool_events: Vec<Value>,
}

/// Валидированный вызов инструмента.
#[derive(Debug, Clone)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub args: Value,
}

/// Элемент разбора ответа: валидный вызов или отказ по ID.
#[derive(Debug, Clone)]
pub enum CallEntry {
    Valid(ToolCall),
    Invalid { id: String, error: String },
}

/// Разбор структурированных tool_calls из ответа ассистента.
/// ТОЛЬКО структурированные вызовы: текст в content командами не является.
/// Проверяются: непустой уникальный ID, тип function, известное имя, JSON-аргументы.
pub fn parse_tool_calls(message: &Value) -> Vec<CallEntry> {
    let Some(calls) = message.get("tool_calls").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut entries: Vec<CallEntry> = Vec::new();
    let mut seen_ids: Vec<String> = Vec::new();
    for call in calls {
        let id = call
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if id.is_empty() {
            entries.push(CallEntry::Invalid {
                id: String::new(),
                error: "вызов без непустого ID".to_string(),
            });
            continue;
        }
        if seen_ids.iter().any(|seen| seen == &id) {
            entries.push(CallEntry::Invalid {
                id: id.clone(),
                error: "дубликат ID вызова".to_string(),
            });
            continue;
        }
        seen_ids.push(id.clone());
        let call_type = call
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("function");
        if call_type != "function" {
            entries.push(CallEntry::Invalid {
                id,
                error: format!("неизвестный тип вызова: {call_type}"),
            });
            continue;
        }
        let function = call.get("function").cloned().unwrap_or(Value::Null);
        let name = function
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if name.is_empty() {
            entries.push(CallEntry::Invalid {
                id,
                error: "вызов без имени".to_string(),
            });
            continue;
        }
        if registry::tool_spec(&name).is_none() {
            entries.push(CallEntry::Invalid {
                id,
                error: format!("неизвестный инструмент: {name}"),
            });
            continue;
        }
        let arguments = function.get("arguments").cloned().unwrap_or(Value::Null);
        let args: Value = match arguments {
            Value::String(raw) => match serde_json::from_str(raw.trim()) {
                Ok(value) => value,
                Err(_) => {
                    entries.push(CallEntry::Invalid {
                        id,
                        error: "аргументы не являются корректным JSON".to_string(),
                    });
                    continue;
                }
            },
            Value::Object(_) => arguments.clone(),
            _ => {
                entries.push(CallEntry::Invalid {
                    id,
                    error: "аргументы отсутствуют или не объект".to_string(),
                });
                continue;
            }
        };
        if !args.is_object() {
            entries.push(CallEntry::Invalid {
                id,
                error: "аргументы должны быть объектом".to_string(),
            });
            continue;
        }
        entries.push(CallEntry::Valid(ToolCall { id, name, args }));
    }
    entries
}

/// Финальный текст из сообщения ассистента (строка или массив частей).
fn final_content(message: &Value) -> String {
    match message.get("content") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

/// Сообщение ассистента для истории: исходные tool_calls и content (включая null).
fn assistant_message_for_history(message: &Value) -> Value {
    json!({
        "role": "assistant",
        "content": message.get("content").cloned().unwrap_or(Value::Null),
        "tool_calls": message.get("tool_calls").cloned().unwrap_or(Value::Null)
    })
}

/// Один HTTP-оборот к провайдеру. Возвращает разобранный JSON или ошибку.
async fn provider_turn(provider: &ProviderConfig, body: &Value) -> Result<Value, String> {
    // Клиент общий на процесс — БЕЗ глобального тайм-аута: он бы зафиксировал
    // тайм-аут первого провайдера для всех последующих. Тайм-аут ставится
    // на каждый запрос своим значением.
    static HTTP_CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    let client = HTTP_CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .pool_idle_timeout(Duration::from_secs(90))
            .build()
            .expect("HTTP-клиент всегда собирается на чистом builder")
    });

    let response = client
        .post(&provider.url)
        .bearer_auth(&provider.api_key)
        .timeout(provider.timeout)
        .json(body)
        .send()
        .await
        .map_err(|error| {
            if error.is_timeout() {
                format!("тайм-аут запроса к API ({})", provider.url)
            } else {
                format!("Не удалось подключиться к API: {error}")
            }
        })?;

    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!(
            "Сервер API вернул ошибку {}: {}",
            status.as_u16(),
            crate::truncate(&text, 700)
        ));
    }
    serde_json::from_str(&text).map_err(|error| format!("Некорректный ответ API: {error}"))
}

/// Лимит размера результата инструмента: oversized-строка заменяется отказом
/// с укороченным фрагментом, чтобы не раздувать контекст модели.
fn cap_result(result: &Value, max_chars: usize) -> String {
    let text = serde_json::to_string(result).unwrap_or_else(|_| "\"{}\"".to_string());
    if text.chars().count() <= max_chars {
        return text;
    }
    let capped: String = text.chars().take(max_chars).collect();
    json!({
        "ok": false,
        "error": "result_too_large",
        "partial": capped
    })
    .to_string()
}

/// Исполнение валидированного вызова в отдельном потоке: процессы, диалог
/// согласия и blocking-HTTP не должны жить на потоках асинхронного рантайма.
fn execute_call_blocking(
    host: &Arc<dyn ToolHost>,
    agent_id: &str,
    chat_id: Option<&str>,
    model: &str,
    call: &ToolCall,
) -> Value {
    let host_for_call = Arc::clone(host);
    let agent_id_owned = agent_id.to_string();
    let chat_id_owned = chat_id.map(str::to_string);
    let model_owned = model.to_string();
    let call_owned = call.clone();
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let ctx = ToolCallContext {
            host: host_for_call.as_ref(),
            agent_id: &agent_id_owned,
            chat_id: chat_id_owned.as_deref(),
            model: &model_owned,
        };
        let result = execute_tool(&ctx, &call_owned.name, &call_owned.args);
        let _ = sender.send(result);
    });
    receiver
        .recv_timeout(Duration::from_secs(600))
        .unwrap_or_else(|_| json!({ "ok": false, "error": "tool_timeout" }))
}

/// Цикл инструментов. `base_payload` — готовые сообщения (system + история +
/// напоминание); сюда добавляются схемы, сообщения ассистента и role:"tool".
pub async fn run_with_tools(
    provider: &ProviderConfig,
    base_payload: Vec<Value>,
    host: Arc<dyn ToolHost>,
    agent_id: &str,
    chat_id: Option<&str>,
    limits: LoopLimits,
) -> Result<TurnOutput, String> {
    let mut messages = base_payload;
    let mut input_tokens: u64 = 0;
    let mut output_tokens: u64 = 0;
    let mut tool_events: Vec<Value> = Vec::new();

    for _step in 0..limits.max_steps {
        if host
            .cancel_flag()
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            return Err("Отменено: выполнение остановлено пользователем".to_string());
        }

        let body = json!({
            "model": provider.model,
            "messages": messages,
            "tools": registry::tools_payload(),
            "tool_choice": "auto"
        });
        let response = match provider_turn(provider, &body).await {
            Ok(value) => value,
            Err(error) if error.starts_with("Сервер API вернул ошибку 4") => {
                // Провайдер не принял запрос со схемами: обычный чат без tools.
                let plain = json!({ "model": provider.model, "messages": messages });
                let response = provider_turn(provider, &plain).await?;
                input_tokens += response["usage"]["prompt_tokens"].as_u64().unwrap_or(0);
                output_tokens += response["usage"]["completion_tokens"].as_u64().unwrap_or(0);
                return Ok(TurnOutput {
                    content: final_content(&response["choices"][0]["message"]),
                    input_tokens,
                    output_tokens,
                    tool_events,
                });
            }
            Err(error) => return Err(error),
        };
        input_tokens += response["usage"]["prompt_tokens"].as_u64().unwrap_or(0);
        output_tokens += response["usage"]["completion_tokens"].as_u64().unwrap_or(0);
        if input_tokens.saturating_add(output_tokens) > limits.max_total_tokens {
            return Err(format!(
                "Превышен суммарный лимит расхода ({}) для цикла инструментов",
                limits.max_total_tokens
            ));
        }

        let message = response["choices"][0]["message"].clone();
        let entries = parse_tool_calls(&message);
        if entries.is_empty() {
            return Ok(TurnOutput {
                content: final_content(&message),
                input_tokens,
                output_tokens,
                tool_events,
            });
        }

        // Ассистент-сообщение с исходными вызовами (content может быть null)
        // идёт в историю как есть — провайдер коррелирует ответы по ID.
        messages.push(assistant_message_for_history(&message));

        for entry in entries {
            // Каждый ID получает своё сообщение role:"tool", в порядке вызовов.
            let (call_id, result_text) = match &entry {
                CallEntry::Invalid { id, error } => {
                    tool_events.push(json!({
                        "tool": Value::Null,
                        "status": "invalid",
                        "error": error
                    }));
                    (
                        id.clone(),
                        serde_json::to_string(&json!({ "ok": false, "error": error }))
                            .unwrap_or_default(),
                    )
                }
                CallEntry::Valid(call) => {
                    let cancelled = host
                        .cancel_flag()
                        .load(std::sync::atomic::Ordering::Relaxed);
                    if cancelled {
                        tool_events.push(json!({
                            "tool": call.name,
                            "status": "cancelled",
                            "target": super::describe_target(&call.name, &call.args)
                        }));
                        (
                            call.id.clone(),
                            serde_json::to_string(&json!({ "ok": false, "error": "cancelled" }))
                                .unwrap_or_default(),
                        )
                    } else {
                        let outcome =
                            execute_call_blocking(&host, agent_id, chat_id, &provider.model, call);
                        let ok = outcome.get("ok").and_then(Value::as_bool).unwrap_or(false);
                        tool_events.push(json!({
                            "tool": call.name,
                            "status": if ok { "ok" } else { "error" },
                            "target": super::describe_target(&call.name, &call.args)
                        }));
                        (
                            call.id.clone(),
                            cap_result(&outcome, limits.max_result_chars),
                        )
                    }
                }
            };
            messages.push(json!({
                "role": "tool",
                "tool_call_id": call_id,
                "content": result_text
            }));
        }
        // Следующий оборот: модель видит результаты и продолжает.
    }

    Err(format!(
        "Превышен лимит шагов инструментов ({}) — выполнение остановлено",
        limits.max_steps
    ))
}

/// Обычный чат без схем (заголовки, модели без tools).
pub async fn run_plain_chat(
    provider: &ProviderConfig,
    payload: Vec<Value>,
) -> Result<TurnOutput, String> {
    let body = json!({ "model": provider.model, "messages": payload });
    let response = provider_turn(provider, &body).await?;
    Ok(TurnOutput {
        content: final_content(&response["choices"][0]["message"]),
        input_tokens: response["usage"]["prompt_tokens"].as_u64().unwrap_or(0),
        output_tokens: response["usage"]["completion_tokens"].as_u64().unwrap_or(0),
        tool_events: Vec::new(),
    })
}

/// Согласие для диалога (используется TauriHost): сборка запроса по данным реестра.
pub fn build_consent_request(agent_id: &str, tool: &str, args: &Value) -> Option<ConsentRequest> {
    let spec = registry::tool_spec(tool)?;
    let args_json = serde_json::to_string(args).unwrap_or_default();
    Some(ConsentRequest {
        agent_id: agent_id.to_string(),
        tool: spec.name,
        action: spec.action.to_string(),
        target: super::describe_target(tool, args),
        data_recipient: spec.data_recipient.to_string(),
        fingerprint: super::consent::consent_fingerprint(agent_id, tool, &args_json),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn message_with_calls(calls: Value) -> Value {
        json!({ "role": "assistant", "content": null, "tool_calls": calls })
    }

    #[test]
    fn parse_valid_calls_with_content_null() {
        let message = message_with_calls(json!([
            { "id": "call_a", "type": "function", "function": { "name": "read_file", "arguments": "{\"path\":\"a.txt\"}" } },
            { "id": "call_b", "type": "function", "function": { "name": "task_plan", "arguments": "{}" } }
        ]));
        let entries = parse_tool_calls(&message);
        assert_eq!(entries.len(), 2);
        for entry in &entries {
            assert!(matches!(entry, CallEntry::Valid(_)), "оба вызова валидны");
        }
        match &entries[0] {
            CallEntry::Valid(call) => {
                assert_eq!(call.id, "call_a");
                assert_eq!(call.name, "read_file");
                assert_eq!(call.args["path"], "a.txt");
            }
            _ => unreachable!(),
        }
    }

    #[test]
    fn parse_rejects_duplicates_unknown_and_bad_json() {
        let message = message_with_calls(json!([
            { "id": "call_a", "type": "function", "function": { "name": "read_file", "arguments": "{\"path\":\"a.txt\"}" } },
            { "id": "call_a", "type": "function", "function": { "name": "read_file", "arguments": "{}" } },
            { "id": "call_b", "type": "function", "function": { "name": "rm_rf", "arguments": "{}" } },
            { "id": "call_c", "type": "function", "function": { "name": "read_file", "arguments": "{bad json" } },
            { "id": "", "type": "function", "function": { "name": "read_file", "arguments": "{}" } },
            { "id": "call_d", "type": "macro", "function": { "name": "read_file", "arguments": "{}" } }
        ]));
        let entries = parse_tool_calls(&message);
        assert_eq!(entries.len(), 6);
        assert!(matches!(entries[0], CallEntry::Valid(_)), "первый валиден");
        assert!(
            matches!(&entries[1], CallEntry::Invalid { error, .. } if error.contains("дубликат")),
            "второй — дубликат ID"
        );
        assert!(
            matches!(&entries[2], CallEntry::Invalid { error, .. } if error.contains("неизвестный инструмент")),
            "неизвестное имя инструмента отклоняется"
        );
        assert!(
            matches!(&entries[3], CallEntry::Invalid { error, .. } if error.contains("JSON")),
            "битые аргументы отклоняются"
        );
        assert!(
            matches!(&entries[4], CallEntry::Invalid { .. }),
            "пустой ID отклоняется"
        );
        assert!(
            matches!(&entries[5], CallEntry::Invalid { error, .. } if error.contains("тип вызова")),
            "не-function тип отклоняется"
        );
    }

    #[test]
    fn no_tool_calls_means_no_entries() {
        assert!(parse_tool_calls(&json!({ "role": "assistant", "content": "текст" })).is_empty());
        assert!(parse_tool_calls(
            &json!({ "role": "assistant", "content": "т", "tool_calls": [] })
        )
        .is_empty());
        assert!(parse_tool_calls(&json!({})).is_empty());
    }

    #[test]
    fn result_cap_replaces_oversized_results() {
        let big = json!({ "ok": true, "content": "x".repeat(50_000) });
        let capped = cap_result(&big, 1000);
        let parsed: Value = serde_json::from_str(&capped).unwrap();
        assert_eq!(parsed["ok"], false);
        assert_eq!(parsed["error"], "result_too_large");
        assert!(parsed["partial"].as_str().unwrap().chars().count() <= 1000);
        let small = json!({ "ok": true });
        assert_eq!(cap_result(&small, 1000), "{\"ok\":true}");
    }

    #[test]
    fn assistant_history_keeps_null_content_and_calls() {
        let message = message_with_calls(json!([
            { "id": "a", "type": "function", "function": { "name": "read_file", "arguments": "{}" } }
        ]));
        let history = assistant_message_for_history(&message);
        assert_eq!(history["role"], "assistant");
        assert!(history["content"].is_null(), "content:null сохраняется");
        assert_eq!(history["tool_calls"][0]["id"], "a");
    }

    #[test]
    fn final_content_from_string_and_parts() {
        assert_eq!(final_content(&json!({"content": "текст"})), "текст");
        assert_eq!(
            final_content(
                &json!({"content": [{"type": "text", "text": "часть1"}, {"type": "text", "text": "часть2"}]})
            ),
            "часть1часть2"
        );
        assert_eq!(final_content(&json!({"content": null})), "");
    }

    #[test]
    fn consent_request_builder() {
        let request = build_consent_request(
            "main",
            "create_file",
            &json!({ "path": "note.txt", "content": "привет" }),
        )
        .unwrap();
        assert_eq!(request.tool, "create_file");
        assert_eq!(request.target, "note.txt");
        assert!(!request.action.is_empty());
        assert_eq!(
            build_consent_request("main", "not_a_tool", &json!({})),
            None,
            "неизвестный инструмент не даёт запрос согласия"
        );
    }
}
