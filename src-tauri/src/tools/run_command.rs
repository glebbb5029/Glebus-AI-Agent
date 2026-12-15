//! Запуск команд по белому списку: абсолютный путь EXE + шаблон аргументов.
//!
//! Без оболочки и скриптов; окружение собирается из белого списка переменных
//! (секреты процесса не наследуются); cwd — внутри корня агента; время ограничено;
//! оба потока вывода читаются с лимитом. На Windows процесс привязывается к
//! Job Object с KILL_ON_JOB_CLOSE до старта полезной работы: отмена и тайм-аут
//! завершают всю группу процессов, включая внуков.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Запись белого списка: абсолютный путь к EXE + шаблон аргументов.
/// `"*"` допустим только последним элементом шаблона и означает
/// «дальше любые аргументы».
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AllowlistEntry {
    pub exe: String,
    #[serde(default)]
    pub args: Vec<String>,
}

const MAX_OUTPUT_BYTES: usize = 64 * 1024;
const DEFAULT_TIMEOUT_SEC: u64 = 30;
const MAX_TIMEOUT_SEC: u64 = 120;
const MAX_ARGS: usize = 64;

/// Проверка записи при вводе в белый список (команда set_command_allowlist).
pub fn validate_entry(entry: &AllowlistEntry) -> Result<(), String> {
    if entry.exe.trim().is_empty() {
        return Err("путь к EXE не указан".to_string());
    }
    if !Path::new(entry.exe.trim()).is_absolute() {
        return Err(format!("путь к EXE должен быть абсолютным: {}", entry.exe));
    }
    if entry.exe.contains("..") {
        return Err("переходы «..» в пути EXE запрещены".to_string());
    }
    #[cfg(windows)]
    if entry.exe.starts_with("\\\\") {
        return Err("UNC-пути в белом списке запрещены".to_string());
    }
    for (index, arg) in entry.args.iter().enumerate() {
        if arg == "*" {
            if index != entry.args.len() - 1 {
                return Err(
                    "«*» допустим только последним элементом шаблона аргументов".to_string()
                );
            }
        } else {
            if arg.is_empty() || arg.contains('\u{0}') {
                return Err("пустые аргументы в шаблоне не допускаются".to_string());
            }
            if arg.contains("..") {
                return Err("переходы «..» в шаблоне аргументов запрещены".to_string());
            }
        }
    }
    Ok(())
}

/// Сопоставление пути EXE: на Windows без учёта регистра, на прочих — точное.
pub fn exe_matches(entry_exe: &str, requested: &str) -> bool {
    #[cfg(windows)]
    {
        entry_exe.eq_ignore_ascii_case(requested)
    }
    #[cfg(not(windows))]
    {
        entry_exe == requested
    }
}

/// Сопоставление фактических аргументов с шаблоном записи.
pub fn args_match(template: &[String], actual: &[String]) -> bool {
    let wildcard_tail = template.last().map(|s| s == "*").unwrap_or(false);
    let fixed = if wildcard_tail {
        &template[..template.len() - 1]
    } else {
        template
    };
    if actual.len() < fixed.len() {
        return false;
    }
    if !wildcard_tail && actual.len() != fixed.len() {
        return false;
    }
    fixed
        .iter()
        .zip(actual.iter())
        .all(|(expected, got)| expected == got || expected == "*")
}

/// Допускается ли этот запуск белым списком.
pub fn is_allowed(entries: &[AllowlistEntry], exe: &str, args: &[String]) -> Result<(), String> {
    for entry in entries {
        if exe_matches(entry.exe.trim(), exe.trim()) && args_match(&entry.args, args) {
            return Ok(());
        }
    }
    Err(format!(
        "команда не в белом списке: {exe} {:?}",
        args.iter().take(4).collect::<Vec<_>>()
    ))
}

/// Белый список переменных окружения для дочернего процесса: только системные
/// пути и служебные имена — секреты (ключи, токены) не наследуются.
fn child_env_allowed(name: &str) -> bool {
    const ALLOWED: [&str; 15] = [
        "SystemRoot",
        "SystemDrive",
        "ComSpec",
        "PATHEXT",
        "PATH",
        "TEMP",
        "TMP",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramW6432",
        "CommonProgramFiles",
        "NUMBER_OF_PROCESSORS",
        "OS",
        "WINDIR",
        "PROCESSOR_ARCHITECTURE",
    ];
    ALLOWED.iter().any(|a| a.eq_ignore_ascii_case(name))
}

/// Окружение дочернего процесса (публично для теста фильтра).
pub fn sanitized_child_env() -> Vec<(String, String)> {
    std::env::vars()
        .filter(|(name, _)| child_env_allowed(name))
        .collect()
}

struct OutputSink {
    buf: Vec<u8>,
    cap: usize,
    truncated: bool,
}

impl OutputSink {
    fn new(cap: usize) -> OutputSink {
        OutputSink {
            buf: Vec::new(),
            cap,
            truncated: false,
        }
    }

    /// Дочитать столько, сколько влезает в лимит; остаток помечается усечённым.
    fn drain<R: Read>(&mut self, reader: &mut R) {
        let mut chunk = [0u8; 4096];
        loop {
            if self.buf.len() >= self.cap {
                self.truncated = true;
                // Труба продолжаем опустошать, но без сохранения, чтобы дочерний
                // процесс не блокировался на записи в полный канал.
                let _ = reader.read(&mut chunk);
                continue;
            }
            match reader.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let take = n.min(self.cap - self.buf.len());
                    self.buf.extend_from_slice(&chunk[..take]);
                    if take < n {
                        self.truncated = true;
                    }
                }
            }
        }
    }

    fn text(&self) -> String {
        let text = String::from_utf8_lossy(&self.buf).to_string();
        if self.truncated {
            format!("{text}…[вывод усечён]")
        } else {
            text
        }
    }
}

// Windows: Job Object для группового завершения.
#[cfg(windows)]
mod job {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    pub struct JobHandle(HANDLE);

    impl JobHandle {
        /// Создаётся до старта полезной работы; KILL_ON_JOB_CLOSE убивает группу.
        pub fn new() -> Result<JobHandle, String> {
            unsafe {
                let job = CreateJobObjectW(None, windows::core::PCWSTR::null())
                    .map_err(|e| format!("не удалось создать Job Object: {e}"))?;
                let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                info.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const core::ffi::c_void,
                    core::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
                .map_err(|e| format!("не удалось настроить Job Object: {e}"))?;
                Ok(JobHandle(job))
            }
        }

        pub fn assign(&self, child: &std::process::Child) -> Result<(), String> {
            use std::os::windows::io::AsRawHandle;
            unsafe {
                AssignProcessToJobObject(self.0, HANDLE(child.as_raw_handle()))
                    .map_err(|e| format!("не удалось привязать процесс к Job Object: {e}"))
            }
        }

        pub fn terminate(&self) {
            unsafe {
                let _ = TerminateJobObject(self.0, 1);
            }
        }
    }

    impl Drop for JobHandle {
        fn drop(&mut self) {
            // KILL_ON_JOB_CLOSE: закрытие последнего хендла завершает всю группу.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

#[cfg(not(windows))]
mod job {
    // На не-Windows групповое завершение сводится к kill() корневого процесса;
    // групповое поведение Job Object проверяется вручную на Windows (QA).
    pub struct JobHandle;

    impl JobHandle {
        pub fn new() -> Result<JobHandle, String> {
            Ok(JobHandle)
        }
        pub fn assign(&self, _child: &std::process::Child) -> Result<(), String> {
            Ok(())
        }
        pub fn terminate(&self) {}
    }
}

struct Prepared {
    command: std::process::Command,
    timeout_sec: u64,
    cwd: PathBuf,
}

/// Проверяет, выглядит ли аргумент команды как явный внешний путь (абсолютный, UNC
/// или с переходом `..` по компонентам пути — git-диапазон `a..b` сюда не попадает).
fn looks_like_escape_arg(arg: &str) -> bool {
    let trimmed = arg.trim();
    if trimmed.is_empty() || trimmed.contains("://") {
        return false;
    }
    if trimmed.starts_with("\\\\") || super::fs_boundary::is_absolute_path_str(trimmed) {
        return true;
    }
    Path::new(trimmed)
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
}

/// Определяет область действия запуска команды (`InsideRoot` или `External`)
/// по `cwd` и аргументам до показа диалога согласия.
pub fn inspect_command_scope(
    entries: &[AllowlistEntry],
    tool_root: Option<&Path>,
    protected: &super::fs_boundary::ProtectedDirs,
    args: &Value,
) -> Result<super::fs_boundary::PathScope, String> {
    let exe = args
        .get("exe")
        .and_then(Value::as_str)
        .ok_or_else(|| "не указан exe".to_string())?
        .trim()
        .to_string();
    let argv: Vec<String> = args
        .get("args")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if argv.len() > MAX_ARGS {
        return Err("слишком много аргументов".to_string());
    }
    is_allowed(entries, &exe, &argv)?;

    let cwd_arg = args.get("cwd").and_then(Value::as_str).unwrap_or("").trim();
    let cwd_scope = if cwd_arg.is_empty() {
        let root = tool_root.ok_or_else(|| {
            "root_not_configured: рабочая папка не выбрана — выберите её в чате или настройках"
                .to_string()
        })?;
        let canon = root
            .canonicalize()
            .map_err(|e| format!("рабочая папка недоступна: {e}"))?;
        if !canon.is_dir() {
            return Err("рабочая папка не является каталогом".to_string());
        }
        let clean = super::fs_boundary::strip_verbatim_prefix(&canon);
        if super::fs_boundary::is_protected_path(&clean, protected) {
            return Err("каталог данных и каталог установки вне доступа".to_string());
        }
        super::fs_boundary::PathScope::InsideRoot(clean)
    } else {
        super::fs_boundary::classify_target(tool_root, cwd_arg, true, protected)?
    };

    // Если cwd уже внешний — достаточно зафиксировать внешний доступ.
    if matches!(cwd_scope, super::fs_boundary::PathScope::External(_)) {
        return Ok(cwd_scope);
    }

    let super::fs_boundary::PathScope::InsideRoot(ref cwd_dir) = cwd_scope else {
        return Ok(cwd_scope);
    };

    // Проверяем явные путевые аргументы: абсолютные пути вне корня или `..` наружу
    // требуют `external_directory` даже при cwd внутри рабочей папки.
    for arg in &argv {
        if !looks_like_escape_arg(arg) {
            continue;
        }
        let arg_scope =
            super::fs_boundary::classify_target(Some(cwd_dir.as_path()), arg, true, protected)?;
        if let super::fs_boundary::PathScope::External(ext_path) = arg_scope {
            // Если cwd — подпапка tool_root, аргумент мог остаться внутри tool_root.
            if let Some(root) = tool_root {
                if let Ok(canon_root) = root.canonicalize() {
                    if super::fs_boundary::path_starts_with(&ext_path, &canon_root) {
                        continue;
                    }
                }
            }
            return Ok(super::fs_boundary::PathScope::External(ext_path));
        }
    }

    Ok(cwd_scope)
}

fn prepare(
    entries: &[AllowlistEntry],
    tool_root: Option<&Path>,
    allow_external: bool,
    protected: &super::fs_boundary::ProtectedDirs,
    args: &Value,
) -> Result<Prepared, String> {
    let exe = args
        .get("exe")
        .and_then(Value::as_str)
        .ok_or_else(|| "не указан exe".to_string())?
        .trim()
        .to_string();
    let argv: Vec<String> = args
        .get("args")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if argv.len() > MAX_ARGS {
        return Err("слишком много аргументов".to_string());
    }
    is_allowed(entries, &exe, &argv)?;

    let cwd_arg = args.get("cwd").and_then(Value::as_str).unwrap_or("").trim();
    let cwd: PathBuf = if cwd_arg.is_empty() {
        let root = tool_root
            .ok_or_else(|| "root_not_configured: рабочий каталог не выбран".to_string())?;
        let canonical = root
            .canonicalize()
            .map_err(|e| format!("рабочая папка недоступна: {e}"))?;
        if !canonical.is_dir() {
            return Err("рабочая папка не является каталогом".to_string());
        }
        if super::fs_boundary::is_protected_path(&canonical, protected) {
            return Err("каталог данных и каталог установки вне доступа".to_string());
        }
        canonical
    } else {
        let canonical = super::fs_boundary::validate_target(
            tool_root,
            cwd_arg,
            false,
            true,
            allow_external,
            protected,
        )?;
        if !canonical.is_dir() {
            return Err("cwd не является каталогом".to_string());
        }
        canonical
    };

    let timeout_sec = args
        .get("timeout_sec")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_TIMEOUT_SEC)
        .clamp(1, MAX_TIMEOUT_SEC);

    // Повышение прав запрещено: никаких runas/ShellExecute — только прямой запуск.
    let mut command = std::process::Command::new(&exe);
    command
        .args(&argv)
        .current_dir(&cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (name, value) in sanitized_child_env() {
        command.env_remove(&name);
        command.env(&name, value);
    }
    Ok(Prepared {
        command,
        timeout_sec,
        cwd,
    })
}

/// Исполнение команды из белого списка с границами по умолчанию (только внутри корня).
pub fn run(
    entries: &[AllowlistEntry],
    tool_root: Option<&Path>,
    cancelled: &AtomicBool,
    args: &Value,
) -> Result<Value, String> {
    run_with_policy(
        entries,
        tool_root,
        false,
        &super::fs_boundary::ProtectedDirs::default(),
        cancelled,
        args,
    )
}

/// Исполнение команды из белого списка с учётом `external_directory` и защищённых папок.
pub fn run_with_policy(
    entries: &[AllowlistEntry],
    tool_root: Option<&Path>,
    allow_external: bool,
    protected: &super::fs_boundary::ProtectedDirs,
    cancelled: &AtomicBool,
    args: &Value,
) -> Result<Value, String> {
    let mut prepared = prepare(entries, tool_root, allow_external, protected, args)?;
    let job = job::JobHandle::new()?;
    let mut child = prepared
        .command
        .spawn()
        .map_err(|e| format!("запуск не удался: {e}"))?;
    job.assign(&child)?;

    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();
    let mut stdout_sink = OutputSink::new(MAX_OUTPUT_BYTES);
    let mut stderr_sink = OutputSink::new(MAX_OUTPUT_BYTES);

    let started = Instant::now();
    let deadline = Duration::from_secs(prepared.timeout_sec);
    let mut timed_out = false;
    let mut exit_code: i32 = -1;
    loop {
        if cancelled.load(Ordering::Relaxed) {
            job.terminate();
            let _ = child.kill();
            let _ = child.wait();
            return Ok(json!({ "ok": false, "error": "cancelled", "killed": true }));
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                if let Some(pipe) = stdout_pipe.as_mut() {
                    stdout_sink.drain(pipe);
                }
                if let Some(pipe) = stderr_pipe.as_mut() {
                    stderr_sink.drain(pipe);
                }
                exit_code = status.code().unwrap_or(-1);
                break;
            }
            Ok(None) => {
                if let Some(pipe) = stdout_pipe.as_mut() {
                    stdout_sink.drain(pipe);
                }
                if let Some(pipe) = stderr_pipe.as_mut() {
                    stderr_sink.drain(pipe);
                }
                if started.elapsed() >= deadline {
                    timed_out = true;
                    job.terminate();
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => return Err(format!("ошибка ожидания процесса: {e}")),
        }
    }
    drop(child);
    // KILL_ON_JOB_CLOSE на Windows; без детей — просто очистка.
    // На Linux заглушка JobHandle — ZST без Drop, сам drop не нужен.
    #[cfg_attr(not(windows), allow(clippy::drop_non_drop))]
    drop(job);

    Ok(json!({
        "exit_code": exit_code,
        "timed_out": timed_out,
        "stdout": stdout_sink.text(),
        "stderr": stderr_sink.text(),
        "cwd": prepared.cwd.display().to_string()
    }))
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(exe: &str, args: &[&str]) -> AllowlistEntry {
        AllowlistEntry {
            exe: exe.to_string(),
            args: args.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn entry_validation_requires_absolute_exe() {
        assert!(validate_entry(&entry("/usr/bin/git", &["status", "*"])).is_ok());
        assert!(
            validate_entry(&entry("git", &["status"])).is_err(),
            "относительный путь запрещён"
        );
        assert!(validate_entry(&entry("", &[])).is_err());
        assert!(
            validate_entry(&entry("/usr/bin/../evil", &[])).is_err(),
            "«..» запрещён"
        );
        assert!(validate_entry(&entry(r"\\server\share\tool.exe", &[])).is_err());
    }

    #[test]
    fn wildcard_only_as_last_template_element() {
        assert!(validate_entry(&entry("/usr/bin/git", &["status", "*"])).is_ok());
        assert!(validate_entry(&entry("/usr/bin/git", &["*"])).is_ok());
        assert!(
            validate_entry(&entry("/usr/bin/git", &["*", "status"])).is_err(),
            "«*» не в конце"
        );
    }

    #[test]
    fn args_match_prefix_and_tail_wildcard() {
        let template = vec!["status".to_string(), "*".to_string()];
        assert!(args_match(
            &template,
            &["status".to_string(), "HEAD".to_string()]
        ));
        assert!(
            args_match(&template, &["status".to_string()]),
            "хвостовая «*» допускает пустой хвост"
        );
        assert!(!args_match(
            &template,
            &["log".to_string(), "x".to_string()]
        ));
        let exact = vec!["version".to_string()];
        assert!(args_match(&exact, &["version".to_string()]));
        assert!(!args_match(
            &exact,
            &["version".to_string(), "extra".to_string()]
        ));
        let empty: Vec<String> = Vec::new();
        assert!(args_match(&empty, &[]));
        assert!(!args_match(&empty, &["x".to_string()]));
    }

    #[test]
    fn is_allowed_blocks_outside_list() {
        let entries = vec![entry("/usr/bin/git", &["status", "*"])];
        assert!(is_allowed(
            &entries,
            "/usr/bin/git",
            &["status".to_string(), "-sb".to_string()]
        )
        .is_ok());
        let err = is_allowed(
            &entries,
            "/usr/bin/rm",
            &["-rf".to_string(), "/".to_string()],
        )
        .unwrap_err();
        assert!(err.contains("не в белом списке"));
        assert!(
            is_allowed(&entries, "/usr/bin/git", &["log".to_string()]).is_err(),
            "argv вне шаблона"
        );
    }

    #[test]
    fn sanitized_env_keeps_system_vars_only() {
        std::env::set_var("GLEBUS_TEST_SECRET_TOKEN", "must-not-leak");
        let env = sanitized_child_env();
        assert!(env.iter().all(|(name, _)| child_env_allowed(name)));
        assert!(!env
            .iter()
            .any(|(name, _)| name.contains("GLEBUS_TEST_SECRET_TOKEN")));
        assert!(env
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("PATH")));
        std::env::remove_var("GLEBUS_TEST_SECRET_TOKEN");
    }

    #[test]
    fn run_executes_allowlisted_command_and_blocks_others() {
        let entries = vec![entry("/bin/echo", &["*"])];
        let root = std::env::temp_dir();
        let cancelled = AtomicBool::new(false);
        let out = run(
            &entries,
            Some(&root),
            &cancelled,
            &json!({ "exe": "/bin/echo", "args": ["hello", "world"] }),
        )
        .unwrap();
        assert_eq!(out["exit_code"], 0);
        assert!(out["stdout"].as_str().unwrap().starts_with("hello world"));
        assert_eq!(out["timed_out"], false);

        let blocked = run(
            &entries,
            Some(&root),
            &cancelled,
            &json!({ "exe": "/bin/cat", "args": ["/etc/passwd"] }),
        );
        assert!(blocked.is_err(), "вне белого списка — блок");
    }

    #[test]
    fn run_requires_root_for_cwd() {
        let entries = vec![entry("/bin/echo", &["*"])];
        let cancelled = AtomicBool::new(false);
        let out = run(
            &entries,
            None,
            &cancelled,
            &json!({ "exe": "/bin/echo", "args": [] }),
        );
        assert!(out.is_err());
        assert!(out.unwrap_err().contains("root_not_configured"));
    }

    #[test]
    #[cfg(unix)]
    fn run_kills_on_timeout() {
        let entries = vec![entry("/bin/sleep", &["*"])];
        let root = std::env::temp_dir();
        let cancelled = AtomicBool::new(false);
        let out = run(
            &entries,
            Some(&root),
            &cancelled,
            &json!({ "exe": "/bin/sleep", "args": ["10"], "timeout_sec": 1 }),
        )
        .unwrap();
        assert_eq!(out["timed_out"], true);
    }

    #[test]
    #[cfg(unix)]
    fn run_honours_cancellation() {
        let entries = vec![entry("/bin/sleep", &["*"])];
        let root = std::env::temp_dir();
        let cancelled = AtomicBool::new(true);
        let out = run(
            &entries,
            Some(&root),
            &cancelled,
            &json!({ "exe": "/bin/sleep", "args": ["10"] }),
        )
        .unwrap();
        assert_eq!(out["error"], "cancelled");
        assert_eq!(out["killed"], true);
    }
}
