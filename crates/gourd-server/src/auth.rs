//! Who is connecting: offline profiles and Mojang's account services.
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    pub name: String,
    pub uuid: Uuid,
    /// (name, value, signature), e.g. the skin.
    pub properties: Vec<(String, String, Option<String>)>,
}

/// The id vanilla gives players when online mode is off.
pub fn offline_profile(name: &str) -> Profile {
    // Java's UUID.nameUUIDFromBytes: plain MD5 with version 3 bits, no namespace
    Profile {
        name: name.into(),
        uuid: uuid::Builder::from_md5_bytes(md5(format!("OfflinePlayer:{name}").as_bytes())).into_uuid(),
        properties: vec![],
    }
}

pub fn valid_name(name: &str) -> bool {
    (1..=16).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn md5(data: &[u8]) -> [u8; 16] {
    use md5::{Digest, Md5};
    Md5::digest(data).into()
}

/// Time after which a failed look into the service directory is tried again.
const RETRY: Duration = Duration::from_secs(60);

/// Client for Mojang's web services. Calls block, so use them from `spawn_blocking`.
pub struct Mojang {
    agent: ureq::Agent,
    discovery_url: String,
    /// Service directory, kept once it was fetched.
    directory: Mutex<Directory>,
}
#[derive(Default)]
struct Directory {
    services: Option<Value>,
    /// When it could not be fetched. Everybody who logs in would wait for it otherwise, one after the other.
    failed: Option<Instant>,
}
impl Mojang {
    pub fn new(discovery_url: &str) -> Self {
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(10)))
            .http_status_as_error(false)
            .proxy(None)
            .user_agent("Gourd")
            .build();
        Self { agent: config.into(), discovery_url: discovery_url.into(), directory: Mutex::default() }
    }
    /// `None` when the service has no answer for the question (unknown player, invalid session).
    fn get(&self, url: &str, query: &[(&str, &str)]) -> Result<Option<Value>> {
        let request = self.agent.get(url).header("X-Client-Version", gourd_data::VERSION).query_pairs(query.iter().copied());
        let mut r = request.call().with_context(|| format!("GET {url}"))?;
        match r.status().as_u16() {
            200 => Ok(Some(serde_json::from_slice(&r.body_mut().with_config().limit(1 << 20).read_to_vec()?)?)),
            204 | 400 | 401 | 403 | 404 => Ok(None),
            code => anyhow::bail!("{url} answered with status {code}"),
        }
    }
    /// Address of a service, from the directory official servers use too.
    fn endpoint(&self, service: &str, name: &str, fallback: &str) -> String {
        let mut dir = self.directory.lock().unwrap();
        if dir.services.is_none() && dir.failed.is_none_or(|t| t.elapsed() > RETRY) {
            match self.get(&self.discovery_url, &[]) {
                Ok(d) => dir.services = d,
                Err(e) => tracing::warn!("service discovery failed: {e:#}"),
            }
            dir.failed = dir.services.is_none().then(Instant::now);
        }
        let found = dir.services.as_ref().and_then(|d| d["discovery"][service]["endpoints"][name]["uri"].as_str());
        found.unwrap_or(fallback).to_owned()
    }
    /// Asks whether a client authenticated for this key exchange. `Err` means the service is unavailable.
    pub fn has_joined(&self, name: &str, server_id: &str, ip: Option<IpAddr>) -> Result<Option<Profile>> {
        let url = self.endpoint("session", "verify", "https://sessionserver.mojang.com/session/minecraft/hasJoined");
        let ip = ip.map(|i| i.to_canonical().to_string());
        let mut query = vec![("username", name), ("serverId", server_id)];
        query.extend(ip.as_deref().map(|i| ("ip", i)));
        let Some(v) = self.get(&url, &query)? else { return Ok(None) };
        let Some(id) = v["id"].as_str() else { return Ok(None) };
        let text = |v: &Value| v.as_str().map(str::to_owned);
        let property = |p: &Value| Some((text(&p["name"])?, text(&p["value"])?, text(&p["signature"])));
        let properties: Vec<_> = v["properties"].as_array().into_iter().flatten().filter_map(property).collect();
        // these limits are the client's; exceeding them would disconnect everyone who sees the player
        ensure!(
            properties.len() <= 16
                && properties.iter().all(|(n, v, s)| n.len() <= 64 && v.len() <= 32767 && s.as_ref().is_none_or(|s| s.len() <= 1024)),
            "oversized profile"
        );
        Ok(Some(Profile { name: name.into(), uuid: Uuid::parse_str(id)?, properties }))
    }
    /// Looks up an account by name: its exact name and id.
    pub fn find_player(&self, name: &str) -> Result<Option<(String, Uuid)>> {
        ensure!(valid_name(name), "bad player name");
        let url = self.endpoint("profiles", "getByName", "https://api.mojang.com/users/profiles/minecraft/{name}").replace("{name}", name);
        let Some(v) = self.get(&url, &[])? else { return Ok(None) };
        let (Some(id), Some(name)) = (v["id"].as_str(), v["name"].as_str()) else { return Ok(None) };
        Ok(Some((name.to_owned(), Uuid::parse_str(id)?)))
    }
}

#[cfg(test)]
mod tests {
    /// With the services down, logins must not wait for the directory one after the other.
    #[test]
    fn broken_directory_is_asked_once() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let m = super::Mojang::new(&format!("http://{}", l.local_addr().unwrap()));
        let hangs_up = std::thread::spawn(move || drop(l.accept().unwrap()));
        assert_eq!(m.endpoint("session", "verify", "x"), "x");
        // nobody listens any more, but a second attempt would show in the time of the last failure
        hangs_up.join().unwrap();
        let first = m.directory.lock().unwrap().failed.unwrap();
        m.endpoint("session", "verify", "x");
        assert_eq!(m.directory.lock().unwrap().failed.unwrap(), first);
    }
    #[test]
    fn offline_uuid_matches_java() {
        assert_eq!(super::offline_profile("Notch").uuid.to_string(), "b50ad385-829d-3141-a216-7e7d7539ba7f");
    }
}
