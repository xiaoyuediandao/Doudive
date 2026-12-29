//! One local, replaceable recovery record. Store an independent device key
//! in the login keychain. Never save the API key, screenshots or audio here.
use super::*;
use ring::{
    aead, digest,
    rand::{SecureRandom, SystemRandom},
};
use std::{
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::Path,
};

const LIMIT: usize = 512 * 1024;
const NONCE_LEN: usize = 12;
const SERVICE: &str = "com.doudive.macos.recovery.v1";

pub struct Checkpoint {
    path: PathBuf,
    key: aead::LessSafeKey,
}

impl Checkpoint {
    pub fn local() -> Result<Self> {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .context("无法安全定位任务记录目录")?;
        let dir = Settings::config_dir().join("Recovery");
        anyhow::ensure!(dir.starts_with(home), "任务目录不匹配");
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)?;
        anyhow::ensure!(dir.symlink_metadata()?.is_dir(), "任务目录不可用");
        let query = PasswordOptions::new_generic_password(SERVICE, "local");
        let key = match generic_password(query) {
            Ok(bytes) => Zeroizing::new(bytes),
            Err(e) if e.code() == -25300 => {
                let mut bytes = Zeroizing::new(vec![0; aead::AES_256_GCM.key_len()]);
                SystemRandom::new()
                    .fill(&mut bytes)
                    .map_err(|_| anyhow::anyhow!("无法建立本机记录"))?;
                set_generic_password(SERVICE, "local", &bytes)?;
                bytes
            }
            Err(e) => return Err(e.into()),
        };
        Self::at(&dir, &key)
    }

    fn at(dir: &Path, bytes: &[u8]) -> Result<Self> {
        let key = aead::UnboundKey::new(&aead::AES_256_GCM, bytes)
            .map_err(|_| anyhow::anyhow!("本机恢复密钥不可用"))?;
        Ok(Self {
            path: dir.join("pending.v1"),
            key: aead::LessSafeKey::new(key),
        })
    }

    // Bind records to the active account and policy without persisting
    // either the credential or the custom instructions.
    pub fn scope(account: &SecretKey, policy: &[u8]) -> [u8; 32] {
        let mut hash = digest::Context::new(&digest::SHA256);
        hash.update(account.expose().as_bytes());
        hash.update(&[0]);
        hash.update(policy);
        let fin = hash.finish();
        let mut out = [0u8; 32];
        let n = fin.as_ref().len().min(32);
        out[..n].copy_from_slice(&fin.as_ref()[..n]);
        out
    }

    pub fn save(&self, bytes: &[u8], scope: &[u8; 32]) -> Result<()> {
        anyhow::ensure!(bytes.len() + 64 <= LIMIT, "任务记录超出上限");
        let mut nonce = [0; NONCE_LEN];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| anyhow::anyhow!("无法建立本机记录"))?;
        let mut sealed = Zeroizing::new(bytes.to_vec());
        let tag = self
            .key
            .seal_in_place_separate_tag(
                aead::Nonce::assume_unique_for_key(nonce),
                aead::Aad::from(scope),
                &mut sealed,
            )
            .map_err(|_| anyhow::anyhow!("无法保护任务记录"))?;
        let tmp = self.path.with_extension(format!(
            "{:x}.tmp",
            u128::from_be_bytes({
                let mut n = [0; 16];
                n[..NONCE_LEN].copy_from_slice(&nonce);
                n
            })
        ));
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        let result = (|| -> Result<()> {
            file.write_all(&nonce)?;
            file.write_all(&sealed)?;
            file.write_all(tag.as_ref())?;
            file.sync_all()?;
            fs::rename(&tmp, &self.path)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result
    }

    pub fn load<T: serde::de::DeserializeOwned>(&self, scope: &[u8; 32]) -> Result<Option<T>> {
        let metadata = match self.path.symlink_metadata() {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        anyhow::ensure!(
            metadata.is_file() && metadata.len() <= LIMIT as u64,
            "任务记录无效"
        );
        let mut data = Zeroizing::new(Vec::new());
        fs::File::open(&self.path)?
            .take(LIMIT as u64 + 1)
            .read_to_end(&mut data)?;
        anyhow::ensure!(
            (NONCE_LEN + 16..=LIMIT).contains(&data.len()),
            "任务记录不完整"
        );
        let (iv, sealed) = data.split_at_mut(NONCE_LEN);
        let nonce_bytes: [u8; NONCE_LEN] = iv[..]
            .try_into()
            .map_err(|_| anyhow::anyhow!("任务记录长度异常"))?;
        let nonce = aead::Nonce::assume_unique_for_key(nonce_bytes);
        let opened = self
            .key
            .open_in_place(nonce, aead::Aad::from(scope), sealed)
            .map_err(|_| anyhow::anyhow!("任务记录或账号已变化"))?;
        Ok(Some(serde_json::from_slice(opened)?))
    }

    pub fn clear(&self) -> Result<()> {
        match fs::remove_file(&self.path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            result => Ok(result?),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    #[test]
    fn only_the_same_profile_can_restore_an_intact_record() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&root).unwrap();
        let store = Checkpoint::at(&root, &[7; 32]).unwrap();
        let context = Checkpoint::scope(&SecretKey::new("local-test"), b"scope");
        let read = || store.load::<String>(&context);
        assert_eq!(read().unwrap(), None);
        store.save(br#""initial""#, &context).unwrap();
        store.save(br#""telegram-123""#, &context).unwrap();
        assert_eq!(read().unwrap().unwrap(), "telegram-123");
        assert!(store.load::<String>(&[1; 32]).is_err());
        let mut bytes = fs::read(&store.path).unwrap();
        assert!(!bytes.windows(8).any(|item| item == b"telegram"));
        assert_eq!(
            store.path.metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
        bytes[17] ^= 1;
        fs::write(&store.path, bytes).unwrap();
        assert!(read().is_err());
        store.clear().unwrap();
        store.clear().unwrap();
        assert!(read().unwrap().is_none());
        fs::remove_dir(root).unwrap();
    }
}
