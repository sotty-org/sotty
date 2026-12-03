//! 共享给 iPhone 的配对身份存在哪里（`docs/design/remote-qr-pairing.md` §5）。三种：钥匙串
//! （Release）、状态目录里的 0600 文件（Debug）、内存（测试，不碰用户的钥匙串和文件）。选哪种由
//! `sotty_app_new` 的 argv_json `remote_store` 决定。
//!
//! 钥匙串的读写可能停在授权框上，等用户点完才返回：[`IdentityStore::blocks`] 为真的存储一律在
//! 后台线程上调，不在主线程上等。
use std::io;
use std::path::PathBuf;
use std::sync::Mutex;

use base64::Engine;
use sotty_remote::Identity;

/// 钥匙串条目（generic password）的 service 和 account。
pub const KEYCHAIN_SERVICE: &str = "com.hjdmlabs.sotty.remote";
pub const KEYCHAIN_ACCOUNT: &str = "identity";

/// 文件存储的文件名，在状态目录里。
pub const DEBUG_FILE: &str = "remote-debug.json";

/// argv_json 的 `remote_store`。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StoreKind {
    Keychain,
    File,
    #[default]
    Memory,
}

impl StoreKind {
    /// 省略、null、不认识的值都是 Memory。
    pub fn from_name(name: Option<&str>) -> StoreKind {
        match name {
            Some("keychain") => StoreKind::Keychain,
            Some("file") => StoreKind::File,
            _ => StoreKind::Memory,
        }
    }
}

/// 读写失败的原因。不带存储里的内容。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoreError {
    /// 用户在授权框上点了拒绝（或者取消）。不重新生成：那会覆盖掉用户其实还想要的配对。
    Denied,
    /// 别的原因（钥匙串锁着又不能弹框、文件读不了、目录别人能改）。
    Failed,
}

/// 存一份配对身份的地方。存的是 [`Stored::encode`] 的字节。
pub trait IdentityStore: Send + Sync {
    /// 没有存过时是 Ok(None)。
    fn load(&self) -> Result<Option<Vec<u8>>, StoreError>;
    /// 覆盖原来的。
    fn save(&self, bytes: &[u8]) -> Result<(), StoreError>;
    /// 可能卡住（等授权框）：要在后台线程上调。
    fn blocks(&self) -> bool;
    /// 是不是钥匙串：面板的文案里用（"Waiting for keychain access."）。
    fn is_keychain(&self) -> bool {
        false
    }
}

/// 内存里的，退出就丢。
#[derive(Default)]
pub struct MemoryStore(Mutex<Option<Vec<u8>>>);

impl IdentityStore for MemoryStore {
    fn load(&self) -> Result<Option<Vec<u8>>, StoreError> {
        Ok(self.0.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }
    fn save(&self, bytes: &[u8]) -> Result<(), StoreError> {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(bytes.to_vec());
        Ok(())
    }
    fn blocks(&self) -> bool {
        false
    }
}

/// 状态目录里的文件（开发构建）。读写沿用状态文件的规矩：目录（和每一级上级）别人能改时不读也
/// 不写，文件 0600，先写临时文件再 rename。
pub struct FileStore {
    pub path: PathBuf,
}

impl IdentityStore for FileStore {
    fn load(&self) -> Result<Option<Vec<u8>>, StoreError> {
        match crate::state_file::read_text(&self.path) {
            Ok(text) => Ok(text.map(String::into_bytes)),
            Err(err) => {
                log::warn!("could not read the pairing file: {}", err.kind());
                Err(StoreError::Failed)
            }
        }
    }
    fn save(&self, bytes: &[u8]) -> Result<(), StoreError> {
        crate::state_file::save_text(&self.path, bytes).map_err(|err| {
            log::warn!("could not save the pairing file: {}", err.kind());
            StoreError::Failed
        })
    }
    /// 读写本地文件很快，但也不放在主线程上：和钥匙串走同一条路，测试才测得到异步的那条。
    fn blocks(&self) -> bool {
        true
    }
}

/// 登录钥匙串里的 generic password（传统的文件钥匙串，按代码签名判断谁能读，§5.3）。
#[cfg(target_os = "macos")]
pub struct KeychainStore;

#[cfg(target_os = "macos")]
impl KeychainStore {
    fn error(err: security_framework::base::Error) -> StoreError {
        // errSecAuthFailed、errSecUserCanceled：用户在授权框上拒绝了，或者取消了。
        const AUTH_FAILED: i32 = -25293;
        const USER_CANCELED: i32 = -128;
        match err.code() {
            AUTH_FAILED | USER_CANCELED => StoreError::Denied,
            code => {
                log::warn!("keychain error {code}");
                StoreError::Failed
            }
        }
    }
}

#[cfg(target_os = "macos")]
impl IdentityStore for KeychainStore {
    fn load(&self) -> Result<Option<Vec<u8>>, StoreError> {
        use security_framework::passwords::{PasswordOptions, generic_password};
        const ITEM_NOT_FOUND: i32 = -25300;
        match generic_password(PasswordOptions::new_generic_password(
            KEYCHAIN_SERVICE,
            KEYCHAIN_ACCOUNT,
        )) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(err) if err.code() == ITEM_NOT_FOUND => Ok(None),
            Err(err) => Err(Self::error(err)),
        }
    }
    fn save(&self, bytes: &[u8]) -> Result<(), StoreError> {
        security_framework::passwords::set_generic_password(
            KEYCHAIN_SERVICE,
            KEYCHAIN_ACCOUNT,
            bytes,
        )
        .map_err(Self::error)
    }
    fn blocks(&self) -> bool {
        true
    }
    fn is_keychain(&self) -> bool {
        true
    }
}

/// 存起来的身份：证书、私钥、token，和第一次监听时定下的端口（还没监听过时没有）。
/// Debug 只给端口。
#[derive(Clone)]
pub struct Stored {
    pub identity: Identity,
    pub port: Option<u16>,
}

impl std::fmt::Debug for Stored {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Stored")
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

impl Stored {
    pub fn generate() -> io::Result<Stored> {
        Ok(Stored {
            identity: Identity::generate()?,
            port: None,
        })
    }

    /// `{"v":1,"cert":"<base64 DER>","key":"<base64 PKCS#8>","token":"<64 hex>","port":9237}`，
    /// 还没有端口时不写 port。指纹由证书算，不存。
    pub fn encode(&self) -> Vec<u8> {
        let b64 = base64::engine::general_purpose::STANDARD;
        let mut value = serde_json::json!({
            "v": 1,
            "cert": b64.encode(self.identity.cert_der()),
            "key": b64.encode(self.identity.key_pkcs8()),
            "token": self.identity.token(),
        });
        if let Some(port) = self.port {
            value["port"] = port.into();
        }
        value.to_string().into_bytes()
    }

    /// 解析不了、版本不对、私钥和证书不配对时是 None（不说哪里不对），调用方重新生成。
    pub fn decode(bytes: &[u8]) -> Option<Stored> {
        let value: serde_json::Value = serde_json::from_slice(bytes).ok()?;
        if value.get("v").and_then(serde_json::Value::as_u64) != Some(1) {
            return None;
        }
        let b64 = base64::engine::general_purpose::STANDARD;
        let field = |key: &str| value.get(key).and_then(serde_json::Value::as_str);
        let cert = b64.decode(field("cert")?).ok()?;
        let key = b64.decode(field("key")?).ok()?;
        let token = field("token")?.to_owned();
        let port = match value.get("port") {
            None | Some(serde_json::Value::Null) => None,
            Some(p) => Some(
                p.as_u64()
                    .and_then(|p| u16::try_from(p).ok())
                    .filter(|&p| p != 0)?,
            ),
        };
        let identity = Identity::from_parts(cert, key, token).ok()?;
        Some(Stored { identity, port })
    }
}

/// 读身份时出的问题。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadError {
    /// 读被拒（用户点了拒绝）。
    Denied,
    /// 读不了。
    Failed,
}

/// 读到的身份。`saved` 为 false：是新生成的，但没存进去（只在内存里用到这次退出）。
#[derive(Debug)]
pub struct Loaded {
    pub stored: Stored,
    pub saved: bool,
}

/// 读出存着的身份；没有、或者内容坏了，就生成一份新的存进去（坏了的时候记一条 warn，不带内容）。
/// 读被拒、读不了时不重新生成。可能停在钥匙串的授权框上：[`IdentityStore::blocks`] 时在后台线程调。
pub fn load_or_create(store: &dyn IdentityStore) -> Result<Loaded, LoadError> {
    match store.load() {
        Ok(Some(bytes)) => match Stored::decode(&bytes) {
            Some(stored) => {
                return Ok(Loaded {
                    stored,
                    saved: true,
                });
            }
            None => log::warn!("the saved pairing could not be read; making a new one"),
        },
        Ok(None) => {}
        Err(StoreError::Denied) => return Err(LoadError::Denied),
        Err(StoreError::Failed) => return Err(LoadError::Failed),
    }
    let stored = Stored::generate().map_err(|_| LoadError::Failed)?;
    let saved = store.save(&stored.encode()).is_ok();
    Ok(Loaded { stored, saved })
}

/// 测试用的假存储：按设定返回，记下读了几次、写了什么。
#[cfg(test)]
pub(crate) struct Scripted {
    pub load: Mutex<Result<Option<Vec<u8>>, StoreError>>,
    pub loads: std::sync::atomic::AtomicUsize,
    pub save: Mutex<Result<(), StoreError>>,
    pub saves: Mutex<Vec<Vec<u8>>>,
}
#[cfg(test)]
impl Scripted {
    pub fn new(load: Result<Option<Vec<u8>>, StoreError>) -> std::sync::Arc<Scripted> {
        std::sync::Arc::new(Scripted {
            load: Mutex::new(load),
            loads: std::sync::atomic::AtomicUsize::new(0),
            save: Mutex::new(Ok(())),
            saves: Mutex::default(),
        })
    }
}
#[cfg(test)]
impl IdentityStore for Scripted {
    fn load(&self) -> Result<Option<Vec<u8>>, StoreError> {
        self.loads
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.load.lock().unwrap().clone()
    }
    fn save(&self, bytes: &[u8]) -> Result<(), StoreError> {
        self.saves.lock().unwrap().push(bytes.to_vec());
        *self.save.lock().unwrap()
    }
    fn blocks(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_default_to_memory() {
        assert_eq!(StoreKind::from_name(Some("keychain")), StoreKind::Keychain);
        assert_eq!(StoreKind::from_name(Some("file")), StoreKind::File);
        for other in [None, Some(""), Some("Keychain"), Some("disk")] {
            assert_eq!(StoreKind::from_name(other), StoreKind::Memory);
        }
    }

    #[test]
    fn stored_identities_round_trip_with_and_without_a_port() {
        let mut stored = Stored::generate().unwrap();
        let bare = stored.encode();
        assert!(!String::from_utf8_lossy(&bare).contains("port"));
        let back = Stored::decode(&bare).unwrap();
        assert_eq!(back.port, None);
        assert_eq!(back.identity.fingerprint(), stored.identity.fingerprint());
        assert_eq!(back.identity.token(), stored.identity.token());
        stored.port = Some(9238);
        assert_eq!(Stored::decode(&stored.encode()).unwrap().port, Some(9238));
    }

    #[test]
    fn broken_records_do_not_decode() {
        let stored = Stored::generate().unwrap();
        let good: serde_json::Value = serde_json::from_slice(&stored.encode()).unwrap();
        let other = Stored::generate().unwrap();
        let other: serde_json::Value = serde_json::from_slice(&other.encode()).unwrap();
        let with = |key: &str, value: serde_json::Value| {
            let mut v = good.clone();
            v[key] = value;
            v.to_string().into_bytes()
        };
        assert!(Stored::decode(b"not json").is_none());
        assert!(Stored::decode(&with("v", 2.into())).is_none());
        assert!(Stored::decode(&with("cert", "%%%".into())).is_none());
        assert!(
            Stored::decode(&with("key", other["key"].clone())).is_none(),
            "key of another cert"
        );
        assert!(Stored::decode(&with("token", "short".into())).is_none());
        assert!(Stored::decode(&with("port", 0.into())).is_none());
        assert!(Stored::decode(&with("port", 70000.into())).is_none());
        assert!(Stored::decode(&with("port", serde_json::Value::Null)).is_some());
    }

    #[test]
    fn memory_and_file_stores_round_trip() {
        let memory = MemoryStore::default();
        assert_eq!(memory.load(), Ok(None));
        memory.save(b"one").unwrap();
        assert_eq!(memory.load(), Ok(Some(b"one".to_vec())));

        let dir = tempfile::tempdir().unwrap();
        let file = FileStore {
            path: dir.path().join("state/remote-debug.json"),
        };
        assert_eq!(file.load(), Ok(None));
        file.save(b"two").unwrap();
        assert_eq!(file.load(), Ok(Some(b"two".to_vec())));
        file.save(b"three").unwrap();
        assert_eq!(file.load(), Ok(Some(b"three".to_vec())));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&file.path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_file_store_refuses_a_directory_others_can_change() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        let file = FileStore {
            path: state.join("remote-debug.json"),
        };
        file.save(b"mine").unwrap();
        std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert_eq!(file.load(), Err(StoreError::Failed));
        assert_eq!(file.save(b"theirs"), Err(StoreError::Failed));
        std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(file.load(), Ok(Some(b"mine".to_vec())));
    }

    #[test]
    fn load_or_create_keeps_good_records_and_replaces_broken_ones() {
        let stored = Stored::generate().unwrap();
        let store = Scripted::new(Ok(Some(stored.encode())));
        let got = load_or_create(&*store).unwrap();
        assert_eq!(
            got.stored.identity.fingerprint(),
            stored.identity.fingerprint()
        );
        assert!(
            store.saves.lock().unwrap().is_empty(),
            "a good record is not rewritten"
        );

        let store = Scripted::new(Ok(Some(b"{\"v\":1}".to_vec())));
        let got = load_or_create(&*store).unwrap();
        assert!(got.saved);
        let saves = store.saves.lock().unwrap();
        assert_eq!(saves.len(), 1);
        assert_eq!(
            Stored::decode(&saves[0]).unwrap().identity.fingerprint(),
            got.stored.identity.fingerprint()
        );
        drop(saves);

        let store = Scripted::new(Ok(None));
        *store.save.lock().unwrap() = Err(StoreError::Failed);
        let got = load_or_create(&*store).unwrap();
        assert!(!got.saved, "made, but only in memory");
    }

    #[test]
    fn a_denied_or_failed_read_never_makes_a_new_identity() {
        for (error, want) in [
            (StoreError::Denied, LoadError::Denied),
            (StoreError::Failed, LoadError::Failed),
        ] {
            let store = Scripted::new(Err(error));
            assert_eq!(load_or_create(&*store).unwrap_err(), want);
            assert!(store.saves.lock().unwrap().is_empty());
        }
    }

    #[test]
    fn debug_shows_only_the_port() {
        let mut stored = Stored::generate().unwrap();
        stored.port = Some(9237);
        let loaded = Loaded {
            stored: stored.clone(),
            saved: true,
        };
        for shown in [format!("{stored:?}"), format!("{loaded:?}")] {
            assert!(shown.contains("9237"), "{shown}");
            assert!(!shown.contains(stored.identity.token()), "{shown}");
            assert!(!shown.contains(stored.identity.fingerprint()), "{shown}");
        }
    }
}
