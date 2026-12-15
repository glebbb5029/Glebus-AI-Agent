//! Границы файловых инструментов: всё исполнение — внутри рабочей папки, выбранной
//! человеком для диалога или агента; выход за пределы возможен только при явном
//! разрешении `external_directory` и с сохранением жёстких инвариантов.
//!
//! Отклоняются всегда (спецификация «Границы даже при allow»):
//! - UNC-пути, пространства устройств (`\\.\`, `\\?\`), ADS (двоеточие вне диска);
//! - reparse-компоненты (junction/симлинк) и жёсткие ссылки;
//! - зарезервированные имена устройств Windows;
//! - секреты и личные данные по имени файла/каталога, каталог данных и каталог установки.

use std::path::{Component, Path, PathBuf};

/// Каталоги, которые недоступны инструментам всегда, даже если попали в корень
/// или разрешён `external_directory`.
#[derive(Debug, Clone, Default)]
pub struct ProtectedDirs {
    /// Каталог данных приложения (…\Data).
    pub data_dir: Option<PathBuf>,
    /// Каталог установки (C:\Glebus\AI-Agent).
    pub install_dir: Option<PathBuf>,
}

/// Область действия цели относительно выбранной рабочей директории.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathScope {
    /// Цель лежит внутри выбранной рабочей директории.
    InsideRoot(PathBuf),
    /// Цель лежит за пределами рабочей директории (требуется проверка `external_directory`).
    External(PathBuf),
}

pub struct FsBoundary {
    pub root: PathBuf,
    pub protected: ProtectedDirs,
}

impl FsBoundary {
    pub fn new(root: &Path, protected: ProtectedDirs) -> FsBoundary {
        FsBoundary {
            root: root.to_path_buf(),
            protected,
        }
    }
}

/// Снимает Windows verbatim-префикс `\\?\` (который добавляет `std::fs::canonicalize`),
/// чтобы пути `C:\proj\a.txt` и `\\?\C:\proj\a.txt` сравнивались и отображались одинаково.
pub fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(rest) = raw.strip_prefix(r"\\?\") {
        let bytes = rest.as_bytes();
        if bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'\\' | b'/')
        {
            return PathBuf::from(rest);
        }
    }
    path.to_path_buf()
}

/// Сравнение одного компонента пути (на Windows — без учёта регистра).
fn component_eq(a: &Component<'_>, b: &Component<'_>) -> bool {
    #[cfg(windows)]
    {
        match (a, b) {
            (Component::Normal(x), Component::Normal(y)) => {
                x.to_string_lossy().eq_ignore_ascii_case(&y.to_string_lossy())
            }
            (Component::Prefix(x), Component::Prefix(y)) => x
                .as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case(&y.as_os_str().to_string_lossy()),
            _ => a == b,
        }
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

/// Проверяет, находится ли `child` внутри `parent` (или совпадает с ним),
/// с нормализацией `\\?\` и учётом регистра Windows.
pub(crate) fn path_starts_with(child: &Path, parent: &Path) -> bool {
    let clean_child = strip_verbatim_prefix(child);
    let clean_parent = strip_verbatim_prefix(parent);
    let mut child_it = clean_child.components();
    for p_comp in clean_parent.components() {
        let Some(c_comp) = child_it.next() else {
            return false;
        };
        if !component_eq(&c_comp, &p_comp) {
            return false;
        }
    }
    true
}

/// Равенство двух путей после снятия `\\?\` (на Windows без учёта регистра).
pub(crate) fn paths_equal(a: &Path, b: &Path) -> bool {
    let clean_a = strip_verbatim_prefix(a);
    let clean_b = strip_verbatim_prefix(b);
    let comps_a: Vec<Component<'_>> = clean_a.components().collect();
    let comps_b: Vec<Component<'_>> = clean_b.components().collect();
    comps_a.len() == comps_b.len()
        && comps_a
            .iter()
            .zip(comps_b.iter())
            .all(|(x, y)| component_eq(x, y))
}

/// Возвращает относительный хвост `path` относительно `base`, если `path` внутри `base`.
pub(crate) fn strip_path_prefix(path: &Path, base: &Path) -> Option<PathBuf> {
    let clean_path = strip_verbatim_prefix(path);
    let clean_base = strip_verbatim_prefix(base);
    let mut path_it = clean_path.components();
    for b_comp in clean_base.components() {
        let p_comp = path_it.next()?;
        if !component_eq(&p_comp, &b_comp) {
            return None;
        }
    }
    Some(path_it.collect())
}

/// Проверка «сырой» строки пути до обращения к файловой системе:
/// UNC, устройства, ADS, управляющие символы.
pub(crate) fn reject_windows_shape(raw: &str) -> Result<(), String> {
    if raw.chars().any(|c| (c as u32) < 0x20) {
        return Err("путь содержит управляющие символы".to_string());
    }
    if raw.starts_with("\\\\") {
        return Err("UNC-пути и пути устройств запрещены".to_string());
    }
    if let Some(pos) = raw.find(':') {
        let bytes = raw.as_bytes();
        let is_drive_prefix = pos == 1
            && bytes[0].is_ascii_alphabetic()
            && raw.len() > 2
            && matches!(bytes[2], b'\\' | b'/');
        if !is_drive_prefix {
            return Err("двоеточие вне диска (ADS или некорректный путь) запрещено".to_string());
        }
        if raw[pos + 1..].contains(':') {
            return Err("двоеточие вне диска (ADS) запрещено".to_string());
        }
    }
    Ok(())
}

/// Зарезервированные имена устройств Windows (CON, NUL, COM1…).
fn is_reserved_device_name(name: &str) -> bool {
    let base = name.split(['.', ' ']).next().unwrap_or("");
    let upper = base.to_ascii_uppercase();
    matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (upper.starts_with("COM")
            && upper.len() > 3
            && upper[3..].chars().all(|c| c.is_ascii_digit()))
        || (upper.starts_with("LPT")
            && upper.len() > 3
            && upper[3..].chars().all(|c| c.is_ascii_digit()))
}

fn has_reserved_device_component(path: &Path) -> Option<String> {
    for comp in path.components() {
        if let Component::Normal(name) = comp {
            let s = name.to_string_lossy();
            if is_reserved_device_name(&s) {
                return Some(s.to_string());
            }
        }
    }
    None
}

/// Консервативный список имён-секретов; расширяется без изменения логики.
pub(crate) fn is_secret_like_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let extension = Path::new(&lower)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("");
    if matches!(
        extension,
        "pem" | "key" | "pfx" | "p12" | "kdbx" | "kdb" | "jks" | "keystore"
    ) {
        return true;
    }
    if lower.starts_with(".env") {
        return true;
    }
    const EXACT: [&str; 6] = [
        ".netrc",
        ".git-credentials",
        ".htpasswd",
        ".npmrc",
        ".ssh",
        ".aws",
    ];
    if EXACT.contains(&lower.as_str()) {
        return true;
    }
    const KEY_PREFIXES: [&str; 4] = ["id_rsa", "id_dsa", "id_ed25519", "id_ecdsa"];
    if KEY_PREFIXES.iter().any(|prefix| lower.starts_with(prefix)) {
        return true;
    }
    lower.contains("credential") || lower.contains("wallet") || lower.starts_with("token_")
}

/// Проверяет все компоненты пути на имена-секреты (например, `.ssh/config` или `sub/.env`).
pub(crate) fn is_secret_like_path(path: &Path) -> bool {
    path.components().any(|comp| {
        if let Component::Normal(name) = comp {
            is_secret_like_name(&name.to_string_lossy())
        } else {
            false
        }
    })
}

/// Попадает ли путь внутрь защищённых каталогов приложения (`Data`, каталог установки).
pub(crate) fn is_protected_path(candidate: &Path, protected: &ProtectedDirs) -> bool {
    let candidate_clean = strip_verbatim_prefix(candidate);
    let candidate_canon = candidate.canonicalize().ok().map(|p| strip_verbatim_prefix(&p));
    let protected_dirs = [
        protected.data_dir.as_deref(),
        protected.install_dir.as_deref(),
    ];
    for dir in protected_dirs.into_iter().flatten() {
        let dir_clean = strip_verbatim_prefix(dir);
        if path_starts_with(&candidate_clean, &dir_clean) {
            return true;
        }
        if let Some(ref c) = candidate_canon {
            if path_starts_with(c, &dir_clean) {
                return true;
            }
        }
        if let Ok(dir_canon) = dir.canonicalize() {
            let dir_canon = strip_verbatim_prefix(&dir_canon);
            if path_starts_with(&candidate_clean, &dir_canon) {
                return true;
            }
            if let Some(ref c) = candidate_canon {
                if path_starts_with(c, &dir_canon) {
                    return true;
                }
            }
        }
    }
    false
}

/// Reparse-признак (junction/симлинк) на обеих платформах.
fn is_reparse(meta: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        meta.file_type().is_symlink()
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        (meta.file_attributes() & 0x0400) != 0 // FILE_ATTRIBUTE_REPARSE_POINT (0x400)
    }
}

/// Количество жёстких ссылок файла (1 = уникальный инод).
///
/// На Windows счётчик берётся из `BY_HANDLE_FILE_INFORMATION`
/// (`GetFileInformationByHandle`, стабильный windows-sys):
/// `MetadataExt::number_of_links` скрыт за нестабильной фичей
/// `windows_by_handle`. Ошибка чтения дескриптора — отказ (fail-closed).
fn hard_link_count(path: &Path, meta: &std::fs::Metadata) -> Result<u64, String> {
    #[cfg(unix)]
    {
        let _ = path;
        use std::os::unix::fs::MetadataExt;
        Ok(meta.nlink())
    }
    #[cfg(windows)]
    {
        let _ = meta;
        hard_link_count_via_handle(path)
    }
}

/// Счётчик ссылок из дескриптора файла. `FILE_FLAG_BACKUP_SEMANTICS`
/// позволяет открыть и каталог (у каталога NTFS счётчик равен 1).
#[cfg(windows)]
fn hard_link_count_via_handle(path: &Path) -> Result<u64, String> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };

    let file = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .map_err(|e| format!("не удалось открыть файл для проверки дескриптора: {e}"))?;
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: дескриптор валиден (получен из File), буфер — под структуру целиком.
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
    if ok == 0 {
        return Err("не удалось прочитать информацию дескриптора файла".to_string());
    }
    Ok(u64::from(info.nNumberOfLinks))
}

fn inside(parent: &Path, child: &Path) -> bool {
    path_starts_with(child, parent)
}

/// Проверяет, выглядит ли строка как абсолютный путь (в том числе Windows `C:\...` на любой ОС).
pub(crate) fn is_absolute_path_str(raw: &str) -> bool {
    if Path::new(raw).is_absolute() {
        return true;
    }
    let bytes = raw.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
}

/// Лексическая нормализация пути (`raw`) относительно `base` без обращения к диску:
/// разворачивает `.` и `..`; попытка подняться выше корня/диска отклоняется.
fn normalize_lexical(base: Option<&Path>, raw: &str) -> Result<PathBuf, String> {
    let candidate = Path::new(raw);
    let mut stack: Vec<Component<'_>> = Vec::new();
    let base_buf: Option<PathBuf> = base.map(strip_verbatim_prefix);
    if !is_absolute_path_str(raw) {
        let Some(ref b) = base_buf else {
            return Err(
                "root_not_configured: рабочая папка не выбрана — выберите её в чате или настройках"
                    .to_string(),
            );
        };
        for comp in b.components() {
            match comp {
                Component::CurDir => {}
                other => stack.push(other),
            }
        }
    }
    for comp in candidate.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => match stack.last() {
                Some(Component::Normal(_)) => {
                    stack.pop();
                }
                _ => return Err("переход «..» выше корня файловой системы запрещён".to_string()),
            },
            other => stack.push(other),
        }
    }
    let mut out = PathBuf::new();
    for comp in stack {
        out.push(comp.as_os_str());
    }
    if out.as_os_str().is_empty() {
        return Err("некорректный путь".to_string());
    }
    Ok(out)
}

/// Классификация цели до показа диалога согласия и без проверки существования файла:
/// определяет `InsideRoot` или `External` и сразу отсекает форму пути, секреты и защищённые папки.
pub fn classify_target(
    root: Option<&Path>,
    raw_target: &str,
    allow_root_itself: bool,
    protected: &ProtectedDirs,
) -> Result<PathScope, String> {
    let trimmed = raw_target.trim();
    if trimmed.is_empty() {
        return Err("путь не указан".to_string());
    }
    reject_windows_shape(trimmed)?;

    let clean_root: Option<PathBuf> = match root {
        Some(r) => {
            let canon = r
                .canonicalize()
                .map_err(|e| format!("рабочая папка недоступна: {e}"))?;
            if !canon.is_dir() {
                return Err("рабочая папка не является каталогом".to_string());
            }
            Some(strip_verbatim_prefix(&canon))
        }
        None => None,
    };

    let resolved = normalize_lexical(clean_root.as_deref(), trimmed)?;
    if let Some(dev) = has_reserved_device_component(&resolved) {
        return Err(format!("зарезервированное имя устройства запрещено: {dev}"));
    }
    if is_secret_like_path(&resolved) {
        return Err("файл или каталог похож на секрет или личные данные — доступ запрещён".to_string());
    }
    if is_protected_path(&resolved, protected) {
        return Err("каталог данных и каталог установки вне доступа".to_string());
    }

    if let Some(ref cr) = clean_root {
        if path_starts_with(&resolved, cr) {
            let rel = strip_path_prefix(&resolved, cr).unwrap_or_default();
            if !allow_root_itself && rel.as_os_str().is_empty() {
                return Err("путь не указывает на файл".to_string());
            }
            return Ok(PathScope::InsideRoot(resolved));
        }
    }
    Ok(PathScope::External(resolved))
}

/// Проверка всех `Normal`-компонентов пути на reparse (junction/симлинк).
fn check_no_reparse_components(path: &Path) -> Result<(), String> {
    let mut probe = PathBuf::new();
    for comp in path.components() {
        probe.push(comp.as_os_str());
        if matches!(comp, Component::Normal(_)) {
            if let Ok(meta) = std::fs::symlink_metadata(&probe) {
                if is_reparse(&meta) {
                    return Err(format!(
                        "компонент пути является ссылкой/junction и запрещён: {}",
                        path.display()
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Полная проверка пути цели с поддержкой политики `allow_external`.
/// Даже при `allow_external == true` сохраняются жёсткие границы: форма пути,
/// секреты, reparse/junction, жёсткие ссылки и защищённые каталоги приложения.
pub fn validate_target(
    root: Option<&Path>,
    raw_target: &str,
    for_create: bool,
    allow_root_itself: bool,
    allow_external: bool,
    protected: &ProtectedDirs,
) -> Result<PathBuf, String> {
    let scope = classify_target(root, raw_target, allow_root_itself, protected)?;
    match scope {
        PathScope::InsideRoot(resolved) => {
            // При запрете выхода из корня дополнительно отклоняем явные `..`
            // в сыром пути, чтобы не допустить обхода через промежуточные ссылки.
            if !allow_external
                && Path::new(raw_target.trim())
                    .components()
                    .any(|c| matches!(c, Component::ParentDir))
            {
                return Err("переходы «..» запрещены".to_string());
            }
            let root_path = root.ok_or_else(|| {
                "root_not_configured: рабочая папка не выбрана".to_string()
            })?;
            let canonical_root = root_path
                .canonicalize()
                .map_err(|e| format!("корень агента недоступен: {e}"))?;
            let clean_root = strip_verbatim_prefix(&canonical_root);
            let relative = strip_path_prefix(&resolved, &clean_root)
                .ok_or_else(|| "цель вне рабочей папки агента".to_string())?;
            if !allow_root_itself && relative.as_os_str().is_empty() {
                return Err("путь не указывает на файл".to_string());
            }

            // Каждый существующий компонент от канонического корня — без reparse.
            let mut probe = canonical_root.clone();
            for component in relative.components() {
                probe.push(component);
                if let Ok(meta) = std::fs::symlink_metadata(&probe) {
                    if is_reparse(&meta) {
                        return Err(format!(
                            "компонент пути является ссылкой/junction и запрещён: {}",
                            relative.display()
                        ));
                    }
                }
            }

            let joined = if relative.as_os_str().is_empty() {
                canonical_root.clone()
            } else {
                canonical_root.join(&relative)
            };

            if for_create {
                let file_name = relative
                    .file_name()
                    .and_then(|n| n.to_str())
                    .ok_or_else(|| "некорректное имя файла".to_string())?;
                let parent = joined
                    .parent()
                    .ok_or_else(|| "некорректный путь".to_string())?;
                let canonical_parent = parent
                    .canonicalize()
                    .map_err(|e| format!("родительский каталог недоступен: {e}"))?;
                if !inside(&canonical_root, &canonical_parent) || !canonical_parent.is_dir() {
                    return Err("родитель цели вне корня агента".to_string());
                }
                if is_protected_path(&canonical_parent, protected) {
                    return Err("каталог данных и каталог установки вне доступа".to_string());
                }
                if std::fs::symlink_metadata(&joined).is_ok() {
                    return Err("файл уже существует — create_file не перезаписывает".to_string());
                }
                return Ok(canonical_parent.join(file_name));
            }

            let canonical = joined
                .canonicalize()
                .map_err(|e| format!("файл недоступен: {e}"))?;
            if !inside(&canonical_root, &canonical) {
                return Err("цель вне корня агента".to_string());
            }
            if let Ok(meta) = std::fs::symlink_metadata(&canonical) {
                if is_reparse(&meta) {
                    return Err("файл является ссылкой/junction — доступ запрещён".to_string());
                }
                if meta.is_file() && hard_link_count(&canonical, &meta)? > 1 {
                    return Err("файл имеет жёсткие ссылки — доступ запрещён".to_string());
                }
            }
            if is_secret_like_path(&canonical) {
                return Err(
                    "файл или каталог похож на секрет или личные данные — доступ запрещён"
                        .to_string(),
                );
            }
            if is_protected_path(&canonical, protected) {
                return Err("каталог данных и каталог установки вне доступа".to_string());
            }
            Ok(canonical)
        }
        PathScope::External(resolved) => {
            if !allow_external {
                return Err("цель вне рабочей папки агента".to_string());
            }
            check_no_reparse_components(&resolved)?;
            if for_create {
                let file_name = resolved
                    .file_name()
                    .and_then(|n| n.to_str())
                    .ok_or_else(|| "некорректное имя файла".to_string())?;
                let parent = resolved
                    .parent()
                    .ok_or_else(|| "некорректный путь".to_string())?;
                let canonical_parent = parent
                    .canonicalize()
                    .map_err(|e| format!("родительский каталог недоступен: {e}"))?;
                if !canonical_parent.is_dir() {
                    return Err("родитель цели не является каталогом".to_string());
                }
                if !paths_equal(&canonical_parent, parent) {
                    return Err(
                        "родительский каталог содержит скрытую ссылку/перенаправление — доступ запрещён"
                            .to_string(),
                    );
                }
                if is_secret_like_path(&canonical_parent) {
                    return Err(
                        "каталог похож на секрет или личные данные — доступ запрещён".to_string(),
                    );
                }
                if is_protected_path(&canonical_parent, protected) {
                    return Err("каталог данных и каталог установки вне доступа".to_string());
                }
                if std::fs::symlink_metadata(&resolved).is_ok() {
                    return Err("файл уже существует — create_file не перезаписывает".to_string());
                }
                return Ok(canonical_parent.join(file_name));
            }

            let canonical = resolved
                .canonicalize()
                .map_err(|e| format!("файл недоступен: {e}"))?;
            if !paths_equal(&canonical, &resolved) {
                return Err(
                    "путь содержит скрытую ссылку/перенаправление — доступ запрещён".to_string(),
                );
            }
            if let Ok(meta) = std::fs::symlink_metadata(&canonical) {
                if is_reparse(&meta) {
                    return Err("файл является ссылкой/junction — доступ запрещён".to_string());
                }
                if meta.is_file() && hard_link_count(&canonical, &meta)? > 1 {
                    return Err("файл имеет жёсткие ссылки — доступ запрещён".to_string());
                }
            }
            if is_secret_like_path(&canonical) {
                return Err(
                    "файл или каталог похож на секрет или личные данные — доступ запрещён"
                        .to_string(),
                );
            }
            if is_protected_path(&canonical, protected) {
                return Err("каталог данных и каталог установки вне доступа".to_string());
            }
            Ok(canonical)
        }
    }
}

/// Проверка после эффекта (create/edit) с учётом политики `allow_external`.
pub fn verify_after_effect_target(
    root: Option<&Path>,
    path: &Path,
    allow_external: bool,
    protected: &ProtectedDirs,
) -> Result<(), String> {
    let canonical = path
        .canonicalize()
        .map_err(|e| format!("цель исчезла после записи: {e}"))?;
    if let Ok(meta) = std::fs::symlink_metadata(&canonical) {
        if is_reparse(&meta) {
            return Err("цель после записи является ссылкой — эффект отменяется".to_string());
        }
    }
    if !allow_external {
        let root_path = root.ok_or_else(|| "рабочая папка не выбрана".to_string())?;
        let canonical_root = root_path
            .canonicalize()
            .map_err(|e| format!("корень агента недоступен: {e}"))?;
        if !inside(&canonical_root, &canonical) {
            return Err("цель после записи оказалась вне корня — эффект отменяется".to_string());
        }
    }
    if is_secret_like_path(&canonical) {
        return Err("цель после записи указывает на секрет — эффект отменяется".to_string());
    }
    if is_protected_path(&canonical, protected) {
        return Err("каталог данных и каталог установки вне доступа".to_string());
    }
    Ok(())
}

/// Проверка папки при выборе рабочей директории пользователем (в Хабе или в чате).
pub fn validate_working_dir_choice(raw: &str, protected: &ProtectedDirs) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("путь к рабочей папке не указан".to_string());
    }
    reject_windows_shape(trimmed)?;
    let candidate = Path::new(trimmed);
    if !is_absolute_path_str(trimmed) {
        return Err("путь к рабочей папке должен быть абсолютным".to_string());
    }
    if candidate
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err("переходы «..» в пути к рабочей папке запрещены".to_string());
    }
    let meta = std::fs::symlink_metadata(candidate)
        .map_err(|e| format!("выбранная папка недоступна: {e}"))?;
    if is_reparse(&meta) {
        return Err("выбранная папка является символьной ссылкой/junction и не допускается".to_string());
    }
    let canonical = candidate
        .canonicalize()
        .map_err(|e| format!("выбранная папка недоступна: {e}"))?;
    if !canonical.is_dir() {
        return Err("выбранный путь не является папкой".to_string());
    }
    let clean = strip_verbatim_prefix(&canonical);
    if is_secret_like_path(&clean) {
        return Err("нельзя выбрать каталог с секретами в качестве рабочей папки".to_string());
    }
    if is_protected_path(&clean, protected) {
        return Err("нельзя выбрать каталог данных или установки приложения".to_string());
    }
    Ok(clean)
}

impl FsBoundary {
    /// Канонический корень (должен существовать и быть каталогом).
    pub fn canonical_root(&self) -> Result<PathBuf, String> {
        let canonical = self
            .root
            .canonicalize()
            .map_err(|e| format!("корень агента недоступен: {e}"))?;
        if !canonical.is_dir() {
            return Err("корень агента не является каталогом".to_string());
        }
        Ok(canonical)
    }

    /// Полная проверка пути цели внутри корня. `for_create` — цель ещё не существует.
    pub fn validate(&self, raw_target: &str, for_create: bool) -> Result<PathBuf, String> {
        validate_target(
            Some(&self.root),
            raw_target,
            for_create,
            false,
            false,
            &self.protected,
        )
    }

    /// Проверка после эффекта: цель по-прежнему указывает на путь внутри
    /// корня (защита от подмены родителя между проверкой и записью).
    pub fn verify_after_effect(&self, path: &Path) -> Result<(), String> {
        verify_after_effect_target(Some(&self.root), path, false, &self.protected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    static TEMP_SEQ: AtomicU32 = AtomicU32::new(0);

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "glebus-test-{}-{}-{}",
            tag,
            std::process::id(),
            TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn boundary(root: &Path) -> FsBoundary {
        FsBoundary {
            root: root.to_path_buf(),
            protected: ProtectedDirs::default(),
        }
    }

    #[test]
    fn rejects_unc_device_and_ads_shapes() {
        assert!(reject_windows_shape(r"\\server\share\x").is_err(), "UNC");
        assert!(
            reject_windows_shape(r"\\.\PhysicalDrive0").is_err(),
            "устройство"
        );
        assert!(
            reject_windows_shape(r"\\?\C:\x").is_err(),
            "расширенный префикс"
        );
        assert!(reject_windows_shape(r"C:\file.txt:stream").is_err(), "ADS");
        assert!(
            reject_windows_shape(r"C:relative").is_err(),
            "диск-относительный"
        );
        assert!(reject_windows_shape("C:\\ok\\path.txt").is_ok());
        assert!(reject_windows_shape("plain/name.txt").is_ok());
        assert!(
            reject_windows_shape("bad\u{0}name").is_err(),
            "управляющий символ"
        );
    }

    #[test]
    fn reserved_device_names_rejected() {
        assert!(is_reserved_device_name("CON"));
        assert!(is_reserved_device_name("con.txt"));
        assert!(is_reserved_device_name("NUL"));
        assert!(is_reserved_device_name("COM7"));
        assert!(is_reserved_device_name("lpt3"));
        assert!(!is_reserved_device_name("console.log"));
        assert!(!is_reserved_device_name("companion"));
    }

    #[test]
    fn secret_like_names_rejected() {
        for name in [
            ".env",
            ".env.local",
            "id_rsa",
            "id_ed25519_backup",
            "server.pem",
            "hollow.key",
            "vault.pfx",
            "cert.p12",
            "passwords.kdbx",
            ".git-credentials",
            ".netrc",
            "my-credentials.json",
            "token_abc.txt",
            "wallet.dat",
        ] {
            assert!(is_secret_like_name(name), "{name} должен быть отклонён");
        }
        for name in ["README.md", "src.rs", "tokens-overview.md", "data.txt"] {
            assert!(!is_secret_like_name(name), "{name} не секрет");
        }
    }

    #[test]
    fn reads_stay_inside_root() {
        let root = temp_root("inside");
        std::fs::write(root.join("a.txt"), "hello").unwrap();
        let b = boundary(&root);
        assert!(b.validate("a.txt", false).is_ok());
        assert!(b.validate("./a.txt", false).is_ok());
        assert!(
            b.validate("../outside.txt", false).is_err(),
            "«..» запрещены"
        );
        assert!(b.validate("sub/../../x", false).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn absolute_outside_root_rejected_without_fs_access() {
        let root = temp_root("abs");
        let b = boundary(&root);
        assert!(b.validate("/etc/passwd", false).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn symlink_component_is_rejected() {
        let root = temp_root("symlink");
        let outside = temp_root("outside");
        std::fs::write(outside.join("secret.txt"), "secret").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
        #[cfg(windows)]
        {
            let _ = std::os::windows::fs::symlink_dir(&outside, root.join("link"));
        }
        let b = boundary(&root);
        assert!(
            b.validate("link/secret.txt", false).is_err(),
            "симлинк-компонент отклоняется"
        );
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn hard_linked_file_is_rejected_for_read() {
        let root = temp_root("hardlink");
        std::fs::write(root.join("a.txt"), "data").unwrap();
        let second = temp_root("hardlink-second");
        #[cfg(unix)]
        {
            std::fs::hard_link(root.join("a.txt"), second.join("b.txt")).unwrap();
            let b = boundary(&root);
            assert!(
                b.validate("a.txt", false).is_err(),
                "жёсткая ссылка отклоняется"
            );
        }
        #[cfg(windows)]
        let _ = (&root, &second); // nlink на Windows проверяется в hard_link_count_matches_filesystem_state
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&second);
    }

    #[test]
    fn hard_link_count_matches_filesystem_state() {
        let root = temp_root("linkcount");
        let solo = root.join("solo.txt");
        std::fs::write(&solo, "x").unwrap();
        let meta = std::fs::symlink_metadata(&solo).unwrap();
        assert_eq!(
            hard_link_count(&solo, &meta).unwrap(),
            1,
            "у нового файла одна ссылка"
        );
        #[cfg(unix)]
        {
            let second = temp_root("linkcount-second");
            std::fs::hard_link(&solo, second.join("twin.txt")).unwrap();
            let meta = std::fs::symlink_metadata(&solo).unwrap();
            assert!(
                hard_link_count(&solo, &meta).unwrap() > 1,
                "жёсткая ссылка увеличивает счётчик"
            );
            let _ = std::fs::remove_dir_all(&second);
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn create_rejects_existing_target() {
        let root = temp_root("create-existing");
        std::fs::write(root.join("a.txt"), "here").unwrap();
        let b = boundary(&root);
        assert!(b.validate("a.txt", true).is_err());
        assert!(b.validate("new.txt", true).is_ok());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn protected_dirs_are_rejected_even_inside_root() {
        let root = temp_root("protected");
        let data = root.join("Data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("config.json"), "{}").unwrap();
        let b = FsBoundary::new(
            &root,
            ProtectedDirs {
                data_dir: Some(data.clone()),
                install_dir: None,
            },
        );
        assert!(b.validate("Data/config.json", false).is_err());
        // Чтение требует существующий файл; не из защищённого каталога — разрешено.
        std::fs::write(root.join("notes.txt"), "заметки").unwrap();
        assert!(b.validate("notes.txt", false).is_ok());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn create_in_missing_parent_is_rejected() {
        let root = temp_root("create-missing-parent");
        let b = boundary(&root);
        assert!(b.validate("missing_dir/new.txt", true).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn classify_distinguishes_inside_and_external() {
        let root = temp_root("classify-root");
        let outside = temp_root("classify-outside");
        let protected = ProtectedDirs::default();
        let inside_abs = root.join("sub/a.txt");
        let outside_abs = outside.join("b.txt");

        assert!(matches!(
            classify_target(Some(&root), "a.txt", false, &protected),
            Ok(PathScope::InsideRoot(_))
        ));
        assert!(matches!(
            classify_target(Some(&root), inside_abs.to_str().unwrap(), false, &protected),
            Ok(PathScope::InsideRoot(_))
        ));
        assert!(matches!(
            classify_target(Some(&root), ".", true, &protected),
            Ok(PathScope::InsideRoot(_))
        ));
        assert!(matches!(
            classify_target(Some(&root), "../other.txt", false, &protected),
            Ok(PathScope::External(_))
        ));
        assert!(matches!(
            classify_target(Some(&root), outside_abs.to_str().unwrap(), false, &protected),
            Ok(PathScope::External(_))
        ));
        // Без корня относительный путь требует выбора папки, абсолютный — External.
        let err = classify_target(None, "rel.txt", false, &protected).unwrap_err();
        assert!(err.contains("root_not_configured"));
        assert!(matches!(
            classify_target(None, outside_abs.to_str().unwrap(), false, &protected),
            Ok(PathScope::External(_))
        ));

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn external_validation_honours_hard_boundaries() {
        let root = temp_root("ext-root");
        let outside = temp_root("ext-outside");
        let protected_data = temp_root("ext-data");
        std::fs::write(outside.join("ok.txt"), "hello").unwrap();
        std::fs::create_dir_all(outside.join(".ssh")).unwrap();
        std::fs::write(outside.join(".ssh/config"), "Host *").unwrap();
        std::fs::write(protected_data.join("config.json"), "{}").unwrap();
        let protected = ProtectedDirs {
            data_dir: Some(protected_data.clone()),
            install_dir: None,
        };

        let ok_path = outside.join("ok.txt");
        // Без allow_external — отказ; с allow_external — проходит.
        assert!(validate_target(
            Some(&root),
            ok_path.to_str().unwrap(),
            false,
            false,
            false,
            &protected
        )
        .is_err());
        assert!(validate_target(
            Some(&root),
            ok_path.to_str().unwrap(),
            false,
            false,
            true,
            &protected
        )
        .is_ok());
        // Секреты (включая подкаталоги вроде .ssh/config) и Data запрещены даже с allow_external.
        assert!(validate_target(
            Some(&root),
            outside.join(".ssh/config").to_str().unwrap(),
            false,
            false,
            true,
            &protected
        )
        .is_err());
        assert!(validate_target(
            Some(&root),
            protected_data.join("config.json").to_str().unwrap(),
            false,
            false,
            true,
            &protected
        )
        .is_err());

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
        let _ = std::fs::remove_dir_all(&protected_data);
    }

    #[test]
    fn strip_verbatim_removes_windows_extended_prefix() {
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\C:\Projects\App")),
            PathBuf::from(r"C:\Projects\App")
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"C:\Projects\App")),
            PathBuf::from(r"C:\Projects\App")
        );
    }

    #[test]
    fn validate_working_dir_choice_blocks_protected_and_files() {
        let dir = temp_root("workdir-ok");
        let file = dir.join("file.txt");
        std::fs::write(&file, "x").unwrap();
        let data = temp_root("workdir-data");
        let protected = ProtectedDirs {
            data_dir: Some(data.clone()),
            install_dir: None,
        };
        assert!(validate_working_dir_choice(dir.to_str().unwrap(), &protected).is_ok());
        assert!(validate_working_dir_choice(file.to_str().unwrap(), &protected).is_err());
        assert!(validate_working_dir_choice(data.to_str().unwrap(), &protected).is_err());
        assert!(validate_working_dir_choice("relative/path", &protected).is_err());
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&data);
    }
}
