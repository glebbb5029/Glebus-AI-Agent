//! Веб-инструменты: web_search (встроенный поиск провайдера → Brave LLM Context)
//! и web_fetch (одна публичная HTTPS-страница без авторизации и редиректов).
//!
//! web_search использует ключ Brave из настроек (`search.brave_key`, поддержка
//! `env:ИМЯ`); ключ модели для поиска не используется. Без ключа и без нативной
//! поддержки — статус not_configured: поиск без ключа не обещается.
//! web_fetch резолвит все адреса хоста, требует публичных IP, фиксирует
//! проверенный IP для соединения (смена DNS уже не влияет), не ходит за
//! редиректами, ограничен по времени, MIME и размеру; HTML превращается в текст
//! без исполнения JavaScript.

use std::net::{IpAddr, ToSocketAddrs};
use std::time::Duration;

use serde_json::{json, Value};

const FETCH_TIMEOUT_SECS: u64 = 15;
const FETCH_MAX_BYTES: usize = 2 * 1024 * 1024;
const TEXT_RESULT_CAP: usize = 48 * 1024;
const MAX_RESULTS: usize = 8;

pub const BRAVE_LLM_CONTEXT_URL: &str = "https://api.search.brave.com/res/v1/llm/context";

/// Публичный ли адрес: отбрасываем loopback, приватные, link-local, CGNAT,
/// multicast, broadcast, зарезервированные и документированные диапазоны.
pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            if v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || v4.is_documentation()
            {
                return false;
            }
            let octets = v4.octets();
            // 0.0.0.0/8, 100.64/10 (CGNAT), 198.18/15 (бенчмарки), 192.0.0/24
            !(octets[0] == 0
                || (octets[0] == 100 && (octets[1] & 0xC0) == 64)
                || (octets[0] == 198 && (octets[1] == 18 || octets[1] == 19))
                || (octets[0] == 192 && octets[1] == 0 && octets[2] == 0))
        }
        IpAddr::V6(v6) => {
            if v6.is_loopback() || v6.is_unspecified() || v6.is_multicast() {
                return false;
            }
            let segments = v6.segments();
            // fe80::/10 link-local, fc00::/7 unique local, ff00::/8 multicast,
            // 2001:db8::/32 документационный, ::/128 и IPv4-совместимые формы
            !(segments[0] & 0xffc0 == 0xfe80
                || segments[0] & 0xfe00 == 0xfc00
                || (segments[0] == 0x2001 && segments[1] == 0x0db8)
                || (segments[0] == 0
                    && segments[1] == 0
                    && segments[2] == 0
                    && segments[3] == 0
                    && segments[4] == 0
                    && (segments[5] == 0 || segments[5] == 0xffff)))
        }
    }
}

/// Разбор HTTPS-URL без userinfo; порт — любой (443 по умолчанию).
/// Возвращает (host, port). Схема строго https.
pub fn validate_https_url(raw: &str) -> Result<(String, u16), String> {
    let url = reqwest::Url::parse(raw).map_err(|e| format!("некорректный URL: {e}"))?;
    if url.scheme() != "https" {
        return Err("только HTTPS-адреса разрешены".to_string());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("адрес с авторизацией (user:pass@) запрещён".to_string());
    }
    let host = url
        .host_str()
        .ok_or_else(|| "в адресе нет хоста".to_string())?
        .trim_end_matches('.')
        .to_string();
    if host.is_empty() {
        return Err("в адресе нет хоста".to_string());
    }
    Ok((host, url.port_or_known_default().unwrap_or(443)))
}

/// Резолв хоста с требованием публичности ВСЕХ адресов; возвращает проверенный
/// IP для фиксации соединения. Приватный адрес в ответе DNS — отказ.
pub fn resolve_public_host(host: &str, port: u16) -> Result<IpAddr, String> {
    let addrs: Vec<_> = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("не удалось разрешить адрес {host}: {e}"))?
        .collect();
    if addrs.is_empty() {
        return Err(format!("хост {host} не разрешился ни в один адрес"));
    }
    for addr in &addrs {
        if !is_public_ip(addr.ip()) {
            return Err(format!(
                "хост {host} разрешается в непубличный адрес {} — запрос отклонён",
                addr.ip()
            ));
        }
    }
    Ok(addrs[0].ip())
}

/// Разрешённые MIME для чтения страниц.
fn mime_allowed(content_type: &str) -> bool {
    let mime = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    matches!(
        mime.as_str(),
        "text/html"
            | "application/xhtml+xml"
            | "text/plain"
            | "application/json"
            | "text/markdown"
            | "text/xml"
            | "application/xml"
    )
}

/// HTML → текст: выкидывает script/style/noscript целиком, затем теги,
/// декодирует базовые сущности, схлопывает пробелы. JavaScript не исполняется.
/// (to_ascii_lowercase сохраняет длину в байтах, поэтому байтовые индексы
/// нижнего регистра совпадают с исходной строкой.)
fn utf8_len(byte: u8) -> usize {
    match byte {
        0x00..=0x7f => 1,
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        _ => 4,
    }
}

pub fn html_to_text(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut out = String::with_capacity(html.len() / 2);
    let mut i = 0usize;
    while i < html.len() {
        if bytes[i] == b'<' {
            let rest = &lower[i..];
            // Скрипты/стили вырезаются ЦЕЛИКОМ вместе с содержимым: ищем закрывающий тег.
            let void = ["script", "style", "noscript"]
                .into_iter()
                .find(|tag| rest.starts_with(&format!("<{tag}")));
            if let Some(tag) = void {
                let close = format!("</{tag}");
                match rest.find(&close) {
                    Some(rel) => {
                        let after_close = i + rel + close.len();
                        match lower[after_close..].find('>') {
                            Some(gt) => i = after_close + gt + 1,
                            None => i = html.len(),
                        }
                    }
                    None => i = html.len(),
                }
                continue;
            }
            // Обычный тег: пропускаем до '>', блочные дают перевод строки.
            match rest.find('>') {
                Some(end) => {
                    let tag = &rest[..end];
                    if [
                        "<p", "<br", "<div", "<li", "<h1", "<h2", "<h3", "<tr", "<table",
                    ]
                    .iter()
                    .any(|t| tag.starts_with(t))
                    {
                        out.push('\n');
                    }
                    i += end + 1;
                }
                None => break, // обрывочный тег без '>'
            }
            continue;
        }
        let step = utf8_len(bytes[i]).min(html.len() - i);
        out.push_str(&html[i..i + step]);
        i += step;
    }

    let decoded = decode_entities(&out);
    let mut collapsed = String::with_capacity(decoded.len());
    let mut last_space = true;
    for ch in decoded.chars() {
        let is_space = ch.is_whitespace();
        if is_space {
            if !last_space {
                collapsed.push(if ch == '\n' { '\n' } else { ' ' });
            }
            last_space = true;
        } else {
            collapsed.push(ch);
            last_space = false;
        }
    }
    collapsed.trim().to_string()
}

fn decode_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let after = &rest[pos..];
        if let Some(semi) = after.find(';') {
            let entity = &after[..=semi];
            let decoded = match entity {
                "&amp;" => Some('&'),
                "&lt;" => Some('<'),
                "&gt;" => Some('>'),
                "&quot;" => Some('"'),
                "&#39;" | "&apos;" => Some('\''),
                "&nbsp;" => Some(' '),
                other if other.starts_with("&#") => other[2..other.len() - 1]
                    .parse::<u32>()
                    .ok()
                    .and_then(char::from_u32),
                _ => None,
            };
            match decoded {
                Some(ch) => {
                    out.push(ch);
                    rest = &after[semi + 1..];
                }
                None => {
                    out.push('&');
                    rest = &after[1..];
                }
            }
        } else {
            out.push('&');
            rest = &after[1..];
        }
    }
    out.push_str(rest);
    out
}

/// Обнаружение встроенного поиска провайдера: OpenRouter `:online`-суффикс
/// и модели поиска OpenAI. Консервативно: остальное — внешний поиск по ключу.
pub fn provider_native_search(model: &str) -> bool {
    let lower = model.trim().to_ascii_lowercase();
    lower.ends_with(":online")
        || lower.contains("search-preview")
        || lower.starts_with("gpt-4o-search")
        || lower.starts_with("o3-search")
}

/// Разбор ответа Brave LLM Context: grounding.generic[].{title,url,snippets}.
pub fn parse_brave_response(body: &str, max_results: usize) -> Result<Vec<Value>, String> {
    let parsed: Value =
        serde_json::from_str(body).map_err(|e| format!("некорректный ответ Brave: {e}"))?;
    let items = parsed
        .get("grounding")
        .and_then(|g| g.get("generic"))
        .and_then(Value::as_array)
        .ok_or_else(|| "в ответе Brave нет grounding.generic".to_string())?;
    Ok(items
        .iter()
        .take(max_results)
        .map(|item| {
            json!({
                "title": item.get("title").and_then(Value::as_str).unwrap_or(""),
                "url": item.get("url").and_then(Value::as_str).unwrap_or(""),
                "snippets": item.get("snippets").and_then(Value::as_array).cloned().unwrap_or_default()
            })
        })
        .collect())
}

/// Ключ Brave из настроек: литерал или ссылка env:ИМЯ. Пустое — None.
pub fn resolve_brave_key(setting: Option<&str>) -> Option<String> {
    let raw = setting?.trim();
    if raw.is_empty() {
        return None;
    }
    if let Some(name) = raw.strip_prefix("env:") {
        let name = name.trim();
        if name.is_empty() {
            return None;
        }
        return std::env::var(name).ok().filter(|v| !v.trim().is_empty());
    }
    Some(raw.to_string())
}

pub fn web_search(
    brave_key_setting: Option<&str>,
    model: &str,
    args: &Value,
) -> Result<Value, String> {
    let query = args
        .get("query")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .ok_or_else(|| "не указан query".to_string())?;
    let max_results = args
        .get("max_results")
        .and_then(Value::as_u64)
        .unwrap_or(MAX_RESULTS as u64)
        .clamp(1, MAX_RESULTS as u64) as usize;

    if provider_native_search(model) {
        // Встроенный поиск провайдера: запрос остаётся у провайдера, ключ не нужен.
        return Ok(json!({
            "status": "native",
            "note": "поиск выполняет сам провайдер (встроенный поиск модели); отдельный запрос не выполнялся"
        }));
    }

    let Some(key) = resolve_brave_key(brave_key_setting) else {
        return Ok(json!({
            "status": "not_configured",
            "note": "нет ключа Brave в настройках — поиск недоступен"
        }));
    };

    let body = json!({ "q": query });
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(FETCH_TIMEOUT_SECS))
        .build()
        .map_err(|e| format!("HTTP-клиент: {e}"))?;
    let response = client
        .post(BRAVE_LLM_CONTEXT_URL)
        .header("X-Subscription-Token", key)
        .json(&body)
        .send()
        .map_err(|e| format!("не удалось обратиться к Brave: {e}"))?;
    let status = response.status();
    let text = response.text().unwrap_or_default();
    if status.as_u16() == 401 || status.as_u16() == 403 {
        return Err("ключ Brave отклонён (401/403) — проверьте настройку поиска".to_string());
    }
    if status.as_u16() == 429 {
        return Err("Brave вернул 429 (лимит запросов)".to_string());
    }
    if !status.is_success() {
        return Err(format!("Brave вернул ошибку {}", status.as_u16()));
    }
    let results = parse_brave_response(&text, max_results)?;
    Ok(json!({ "status": "ok", "results": results }))
}

/// Чтение страницы: публичный HTTPS, без авторизации/cookies/прокси/редиректов,
/// с фиксацией проверенного IP и лимитами. Возвращает текст страницы.
pub fn web_fetch(args: &Value) -> Result<Value, String> {
    let url = args
        .get("url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .ok_or_else(|| "не указан url".to_string())?;
    let (host, port) = validate_https_url(url)?;
    // Все адреса DNS проверяются; соединение фиксируется на проверенном IP.
    let pinned_ip = resolve_public_host(&host, port)?;

    let max_bytes = args
        .get("max_bytes")
        .and_then(Value::as_u64)
        .unwrap_or(FETCH_MAX_BYTES as u64)
        .clamp(1024, FETCH_MAX_BYTES as u64) as usize;

    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(FETCH_TIMEOUT_SECS))
        .redirect(reqwest::redirect::Policy::none())
        // Фиксация проверенного IP: смена DNS после проверки не влияет.
        .resolve(&host, std::net::SocketAddr::new(pinned_ip, port))
        .build()
        .map_err(|e| format!("HTTP-клиент: {e}"))?;

    let response = client
        .get(url)
        .header("User-Agent", "Glebus-Agent/2.0 (+web_fetch)")
        .send()
        .map_err(|e| format!("не удалось скачать страницу: {e}"))?;

    let status = response.status();
    if status.is_redirection() {
        return Err(
            "автоматические редиректы запрещены — страница вернула перенаправление".to_string(),
        );
    }
    if !status.is_success() {
        return Err(format!("страница вернула ошибку {}", status.as_u16()));
    }
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    if !mime_allowed(&content_type) {
        return Err(format!("тип содержимого не разрешён: {content_type}"));
    }
    if let Some(length) = response.content_length() {
        if length > max_bytes as u64 {
            return Err("страница больше лимита размера".to_string());
        }
    }

    // Чтение с лимитом размера (потоково, не доверяя content-length).
    let mut bytes: Vec<u8> = Vec::new();
    {
        use std::io::Read as _;
        response
            .take(max_bytes as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("ошибка чтения ответа: {e}"))?;
    }
    if bytes.len() > max_bytes {
        return Err("страница больше лимита размера".to_string());
    }

    let is_html = content_type
        .to_ascii_lowercase()
        .split(';')
        .next()
        .map(|mime| mime.contains("html") || mime.contains("xml"))
        .unwrap_or(false);
    let body_text = if is_html {
        html_to_text(&String::from_utf8_lossy(&bytes))
    } else {
        String::from_utf8_lossy(&bytes).to_string()
    };
    let truncated = body_text.chars().count() > TEXT_RESULT_CAP;
    let body_text = if truncated {
        body_text.chars().take(TEXT_RESULT_CAP).collect()
    } else {
        body_text
    };
    Ok(json!({
        "url": url,
        "status": status.as_u16(),
        "content_type": content_type,
        "truncated": truncated,
        "text": body_text
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    #[test]
    fn public_ip_matrix() {
        // Публичные
        assert!(is_public_ip(IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1))));
        assert!(is_public_ip(IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))));
        assert!(is_public_ip(IpAddr::V6(
            "2606:4700::1111".parse::<Ipv6Addr>().unwrap()
        )));
        // Приватные/служебные
        assert!(
            !is_public_ip(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))),
            "loopback"
        );
        assert!(
            !is_public_ip(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5))),
            "10/8"
        );
        assert!(
            !is_public_ip(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1))),
            "192.168/16"
        );
        assert!(
            !is_public_ip(IpAddr::V4(Ipv4Addr::new(172, 16, 3, 4))),
            "172.16/12"
        );
        assert!(
            !is_public_ip(IpAddr::V4(Ipv4Addr::new(169, 254, 1, 1))),
            "link-local"
        );
        assert!(
            !is_public_ip(IpAddr::V4(Ipv4Addr::new(100, 64, 1, 1))),
            "CGNAT"
        );
        assert!(
            !is_public_ip(IpAddr::V4(Ipv4Addr::new(198, 18, 0, 7))),
            "бенчмарки"
        );
        assert!(
            !is_public_ip(IpAddr::V4(Ipv4Addr::new(0, 0, 0, 0))),
            "unspecified/0/8"
        );
        assert!(
            !is_public_ip(IpAddr::V4(Ipv4Addr::new(255, 255, 255, 255))),
            "broadcast"
        );
        assert!(
            !is_public_ip(IpAddr::V4(Ipv4Addr::new(224, 0, 0, 5))),
            "multicast"
        );
        assert!(
            !is_public_ip(IpAddr::V6("::1".parse::<Ipv6Addr>().unwrap())),
            "IPv6 loopback"
        );
        assert!(
            !is_public_ip(IpAddr::V6("fe80::1".parse::<Ipv6Addr>().unwrap())),
            "link-local"
        );
        assert!(
            !is_public_ip(IpAddr::V6("fd12:3456::1".parse::<Ipv6Addr>().unwrap())),
            "ULA"
        );
        assert!(
            !is_public_ip(IpAddr::V6("2001:db8::5".parse::<Ipv6Addr>().unwrap())),
            "документация"
        );
    }

    #[test]
    fn https_url_validation() {
        assert!(validate_https_url("https://example.com/x").is_ok());
        assert!(
            validate_https_url("http://example.com/x").is_err(),
            "не HTTPS"
        );
        assert!(
            validate_https_url("https://user:pass@example.com").is_err(),
            "авторизация в URL"
        );
        assert!(validate_https_url("ftp://example.com").is_err());
        assert!(validate_https_url("file:///etc/passwd").is_err());
        let (host, port) = validate_https_url("https://example.com:8443/x").unwrap();
        assert_eq!(host, "example.com");
        assert_eq!(port, 8443);
    }

    #[test]
    fn resolve_rejects_private_addresses() {
        // Публичное имя из теста резолвить не ходим в сеть: проверяем отказ на
        // заведомо локальном имени, которое резолвится в loopback.
        assert!(
            resolve_public_host("localhost", 443).is_err(),
            "localhost не публичный"
        );
        assert!(resolve_public_host("does-not-exist.glebus.invalid", 443).is_err());
    }

    #[test]
    fn mime_allowlist() {
        assert!(mime_allowed("text/html; charset=utf-8"));
        assert!(mime_allowed("application/json"));
        assert!(mime_allowed("text/plain"));
        assert!(mime_allowed("application/xhtml+xml"));
        assert!(!mime_allowed("image/png"));
        assert!(!mime_allowed("application/octet-stream"));
        assert!(!mime_allowed("text/javascript"));
    }

    #[test]
    fn html_to_text_strips_script_style_and_entities() {
        let html = r#"<html><head><style>body{color:red}</style><script>alert(1)</script></head>
<body><h1>Заголовок</h1><p>Первый &amp; второй</p><a href="x">&lt;ссылка&gt;</a><script>fetch("steal")</script></body></html>"#;
        let text = html_to_text(html);
        assert!(!text.contains("alert"), "скрипты вырезаны");
        assert!(!text.contains("fetch"), "второй скрипт вырезан");
        assert!(!text.contains("color:red"), "стили вырезаны");
        assert!(text.contains("Заголовок"));
        assert!(text.contains("Первый & второй"));
        assert!(text.contains("<ссылка>"));
    }

    #[test]
    fn brave_response_parser() {
        let body = r#"{"grounding":{"generic":[
            {"title":"A","url":"https://a","snippets":["s1"]},
            {"title":"B","url":"https://b","snippets":[]}
        ]}}"#;
        let parsed = parse_brave_response(body, 8).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0]["url"], "https://a");
        assert_eq!(parsed[0]["snippets"].as_array().unwrap().len(), 1);
        assert!(parse_brave_response("{}", 8).is_err());
        assert!(parse_brave_response("not json", 8).is_err());
    }

    #[test]
    fn brave_parser_limits_results() {
        let body = r#"{"grounding":{"generic":[
            {"title":"1","url":"u1"},{"title":"2","url":"u2"},{"title":"3","url":"u3"}
        ]}}"#;
        assert_eq!(parse_brave_response(body, 2).unwrap().len(), 2);
    }

    #[test]
    fn native_search_detection() {
        assert!(provider_native_search("openai/gpt-4o:online"));
        assert!(provider_native_search("GPT-4o-Search-PREVIEW"));
        assert!(provider_native_search("gpt-4o-search-preview-2025"));
        assert!(!provider_native_search("gpt-4o-mini"));
        assert!(!provider_native_search("deepseek-chat"));
        assert!(!provider_native_search(""));
    }

    #[test]
    fn brave_key_resolution() {
        assert_eq!(resolve_brave_key(Some("")), None);
        assert_eq!(resolve_brave_key(Some("  ")), None);
        assert_eq!(resolve_brave_key(None), None);
        assert_eq!(
            resolve_brave_key(Some("BSA123")),
            Some("BSA123".to_string()),
            "литеральный ключ из настроек"
        );
        assert_eq!(resolve_brave_key(Some("env:NOT_SET_VAR_123")), None);
        std::env::set_var("GLEBUS_TEST_BRAVE", "key-from-env");
        assert_eq!(
            resolve_brave_key(Some("env:GLEBUS_TEST_BRAVE")),
            Some("key-from-env".to_string())
        );
        std::env::remove_var("GLEBUS_TEST_BRAVE");
    }

    #[test]
    fn web_fetch_requires_https_public_host() {
        let err = web_fetch(&json!({ "url": "http://example.com" })).unwrap_err();
        assert!(err.contains("HTTPS"));
        let err = web_fetch(&json!({ "url": "https://localhost/x" })).unwrap_err();
        assert!(err.contains("непубличный"), "loopback-хост отклонён");
        let err = web_fetch(&json!({ "url": "https://127.0.0.1/x" })).unwrap_err();
        assert!(err.contains("непубличный"));
        let err = web_fetch(&json!({ "url": "https://192.168.1.10/x" })).unwrap_err();
        assert!(err.contains("непубличный"));
        assert!(web_fetch(&json!({})).is_err());
    }
}
