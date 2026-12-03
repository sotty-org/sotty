//! 共享的配对身份：自签证书、私钥和 token。手机按证书的指纹固定 TLS，再发 token。存到哪里由宿主
//! 决定（sotty-appcore 的钥匙串或文件），这里只生成、校验和打码。
use std::io;
use std::sync::Arc;

use ring::digest;
use ring::rand::{SecureRandom, SystemRandom};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

/// 证书里的名字。手机按指纹固定证书，不看名字，客户端连的时候用它作 SNI。
pub(crate) const SERVER_NAME: &str = "sotty.local";

/// token 的字节数（256 位），写出来是两倍长的小写十六进制。
const TOKEN_BYTES: usize = 32;

/// 不实现 Debug 以外的格式化：私钥和 token 不进日志。Debug 只给证书的字节数。
#[derive(Clone)]
pub struct Identity {
    cert: CertificateDer<'static>,
    key: Vec<u8>,
    token: String,
    fingerprint: String,
}

impl std::fmt::Debug for Identity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Identity")
            .field("cert_bytes", &self.cert.len())
            .field("key", &"<redacted>")
            .field("token", &"<redacted>")
            .finish()
    }
}

impl Identity {
    /// 新的证书（rcgen 默认的有效期 1975–4096，长期保留不会过期）、私钥和随机 token。
    pub fn generate() -> io::Result<Self> {
        let key = rcgen::generate_simple_self_signed(vec![SERVER_NAME.into()])
            .map_err(io::Error::other)?;
        Self::from_parts(
            key.cert.der().to_vec(),
            key.signing_key.serialize_der(),
            random_hex(TOKEN_BYTES)?,
        )
    }

    /// 读回来的身份：token 是 64 个小写十六进制字符，私钥（PKCS#8）能解析，而且和证书里的公钥
    /// 配对。不合格时返回 InvalidData，宿主按"解析不了"处理（重新生成）。
    pub fn from_parts(cert_der: Vec<u8>, key_pkcs8: Vec<u8>, token: String) -> io::Result<Self> {
        let invalid = |what: &str| io::Error::new(io::ErrorKind::InvalidData, what.to_owned());
        if token.len() != TOKEN_BYTES * 2
            || !token
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(invalid("invalid pairing token"));
        }
        let cert = CertificateDer::from(cert_der);
        // from_der 认不出能不能配对时也放行（InconsistentKeys::Unknown），这里再查一次，必须配对。
        let certified = rustls::sign::CertifiedKey::from_der(
            vec![cert.clone()],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key_pkcs8.clone())),
            &rustls::crypto::ring::default_provider(),
        )
        .map_err(|_| invalid("invalid pairing key"))?;
        certified
            .keys_match()
            .map_err(|_| invalid("the pairing key does not match the certificate"))?;
        let fingerprint = hex(digest::digest(&digest::SHA256, cert.as_ref()).as_ref());
        Ok(Self {
            cert,
            key: key_pkcs8,
            token,
            fingerprint,
        })
    }

    /// 证书（DER），存起来用。
    pub fn cert_der(&self) -> &[u8] {
        self.cert.as_ref()
    }

    /// 私钥（PKCS#8 DER），存起来用。不要写进日志。
    pub fn key_pkcs8(&self) -> &[u8] {
        &self.key
    }

    /// 配对 token（64 个小写十六进制字符）。不要写进日志。
    pub fn token(&self) -> &str {
        &self.token
    }

    /// 证书 DER 的 SHA-256，小写十六进制。手机按它固定证书。
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    pub(crate) fn server_config(&self) -> io::Result<rustls::ServerConfig> {
        rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(io::Error::other)?
        .with_no_client_auth()
        .with_single_cert(
            vec![self.cert.clone()],
            PrivatePkcs8KeyDer::from(self.key.clone()).into(),
        )
        .map_err(io::Error::other)
    }
}

pub(crate) fn random_hex(bytes: usize) -> io::Result<String> {
    let mut value = vec![0; bytes];
    SystemRandom::new()
        .fill(&mut value)
        .map_err(|_| io::Error::other("random source unavailable"))?;
    Ok(hex(&value))
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stored_identity_round_trips_and_keeps_its_fingerprint() {
        let made = Identity::generate().unwrap();
        let read = Identity::from_parts(
            made.cert_der().to_vec(),
            made.key_pkcs8().to_vec(),
            made.token().to_owned(),
        )
        .unwrap();
        assert_eq!(read.fingerprint(), made.fingerprint());
        assert_eq!(read.token(), made.token());
        assert_eq!(
            read.fingerprint(),
            hex(digest::digest(&digest::SHA256, made.cert_der()).as_ref())
        );
        read.server_config().unwrap();
    }

    #[test]
    fn mismatched_keys_and_bad_tokens_are_rejected() {
        let a = Identity::generate().unwrap();
        let b = Identity::generate().unwrap();
        let err = Identity::from_parts(
            a.cert_der().to_vec(),
            b.key_pkcs8().to_vec(),
            a.token().to_owned(),
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        let parts = |token: &str| {
            Identity::from_parts(
                a.cert_der().to_vec(),
                a.key_pkcs8().to_vec(),
                token.to_owned(),
            )
        };
        assert!(parts(&"A".repeat(64)).is_err(), "uppercase");
        assert!(parts(&"a".repeat(63)).is_err(), "short");
        assert!(parts(&"g".repeat(64)).is_err(), "not hex");
        assert!(parts(&"a".repeat(64)).is_ok());
        assert!(
            Identity::from_parts(vec![1, 2, 3], a.key_pkcs8().to_vec(), a.token().into()).is_err()
        );
        assert!(
            Identity::from_parts(a.cert_der().to_vec(), vec![1, 2, 3], a.token().into()).is_err()
        );
    }

    #[test]
    fn debug_never_shows_the_key_or_token() {
        let id = Identity::generate().unwrap();
        let shown = format!("{id:?}");
        assert!(!shown.contains(id.token()));
        assert!(!shown.contains(id.fingerprint()));
        assert!(shown.contains("<redacted>"));
    }
}
