//! Wire format: plaintext start, pairing, encrypted sessions.

use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::time::Duration;

use aes_gcm::aead::{AeadInPlace, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce, Tag};
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as _;
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use p256::ecdh::EphemeralSecret;
use p256::{EncodedPoint, PublicKey, SecretKey};
use rand::rngs::OsRng;
use rand::RngCore;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub const PORT: u16 = 45892;
pub const CHUNK: usize = 256 * 1024;
pub const T_JSON: u8 = 1;
pub const T_DATA: u8 = 2;

const MAX_PLAIN: usize = 65536;
const MAX_RECORD: usize = (1 << 20) + 1 + 16;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    OsRng.fill_bytes(&mut b);
    b
}

pub fn new_id() -> String {
    hex(&random_bytes::<16>())
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

fn hmac256(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut m = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("hmac key");
    for p in parts {
        m.update(p);
    }
    m.finalize().into_bytes().into()
}

fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

// ---------------------------------------------------------------- plaintext

pub fn write_plain(w: &mut impl Write, v: &Value) -> io::Result<()> {
    let body = serde_json::to_vec(v)?;
    let mut out = Vec::with_capacity(4 + body.len());
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(&body);
    w.write_all(&out)
}

pub fn read_plain(r: &mut impl Read) -> io::Result<Value> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let n = u32::from_be_bytes(len) as usize;
    if n > MAX_PLAIN {
        return Err(bad("message too long"));
    }
    let mut body = vec![0u8; n];
    r.read_exact(&mut body)?;
    serde_json::from_slice(&body).map_err(|_| bad("not json"))
}

pub fn connect(addr: SocketAddr, timeout: Duration) -> io::Result<TcpStream> {
    let s = TcpStream::connect_timeout(&addr, timeout)?;
    s.set_nodelay(true)?;
    s.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    s.set_write_timeout(Some(Duration::from_secs(30)))?;
    Ok(s)
}

pub fn hello(want: &str, id: &str, name: &str) -> Value {
    json!({"harbor": 1, "type": "hello", "want": want, "id": id, "name": name, "kind": "pc"})
}

// ------------------------------------------------------------------ pairing

/// The PC's one-time key for a pairing attempt.
pub struct PairKey {
    secret: SecretKey,
    pub public: Vec<u8>,
}

pub fn pair_start() -> PairKey {
    pair_key(SecretKey::random(&mut OsRng))
}

fn pair_key(secret: SecretKey) -> PairKey {
    let public = EncodedPoint::from(secret.public_key()).as_bytes().to_vec();
    PairKey { secret, public }
}

/// After the phone accepted: the long-term secret of the pair, and the
/// confirmation we send back.
pub fn pair_finish(key: &PairKey, pc_id: &str, phone_id: &str, eph_phone: &[u8]) -> Option<([u8; 32], [u8; 32])> {
    if eph_phone.len() != 65 {
        return None;
    }
    let peer = PublicKey::from_sec1_bytes(eph_phone).ok()?;
    let shared = p256::ecdh::diffie_hellman(key.secret.to_nonzero_scalar(), peer.as_affine());
    let info = [pc_id.as_bytes(), phone_id.as_bytes(), &key.public, eph_phone].concat();
    let mut psk = [0u8; 32];
    Hkdf::<Sha256>::new(Some(b"harbor-pair-v2"), &shared.raw_secret_bytes()[..])
        .expand(&info, &mut psk)
        .ok()?;
    let mac = hmac256(&psk, &[b"paired"]);
    Some((psk, mac))
}

pub fn b64(b: &[u8]) -> String {
    B64.encode(b)
}

pub fn unb64(v: &Value) -> Option<Vec<u8>> {
    B64.decode(v.as_str()?).ok()
}

pub fn mac_matches(v: &Value, expected: &[u8; 32]) -> bool {
    unb64(v).map(|m| same(&m, expected)).unwrap_or(false)
}

// ----------------------------------------------------------------- sessions

pub struct Sealer {
    cipher: Aes256Gcm,
    counter: u64,
    buf: Vec<u8>,
}

pub struct Opener {
    cipher: Aes256Gcm,
    counter: u64,
    buf: Vec<u8>,
}

fn nonce(counter: u64) -> Nonce<aes_gcm::aead::consts::U12> {
    let mut n = [0u8; 12];
    n[4..].copy_from_slice(&counter.to_be_bytes());
    Nonce::from(n)
}

impl Sealer {
    fn new(key: &[u8; 32]) -> Self {
        Sealer { cipher: Aes256Gcm::new(key.into()), counter: 0, buf: Vec::with_capacity(CHUNK + 64) }
    }

    pub fn send(&mut self, w: &mut impl Write, kind: u8, payload: &[u8]) -> io::Result<()> {
        self.buf.clear();
        self.buf.extend_from_slice(&((payload.len() + 1 + 16) as u32).to_be_bytes());
        self.buf.push(kind);
        self.buf.extend_from_slice(payload);
        let tag = self
            .cipher
            .encrypt_in_place_detached(&nonce(self.counter), b"", &mut self.buf[4..])
            .map_err(|_| bad("encrypt"))?;
        self.counter += 1;
        self.buf.extend_from_slice(&tag);
        w.write_all(&self.buf)
    }

    pub fn send_json(&mut self, w: &mut impl Write, v: &Value) -> io::Result<()> {
        let body = serde_json::to_vec(v)?;
        self.send(w, T_JSON, &body)
    }
}

impl Opener {
    fn new(key: &[u8; 32]) -> Self {
        Opener { cipher: Aes256Gcm::new(key.into()), counter: 0, buf: Vec::with_capacity(CHUNK + 64) }
    }

    /// Reads one record; the returned slice is valid until the next call.
    pub fn recv(&mut self, r: &mut impl Read) -> io::Result<(u8, &[u8])> {
        let mut len = [0u8; 4];
        r.read_exact(&mut len)?;
        let n = u32::from_be_bytes(len) as usize;
        if !(17..=MAX_RECORD).contains(&n) {
            return Err(bad("record size"));
        }
        self.buf.resize(n, 0);
        r.read_exact(&mut self.buf)?;
        let (body, tag) = self.buf.split_at_mut(n - 16);
        let tag: [u8; 16] = (&*tag).try_into().map_err(|_| bad("record size"))?;
        self.cipher
            .decrypt_in_place_detached(&nonce(self.counter), b"", body, &Tag::from(tag))
            .map_err(|_| bad("decrypt"))?;
        self.counter += 1;
        Ok((self.buf[0], &self.buf[1..n - 16]))
    }

    pub fn recv_json(&mut self, r: &mut impl Read) -> io::Result<Value> {
        let (kind, body) = self.recv(r)?;
        if kind != T_JSON {
            return Err(bad("expected a message"));
        }
        serde_json::from_slice(body).map_err(|_| bad("not json"))
    }
}

pub struct Session {
    pub stream: TcpStream,
    pub tx: Sealer,
    pub rx: Opener,
    pub peer_id: String,
}

impl Session {
    pub fn send_json(&mut self, v: &Value) -> io::Result<()> {
        self.tx.send_json(&mut &self.stream, v)
    }
    pub fn send_data(&mut self, data: &[u8]) -> io::Result<()> {
        self.tx.send(&mut &self.stream, T_DATA, data)
    }
    pub fn recv_json(&mut self) -> io::Result<Value> {
        self.rx.recv_json(&mut &self.stream)
    }
    pub fn close(&self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

#[derive(Debug)]
pub enum HsError {
    Io(io::Error),
    /// The phone no longer has this PC paired.
    Unpaired,
    /// The phone answered with an id we have no secret for.
    Unknown,
    BadMac,
    Protocol,
}

impl From<io::Error> for HsError {
    fn from(e: io::Error) -> Self {
        HsError::Io(e)
    }
}

/// Runs the session handshake on a fresh connection. `psk_for` returns the
/// shared secret for a phone id.
pub fn session(
    mut stream: TcpStream,
    my_id: &str,
    my_name: &str,
    psk_for: &dyn Fn(&str) -> Option<[u8; 32]>,
) -> Result<Session, HsError> {
    let nonce_a: [u8; 32] = random_bytes();
    let secret = EphemeralSecret::random(&mut OsRng);
    let eph_a = EncodedPoint::from(secret.public_key()).as_bytes().to_vec();

    let mut msg = hello("session", my_id, my_name);
    msg["nonce"] = json!(b64(&nonce_a));
    msg["eph"] = json!(b64(&eph_a));
    write_plain(&mut stream, &msg)?;

    let ack = read_plain(&mut stream)?;
    match ack["type"].as_str() {
        Some("hello_ack") => {}
        Some("error") if ack["code"] == "unpaired" => return Err(HsError::Unpaired),
        _ => return Err(HsError::Protocol),
    }
    let peer_id = ack["id"].as_str().ok_or(HsError::Protocol)?.to_string();
    let nonce_b = unb64(&ack["nonce"]).filter(|n| n.len() == 32).ok_or(HsError::Protocol)?;
    let eph_b = unb64(&ack["eph"]).filter(|e| e.len() == 65).ok_or(HsError::Protocol)?;
    let psk = psk_for(&peer_id).ok_or(HsError::Unknown)?;

    let mut h = Sha256::new();
    h.update(b"harbor-session-v1");
    h.update(my_id.as_bytes());
    h.update(peer_id.as_bytes());
    h.update(nonce_a);
    h.update(&nonce_b);
    h.update(&eph_a);
    h.update(&eph_b);
    let th: [u8; 32] = h.finalize().into();

    if !mac_matches(&ack["mac"], &hmac256(&psk, &[b"ack", &th])) {
        return Err(HsError::BadMac);
    }

    let peer_key = PublicKey::from_sec1_bytes(&eph_b).map_err(|_| HsError::Protocol)?;
    let shared = secret.diffie_hellman(&peer_key);
    let kdf = Hkdf::<Sha256>::new(Some(&psk), &shared.raw_secret_bytes()[..]);
    let mut k_pc = [0u8; 32];
    let mut k_phone = [0u8; 32];
    kdf.expand(&[b"pc".as_slice(), &th].concat(), &mut k_pc).map_err(|_| HsError::Protocol)?;
    kdf.expand(&[b"phone".as_slice(), &th].concat(), &mut k_phone).map_err(|_| HsError::Protocol)?;

    Ok(Session { stream, tx: Sealer::new(&k_pc), rx: Opener::new(&k_phone), peer_id })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairing_matches_the_shared_example() {
        let pc = "00112233445566778899aabbccddeeff";
        let phone = "ffeeddccbbaa99887766554433221100";
        let mut a = [0u8; 32];
        let mut b = [0u8; 32];
        for i in 0..32 {
            a[i] = (i + 1) as u8;
            b[i] = (i + 101) as u8;
        }
        let pc_key = pair_key(SecretKey::from_slice(&a).unwrap());
        let phone_key = pair_key(SecretKey::from_slice(&b).unwrap());
        let (psk, mac) = pair_finish(&pc_key, pc, phone, &phone_key.public).unwrap();
        assert_eq!(hex(&psk), "b3c7bd36d41a867c6370d089e8be9bd08d649d9de3dedbd34a8900498b0582da");
        assert_eq!(hex(&mac), "55e3f0b36e0cef1bd572e04228f52d5bf390777e75dd207fd57d9dbb1cb03bcf");
    }

    #[test]
    fn records_round_trip() {
        let key = [7u8; 32];
        let mut tx = Sealer::new(&key);
        let mut rx = Opener::new(&key);
        let mut wire = Vec::new();
        tx.send(&mut wire, T_DATA, b"hello").unwrap();
        tx.send_json(&mut wire, &json!({"type": "done"})).unwrap();
        let mut r = wire.as_slice();
        let (kind, body) = rx.recv(&mut r).unwrap();
        assert_eq!((kind, body), (T_DATA, b"hello".as_slice()));
        assert_eq!(rx.recv_json(&mut r).unwrap()["type"], "done");
    }
}
