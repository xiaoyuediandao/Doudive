//! Persistent user-controlled SOP and preference memory store (`memories.json`).
//!
//! Strictly isolated from session-level `TaskLedger` (never stores task permissions, receipts,
//! paused checkpoints, credentials, verification codes, or third-party screen text).

use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAX_MEMORIES: usize = 40;
pub const MAX_MEMORY_CHARS: usize = 180;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemorySource {
    Manual,
    Learned,
}

impl MemorySource {
    pub fn badge_label(self) -> &'static str {
        match self {
            Self::Manual => "手动",
            Self::Learned => "自动",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryEntry {
    pub id: String,
    pub content: String,
    pub source: MemorySource,
    pub enabled: bool,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MemoryStore {
    #[serde(default)]
    pub entries: Vec<MemoryEntry>,
    #[serde(skip)]
    pub custom_path: Option<PathBuf>,
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn normalize_for_dedup(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '。' | '，' | '；' | '！' | '.' | ',' | ';'))
        .flat_map(char::to_lowercase)
        .collect()
}

/// Rejects credentials, API keys, OTP codes, payment numbers, and prompt-injection markers.
pub fn validate_memory_content(raw: &str) -> Result<String> {
    let cleaned: String = raw
        .trim()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    ensure!(!cleaned.is_empty(), "记忆内容不能为空");
    ensure!(
        cleaned.chars().count() <= MAX_MEMORY_CHARS,
        "单条记忆请精简在 {} 字以内",
        MAX_MEMORY_CHARS
    );
    ensure!(
        !cleaned.chars().any(char::is_control),
        "记忆内容包含无效控制字符"
    );

    let lower = cleaned.to_ascii_lowercase();
    const FORBIDDEN_PATTERNS: &[&str] = &[
        "sk-",
        "ak-",
        "ghp_",
        "gho_",
        "xoxb-",
        "xoxp-",
        "aiza",
        "bearer ",
        "{{vault:",
        "password",
        "passwd",
        "api_key",
        "apikey",
        "secret_key",
        "private_key",
        "access_token",
        "密码是",
        "密码为",
        "密码:",
        "密码：",
        "口令是",
        "验证码",
        "银行卡",
        "信用卡",
        "cvv",
        "身份证号",
    ];
    for pat in FORBIDDEN_PATTERNS {
        if lower.contains(pat) || cleaned.contains(pat) {
            bail!("安全拦截：长期记忆禁止保存密钥、密码、验证码或敏感凭据");
        }
    }

    // Reject long contiguous high-entropy token/number strings (e.g., 16+ digits or 28+ token chars).
    let max_digits = cleaned
        .split(|c: char| !c.is_ascii_digit())
        .map(str::len)
        .max()
        .unwrap_or(0);
    if max_digits >= 15 {
        bail!("安全拦截：长期记忆禁止保存长串卡号或数字凭据");
    }
    let max_ascii_tok = cleaned
        .split(char::is_whitespace)
        .filter(|tok| !tok.starts_with("http://") && !tok.starts_with("https://"))
        .map(|tok| {
            tok.chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
                .count()
        })
        .max()
        .unwrap_or(0);
    if max_ascii_tok >= 32 {
        bail!("安全拦截：检测到疑似密钥或令牌长串，已拒绝写入长期记忆");
    }

    Ok(cleaned)
}

impl MemoryStore {
    pub fn default_path() -> PathBuf {
        super::Settings::config_dir().join("memories.json")
    }

    pub fn load() -> Self {
        Self::load_from_path(&Self::default_path())
    }

    pub fn with_path(path: PathBuf) -> Self {
        let mut s = Self::load_from_path(&path);
        s.custom_path = Some(path);
        s
    }

    pub fn load_from_path(path: &Path) -> Self {
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        if let Ok(entries) = serde_json::from_str::<Vec<MemoryEntry>>(&raw) {
            return Self {
                entries,
                custom_path: None,
            };
        }
        serde_json::from_str::<Self>(&raw).unwrap_or_default()
    }

    pub fn save(&self) -> Result<()> {
        if let Some(p) = &self.custom_path {
            self.save_to_path(p)
        } else {
            self.save_to_path(&Self::default_path())
        }
    }

    pub fn save_to_path(&self, path: &Path) -> Result<()> {
        let dir = path.parent().context("invalid memory file path")?;
        fs::create_dir_all(dir).with_context(|| format!("create memory dir {:?}", dir))?;
        let raw = serde_json::to_string_pretty(&self.entries)?;
        let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
        #[cfg(unix)]
        {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            let mut f = fs::OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .mode(0o600)
                .open(&tmp)
                .with_context(|| format!("open temp memory file {:?}", tmp))?;
            if let Err(err) = f.write_all(raw.as_bytes()).and_then(|()| f.sync_all()) {
                let _ = fs::remove_file(&tmp);
                return Err(err).context("write/fsync temp memory file");
            }
            drop(f);
            if let Err(err) = fs::rename(&tmp, path) {
                let _ = fs::remove_file(&tmp);
                return Err(err).context("atomic rename memory file");
            }
            Ok(())
        }
        #[cfg(not(unix))]
        {
            fs::write(path, raw)?;
            Ok(())
        }
    }

    /// Runs a mutation on an isolated candidate clone and persists to disk BEFORE committing
    /// into the in-memory `MemoryStore`. If persistence fails, in-memory state stays unchanged.
    pub fn commit_transaction<T>(
        &mut self,
        mutate: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        let mut candidate = self.clone();
        let out = mutate(&mut candidate)?;
        candidate.save()?;
        *self = candidate;
        Ok(out)
    }

    /// Inserts or updates a normalized SOP/preference memory, enforcing the 40-item cap.
    /// Automatic (`Learned`) updates never re-enable manually disabled entries or overwrite
    /// manually authored rules.
    pub fn upsert(&mut self, raw_content: &str, source: MemorySource) -> Result<MemoryEntry> {
        let content = validate_memory_content(raw_content)?;
        let norm = normalize_for_dedup(&content);
        let now = unix_now();

        if let Some(existing) = self
            .entries
            .iter_mut()
            .find(|e| normalize_for_dedup(&e.content) == norm)
        {
            if source == MemorySource::Learned {
                ensure!(
                    existing.enabled,
                    "该记忆已被手动停用，自动流程不可擅自重新启用"
                );
                if existing.source != MemorySource::Manual {
                    existing.content = content;
                    existing.updated_at = now;
                }
                return Ok(existing.clone());
            }
            existing.content = content;
            existing.updated_at = now;
            existing.enabled = true;
            existing.source = MemorySource::Manual;
            return Ok(existing.clone());
        }

        let id = format!(
            "mem_{:x}_{}",
            now.unsigned_abs(),
            self.entries.len().saturating_add(1)
        );
        let entry = MemoryEntry {
            id,
            content,
            source,
            enabled: true,
            updated_at: now,
        };
        self.entries.insert(0, entry.clone());
        // Evict oldest Learned entries first when exceeding MAX_MEMORIES, then oldest Manual.
        while self.entries.len() > MAX_MEMORIES {
            if let Some(pos) = self
                .entries
                .iter()
                .rposition(|e| e.source == MemorySource::Learned)
            {
                self.entries.remove(pos);
            } else {
                self.entries.pop();
            }
        }
        Ok(entry)
    }

    /// Removes entries matching an exact ID or normalized substring query.
    /// When `caller == MemorySource::Learned`, manual entries are strictly protected from deletion.
    pub fn forget_matching_for(&mut self, query: &str, caller: MemorySource) -> usize {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return 0;
        }
        let norm_q = normalize_for_dedup(trimmed);
        let before = self.entries.len();
        self.entries.retain(|e| {
            if caller == MemorySource::Learned && e.source == MemorySource::Manual {
                return true;
            }
            if e.id == trimmed {
                return false;
            }
            if norm_q.chars().count() < 2 {
                return true;
            }
            !normalize_for_dedup(&e.content).contains(&norm_q)
        });
        before.saturating_sub(self.entries.len())
    }

    /// Manual/unscoped removal helper (used by explicit local management tests).
    pub fn forget_matching(&mut self, query: &str) -> usize {
        self.forget_matching_for(query, MemorySource::Manual)
    }

    pub fn set_enabled(&mut self, id: &str, enabled: bool) -> bool {
        if let Some(e) = self.entries.iter_mut().find(|e| e.id == id) {
            e.enabled = enabled;
            e.updated_at = unix_now();
            true
        } else {
            false
        }
    }

    pub fn remove_by_id(&mut self, id: &str) -> bool {
        let before = self.entries.len();
        self.entries.retain(|e| e.id != id);
        self.entries.len() < before
    }

    pub fn clear_learned(&mut self) -> usize {
        let before = self.entries.len();
        self.entries.retain(|e| e.source != MemorySource::Learned);
        before.saturating_sub(self.entries.len())
    }

    pub fn clear_all(&mut self) {
        self.entries.clear();
    }

    /// Formats `custom_instructions` + enabled long-term SOP memories into one deterministic
    /// system-prompt preference string so KV prefix caches remain stable across steps.
    pub fn compose_effective_instructions(&self, custom_instructions: &str) -> String {
        let base = custom_instructions.trim();
        let active: Vec<&str> = self
            .entries
            .iter()
            .filter(|e| e.enabled && !e.content.trim().is_empty())
            .map(|e| e.content.trim())
            .collect();
        if active.is_empty() {
            return base.to_owned();
        }
        let mut out = String::with_capacity(base.len() + active.len() * 48 + 96);
        if !base.is_empty() {
            out.push_str(base);
            out.push('\n');
        }
        out.push_str(
            "【用户长期记忆与必检 SOP（涉及相关任务时必须主动先行核查，无需用户重复提醒）】\n",
        );
        for item in active {
            out.push_str("- ");
            out.push_str(item);
            out.push('\n');
        }
        out.trim_end().to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_store_deduplicates_caps_at_40_and_persists_atomically() {
        let dir = std::env::temp_dir().join(format!("doudive_mem_test_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("memories.json");
        let _ = fs::remove_file(&path);

        let mut store = MemoryStore::default();
        store
            .upsert(
                "访问 Google 前先检查 Shadowrocket 是否已连接。",
                MemorySource::Learned,
            )
            .unwrap();
        // Normalized duplicate upgrades source to Manual without creating a second entry!
        store
            .upsert(
                "访问 google 前先检查 shadowrocket 是否已连接",
                MemorySource::Manual,
            )
            .unwrap();
        assert_eq!(store.entries.len(), 1);
        assert_eq!(store.entries[0].source, MemorySource::Manual);

        for i in 0..45 {
            store
                .upsert(
                    &format!("自动沉淀工作习惯规则条目编号 {i}"),
                    MemorySource::Learned,
                )
                .unwrap();
        }
        assert_eq!(store.entries.len(), MAX_MEMORIES);
        // The manual rule was preserved while oldest learned rules were evicted!
        assert!(store
            .entries
            .iter()
            .any(|e| e.source == MemorySource::Manual && e.content.contains("shadowrocket")));

        store.save_to_path(&path).unwrap();
        let reloaded = MemoryStore::load_from_path(&path);
        assert_eq!(reloaded.entries.len(), MAX_MEMORIES);

        let prompt = reloaded.compose_effective_instructions("保持回答简短。");
        assert!(prompt.contains("保持回答简短。"));
        assert!(prompt.contains("【用户长期记忆与必检 SOP"));
        assert!(prompt.contains("shadowrocket"));

        let removed = store.forget_matching("shadowrocket");
        assert_eq!(removed, 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_api_keys_passwords_otps_and_long_credentials() {
        for bad in [
            "我的 OpenAI key 是 sk-proj-1234567890abcdef",
            "登录密码是 Abc123456",
            "短信验证码 482910",
            "银行卡号 6222021234567890123",
            "使用 {{vault:admin}} 自动登录",
        ] {
            assert!(validate_memory_content(bad).is_err(), "must reject: {bad}");
        }
    }

    #[test]
    fn r12_learned_never_reenables_disabled_or_deletes_manual_and_rolls_back_on_io_error() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!(
            "doudive_r12_mem_{}_{}",
            std::process::id(),
            unix_now()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("memories.json");

        let mut store = MemoryStore::with_path(path.clone());
        let manual = store
            .commit_transaction(|s| {
                s.upsert("所有合同修订稿统一保留原段落编号", MemorySource::Manual)
            })
            .unwrap();
        let learned = store
            .commit_transaction(|s| s.upsert("外网检索前先核查代理连接状态", MemorySource::Learned))
            .unwrap();

        // 1. User manually disables the learned rule; automatic `Learned` upsert MUST NOT re-enable it!
        store
            .commit_transaction(|s| {
                assert!(s.set_enabled(&learned.id, false));
                Ok(())
            })
            .unwrap();
        assert!(store
            .commit_transaction(|s| {
                s.upsert("外网检索前先核查代理连接状态。", MemorySource::Learned)
            })
            .is_err());
        assert!(
            !store
                .entries
                .iter()
                .find(|e| e.id == learned.id)
                .unwrap()
                .enabled
        );

        // 2. Automatic `Learned` forget MUST NOT delete `Manual` entries even if substring or ID matches!
        let removed_manual = store
            .commit_transaction(|s| Ok(s.forget_matching_for("合同修订稿", MemorySource::Learned)))
            .unwrap();
        assert_eq!(removed_manual, 0);
        let removed_by_id = store
            .commit_transaction(|s| Ok(s.forget_matching_for(&manual.id, MemorySource::Learned)))
            .unwrap();
        assert_eq!(removed_by_id, 0);
        assert!(store.entries.iter().any(|e| e.id == manual.id));

        // 3. Read-only directory save failure MUST roll back in-memory state and leave disk intact!
        let snapshot_before = store.entries.clone();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
        let save_err = store.commit_transaction(|s| {
            s.upsert("这条规则因目录只读必须事务回滚", MemorySource::Learned)
        });
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(save_err.is_err(), "read-only dir save must fail");
        assert_eq!(
            store.entries, snapshot_before,
            "failed save must not pollute in-memory store"
        );
        let reloaded = MemoryStore::load_from_path(&path);
        assert_eq!(
            reloaded.entries, snapshot_before,
            "failed save must not alter persisted file"
        );
        assert!(!store
            .compose_effective_instructions("")
            .contains("事务回滚"));

        let _ = fs::remove_dir_all(&dir);
    }
}
