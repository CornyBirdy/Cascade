//! A link to a phone: a TCP connection this PC makes (so no firewall has to
//! let anything in), then TLS with a self-signed certificate at each end.
//! As KDE Connect has it, whoever made the TCP connection is the TLS
//! server. The certificates say nothing by themselves: a paired phone's is
//! kept, and only that one is let in again.

use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{ring as provider, verify_tls12_signature, verify_tls13_signature, CryptoProvider};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{
    ClientConfig, ClientConnection, DigitallySignedStruct, DistinguishedName, Error, ServerConfig, ServerConnection,
    SignatureScheme,
};
use serde_json::Value;

use crate::proto::{self, Packet};

/// The longest line taken from a phone, and the biggest icon.
const MAX_LINE: usize = 4 << 20;
const MAX_ICON: u64 = 4 << 20;

/// ring does the cryptography: it builds with nothing but the C compiler.
/// (rustls would rather have one with post-quantum key exchange, which
/// phones don't speak here.)
#[allow(deprecated)]
fn crypto() -> Arc<CryptoProvider> {
    Arc::new(provider::default_provider())
}

/// This PC's own id, name, certificate and key.
#[derive(Clone, Debug)]
pub struct Me {
    pub id: String,
    pub name: String,
    pub cert: Vec<u8>,
    pub key: Vec<u8>,
}

impl Me {
    /// A new identity: a random id, and a certificate for it.
    pub fn new(name: &str) -> Option<Me> {
        let mut raw = [0u8; 16];
        ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut raw).ok()?;
        let id: String = raw.iter().map(|b| format!("{b:02x}")).collect();
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).ok()?;
        let mut p = rcgen::CertificateParams::default();
        p.distinguished_name = rcgen::DistinguishedName::new();
        p.distinguished_name.push(rcgen::DnType::CommonName, id.as_str());
        p.distinguished_name.push(rcgen::DnType::OrganizationName, "KDE");
        p.distinguished_name.push(rcgen::DnType::OrganizationalUnitName, "KDE Connect");
        p.not_before = rcgen::date_time_ymd(2024, 1, 1);
        p.not_after = rcgen::date_time_ymd(2049, 12, 31);
        let cert = p.self_signed(&key).ok()?;
        Some(Me { id, name: name.to_string(), cert: cert.der().to_vec(), key: key.serialize_der() })
    }

    fn chain(&self) -> (Vec<CertificateDer<'static>>, PrivateKeyDer<'static>) {
        (
            vec![CertificateDer::from(self.cert.clone())],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key.clone())),
        )
    }

    fn server(&self) -> Result<Arc<ServerConfig>, Error> {
        let p = crypto();
        let (chain, key) = self.chain();
        let mut c = ServerConfig::builder_with_provider(p.clone())
            .with_safe_default_protocol_versions()?
            .with_client_cert_verifier(Arc::new(Pin { p, want: None }))
            .with_single_cert(chain, key)?;
        // Each link proves itself afresh.
        c.session_storage = Arc::new(rustls::server::NoServerSessionStorage {});
        c.send_tls13_tickets = 0;
        Ok(Arc::new(c))
    }

    fn client(&self, want: &[u8]) -> Result<Arc<ClientConfig>, Error> {
        let p = crypto();
        let (chain, key) = self.chain();
        let c = ClientConfig::builder_with_provider(p.clone())
            .with_safe_default_protocol_versions()?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Pin { p, want: Some(want.to_vec()) }))
            .with_client_auth_cert(chain, key)?;
        Ok(Arc::new(c))
    }
}

/// Lets in exactly the certificate it wants, or (with None, while it isn't
/// known yet who's there) any, for the caller to check. Either way the other
/// end has to prove the certificate is its own.
#[derive(Debug)]
struct Pin {
    p: Arc<CryptoProvider>,
    want: Option<Vec<u8>>,
}

impl Pin {
    fn check(&self, cert: &CertificateDer<'_>) -> Result<(), Error> {
        match &self.want {
            Some(w) if w.as_slice() != cert.as_ref() => {
                Err(Error::General("not the paired phone's certificate".into()))
            }
            _ => Ok(()),
        }
    }
}

impl ClientCertVerifier for Pin {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }
    fn verify_client_cert(
        &self,
        cert: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        self.check(cert).map(|()| ClientCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls12_signature(m, c, d, &self.p.signature_verification_algorithms)
    }
    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(m, c, d, &self.p.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.p.signature_verification_algorithms.supported_schemes()
    }
}

impl ServerCertVerifier for Pin {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        self.check(cert).map(|()| ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls12_signature(m, c, d, &self.p.signature_verification_algorithms)
    }
    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(m, c, d, &self.p.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.p.signature_verification_algorithms.supported_schemes()
    }
}

/// A link that's up. Its reader thread waits on the socket without holding
/// the lock, so sending never waits for the phone to say something.
#[derive(Debug)]
pub struct Link {
    tls: Mutex<ServerConnection>,
    sock: TcpStream,
    pub addr: SocketAddr,
}

impl Link {
    pub fn send(&self, kind: &str, body: Value) -> bool {
        self.write(&proto::line(kind, body)).is_ok()
    }

    fn write(&self, data: &[u8]) -> std::io::Result<()> {
        let mut tls = self.tls.lock().unwrap_or_else(|e| e.into_inner());
        tls.writer().write_all(data)?;
        while tls.wants_write() {
            tls.write_tls(&mut &self.sock)?;
        }
        Ok(())
    }

    /// Waits for more from the phone; false when it's gone.
    fn read(&self, plain: &mut Vec<u8>) -> std::io::Result<bool> {
        let mut raw = [0u8; 16 * 1024];
        let n = (&self.sock).read(&mut raw)?;
        let mut tls = self.tls.lock().unwrap_or_else(|e| e.into_inner());
        if n == 0 {
            return Ok(false);
        }
        let mut raw = &raw[..n];
        while !raw.is_empty() {
            tls.read_tls(&mut raw)?;
            let state = tls.process_new_packets().map_err(std::io::Error::other)?;
            let had = plain.len();
            plain.resize(had + state.plaintext_bytes_to_read(), 0);
            tls.reader().read_exact(&mut plain[had..])?;
            if state.peer_has_closed() {
                return Ok(false);
            }
        }
        while tls.wants_write() {
            tls.write_tls(&mut &self.sock)?;
        }
        Ok(true)
    }

    pub fn close(&self) {
        let _ = self.sock.shutdown(std::net::Shutdown::Both);
    }
}

/// Who answered.
#[derive(Clone, Debug)]
pub struct Peer {
    pub id: String,
    pub name: String,
    pub cert: Vec<u8>,
    /// Its public key, for the pairing code.
    pub key: Vec<u8>,
}

/// What the links' threads say.
#[derive(Debug)]
pub enum Event {
    Up {
        n: u32,
        peer: Peer,
        link: Arc<Link>,
    },
    Packet {
        n: u32,
        packet: Packet,
    },
    /// The link is gone, or (with `why`) never came up.
    Down {
        n: u32,
        addr: SocketAddr,
        why: Option<String>,
    },
}

/// Connects to `addr` on a thread of its own, as link `n`, and reads it
/// until it goes. `to`: the device expected there, if that's known.
pub fn dial(n: u32, addr: SocketAddr, to: Option<String>, me: &Me, out: Sender<Event>) {
    let me = me.clone();
    std::thread::spawn(move || {
        let why = match open(addr, to.as_deref(), &me) {
            Ok((link, peer, mut plain)) => {
                let link = Arc::new(link);
                if out.send(Event::Up { n, peer, link: link.clone() }).is_err() {
                    return;
                }
                while let Ok(more) = lines(&mut plain, |l| {
                    if let Some(packet) = Packet::parse(l) {
                        let _ = out.send(Event::Packet { n, packet });
                    }
                })
                .and_then(|()| link.read(&mut plain))
                {
                    if !more {
                        // Said as it left: still heard.
                        let _ = lines(&mut plain, |l| {
                            if let Some(packet) = Packet::parse(l) {
                                let _ = out.send(Event::Packet { n, packet });
                            }
                        });
                        break;
                    }
                }
                link.close();
                None
            }
            Err(e) => Some(e.to_string()),
        };
        let _ = out.send(Event::Down { n, addr, why });
    });
}

/// Hands on each whole line in `buf`, leaving the start of the next.
fn lines(buf: &mut Vec<u8>, mut f: impl FnMut(&[u8])) -> std::io::Result<()> {
    let mut from = 0;
    while let Some(i) = buf[from..].iter().position(|&b| b == b'\n') {
        f(&buf[from..from + i]);
        from += i + 1;
    }
    buf.drain(..from);
    if buf.len() > MAX_LINE {
        return Err(std::io::Error::other("a line too long"));
    }
    Ok(())
}

fn open(addr: SocketAddr, to: Option<&str>, me: &Me) -> std::io::Result<(Link, Peer, Vec<u8>)> {
    let bad = |s: &str| std::io::Error::other(s.to_string());
    let sock = TcpStream::connect_timeout(&addr, Duration::from_secs(5))?;
    let _ = sock.set_nodelay(true);
    sock.set_read_timeout(Some(Duration::from_secs(8)))?;
    sock.set_write_timeout(Some(Duration::from_secs(8)))?;
    // A phone that left the network without a word is noticed in a minute.
    let alive = socket2::TcpKeepalive::new().with_time(Duration::from_secs(30)).with_interval(Duration::from_secs(10));
    let _ = socket2::SockRef::from(&sock).set_tcp_keepalive(&alive);
    // In the clear first (KDE Connect needs it to know who's calling), and
    // again once it's encrypted, which is the one that counts.
    (&sock).write_all(&proto::identity(&me.id, &me.name, to))?;
    let mut tls = ServerConnection::new(me.server().map_err(std::io::Error::other)?).map_err(std::io::Error::other)?;
    while tls.is_handshaking() {
        if tls.complete_io(&mut &sock)? == (0, 0) {
            return Err(bad("it hung up while connecting"));
        }
    }
    let cert = tls.peer_certificates().and_then(|c| c.first()).map(|c| c.as_ref().to_vec());
    let cert = cert.ok_or_else(|| bad("it sent no certificate"))?;
    let (owner, key) = proto::cert_parts(&cert).ok_or_else(|| bad("its certificate doesn't read"))?;
    let link = Link { tls: Mutex::new(tls), sock, addr };
    link.write(&proto::identity(&me.id, &me.name, None))?;
    let mut plain = Vec::new();
    // The handshake may have brought some of what follows along.
    {
        let mut tls = link.tls.lock().unwrap_or_else(|e| e.into_inner());
        let state = tls.process_new_packets().map_err(std::io::Error::other)?;
        plain.resize(state.plaintext_bytes_to_read(), 0);
        tls.reader().read_exact(&mut plain)?;
    }
    let end = loop {
        if let Some(i) = plain.iter().position(|&b| b == b'\n') {
            break i;
        }
        if plain.len() > 64 * 1024 || !link.read(&mut plain)? {
            return Err(bad("it never said who it is (KDE Connect there may be too old)"));
        }
    };
    let hello = Packet::parse(&plain[..end]).filter(|p| p.kind == proto::IDENTITY);
    let hello = hello.ok_or_else(|| bad("it never said who it is"))?;
    plain.drain(..=end);
    let id = hello.text("deviceId");
    // The certificate names its device: the id has to be the one it's for.
    if !proto::valid_id(&id) || id != owner || to.is_some_and(|t| t != id) {
        return Err(bad("it isn't the device it says it is"));
    }
    if hello.number("protocolVersion").unwrap_or(0) < proto::VERSION as i64 {
        return Err(bad("KDE Connect there is too old"));
    }
    let name = Some(proto::clean_name(&hello.text("deviceName"))).filter(|n| !n.is_empty()).unwrap_or("Phone".into());
    link.sock.set_read_timeout(None)?;
    Ok((link, Peer { id, name, cert, key }, plain))
}

/// Fetches a notification's icon from the phone (it waits on `port` for a
/// few seconds) into `to`. Only a PNG of the size it said is kept.
pub fn fetch(ip: IpAddr, port: u16, size: u64, me: &Me, cert: &[u8], to: &PathBuf) -> std::io::Result<()> {
    if size > MAX_ICON {
        return Err(std::io::Error::other("too big"));
    }
    let sock = TcpStream::connect_timeout(&SocketAddr::new(ip, port), Duration::from_secs(3))?;
    sock.set_read_timeout(Some(Duration::from_secs(4)))?;
    sock.set_write_timeout(Some(Duration::from_secs(4)))?;
    let config = me.client(cert).map_err(std::io::Error::other)?;
    let tls = ClientConnection::new(config, ServerName::IpAddress(ip.into())).map_err(std::io::Error::other)?;
    let mut s = rustls::StreamOwned::new(tls, sock);
    let mut data = vec![0u8; size as usize];
    s.read_exact(&mut data)?;
    if !data.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err(std::io::Error::other("not a PNG"));
    }
    if let Some(d) = to.parent() {
        std::fs::create_dir_all(d)?;
    }
    // Whole or not at all: Cascade may be reading the same icon.
    let part = to.with_extension("part");
    std::fs::write(&part, data)?;
    std::fs::rename(part, to)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn its_certificate_names_it() {
        let me = Me::new("PC").unwrap();
        assert!(proto::valid_id(&me.id));
        let (name, key) = proto::cert_parts(&me.cert).unwrap();
        assert_eq!(name, me.id);
        // An EC P-256 public key, as Java and Qt write it.
        assert_eq!((key.len(), key[0]), (91, 0x30));
        me.server().unwrap();
        me.client(&me.cert).unwrap();
    }

    #[test]
    fn takes_whole_lines() {
        let mut buf = b"one\ntwo\nthr".to_vec();
        let mut got = Vec::new();
        lines(&mut buf, |l| got.push(l.to_vec())).unwrap();
        assert_eq!(got, [b"one".to_vec(), b"two".to_vec()]);
        assert_eq!(buf, b"thr");
        assert!(lines(&mut vec![b'x'; MAX_LINE + 1], |_| {}).is_err());
    }
}
