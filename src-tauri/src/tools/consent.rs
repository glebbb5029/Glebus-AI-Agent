//! Одноразовое согласие для инструментов с правом `ask`.
//!
//! Согласие создаётся только решением человека (нативный диалог из Rust),
//! живёт в памяти, привязано к отпечатку вызова (агент + инструмент + аргументы),
//! имеет срок и потребляется атомарно ровно один раз. Из событий JS разрешение
//! не принимается — здесь для этого просто нет входа.

use std::collections::HashMap;
use std::sync::Mutex;

/// Что показывается человеку в карточке согласия (прямо в чате).
#[derive(Debug, Clone, PartialEq)]
pub struct ConsentRequest {
    pub agent_id: String,
    pub tool: &'static str,
    /// Человеческое описание действия (из реестра).
    pub action: String,
    /// Точная цель: путь, argv или запрос — ровно то, что будет исполнено.
    pub target: String,
    /// Кому уходят данные при исполнении.
    pub data_recipient: String,
    /// Затрагивает ли вызов путь за пределами рабочей папки.
    pub is_external: bool,
    /// Текущая рабочая папка (если задана) для отображения в карточке.
    pub working_dir: Option<String>,
    /// Ключи прав (`tool` и/или `"external_directory"`), которые переведутся в `allow`
    /// при нажатии «Allow always». Определяется строго на стороне Rust.
    pub always_keys: Vec<String>,
    /// Отпечаток неизменяемых аргументов вызова.
    pub fingerprint: u64,
}

/// Выданное согласие: отпечаток вызова и срок.
#[derive(Debug, Clone, Copy)]
struct ConsentGrant {
    expires_at_ms: u64,
}

#[derive(Default)]
pub struct ConsentStore {
    grants: Mutex<HashMap<u64, ConsentGrant>>,
}

impl ConsentStore {
    pub fn new() -> ConsentStore {
        ConsentStore::default()
    }

    /// Записать согласие с окном жизни. Вызывается только принятием диалога.
    pub fn grant(&self, fingerprint: u64, ttl_ms: u64, now_ms: u64) {
        if let Ok(mut grants) = self.grants.lock() {
            grants.insert(
                fingerprint,
                ConsentGrant {
                    expires_at_ms: now_ms.saturating_add(ttl_ms),
                },
            );
        }
    }

    /// Атомарно потребить согласие: вынуть запись, проверить срок. Второй вызов
    /// с тем же отпечатком после потребления — `false` (повторного исполнения нет).
    pub fn consume(&self, fingerprint: u64, now_ms: u64) -> bool {
        let Ok(mut grants) = self.grants.lock() else {
            return false;
        };
        match grants.remove(&fingerprint) {
            Some(grant) => now_ms <= grant.expires_at_ms,
            None => false,
        }
    }

    /// Отозвать согласие (используется при отмене/закрытии — лишним не бывает).
    pub fn revoke(&self, fingerprint: u64) {
        if let Ok(mut grants) = self.grants.lock() {
            grants.remove(&fingerprint);
        }
    }

    /// Отозвать все согласия (остановка агента, выход).
    pub fn revoke_all(&self) {
        if let Ok(mut grants) = self.grants.lock() {
            grants.clear();
        }
    }
}

/// FNV-1a 64: детерминированный отпечаток без внешних зависимостей.
/// Значимость только внутри процесса (согласия на диск не пишутся).
pub fn consent_fingerprint(agent_id: &str, tool: &str, args_json: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in agent_id
        .as_bytes()
        .iter()
        .chain(b"|".iter())
        .chain(tool.as_bytes().iter())
        .chain(b"|".iter())
        .chain(args_json.as_bytes().iter())
    {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn grant_then_consume_once() {
        let store = ConsentStore::new();
        let fp = consent_fingerprint("a1", "create_file", r#"{"path":"x.txt"}"#);
        store.grant(fp, 10_000, 1_000);
        assert!(
            store.consume(fp, 2_000),
            "первое потребление должно удаться"
        );
        assert!(
            !store.consume(fp, 2_000),
            "повторное потребление должно быть отклонено"
        );
        assert!(!store.consume(fp, 2_000));
    }

    #[test]
    fn consume_without_grant_is_false() {
        let store = ConsentStore::new();
        let fp = consent_fingerprint("a1", "edit_file", r#"{"path":"y.txt"}"#);
        assert!(!store.consume(fp, 5_000));
    }

    #[test]
    fn expired_consent_does_not_execute() {
        let store = ConsentStore::new();
        let fp = consent_fingerprint("a1", "run_command", r#"{"args":[]}"#);
        store.grant(fp, 500, 1_000);
        assert!(
            !store.consume(fp, 1_501),
            "просроченное согласие не исполняется"
        );
        // Ровно на границе срока согласие ещё действует.
        let fp2 = consent_fingerprint("a1", "run_command", r#"{"args":[]}"#);
        store.grant(fp2, 500, 1_000);
        assert!(store.consume(fp2, 1_500));
    }

    #[test]
    fn fingerprint_binds_agent_tool_and_args() {
        let base = consent_fingerprint("a1", "create_file", r#"{"path":"x.txt"}"#);
        assert_ne!(
            base,
            consent_fingerprint("a2", "create_file", r#"{"path":"x.txt"}"#)
        );
        assert_ne!(
            base,
            consent_fingerprint("a1", "edit_file", r#"{"path":"x.txt"}"#)
        );
        // Подмена цели меняет отпечаток: согласие на одни аргументы не исполняет другие.
        assert_ne!(
            base,
            consent_fingerprint("a1", "create_file", r#"{"path":"OTHER"}"#)
        );
        assert_eq!(
            base,
            consent_fingerprint("a1", "create_file", r#"{"path":"x.txt"}"#),
            "одинаковый вызов — одинаковый отпечаток"
        );
    }

    #[test]
    fn revoke_drops_pending_grant() {
        let store = Arc::new(ConsentStore::new());
        let fp = consent_fingerprint("a1", "web_search", r#"{"query":"q"}"#);
        store.grant(fp, 10_000, 1_000);
        store.revoke(fp);
        assert!(!store.consume(fp, 1_100));
        store.revoke_all();
        assert!(!store.consume(fp, 1_100));
    }
}
