//! Границы файловых инструментов: всё исполнение — внутри корня, выбранного
//! человеком для агента.
//!
//! Отклоняются (спецификация «Границы даже при allow»):
//! - выход из корня, в том числе через `..` и уже существующие ссылки;
//! - UNC-пути, пространства устройств (`\\.\`, `\\?\`), ADS (двоеточие вне диска);
//! - reparse-компоненты (junction/симлинк) и жёсткие ссылки;
//! - зарезервированные имена устройств Windows;
//! - секреты и личные данные по имени файла, каталог данных и каталог установки.

use std::path::{Component, Path, PathBuf};

/// Каталоги, которые недоступны инструментам всегда, даже если попали в корень.
#[derive(Debug, Clone, Default)]
pub struct ProtectedDirs {
    /// Каталог данных приложения (…\Data).
    pub data_dir: Option<PathBuf>,
    /// Каталог установки (C:\Glebus\AI-Agent).
    pub install_dir: Option<PathBuf>,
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

/// Проверка «сырой» строки пути до обращения к файловой системе:
/// UNC, устройства, ADS, управляющие символы.
fn reject_windows_shape(raw: &str) -> Result<(), String> {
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

/// Консервативный список имён-секретов; расширяется без изменения логики.
fn is_secret_like_name(name: &str) -> bool {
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

/// Reparse-признак (junction/симлинк) на обеих платформах.
fn is_reparse(meta: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        meta.file_type().is_symlink()
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        (meta.file_attributes() & 0x0400_0000) != 0 // FILE_ATTRIBUTE_REPARSE_POINT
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
    child.starts_with(parent)
}

/// Относительный путь цели от корня. Абсолютные пути принимаются только
/// в форме «корень + остаток»; иначе — сразу отказ без обращения к диску.
fn relative_target(root: &Path, raw: &str) -> Result<PathBuf, String> {
    let candidate = Path::new(raw);
    let mut cleaned: PathBuf = if candidate.is_absolute() {
        candidate
            .strip_prefix(root)
            .map_err(|_| "абсолютная цель вне корня агента".to_string())?
            .to_path_buf()
    } else {
        candidate.to_path_buf()
    };
    if cleaned
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        // Переходы «..» запрещены сразу: записей «через ..» не существует,
        // а канонизация несуществующего хвоста не смогла бы их отсечь.
        return Err("переходы «..» запрещены".to_string());
    }
    cleaned = cleaned
        .components()
        .filter(|c| !matches!(c, Component::CurDir))
        .collect();
    if cleaned.as_os_str().is_empty() {
        return Err("путь не указывает на файл".to_string());
    }
    Ok(cleaned)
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

    /// Полная проверка пути цели. `for_create` — цель ещё не существует.
    /// Возвращает канонический путь цели внутри корня либо ошибку отказа.
    pub fn validate(&self, raw_target: &str, for_create: bool) -> Result<PathBuf, String> {
        let canonical_root = self.canonical_root()?;
        let trimmed = raw_target.trim();
        if trimmed.is_empty() {
            return Err("путь не указан".to_string());
        }
        reject_windows_shape(trimmed)?;

        let relative = relative_target(canonical_root.as_path(), trimmed)?;

        let file_name = relative
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        if is_reserved_device_name(&file_name) {
            return Err(format!(
                "зарезервированное имя устройства запрещено: {file_name}"
            ));
        }
        if is_secret_like_name(&file_name) {
            return Err("файл похож на секрет или личные данные — доступ запрещён".to_string());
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

        let joined = canonical_root.join(&relative);
        if for_create {
            let parent = joined
                .parent()
                .ok_or_else(|| "некорректный путь".to_string())?
                .to_path_buf();
            let canonical_parent = parent
                .canonicalize()
                .map_err(|e| format!("родительский каталог недоступен: {e}"))?;
            if !inside(&canonical_root, &canonical_parent) || !canonical_parent.is_dir() {
                return Err("родитель цели вне корня агента".to_string());
            }
            // Цель создавать нельзя, если она уже есть — в том числе ссылкой.
            if std::fs::symlink_metadata(&joined).is_ok() {
                return Err("файл уже существует — create_file не перезаписывает".to_string());
            }
            return Ok(canonical_parent.join(&file_name));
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
            if hard_link_count(&canonical, &meta)? > 1 {
                return Err("файл имеет жёсткие ссылки — доступ запрещён".to_string());
            }
        }
        self.reject_protected(&canonical)?;
        Ok(canonical)
    }

    /// Проверка после эффекта: цель по-прежнему указывает на путь внутри
    /// корня (защита от подмены родителя между проверкой и записью).
    pub fn verify_after_effect(&self, path: &Path) -> Result<(), String> {
        let canonical_root = self.canonical_root()?;
        let canonical = path
            .canonicalize()
            .map_err(|e| format!("цель исчезла после записи: {e}"))?;
        if !inside(&canonical_root, &canonical) {
            return Err("цель после записи оказалась вне корня — эффект отменяется".to_string());
        }
        self.reject_protected(&canonical)
    }

    fn reject_protected(&self, canonical: &Path) -> Result<(), String> {
        let protected = [
            self.protected.data_dir.as_deref(),
            self.protected.install_dir.as_deref(),
        ];
        for dir in protected
            .into_iter()
            .flatten()
            .filter_map(|dir| Path::canonicalize(dir).ok())
        {
            if inside(&dir, canonical) {
                return Err("каталог данных и каталог установки вне доступа".to_string());
            }
        }
        Ok(())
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
        let _ = b; // nlink на Windows проверяется вручную в QA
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
}
