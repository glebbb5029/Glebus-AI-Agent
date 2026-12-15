//! Файловые инструменты: read_file, find_files, search_code, create_file, edit_file.
//!
//! Каждый вызов проходит через `FsBoundary`; у всех операций лимиты размера,
//! у create/edit — защита от перезаписи и атомарная подмена с проверкой версии.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde_json::{json, Value};

use super::fs_boundary::{
    is_protected_path, is_secret_like_name, strip_path_prefix, strip_verbatim_prefix,
    validate_target, verify_after_effect_target, ProtectedDirs,
};

const READ_BYTE_CAP: usize = 64 * 1024;
const CONTENT_CAP: usize = 256 * 1024;
const SCAN_FILE_CAP: u64 = 1024 * 1024;
const DEFAULT_MAX_LINES: u32 = 200;
const MAX_LINES_CAP: u32 = 400;
const DEFAULT_FIND_RESULTS: usize = 50;
const MAX_FIND_RESULTS: usize = 200;
const WALK_ENTRY_CAP: usize = 20_000;
const WALK_DEPTH_CAP: usize = 8;
const DEFAULT_MATCHES: usize = 25;
const MAX_MATCHES: usize = 50;

pub struct FileVersion {
    pub mtime_ms: u128,
    pub size: u64,
}

pub fn version_of(path: &Path) -> FileVersion {
    let meta = std::fs::metadata(path);
    match meta {
        Ok(meta) => FileVersion {
            mtime_ms: meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_millis())
                .unwrap_or(0),
            size: meta.len(),
        },
        Err(_) => FileVersion {
            mtime_ms: 0,
            size: 0,
        },
    }
}

pub fn version_json(version: &FileVersion) -> Value {
    json!({ "mtime_ms": u64::try_from(version.mtime_ms).unwrap_or(0), "size": version.size })
}

/// Первые байты содержат NUL — считаем файл двоичным и не отдаём модели.
fn looks_binary(bytes: &[u8]) -> bool {
    bytes.contains(&0)
}

/// Простое имя-маска: `*` — любое число символов, `?` — ровно один.
/// Сравнение без учёта регистра (семантика имён файлов Windows).
pub fn name_matches(pattern: &str, name: &str) -> bool {
    let pattern = pattern.to_lowercase();
    let name = name.to_lowercase();
    let p: Vec<char> = pattern.chars().collect();
    let n: Vec<char> = name.chars().collect();
    glob_match(&p, &n)
}

fn glob_match(pattern: &[char], name: &[char]) -> bool {
    match pattern.first() {
        None => name.is_empty(),
        Some('*') => {
            for skip in 0..=name.len() {
                if glob_match(&pattern[1..], &name[skip..]) {
                    return true;
                }
            }
            false
        }
        Some('?') => !name.is_empty() && glob_match(&pattern[1..], &name[1..]),
        Some(first) => name.first() == Some(first) && glob_match(&pattern[1..], &name[1..]),
    }
}

/// Обход каталога с лимитами глубины и числа записей.
/// Пропускает ссылки, имена-секреты (`.env`, `.ssh`…) и защищённые каталоги приложения.
fn walk_files(
    dir: &Path,
    depth: usize,
    budget: &mut usize,
    protected: &ProtectedDirs,
    out: &mut Vec<PathBuf>,
) -> Result<(), String> {
    if depth > WALK_DEPTH_CAP || *budget == 0 {
        return Ok(());
    }
    if is_protected_path(dir, protected) {
        return Ok(());
    }
    let entries = std::fs::read_dir(dir).map_err(|e| format!("нет доступа к каталогу: {e}"))?;
    for entry in entries {
        if *budget == 0 {
            return Ok(());
        }
        let entry = entry.map_err(|e| format!("ошибка чтения каталога: {e}"))?;
        *budget -= 1;
        let path = entry.path();
        let name = entry.file_name();
        if is_secret_like_name(&name.to_string_lossy()) {
            continue;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue; // ссылки не обходим: границы файлов не пересекают reparse
        }
        if is_protected_path(&path, protected) {
            continue;
        }
        if file_type.is_dir() {
            walk_files(&path, depth + 1, budget, protected, out)?;
        } else {
            out.push(path);
        }
    }
    Ok(())
}

fn require_root(root: Option<&Path>) -> Result<PathBuf, String> {
    root.map(Path::to_path_buf)
        .ok_or_else(|| "root_not_configured: корень файлов для агента не выбран".to_string())
}

fn display_path(root: Option<&Path>, canonical: &Path) -> String {
    let clean = strip_verbatim_prefix(canonical);
    if let Some(root_path) = root {
        if let Ok(canon_root) = root_path.canonicalize() {
            if let Some(rel) = strip_path_prefix(&clean, &canon_root) {
                return rel.display().to_string();
            }
        }
    }
    clean.display().to_string()
}

pub fn read_file(root: Option<&Path>, args: &Value) -> Result<Value, String> {
    read_file_with_policy(root, args, false, &ProtectedDirs::default())
}

pub fn read_file_with_policy(
    root: Option<&Path>,
    args: &Value,
    allow_external: bool,
    protected: &ProtectedDirs,
) -> Result<Value, String> {
    let path = args
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| "не указан path".to_string())?;
    let offset = args
        .get("offset_line")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .min(u32::MAX as u64) as u32;
    let max_lines = args
        .get("max_lines")
        .and_then(Value::as_u64)
        .unwrap_or(u64::from(DEFAULT_MAX_LINES))
        .clamp(1, u64::from(MAX_LINES_CAP)) as u32;

    let canonical = validate_target(root, path, false, false, allow_external, protected)?;
    let shown = display_path(root, &canonical);
    let meta = std::fs::metadata(&canonical).map_err(|e| format!("нет доступа: {e}"))?;
    if meta.len() > SCAN_FILE_CAP {
        return Err(format!(
            "файл больше {} МБ не читается",
            SCAN_FILE_CAP / 1024 / 1024
        ));
    }
    let mut file = std::fs::File::open(&canonical).map_err(|e| format!("нет доступа: {e}"))?;
    let mut head = vec![0u8; 4096.min(READ_BYTE_CAP)];
    let read = file.read(&mut head).unwrap_or(0);
    if looks_binary(&head[..read]) {
        return Err("файл выглядит двоичным — текстовые данные не возвращаются".to_string());
    }
    drop(file);
    let bytes = std::fs::read(&canonical).map_err(|e| format!("нет доступа: {e}"))?;
    if looks_binary(&bytes) {
        return Err("файл выглядит двоичным — текстовые данные не возвращаются".to_string());
    }
    let text = String::from_utf8_lossy(&bytes);
    let total_lines = text.lines().count();
    let content: String = text
        .lines()
        .skip(offset as usize)
        .take(max_lines as usize)
        .collect::<Vec<_>>()
        .join("\n");
    let truncated = (offset as usize) + (max_lines as usize) < total_lines;
    let version = version_of(&canonical);
    Ok(json!({
        "path": shown,
        "total_lines": total_lines,
        "offset_line": offset,
        "truncated": truncated,
        "content": content,
        "version": version_json(&version)
    }))
}

pub fn find_files(root: Option<&Path>, args: &Value) -> Result<Value, String> {
    find_files_with_policy(root, args, false, &ProtectedDirs::default())
}

pub fn find_files_with_policy(
    root: Option<&Path>,
    args: &Value,
    allow_external: bool,
    protected: &ProtectedDirs,
) -> Result<Value, String> {
    let pattern = args
        .get("pattern")
        .and_then(Value::as_str)
        .ok_or_else(|| "не указан pattern".to_string())?;
    if pattern.trim().is_empty() {
        return Err("пустой pattern".to_string());
    }
    let max_results = args
        .get("max_results")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_FIND_RESULTS as u64)
        .clamp(1, MAX_FIND_RESULTS as u64) as usize;

    let search_root: PathBuf = match args.get("root").and_then(Value::as_str) {
        Some(sub) if !sub.trim().is_empty() => {
            let canonical =
                validate_target(root, sub.trim(), false, true, allow_external, protected)?;
            if canonical.is_dir() {
                canonical
            } else {
                return Err("root поиска не является каталогом".to_string());
            }
        }
        _ => {
            let r = require_root(root)?;
            r.canonicalize()
                .map_err(|e| format!("рабочая папка недоступна: {e}"))?
        }
    };

    let mut files: Vec<PathBuf> = Vec::new();
    let mut budget = WALK_ENTRY_CAP;
    walk_files(&search_root, 0, &mut budget, protected, &mut files)?;
    let mut results: Vec<Value> = Vec::new();
    for path in files {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if !name_matches(pattern, name) {
            continue;
        }
        let shown = display_path(root, &path);
        results.push(json!({ "path": shown }));
        if results.len() >= max_results {
            break;
        }
    }
    Ok(json!({ "matches": results, "truncated": budget == 0 }))
}

pub fn search_code(root: Option<&Path>, args: &Value) -> Result<Value, String> {
    search_code_with_policy(root, args, false, &ProtectedDirs::default())
}

pub fn search_code_with_policy(
    root: Option<&Path>,
    args: &Value,
    allow_external: bool,
    protected: &ProtectedDirs,
) -> Result<Value, String> {
    let pattern = args
        .get("pattern")
        .and_then(Value::as_str)
        .ok_or_else(|| "не указан pattern".to_string())?;
    if pattern.trim().is_empty() {
        return Err("пустой pattern".to_string());
    }
    if pattern.len() > 512 {
        return Err("искомая строка длиннее 512 символов".to_string());
    }
    let glob = args
        .get("glob")
        .and_then(Value::as_str)
        .filter(|g| !g.trim().is_empty());
    let case_sensitive = args
        .get("case_sensitive")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let max_matches = args
        .get("max_matches")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_MATCHES as u64)
        .clamp(1, MAX_MATCHES as u64) as usize;

    let search_root: PathBuf = match args.get("root").and_then(Value::as_str) {
        Some(sub) if !sub.trim().is_empty() => {
            let canonical =
                validate_target(root, sub.trim(), false, true, allow_external, protected)?;
            if canonical.is_dir() {
                canonical
            } else {
                return Err("root поиска не является каталогом".to_string());
            }
        }
        _ => {
            let r = require_root(root)?;
            r.canonicalize()
                .map_err(|e| format!("рабочая папка недоступна: {e}"))?
        }
    };

    let mut files: Vec<PathBuf> = Vec::new();
    let mut budget = WALK_ENTRY_CAP;
    walk_files(&search_root, 0, &mut budget, protected, &mut files)?;

    let needle: Vec<char> = if case_sensitive {
        pattern.chars().collect()
    } else {
        pattern.to_lowercase().chars().collect()
    };
    let mut matches: Vec<Value> = Vec::new();
    for path in files {
        if matches.len() >= max_matches {
            break;
        }
        if let Some(glob_pattern) = glob {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if !name_matches(glob_pattern, name) {
                continue;
            }
        }
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if meta.len() > SCAN_FILE_CAP {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        if looks_binary(&bytes) {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        for (index, line) in text.lines().enumerate() {
            let haystack: Vec<char> = if case_sensitive {
                line.chars().collect()
            } else {
                line.to_lowercase().chars().collect()
            };
            if contains_slice(&haystack, &needle) {
                let shown = display_path(root, &path);
                matches.push(json!({
                    "path": shown,
                    "line": index + 1,
                    "snippet": truncate_chars(line.trim(), 240)
                }));
                break; // одна строка на файл за проход — следующая строка в новом проходе не нужна
            }
        }
    }
    Ok(json!({ "matches": matches, "truncated": matches.len() >= max_matches }))
}

fn contains_slice(haystack: &[char], needle: &[char]) -> bool {
    if needle.is_empty() {
        return false;
    }
    if needle.len() > haystack.len() {
        return false;
    }
    (0..=haystack.len() - needle.len())
        .any(|start| haystack[start..start + needle.len()] == *needle)
}

fn truncate_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

pub fn create_file(root: Option<&Path>, args: &Value) -> Result<Value, String> {
    create_file_with_policy(root, args, false, &ProtectedDirs::default())
}

pub fn create_file_with_policy(
    root: Option<&Path>,
    args: &Value,
    allow_external: bool,
    protected: &ProtectedDirs,
) -> Result<Value, String> {
    let path = args
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| "не указан path".to_string())?;
    let content = args
        .get("content")
        .and_then(Value::as_str)
        .ok_or_else(|| "не указан content".to_string())?;
    if content.len() > CONTENT_CAP {
        return Err("содержимое больше 256 КБ".to_string());
    }
    let target = validate_target(root, path, true, false, allow_external, protected)?;
    // create_new — атомарное «только если не существует» на уровне ОС.
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&target)
        .map_err(|e| format!("создание не удалось: {e}"))?;
    std::io::Write::write_all(&mut file, content.as_bytes())
        .map_err(|e| format!("запись не удалась: {e}"))?;
    drop(file);
    if let Err(error) = verify_after_effect_target(root, &target, allow_external, protected) {
        let _ = std::fs::remove_file(&target);
        return Err(error);
    }
    let version = version_of(&target);
    Ok(json!({ "path": display_path(root, &target), "bytes": content.len(), "version": version_json(&version) }))
}

pub fn edit_file(root: Option<&Path>, args: &Value) -> Result<Value, String> {
    edit_file_with_policy(root, args, false, &ProtectedDirs::default())
}

/// Строит контекстный diff в стиле OpenCode (номера строк, до 3 строк контекста
/// до и после правки, обрезка общих неизменённых краёв и счётчики `+added` / `-removed`).
fn build_edit_diff(
    shown_path: &str,
    before_text: &str,
    after_text: &str,
    old_string: &str,
    new_string: &str,
) -> Value {
    let Some(byte_pos) = before_text.find(old_string) else {
        return Value::Null;
    };
    let old_lines: Vec<&str> = before_text.lines().collect();
    let new_lines: Vec<&str> = after_text.lines().collect();

    let start_line = before_text[..byte_pos].bytes().filter(|&b| b == b'\n').count();
    let old_span_breaks = old_string.bytes().filter(|&b| b == b'\n').count();
    let new_span_breaks = new_string.bytes().filter(|&b| b == b'\n').count();

    let mut old_start = start_line.min(old_lines.len());
    let mut old_end = (start_line + old_span_breaks + 1).min(old_lines.len());
    let mut new_start = start_line.min(new_lines.len());
    let mut new_end = (start_line + new_span_breaks + 1).min(new_lines.len());

    // Сужаем диапазон: общие неизменённые строки в начале и конце переносим в контекст.
    while old_start < old_end
        && new_start < new_end
        && old_lines[old_start] == new_lines[new_start]
    {
        old_start += 1;
        new_start += 1;
    }
    while old_end > old_start
        && new_end > new_start
        && old_lines[old_end - 1] == new_lines[new_end - 1]
    {
        old_end -= 1;
        new_end -= 1;
    }

    const CONTEXT_LINES: usize = 3;
    const MAX_DIFF_LINES: usize = 160;

    let ctx_before_start = old_start.saturating_sub(CONTEXT_LINES);
    let ctx_after_end = (new_end + CONTEXT_LINES).min(new_lines.len());

    let removed = old_end.saturating_sub(old_start);
    let added = new_end.saturating_sub(new_start);

    let mut rows: Vec<Value> = Vec::new();
    for (idx, line) in old_lines
        .iter()
        .enumerate()
        .take(old_start)
        .skip(ctx_before_start)
    {
        rows.push(json!({ "kind": "ctx", "line": idx + 1, "text": *line }));
    }
    for (idx, line) in old_lines.iter().enumerate().take(old_end).skip(old_start) {
        if rows.len() >= MAX_DIFF_LINES {
            break;
        }
        rows.push(json!({ "kind": "del", "line": idx + 1, "text": *line }));
    }
    for (idx, line) in new_lines.iter().enumerate().take(new_end).skip(new_start) {
        if rows.len() >= MAX_DIFF_LINES {
            break;
        }
        rows.push(json!({ "kind": "add", "line": idx + 1, "text": *line }));
    }
    for (idx, line) in new_lines
        .iter()
        .enumerate()
        .take(ctx_after_end)
        .skip(new_end)
    {
        if rows.len() >= MAX_DIFF_LINES {
            break;
        }
        rows.push(json!({ "kind": "ctx", "line": idx + 1, "text": *line }));
    }

    json!({
        "path": shown_path,
        "added": added,
        "removed": removed,
        "lines": rows
    })
}

pub fn edit_file_with_policy(
    root: Option<&Path>,
    args: &Value,
    allow_external: bool,
    protected: &ProtectedDirs,
) -> Result<Value, String> {
    let path = args
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| "не указан path".to_string())?;
    let old_string = args
        .get("old_string")
        .and_then(Value::as_str)
        .ok_or_else(|| "не указан old_string".to_string())?;
    let new_string = args.get("new_string").and_then(Value::as_str).unwrap_or("");
    if old_string.is_empty() {
        return Err("old_string не может быть пустым".to_string());
    }
    if old_string.len() > 64 * 1024 || new_string.len() > CONTENT_CAP {
        return Err("слишком большие фрагменты для правки".to_string());
    }

    let canonical = validate_target(root, path, false, false, allow_external, protected)?;
    let before = version_of(&canonical);
    if let Some(expected) = args.get("expected_version") {
        let expected_mtime = expected
            .get("mtime_ms")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let expected_size = expected.get("size").and_then(Value::as_u64).unwrap_or(0);
        let same = u64::try_from(before.mtime_ms).unwrap_or(0) == expected_mtime
            && before.size == expected_size;
        if !same {
            return Err("версия файла изменилась с момента чтения — правка отклонена".to_string());
        }
    }
    let bytes = std::fs::read(&canonical).map_err(|e| format!("нет доступа: {e}"))?;
    if looks_binary(&bytes) {
        return Err("двоичный файл текстовой правкой не изменяется".to_string());
    }
    let text = String::from_utf8(bytes).map_err(|_| "файл не является UTF-8".to_string())?;
    let count = text.matches(old_string).count();
    if count == 0 {
        return Err("old_string не найден в файле".to_string());
    }
    if count > 1 {
        return Err(format!(
            "old_string встречается {count} раз — правка неоднозначна"
        ));
    }

    // Атомарная подмена: временный файл рядом + rename (тот же том, замена атомарна).
    let parent = canonical
        .parent()
        .ok_or_else(|| "некорректный путь".to_string())?
        .to_path_buf();
    let temp = parent.join(format!(
        ".glebus-edit-{}-{}.tmp",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let updated = text.replacen(old_string, new_string, 1);
    std::fs::write(&temp, updated.as_bytes())
        .map_err(|e| format!("запись временного файла не удалась: {e}"))?;
    if let Err(error) = std::fs::rename(&temp, &canonical) {
        let _ = std::fs::remove_file(&temp);
        return Err(format!("подмена не удалась: {e}", e = error));
    }
    if let Err(error) = verify_after_effect_target(root, &canonical, allow_external, protected) {
        // Возврат прежнего содержимого тем же атомарным путём.
        let restore = parent.join(".glebus-edit-restore.tmp");
        if std::fs::write(&restore, text.as_bytes()).is_ok() {
            let _ = std::fs::rename(&restore, &canonical);
        }
        return Err(error);
    }
    let version = version_of(&canonical);
    let shown = display_path(root, &canonical);
    let diff = build_edit_diff(&shown, &text, &updated, old_string, new_string);
    Ok(json!({
        "path": shown,
        "replaced": 1,
        "version": version_json(&version),
        "diff": diff
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    static TEMP_SEQ: AtomicU32 = AtomicU32::new(0);

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "glebus-fs-{}-{}-{}",
            tag,
            std::process::id(),
            TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn glob_matcher_handles_star_question() {
        assert!(name_matches("*.rs", "main.rs"));
        assert!(name_matches("*.rs", "MAIN.RS"));
        assert!(name_matches("test-?.ts", "test-1.ts"));
        assert!(!name_matches("test-?.ts", "test-12.ts"));
        assert!(!name_matches("*.rs", "main.ts"));
        assert!(name_matches("*", "anything.log"));
    }

    #[test]
    fn read_file_slices_and_versions() {
        let root = temp_root("read");
        std::fs::write(root.join("a.txt"), "l1\nl2\nl3\nl4").unwrap();
        let args = json!({ "path": "a.txt" });
        let out = read_file(Some(&root), &args).unwrap();
        assert_eq!(out["content"], "l1\nl2\nl3\nl4");
        assert_eq!(out["total_lines"], 4);
        assert_eq!(out["truncated"], false);
        assert!(out["version"]["mtime_ms"].as_u64().unwrap() > 0);

        let sliced = read_file(
            Some(&root),
            &json!({ "path": "a.txt", "offset_line": 2, "max_lines": 1 }),
        )
        .unwrap();
        assert_eq!(sliced["content"], "l3");
        assert_eq!(sliced["truncated"], true);

        let missing = read_file(Some(&root), &json!({ "path": "nope.txt" }));
        assert!(missing.is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn read_file_requires_root() {
        let err = read_file(None, &json!({ "path": "a.txt" })).unwrap_err();
        assert!(err.contains("root_not_configured"));
    }

    #[test]
    fn read_file_rejects_binary() {
        let root = temp_root("binary");
        std::fs::write(root.join("b.bin"), [0u8, 1, 2, 3]).unwrap();
        assert!(read_file(Some(&root), &json!({ "path": "b.bin" })).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn find_files_walks_and_limits() {
        let root = temp_root("find");
        std::fs::create_dir_all(root.join("sub/deep")).unwrap();
        std::fs::write(root.join("a.rs"), "").unwrap();
        std::fs::write(root.join("sub/b.rs"), "").unwrap();
        std::fs::write(root.join("sub/deep/c.txt"), "").unwrap();
        let out = find_files(Some(&root), &json!({ "pattern": "*.rs" })).unwrap();
        let matches = out["matches"].as_array().unwrap();
        assert_eq!(matches.len(), 2);
        let all = find_files(Some(&root), &json!({ "pattern": "*", "max_results": 2 })).unwrap();
        assert_eq!(all["matches"].as_array().unwrap().len(), 2);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn search_code_finds_literal_with_line_numbers() {
        let root = temp_root("search");
        std::fs::write(root.join("a.txt"), "first line\nneedle here\nthird").unwrap();
        std::fs::write(root.join("b.txt"), "nothing").unwrap();
        let out = search_code(Some(&root), &json!({ "pattern": "needle" })).unwrap();
        let matches = out["matches"].as_array().unwrap();
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0]["path"], "a.txt");
        assert_eq!(matches[0]["line"], 2);
        // Регистронезависимый режим по умолчанию.
        let upper = search_code(Some(&root), &json!({ "pattern": "NEEDLE" })).unwrap();
        assert_eq!(upper["matches"].as_array().unwrap().len(), 1);
        let sensitive = search_code(
            Some(&root),
            &json!({ "pattern": "NEEDLE", "case_sensitive": true }),
        )
        .unwrap();
        assert_eq!(sensitive["matches"].as_array().unwrap().len(), 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn create_file_refuses_overwrite() {
        let root = temp_root("create");
        std::fs::write(root.join("exists.txt"), "old").unwrap();
        assert!(create_file(
            Some(&root),
            &json!({ "path": "exists.txt", "content": "new" })
        )
        .is_err());
        assert_eq!(
            std::fs::read_to_string(root.join("exists.txt")).unwrap(),
            "old"
        );
        let created =
            create_file(Some(&root), &json!({ "path": "new.txt", "content": "hi" })).unwrap();
        assert_eq!(created["bytes"], 2);
        assert_eq!(std::fs::read_to_string(root.join("new.txt")).unwrap(), "hi");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn edit_file_replaces_once_and_checks_version() {
        let root = temp_root("edit");
        std::fs::write(root.join("f.txt"), "alpha beta alpha").unwrap();
        // Два вхождения — отказ.
        let ambiguous = edit_file(
            Some(&root),
            &json!({ "path": "f.txt", "old_string": "alpha", "new_string": "X" }),
        );
        assert!(
            ambiguous.is_err(),
            "неоднозначная замена должна отклоняться"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("f.txt")).unwrap(),
            "alpha beta alpha"
        );

        let version = {
            let out = read_file(Some(&root), &json!({ "path": "f.txt" })).unwrap();
            out["version"].clone()
        };
        // Устаревшая версия — отказ.
        let stale = edit_file(
            Some(&root),
            &json!({
                "path": "f.txt",
                "old_string": "beta",
                "new_string": "B",
                "expected_version": { "mtime_ms": 1, "size": 999 }
            }),
        );
        assert!(stale.is_err(), "правка по устаревшей версии отклоняется");

        let ok = edit_file(
            Some(&root),
            &json!({
                "path": "f.txt",
                "old_string": "beta",
                "new_string": "B",
                "expected_version": version
            }),
        )
        .unwrap();
        assert_eq!(ok["replaced"], 1);
        assert_eq!(
            std::fs::read_to_string(root.join("f.txt")).unwrap(),
            "alpha B alpha"
        );

        let absent = edit_file(
            Some(&root),
            &json!({ "path": "f.txt", "old_string": "zzz", "new_string": "y" }),
        );
        assert!(absent.is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn file_tools_never_escape_root() {
        let root = temp_root("escape");
        let outside = temp_root("escape-outside");
        std::fs::write(outside.join("victim.txt"), "x").unwrap();
        let outside_str = outside.to_string_lossy().to_string();
        assert!(create_file(Some(&root), &json!({ "path": outside_str, "content": "x" })).is_err());
        assert!(read_file(Some(&root), &json!({ "path": outside_str })).is_err());
        assert!(create_file(Some(&root), &json!({ "path": ".env", "content": "K=V" })).is_err());
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn edit_file_returns_contextual_line_numbered_diff() {
        let root = temp_root("edit-diff");
        let source = (1..=12)
            .map(|n| format!("line {n}"))
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(root.join("code.py"), &source).unwrap();

        let res = edit_file(
            Some(&root),
            &json!({
                "path": "code.py",
                "old_string": "line 6\nline 7",
                "new_string": "line 6\nline 7 updated\nline 7b"
            }),
        )
        .unwrap();
        let diff = &res["diff"];
        assert_eq!(diff["added"], 2);
        assert_eq!(diff["removed"], 1);
        let lines = diff["lines"].as_array().unwrap();
        // Контекст: 3 строки до изменённой строки 7 (строки 4, 5, 6), 1 del (7), 2 add (7, 8), 3 строки после (9, 10, 11)
        assert_eq!(lines.len(), 9);
        assert_eq!(lines[0]["kind"], "ctx");
        assert_eq!(lines[0]["line"], 4);
        assert_eq!(lines[3]["kind"], "del");
        assert_eq!(lines[3]["line"], 7);
        assert_eq!(lines[4]["kind"], "add");
        assert_eq!(lines[4]["line"], 7);
        assert_eq!(lines[5]["kind"], "add");
        assert_eq!(lines[5]["line"], 8);
        assert_eq!(lines[6]["kind"], "ctx");
        assert_eq!(lines[6]["line"], 9);
        let _ = std::fs::remove_dir_all(&root);
    }
}
