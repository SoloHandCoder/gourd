//! Gets files from Mojang, first of all the official server.
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use sha1::{Digest, Sha1};
use std::io::Read;
use std::time::Duration;
pub use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig};

/// The parts of the data by name.
pub(crate) type Parts = Vec<(&'static str, Vec<u8>)>;

/// The one official file that is accepted, where it is looked up, and what is made of it.
pub(crate) struct Wanted<'a> {
    pub manifest: &'a str,
    pub version: &'a str,
    pub sha1: &'a str,
    pub size: usize,
    pub prepare: fn(&[u8]) -> Result<Parts>,
}
pub(crate) const SERVER: Wanted = Wanted {
    manifest: "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json",
    version: crate::VERSION,
    sha1: "20079a472e74225dc17f924ae69eb7710b372f58",
    size: 64_187_408,
    prepare: crate::prepare::prepare,
};
/// The same file for people, who may have to fetch it by hand.
pub(crate) const PAGE: &str = "https://piston-data.mojang.com/v1/objects/20079a472e74225dc17f924ae69eb7710b372f58/server.jar";

impl Wanted<'_> {
    pub fn check(&self, jar: &[u8]) -> bool {
        is_whole(jar, self.sha1, self.size)
    }

    /// Tells how many percent are there.
    pub fn download(&self, tell: &dyn Fn(u32)) -> Result<Vec<u8>> {
        let mut jar = vec![];
        persist(self.manifest.starts_with("https:"), |agent| {
            let all = json(agent, self.manifest)?;
            let version = all["versions"].as_array().and_then(|v| v.iter().find(|v| v["id"] == self.version));
            let url = version.and_then(|v| v["url"].as_str()).with_context(|| format!("Mojang doesn't list version {}", self.version))?;
            let version = json(agent, url)?;
            let file = &version["downloads"]["server"];
            ensure!(file["sha1"] == self.sha1, "Mojang offers another file for {} than expected", self.version);
            let url = file["url"].as_str().context("Mojang doesn't say where the server is")?;
            fetch(agent, url, self.sha1, self.size, &mut jar, &|n| {
                tell((n * 100 / self.size).min(100) as u32);
                Ok(())
            })
        })?;
        Ok(jar)
    }
}

/// Tries it a few times, with pauses. Give [`fetch`] the same buffer again, and it goes on where the connection broke.
pub fn persist<T>(https: bool, mut attempt: impl FnMut(&Agent) -> Result<T>) -> Result<T> {
    // the system's certificates come first, some networks add their own; bare containers have none at all
    let mut tries = [RootCerts::PlatformVerifier, RootCerts::WebPki, RootCerts::PlatformVerifier, RootCerts::WebPki].into_iter().enumerate();
    loop {
        let (i, roots) = tries.next().context("no attempts left")?;
        std::thread::sleep(Duration::from_millis(500) * i as u32);
        let result = attempt(&agent(https, roots));
        if result.is_ok() || tries.len() == 0 {
            return result;
        }
    }
}

fn agent(https: bool, roots: RootCerts) -> Agent {
    let config = Agent::config_builder()
        .https_only(https)
        .tls_config(TlsConfig::builder().root_certs(roots).build())
        .user_agent("Gourd")
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_per_read(Some(Duration::from_secs(20)));
    config.build().new_agent()
}

pub fn json(agent: &Agent, url: &str) -> Result<Value> {
    let mut answer = agent.get(url).call().with_context(|| host(url))?;
    Ok(serde_json::from_slice(&answer.body_mut().with_config().limit(16 << 20).read_to_vec()?)?)
}

/// Adds what is missing in `have`, and tells how many bytes are there. An error from `tell` ends it.
pub fn fetch(agent: &Agent, url: &str, sha1: &str, size: usize, have: &mut Vec<u8>, tell: &dyn Fn(usize) -> Result<()>) -> Result<()> {
    if size > 0 {
        let answer = agent.get(url).header("Range", format!("bytes={}-", have.len())).call().with_context(|| host(url))?;
        if answer.status() != 206 {
            have.clear();
        }
        let mut body = answer.into_body().into_reader();
        let mut buffer = vec![0; 64 << 10];
        while have.len() < size {
            let n = body.read(&mut buffer).context("the download broke off")?;
            ensure!(n > 0, "the download broke off");
            have.extend(&buffer[..n]);
            tell(have.len())?;
        }
    }
    if !is_whole(have, sha1, size) {
        have.clear();
        bail!("the download is damaged");
    }
    Ok(())
}

fn is_whole(bytes: &[u8], sha1: &str, size: usize) -> bool {
    bytes.len() == size && Sha1::digest(bytes).iter().map(|b| format!("{b:02x}")).collect::<String>() == sha1
}
fn host(url: &str) -> String {
    format!("{} can't be reached", url.split('/').nth(2).unwrap_or(url))
}
