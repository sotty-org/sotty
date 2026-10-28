//! 阻塞式诊断客户端，只通过 client feature 启用。证书先固定，再发送配对token。
use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

use crate::{
    Pairing,
    wire::{self, Request, Response},
};
use ring::digest;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use subtle::ConstantTimeEq;

pub struct PinnedClient {
    stream: rustls::StreamOwned<rustls::ClientConnection, TcpStream>,
}
impl PinnedClient {
    pub fn connect(pairing: &Pairing, device: &str) -> io::Result<Self> {
        let mut client = Self::connect_tls(pairing)?;
        client.send(&Request::Hello {
            id: 0,
            version: wire::VERSION,
            token: pairing.token.clone(),
            device: device.into(),
        })?;
        match client.receive()? {
            Response::Welcome {
                version: wire::VERSION,
                ..
            } => Ok(client),
            _ => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "remote authentication failed",
            )),
        }
    }
    /// 握手完成后返回，不发送任何应用数据，供坏帧和认证路径诊断。
    pub fn connect_tls(pairing: &Pairing) -> io::Result<Self> {
        if pairing.version != wire::VERSION
            || pairing.fingerprint.len() != 64
            || !pairing
                .fingerprint
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid pairing",
            ));
        }
        let socket = connect(pairing)?;
        socket.set_read_timeout(Some(Duration::from_secs(6)))?;
        socket.set_write_timeout(Some(Duration::from_secs(6)))?;
        socket.set_nodelay(true)?;
        let conn = rustls::ClientConnection::new(
            Arc::new(pinned_config(&pairing.fingerprint)?),
            ServerName::try_from(crate::identity::SERVER_NAME).unwrap(),
        )
        .map_err(io::Error::other)?;
        let mut stream = rustls::StreamOwned::new(conn, socket);
        while stream.conn.is_handshaking() {
            stream.conn.complete_io(&mut stream.sock)?;
        }
        Ok(Self { stream })
    }
    pub fn send(&mut self, request: &Request) -> io::Result<()> {
        let data = crate::server::encode(request)?;
        self.write_raw(&(data.len() as u32).to_be_bytes())?;
        self.write_raw(&data)
    }
    pub fn receive(&mut self) -> io::Result<Response> {
        let mut length = [0; 4];
        self.stream.read_exact(&mut length)?;
        let length = u32::from_be_bytes(length) as usize;
        if length == 0 || length > wire::MAX_FRAME {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "remote frame size",
            ));
        }
        let mut data = vec![0; length];
        self.stream.read_exact(&mut data)?;
        serde_json::from_slice(&data).map_err(io::Error::other)
    }
    pub fn write_raw(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.stream.write_all(bytes)?;
        self.stream.flush()
    }
    pub fn set_read_timeout(&self, timeout: Duration) -> io::Result<()> {
        self.stream.sock.set_read_timeout(Some(timeout))
    }
}

/// 先连 `host`，连不上时按顺序试 `addresses`（和 iOS 的做法一样）。返回最后一个错误。
fn connect(pairing: &Pairing) -> io::Result<TcpStream> {
    let mut last = io::Error::new(io::ErrorKind::AddrNotAvailable, "no remote address");
    let hosts =
        std::iter::once(pairing.host.as_str()).chain(pairing.addresses.iter().map(String::as_str));
    for host in hosts {
        let addresses = match (host, pairing.port).to_socket_addrs() {
            Ok(addresses) => addresses,
            Err(e) => {
                last = e;
                continue;
            }
        };
        for address in addresses {
            match TcpStream::connect_timeout(&address, Duration::from_secs(5)) {
                Ok(socket) => return Ok(socket),
                Err(e) => last = e,
            }
        }
    }
    Err(last)
}

/// 只认指纹是 `fingerprint` 的证书的 TLS 1.3 客户端配置。
pub(crate) fn pinned_config(fingerprint: &str) -> io::Result<rustls::ClientConfig> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    Ok(
        rustls::ClientConfig::builder_with_provider(provider.clone())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(io::Error::other)?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Pin {
                fingerprint: fingerprint.to_owned(),
                provider,
            }))
            .with_no_client_auth(),
    )
}

#[derive(Debug)]
struct Pin {
    fingerprint: String,
    provider: Arc<rustls::crypto::CryptoProvider>,
}
impl ServerCertVerifier for Pin {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let actual =
            crate::identity::hex(digest::digest(&digest::SHA256, end_entity.as_ref()).as_ref());
        if bool::from(actual.as_bytes().ct_eq(self.fingerprint.as_bytes())) {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General(
                "remote certificate pin mismatch".into(),
            ))
        }
    }
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}
