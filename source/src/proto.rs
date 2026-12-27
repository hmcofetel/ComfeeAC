//! Midea V3 local network protocol. Ported from msmart-ng (MIT, github.com/mill1000/midea-msmart).
use aes::cipher::{block_padding::{NoPadding, Pkcs7}, BlockDecryptMut, BlockEncryptMut, KeyInit, KeyIvInit};
use chrono::{Datelike, Timelike, Utc};
use md5::{Digest, Md5};
use sha2::Sha256;
use std::sync::atomic::{AtomicU8, Ordering};

type Res<T> = Result<T, String>;
const SIGN_KEY: &[u8] = b"xhdiwjnchekd4d512chdjx5d8e4c394D2D7S";
pub const DISCOVERY: &str = "5a5a01114800920000000000000000000000000000000000000000000000000000000000000000007f75bd6b3e4f8b762e849c6e578d6590036e9d4342a50f1f569eb8ec918e92e5";

pub fn sha256(d: &[u8]) -> [u8; 32] { Sha256::digest(d).into() }
pub fn md5(d: &[u8]) -> [u8; 16] { Md5::digest(d).into() }

pub fn cbc_encrypt(key: &[u8; 32], data: &[u8]) -> Vec<u8> {
    cbc::Encryptor::<aes::Aes256>::new(key.into(), &[0; 16].into()).encrypt_padded_vec_mut::<NoPadding>(data)
}
pub fn cbc_decrypt(key: &[u8; 32], data: &[u8]) -> Res<Vec<u8>> {
    cbc::Decryptor::<aes::Aes256>::new(key.into(), &[0; 16].into())
        .decrypt_padded_vec_mut::<NoPadding>(data).map_err(|_| "Encrypted data has the wrong length.".into())
}
fn ecb_encrypt(data: &[u8]) -> Vec<u8> {
    ecb::Encryptor::<aes::Aes128>::new(&md5(SIGN_KEY).into()).encrypt_padded_vec_mut::<Pkcs7>(data)
}
pub fn ecb_decrypt(data: &[u8]) -> Res<Vec<u8>> {
    ecb::Decryptor::<aes::Aes128>::new(&md5(SIGN_KEY).into())
        .decrypt_padded_vec_mut::<Pkcs7>(data).map_err(|_| "Could not decrypt data from the air conditioner.".into())
}
fn sign(data: &[u8]) -> [u8; 16] { md5(&[data, SIGN_KEY].concat()) }

pub fn udpid(id_bytes: &[u8]) -> String {
    let h = sha256(id_bytes);
    hex::encode((0..16).map(|i| h[i] ^ h[i + 16]).collect::<Vec<_>>())
}

// ---------- V2 packet (wraps a command frame) ----------
fn timestamp() -> [u8; 8] {
    let n = Utc::now();
    [(n.nanosecond() / 10_000_000 % 100) as u8, n.second() as u8, n.minute() as u8, n.hour() as u8,
     n.day() as u8, n.month() as u8, (n.year() % 100) as u8, (n.year() / 100) as u8]
}
pub fn v2_encode(id: u64, frame: &[u8]) -> Vec<u8> { v2_encode_at(id, frame, timestamp()) }
fn v2_encode_at(id: u64, frame: &[u8], ts: [u8; 8]) -> Vec<u8> {
    let body = ecb_encrypt(frame);
    let mut p = vec![0x5a, 0x5a, 0x01, 0x11];
    p.extend(((40 + body.len() + 16) as u16).to_le_bytes());
    p.extend([0x20, 0, 0, 0, 0, 0]);
    p.extend(ts);
    p.extend(id.to_le_bytes());
    p.extend([0; 12]);
    p.extend(body);
    let s = sign(&p);
    p.extend(s);
    p
}
pub fn v2_decode(p: &[u8]) -> Res<Vec<u8>> {
    if p.len() < 56 || p[..2] != [0x5a, 0x5a] { return Err("Unexpected packet from the air conditioner.".into()); }
    let len = u16::from_le_bytes([p[4], p[5]]) as usize;
    if len < 56 || p.len() < len { return Err("Truncated packet.".into()); }
    let (body, s) = p[..len].split_at(len - 16);
    if sign(body) != s { return Err("Packet signature mismatch.".into()); }
    ecb_decrypt(&body[40..])
}

// ---------- V3 packet (outer encryption) ----------
pub fn v3_handshake(id: u16, token: &[u8]) -> Vec<u8> {
    let mut p = vec![0x83, 0x70];
    p.extend((token.len() as u16).to_be_bytes());
    p.extend([0x20, 0x00]);
    p.extend(id.to_be_bytes());
    p.extend(token);
    p
}
pub fn v3_encode(key: &[u8; 32], id: u16, data: &[u8]) -> Vec<u8> {
    v3_encode_pad(key, id, data, rand::random())
}
fn v3_encode_pad(key: &[u8; 32], id: u16, data: &[u8], padding: [u8; 16]) -> Vec<u8> {
    let pad = (16 - (data.len() + 2) % 16) % 16;
    let mut p = vec![0x83, 0x70];
    p.extend(((data.len() + pad + 32) as u16).to_be_bytes());
    p.extend([0x20, (pad as u8) << 4 | 0x6]);
    let mut body = id.to_be_bytes().to_vec();
    body.extend(data);
    body.extend(&padding[..pad]);
    let hash = sha256(&[&p[..], &body].concat());
    p.extend(cbc_encrypt(key, &body));
    p.extend(hash);
    p
}
/// Takes one complete V3 packet out of the receive buffer.
pub fn v3_take(buf: &mut Vec<u8>) -> Option<Vec<u8>> {
    let start = buf.windows(2).position(|w| w == [0x83, 0x70])?;
    buf.drain(..start);
    if buf.len() < 6 { return None; }
    let total = u16::from_be_bytes([buf[2], buf[3]]) as usize + 8;
    (buf.len() >= total).then(|| buf.drain(..total).collect())
}
pub fn v3_decode(key: Option<&[u8; 32]>, p: &[u8]) -> Res<Vec<u8>> {
    match (p[5] & 0xF, key) {
        (0x1, _) => Ok(p[8..].to_vec()),
        (0x3, Some(key)) if p.len() >= 54 => {
            let (head, hash) = p.split_at(p.len() - 32);
            let body = cbc_decrypt(key, &head[6..])?;
            if sha256(&[&head[..6], &body].concat()) != hash { return Err("Received corrupted data.".into()); }
            let end = body.len().checked_sub((p[5] >> 4) as usize).filter(|e| *e >= 2).ok_or("Received corrupted data.")?;
            Ok(body[2..end].to_vec())
        }
        (0xF, _) => Err("The air conditioner rejected the access key.".into()),
        _ => Err("Unsupported packet type.".into()),
    }
}
pub fn local_key(key: &[u8; 32], reply: &[u8]) -> Res<[u8; 32]> {
    if reply.len() != 64 { return Err("The air conditioner rejected the access key.".into()); }
    let plain = cbc_decrypt(key, &reply[..32])?;
    if sha256(&plain) != reply[32..] { return Err("The access key does not match this air conditioner.".into()); }
    Ok(std::array::from_fn(|i| plain[i] ^ key[i]))
}

// ---------- command frames ----------
static MSG_ID: AtomicU8 = AtomicU8::new(0);
const QUERY: u8 = 0x03;
const CONTROL: u8 = 0x02;

fn crc8(data: &[u8]) -> u8 {
    data.iter().fold(0, |c, b| (0..8).fold(c ^ b, |c, _| if c & 1 != 0 { c >> 1 ^ 0x8C } else { c >> 1 }))
}
fn checksum(d: &[u8]) -> u8 { d.iter().fold(0u8, |a, b| a.wrapping_add(*b)).wrapping_neg() }

fn frame(kind: u8, payload: &[u8]) -> Vec<u8> {
    frame_id(kind, payload, MSG_ID.fetch_add(1, Ordering::Relaxed).wrapping_add(1))
}
fn frame_id(kind: u8, payload: &[u8], id: u8) -> Vec<u8> {
    let mut data = payload.to_vec();
    data.push(id);
    data.push(crc8(&data));
    let mut f = vec![0xAA, data.len() as u8 + 10, 0xAC, 0, 0, 0, 0, 0, 0, kind];
    f.extend(data);
    f.push(checksum(&f[1..]));
    f
}
const GET_STATE: [u8; 21] = [0x41, 0x81, 0, 0xFF, 0x03, 0xFF, 0, 0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x03];
const GET_ENERGY: [u8; 20] = [0x41, 0x21, 0x01, 0x44, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
const GET_IECO: [u8; 4] = [0xB1, 1, 0xE3, 0];
pub fn get_state() -> Vec<u8> { frame(QUERY, &GET_STATE) }
pub fn get_energy() -> Vec<u8> { frame(QUERY, &GET_ENERGY) }
pub fn get_ieco() -> Vec<u8> { frame(QUERY, &GET_IECO) }

fn ieco_payload(number: u8, on: bool) -> Vec<u8> {
    let mut p = vec![0xB0, 2, 0xE3, 0, 13, 0, number, on as u8];
    p.extend([0; 10]);
    p.extend([0x1A, 0, 1, 0]); // no beep
    p
}
pub fn set_ieco(number: u8, on: bool) -> Vec<u8> { frame(CONTROL, &ieco_payload(number, on)) }

/// Full state: a set command resends every setting, so fields the app does not show are kept too.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub power: bool, pub target: f64, pub mode: u8, pub fan: u8, pub room: Option<f64>, pub turbo: bool,
    swing: u8, sleep: bool, fahrenheit: bool, follow_me: bool, eco: bool, purifier: bool,
    aux_heat: bool, aux_only: bool, humidity: u8, freeze: bool,
}
impl State {
    /// `p` starts at the 0xC0 reply ID.
    pub fn parse(p: &[u8]) -> Res<State> {
        if p.len() < 17 { return Err("Incomplete status from the air conditioner.".into()); }
        let half = if p[2] & 0x10 != 0 { 0.5 } else { 0.0 };
        let alt = p[13] & 0x1F;
        let fahrenheit = p[10] & 4 != 0;
        let room = (p[11] != 0xFF).then(|| {
            let (t, dec) = ((p[11] as f64 - 50.0) / 2.0, (p[15] & 0xF) as f64 / 10.0);
            let sign = if t >= 0.0 { 1.0 } else { -1.0 };
            if !fahrenheit && dec > 0.0 { t.trunc() + sign * dec }
            else if dec >= 0.5 { t.trunc() + sign * 0.5 } else { t }
        });
        Ok(State {
            power: p[1] & 1 != 0,
            target: if alt != 0 { alt as f64 + 12.0 } else { (p[2] & 0xF) as f64 + 16.0 } + half,
            mode: p[2] >> 5, fan: p[3] & 0x7F, room, swing: p[7] & 0xF,
            turbo: p[8] & 0x20 != 0 || p[10] & 2 != 0, aux_only: p[8] & 0x40 != 0, follow_me: p[8] & 0x80 != 0,
            eco: p[9] & 0x10 != 0, purifier: p[9] & 0x20 != 0, aux_heat: p[9] & 8 != 0,
            sleep: p[10] & 1 != 0, fahrenheit,
            humidity: p.get(19).map_or(40, |b| b & 0x7F), freeze: p.get(21).is_some_and(|b| b & 0x80 != 0),
        })
    }
    fn payload(&self) -> [u8; 24] {
        let f = |on: bool, bit: u8| if on { bit } else { 0 };
        let whole = self.target.trunc() as i32;
        let (t, alt) = if (17..=30).contains(&whole) { ((whole - 16) as u8 & 0xF, 0) } else { (0, (whole - 12) as u8 & 0x1F) };
        let mut p = [0u8; 24];
        p[0] = 0x40;
        p[1] = 0x02 | f(self.power, 1);
        p[2] = t | f(self.target.fract() > 0.0, 0x10) | (self.mode & 7) << 5;
        p[3] = self.fan;
        (p[4], p[5]) = (0x7F, 0x7F);
        p[7] = 0x30 | self.swing;
        p[8] = f(self.follow_me, 0x80) | f(self.turbo, 0x20);
        p[9] = f(self.eco, 0x80) | f(self.purifier, 0x20) | f(self.aux_heat, 8);
        p[10] = f(self.sleep, 1) | f(self.turbo, 2) | f(self.fahrenheit, 4);
        p[18] = alt;
        p[19] = self.humidity & 0x7F;
        p[21] = f(self.freeze, 0x80);
        p[22] = f(self.aux_only, 8);
        p
    }
    pub fn set_command(&self) -> Vec<u8> { frame(CONTROL, &self.payload()) }
}

/// Checks the frame and returns it from the reply ID on. This unit sometimes sends an inner CRC of 0,
/// so only the frame checksum is used (the outer packet already carries a SHA-256).
pub fn open_frame(f: &[u8]) -> Res<&[u8]> {
    let n = f.len();
    if n < 13 || f[0] != 0xAA || f[2] != 0xAC || checksum(&f[1..n - 1]) != f[n - 1] {
        return Err("Invalid reply frame.".into());
    }
    Ok(&f[10..n - 1])
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Energy { pub watts: f64, pub run: f64, pub total: f64 }

/// Binary values in steps of 0.1 W and 0.01 kWh (checked against measured power on this unit).
pub fn parse_energy(p: &[u8]) -> Option<Energy> {
    if p.len() < 19 || p[3] & 0xF != 4 { return None; }
    let n = |r: std::ops::Range<usize>| p[r].iter().fold(0u32, |a, b| a << 8 | *b as u32) as f64;
    let e = Energy { watts: n(16..19) / 10.0, run: n(12..16) / 100.0, total: n(4..8) / 100.0 };
    (e.total > 0.0).then_some(e)
}
/// (iECO number, is on)
pub fn parse_ieco(p: &[u8]) -> Option<(u8, bool)> {
    let mut rest = p.get(2..)?;
    while rest.len() >= 4 {
        let size = rest[3] as usize;
        let value = rest.get(4..4 + size)?;
        if rest[..2] == [0xE3, 0] && size >= 2 { return Some((value[0], value[1] != 0)); }
        rest = &rest[4 + size..];
    }
    None
}

#[cfg(test)]
mod tests {
    //! Reference values come from msmart-ng and from the real unit.
    use super::*;
    fn h(s: &str) -> Vec<u8> { hex::decode(s).unwrap() }

    #[test]
    fn commands_match_reference() {
        let q = |p: &[u8]| hex::encode(frame_id(QUERY, p, 1));
        assert_eq!(q(&GET_STATE), "aa21ac00000000000003418100ff03ff0002000000000000000000000000030169fe");
        assert_eq!(q(&GET_ENERGY), "aa20ac000000000000034121014400000000000000000000000000000000013653");
        assert_eq!(q(&GET_IECO), "aa10ac00000000000003b101e30001703b");
        assert_eq!(hex::encode(frame_id(CONTROL, &ieco_payload(1, true), 1)),
            "aa22ac00000000000002b002e3000d000101000000000000000000001a000100012f41");
        let mut s = State { power: true, target: 26.5, mode: 2, fan: 102, swing: 12, sleep: true, ..Default::default() };
        assert_eq!(hex::encode(frame_id(CONTROL, &s.payload(), 1)),
            "aa24ac0000000000000240035a667f7f003c000001000000000000000000000000000116d9");
        s = State { power: false, target: 16.0, sleep: false, turbo: true, ..s };
        assert_eq!(hex::encode(frame_id(CONTROL, &s.payload(), 1)),
            "aa24ac00000000000002400240667f7f003c20000200000000000000040000000000017372");
    }
    #[test]
    fn packets_match_reference() {
        let v2 = v2_encode_at(0x112233445566, b"hello frame", [1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(hex::encode(&v2), "5a5a01114800200000000000010203040506070866554433221100000000000000000000000000002a873bce9fb8d70552a9e6de9ee18b0a390ff529e9dd17405f8320759c5090d1");
        assert_eq!(v2_decode(&v2).unwrap(), b"hello frame");
        let key: [u8; 32] = std::array::from_fn(|i| i as u8);
        assert_eq!(hex::encode(v3_encode_pad(&key, 5, b"payload-of-19-bytes", [0; 16])),
            "8370003e20b627bf6e55426dc2b9394088027f723067d927fc191bb4a832f69a9b277efe8f4843d03d783ad2838ae9a3faa1ed260f52dd2bd25e5d8aab04dff79e5cebfc4a92");
        assert_eq!(udpid(&0x112233445566u64.to_le_bytes()[..6]), "e31a63501976a76b9b34df8517265e78");
    }
    #[test]
    fn real_replies() {
        let f = h("aa28ac00000000000803c0014b667f7f0000000000696c0f000800000000000000040000000007bdfd");
        let s = State::parse(open_frame(&f).unwrap()).unwrap();
        assert_eq!((s.power, s.target, s.mode, s.fan, s.room, s.swing, s.humidity), (true, 27.0, 2, 102, Some(27.8), 0, 0));
        let f = h("aa25ac00000000000803c12101440000b64e000000000000002c0006d600000000000008db0e");
        assert_eq!(parse_energy(open_frame(&f).unwrap()), Some(Energy { watts: 175.0, run: 0.44, total: 466.7 }));
        let f = h("aa32ac00000000000803b1074200000101e300000208016700000100480000016409000001000a00000100390000010000eedb");
        assert_eq!(parse_ieco(open_frame(&f).unwrap()), Some((8, true)));
        let mut bad = f.clone(); bad[12] ^= 1;
        assert!(open_frame(&bad).is_err());
    }
    #[test]
    fn split_and_joined_v3_packets() {
        let key = [7u8; 32];
        let mut enc = v3_encode(&key, 1, b"abc");
        enc[5] = enc[5] & 0xF0 | 0x3;
        let mut buf = vec![0xFF];
        buf.extend(&enc[..10]);
        assert!(v3_take(&mut buf).is_none());
        buf.extend(&enc[10..]);
        buf.extend(&enc);
        assert_eq!(v3_take(&mut buf).unwrap(), enc);
        assert_eq!(v3_take(&mut buf).unwrap(), enc);
        assert!(buf.is_empty() && v3_decode(Some(&key), &enc).is_err()); // changing the header breaks the hash
    }
}
