//! Gets the access key with the owner's SmartHome account. The password is never stored.
use crate::{device::{discover, Config, Device}, proto::{md5, sha256, udpid}};
use aes::cipher::{block_padding::Pkcs7, BlockEncryptMut, KeyIvInit};
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use std::{path::Path, time::Duration};

type Res<T> = Result<T, String>;
const APP_ID: &str = "1010";
const LOGIN_KEY: &str = "ac21b9f9cbfe4ca5a88562ef25e2b768";
const PROXY: &str = "/mas/v5/app/proxy";

fn login_password(login_id: &str, pw: &str) -> String {
    hex::encode(sha256(format!("{login_id}{}{LOGIN_KEY}", hex::encode(sha256(pw.as_bytes()))).as_bytes()))
}
fn iam_password(login_id: &str, pw: &str) -> String {
    let twice = hex::encode(md5(hex::encode(md5(pw.as_bytes())).as_bytes()));
    hex::encode(sha256(format!("{login_id}{twice}{LOGIN_KEY}").as_bytes()))
}
fn sign(body: &str, random: &str) -> String {
    let mut m = Hmac::<sha2::Sha256>::new_from_slice(b"PROD_VnoClJI9aikS8dyy").unwrap();
    m.update(format!("meicloud{body}{random}").as_bytes());
    hex::encode(m.finalize().into_bytes())
}
fn encrypt_account(account: &str) -> String {
    let h = hex::encode(sha256(LOGIN_KEY.as_bytes()));
    let (k, iv) = (h[..16].as_bytes(), h[16..32].as_bytes());
    hex::encode(cbc::Encryptor::<aes::Aes128>::new(k.into(), iv.into()).encrypt_padded_vec_mut::<Pkcs7>(account.as_bytes()))
}
/// Midea returns a full URL. Only https on Midea's own domains is accepted, as the password goes there.
fn trusted_base(url: &str) -> Option<String> {
    let (host, path) = url.strip_prefix("https://")?.split_once('/').unwrap_or((url.strip_prefix("https://")?, ""));
    let ok = host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
        && ["appsmb.com", "smartmidea.net", "midea.com"].iter().any(|d| host == *d || host.ends_with(&format!(".{d}")));
    let path = format!("/{}", path.split('?').next().unwrap_or("").trim_end_matches('/'));
    let path = path.strip_suffix(PROXY).unwrap_or(&path).trim_end_matches('/');
    ok.then(|| format!("https://{host}{path}"))
}
fn random_hex() -> String { hex::encode(rand::random::<[u8; 16]>()) }

struct Cloud { base: String, device_id: String, access: String, agent: ureq::Agent }
struct ApiError { code: i64, text: String }

impl Cloud {
    fn new() -> Cloud {
        Cloud {
            base: "https://mp-prod.appsmb.com".into(), device_id: hex::encode(rand::random::<[u8; 8]>()), access: String::new(),
            agent: ureq::AgentBuilder::new().timeout(Duration::from_secs(12)).redirects(0).build(),
        }
    }
    fn stamp() -> String { chrono::Utc::now().format("%Y%m%d%H%M%S").to_string() }
    fn body(&self, extra: Value) -> Value {
        let mut b = json!({"appId": APP_ID, "src": APP_ID, "format": 2, "clientType": 1, "language": "en_US",
            "deviceId": self.device_id, "stamp": Self::stamp(), "reqId": random_hex()});
        b.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        b
    }
    fn call(&self, endpoint: &str, body: Value) -> Result<Value, ApiError> {
        let (text, random) = (body.to_string(), random_hex());
        let net = |_| ApiError { code: -1, text: "Could not reach the Midea server. Check your connection and try again.".into() };
        let reply: Value = self.agent.post(&format!("{}{PROXY}?alias={endpoint}", self.base))
            .set("Content-Type", "application/json").set("secretVersion", "1")
            .set("sign", &sign(&text, &random)).set("random", &random).set("accessToken", &self.access)
            .send_string(&text).map_err(|_| net(()))?.into_json().map_err(|_| net(()))?;
        let code = match &reply["code"] { Value::String(s) => s.parse().unwrap_or(-1), v => v.as_i64().unwrap_or(-1) };
        if code == 0 { Ok(reply["data"].clone()) }
        else { Err(ApiError { code, text: format!("Midea returned error {code}: {}", reply["msg"].as_str().unwrap_or("")) }) }
    }
    fn login(&mut self, account: &str, pw: &str) -> Result<(), ApiError> {
        let route = self.body(json!({"platformId": "1", "clientType": 8, "clientSrc": 8, "userType": "0", "userName": encrypt_account(account)}));
        if let Some(base) = self.call("/v1/unitcenter/router/user/name", route).ok()
            .and_then(|r| trusted_base(r["masUrl"].as_str()?)) { self.base = base; }
        let bad = || ApiError { code: -1, text: "Midea sent an unexpected reply.".into() };
        let r = self.call("/v1/user/login/id/get", self.body(json!({"loginAccount": account})))?;
        let id = r["loginId"].as_str().ok_or_else(bad)?;
        let r = self.call("/mj/user/login", json!({
            "data": {"platform": 2, "deviceId": self.device_id},
            "iotData": {"appId": APP_ID, "src": APP_ID, "clientType": 1, "loginAccount": account,
                "iampwd": iam_password(id, pw), "password": login_password(id, pw),
                "pushToken": format!("{}{}", random_hex(), random_hex()), "stamp": Self::stamp(), "reqId": random_hex()}}))?;
        self.access = r["mdata"]["accessToken"].as_str().ok_or_else(bad)?.into();
        Ok(())
    }
    fn token(&self, udp: &str, id: u64) -> Result<Option<(String, String)>, ApiError> {
        let r = self.call("/v1/iot/secure/getToken", self.body(json!({"udpid": udp, "applianceCodes": id.to_string()})))?;
        Ok(r["tokenlist"].as_array().into_iter().flatten().find(|t| t["udpId"] == udp)
            .and_then(|t| Some((t["token"].as_str()?.into(), t["key"].as_str()?.into()))))
    }
}

pub fn pair(account: &str, pw: &str, config: &Path) -> Res<Device> {
    let devices = discover();
    if devices.is_empty() { return Err("No air conditioner found on your network.".into()); }
    let mut cloud = Cloud::new();
    cloud.login(account, pw).map_err(|e| match e.code {
        3101 => "Wrong SmartHome password. This is not your Google password.".into(),
        3102 => "Wrong SmartHome email or password.".into(),
        _ => e.text,
    })?;
    let mut last = "Could not get an access key.".to_string();
    for d in devices {
        for bytes in [d.id.to_le_bytes()[..6].to_vec(), d.id.to_be_bytes()[2..].to_vec()] {
            match cloud.token(&udpid(&bytes), d.id) {
                Ok(Some((token, key))) => {
                    let cfg = Config { ip: d.ip.to_string(), port: d.port, id: d.id, token, key };
                    match Device::open(&cfg) { Ok(dev) => { cfg.save(config)?; return Ok(dev) } Err(e) => last = e }
                }
                Ok(None) => {}
                Err(e) if e.code == 3201 => last = "This account has no air conditioner. Add it in the SmartHome app first.".into(),
                Err(e) => last = e.text,
            }
        }
    }
    Err(last)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn match_reference() {
        assert_eq!(login_password("lid", "Secret1"), "b3d1289f3feb795c82dc2ef6951d60dd1412398ad865dfad2bb7d09c2afcb453");
        assert_eq!(iam_password("lid", "Secret1"), "9ffccbe6d6c91e759c042a9f93c1593b629a6dec39fd54fff91ded09bc08395d");
        assert_eq!(sign("{\"a\":1}", "abcd"), "2e479647d6684a61774b1c153be33d8b6f904c953fda2ae8ff5dead10536f053");
        assert_eq!(encrypt_account("test@example.com"), "c2ee722244749ff1f1eb32c691ab2828870d7c63bed7efef787289c24e12915a");
    }
    #[test]
    fn only_midea_hosts() {
        assert_eq!(trusted_base("https://mp-eu-prod.appsmb.com/mas/v5/app/proxy?alias=").unwrap(), "https://mp-eu-prod.appsmb.com");
        assert_eq!(trusted_base("https://mp-prod.appsmb.com").unwrap(), "https://mp-prod.appsmb.com");
        for bad in ["http://x.appsmb.com/", "https://appsmb.com.evil.io/", "https://a@evil.io/.appsmb.com", "https://evilappsmb.com"] {
            assert!(trusted_base(bad).is_none(), "{bad}");
        }
    }
    /// Manual: calls the real server with an unknown email and must get 3102.
    #[test]
    #[ignore]
    fn live_login_is_understood() {
        assert_eq!(Cloud::new().login("test@example.com", "x").err().unwrap().code, 3102);
    }
}
