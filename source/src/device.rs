//! Finds, connects to and controls the air conditioner.
use crate::proto::{self, Energy, State};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    io::{ErrorKind, Read, Write},
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, UdpSocket},
    path::Path,
    thread::sleep,
    time::{Duration, Instant},
};

type Res<T> = Result<T, String>;

#[derive(Clone, Serialize, Deserialize)]
pub struct Config { pub ip: String, pub port: u16, pub id: u64, pub token: String, pub key: String }
impl Config {
    pub fn load(path: &Path) -> Res<Config> {
        let text = std::fs::read_to_string(path).map_err(|_| "No air conditioner has been connected yet.")?;
        serde_json::from_str(&text).map_err(|_| "config.json is damaged. Delete it and sign in again.".into())
    }
    pub fn save(&self, path: &Path) -> Res<()> {
        crate::energy::write_atomic(path, &serde_json::to_string_pretty(self).unwrap())
            .map_err(|e| format!("Could not save config.json: {e}"))
    }
}

#[derive(Default, Deserialize)]
pub struct Change { pub power: Option<bool>, pub target: Option<f64>, pub mode: Option<u8>, pub fan: Option<u8>, pub ieco: Option<bool>, pub turbo: Option<bool> }

#[derive(Clone, Default)]
pub struct Reading { pub state: State, pub energy: Option<Energy>, pub ieco: Option<bool> }

pub struct Device { cfg: Config, stream: TcpStream, buf: Vec<u8>, key: [u8; 32], packet: u16, ieco_number: u8 }

impl Device {
    pub fn open(cfg: &Config) -> Res<Device> {
        let ip: IpAddr = cfg.ip.parse().map_err(|_| "The address in config.json is not valid.")?;
        let token = hex::decode(&cfg.token).map_err(|_| "The key in config.json is not valid.")?;
        let key: [u8; 32] = hex::decode(&cfg.key).ok().and_then(|k| k.try_into().ok()).ok_or("The key in config.json is not valid.")?;
        let stream = TcpStream::connect_timeout(&SocketAddr::new(ip, cfg.port), Duration::from_secs(4))
            .map_err(|_| "Could not connect to the air conditioner.")?;
        stream.set_write_timeout(Some(Duration::from_secs(3))).ok();
        stream.set_nodelay(true).ok();
        let mut d = Device { cfg: cfg.clone(), stream, buf: vec![], key: [0; 32], packet: 0, ieco_number: 1 };
        d.write(&proto::v3_handshake(0, &token))?;
        d.packet = 1;
        let reply = d.packet_before(Instant::now() + Duration::from_secs(4))?.ok_or("The air conditioner is not responding.")?;
        d.key = proto::local_key(&key, &proto::v3_decode(None, &reply)?)?;
        sleep(Duration::from_secs(1)); // the unit needs a short pause after the handshake
        Ok(d)
    }
    fn write(&mut self, data: &[u8]) -> Res<()> {
        self.stream.write_all(data).map_err(|_| "Lost connection to the air conditioner.".into())
    }
    fn packet_before(&mut self, end: Instant) -> Res<Option<Vec<u8>>> {
        let mut chunk = [0; 2048];
        loop {
            if let Some(p) = proto::v3_take(&mut self.buf) { return Ok(Some(p)); }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() { return Ok(None); }
            self.stream.set_read_timeout(Some(left)).ok();
            match self.stream.read(&mut chunk) {
                Ok(0) => return Err("The air conditioner closed the connection.".into()),
                Ok(n) => self.buf.extend(&chunk[..n]),
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => return Ok(None),
                Err(_) => return Err("Lost connection to the air conditioner.".into()),
            }
        }
    }
    /// Sends a command and waits for a reply accepted by `pick`, skipping unsolicited messages.
    fn ask<T>(&mut self, frame: Vec<u8>, pick: impl Fn(&[u8]) -> Option<T>) -> Res<Option<T>> {
        for _ in 0..3 {
            let p = proto::v3_encode(&self.key, self.packet, &proto::v2_encode(self.cfg.id, &frame));
            self.packet = (self.packet + 1) & 0xFFF;
            self.write(&p)?;
            let end = Instant::now() + Duration::from_secs(2);
            while let Some(p) = self.packet_before(end)? {
                let f = proto::v2_decode(&proto::v3_decode(Some(&self.key), &p)?)?;
                if let Some(v) = proto::open_frame(&f).ok().and_then(&pick) { return Ok(Some(v)); }
            }
        }
        Ok(None)
    }
    pub fn read(&mut self) -> Res<Reading> {
        let state = self.ask(proto::get_state(), |p| (p[0] == 0xC0).then(|| State::parse(p).ok())?)?
            .ok_or("The air conditioner is not responding.")?;
        let energy = self.ask(proto::get_energy(), |p| (p[0] == 0xC1).then(|| proto::parse_energy(p)))?.flatten();
        let ieco = self.ask(proto::get_ieco(), |p| (p[0] == 0xB1).then(|| proto::parse_ieco(p)))?.flatten();
        if let Some((n, _)) = ieco { self.ieco_number = n; }
        Ok(Reading { state, energy, ieco: ieco.map(|i| i.1) })
    }
    fn set_eco(&mut self, on: bool) -> Res<()> {
        self.ask(proto::set_ieco(self.ieco_number, on), |p| (p[0] == 0xB0).then_some(()))?
            .ok_or("The air conditioner did not accept the ECO command.".into())
    }
    /// Reads the real state first, so the command does not overwrite other settings.
    pub fn change(&mut self, c: &Change) -> Res<Reading> {
        let before = self.read()?;
        let mut s = before.state.clone();
        if let Some(v) = c.power { s.power = v; }
        if let Some(v) = c.target { s.target = ((v * 2.0).round() / 2.0).clamp(16.0, 30.0); }
        if let Some(v) = c.mode.filter(|m| matches!(m, 1 | 2 | 3 | 5)) { s.mode = v; }
        if let Some(v) = c.fan.filter(|f| matches!(f, 20 | 40 | 60 | 80 | 100 | 102)) { s.fan = v; }
        if let Some(v) = c.turbo { s.turbo = v; }
        let eco = c.ieco.filter(|_| before.ieco.is_some());
        // ECO goes off before the other settings change, and on after them
        if eco == Some(false) { self.set_eco(false)?; }
        if s != before.state {
            self.ask(s.set_command(), |p| (p[0] == 0xC0).then_some(()))?.ok_or("The air conditioner did not accept the command.")?;
        }
        if eco == Some(true) { self.set_eco(true)?; }
        sleep(Duration::from_millis(500));
        self.read()
    }
}

/// Connects using the config; if the router changed the address, finds the unit again by ID.
pub fn connect(path: &Path) -> Res<Device> {
    let mut cfg = Config::load(path)?;
    let first = match Device::open(&cfg) { Ok(d) => return Ok(d), Err(e) => e };
    match discover().into_iter().find(|f| f.id == cfg.id && f.ip.to_string() != cfg.ip) {
        Some(f) => {
            cfg.ip = f.ip.to_string();
            let d = Device::open(&cfg)?;
            cfg.save(path)?;
            Ok(d)
        }
        None => Err(first),
    }
}

pub struct Found { pub ip: Ipv4Addr, pub port: u16, pub id: u64 }

fn parse_reply(data: &[u8], ip: Ipv4Addr) -> Option<Found> {
    // V3 replies only (0x8370)
    let d = data.strip_prefix(&[0x83, 0x70]).filter(|_| data.len() > 100).map(|_| &data[8..data.len() - 16])?;
    let info = proto::ecb_decrypt(d.get(40..d.len() - 16)?).ok()?;
    let name = info.get(41..41 + *info.get(40)? as usize)?;
    std::str::from_utf8(name).ok()?.split('_').nth(1).filter(|t| t.eq_ignore_ascii_case("ac"))?;
    let mut id = [0; 8];
    id[..6].copy_from_slice(d.get(20..26)?);
    Some(Found { ip, port: u16::from_le_bytes([info[4], info[5]]), id: u64::from_le_bytes(id) })
}

/// Probes every network adapter, since Windows may broadcast through a virtual one.
pub fn discover() -> Vec<Found> {
    let msg = hex::decode(proto::DISCOVERY).unwrap();
    let socks: Vec<_> = if_addrs::get_if_addrs().unwrap_or_default().into_iter().filter_map(|i| match i.addr {
        if_addrs::IfAddr::V4(a) if !a.ip.is_loopback() => {
            let s = UdpSocket::bind((a.ip, 0)).ok()?;
            s.set_broadcast(true).ok()?;
            s.set_nonblocking(true).ok()?;
            Some((s, a.broadcast))
        }
        _ => None,
    }).collect();
    let (mut found, mut buf) = (HashMap::new(), [0; 2048]);
    for _ in 0..3 {
        for (s, broadcast) in &socks {
            for target in [Some(Ipv4Addr::BROADCAST), *broadcast].into_iter().flatten() {
                for port in [6445, 20086] { s.send_to(&msg, (target, port)).ok(); }
            }
        }
        let end = Instant::now() + Duration::from_secs(1);
        while Instant::now() < end {
            for (s, _) in &socks {
                while let Ok((n, from)) = s.recv_from(&mut buf) {
                    if let IpAddr::V4(ip) = from.ip() {
                        if let Some(f) = parse_reply(&buf[..n], ip) { found.insert(f.id, f); }
                    }
                }
            }
            sleep(Duration::from_millis(20));
        }
    }
    found.into_values().collect()
}
