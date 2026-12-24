//! Gets the official server from Mojang.
use anyhow::{Context, Result, bail, ensure};
use sha1::{Digest, Sha1};
use std::io::Read;
use std::time::Duration;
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
        jar.len() == self.size && Sha1::digest(jar).iter().map(|b| format!("{b:02x}")).collect::<String>() == self.sha1
    }

    /// Goes on where it stopped if the connection breaks. Tells how many percent are there.
    pub fn download(&self, tell: &dyn Fn(u32)) -> Result<Vec<u8>> {
        let mut jar = vec![];
        let mut result = Ok(());
        // the system's certificates come first, some networks add their own; bare containers have none at all
        for (i, roots) in [RootCerts::PlatformVerifier, RootCerts::WebPki, RootCerts::PlatformVerifier, RootCerts::WebPki].into_iter().enumerate() {
            std::thread::sleep(Duration::from_millis(500) * i as u32);
            result = self.attempt(&self.agent(roots), &mut jar, tell);
            if result.is_ok() {
                return Ok(jar);
            }
        }
        result.map(|_| jar)
    }

    fn agent(&self, roots: RootCerts) -> ureq::Agent {
        let config = ureq::Agent::config_builder()
            .https_only(self.manifest.starts_with("https:"))
            .tls_config(TlsConfig::builder().root_certs(roots).build())
            .user_agent("Gourd")
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_per_read(Some(Duration::from_secs(20)));
        config.build().new_agent()
    }

    fn attempt(&self, agent: &ureq::Agent, jar: &mut Vec<u8>, tell: &dyn Fn(u32)) -> Result<()> {
        let json = |url: &str| -> Result<serde_json::Value> {
            let mut answer = agent.get(url).call().with_context(|| host(url))?;
            Ok(serde_json::from_slice(&answer.body_mut().with_config().limit(16 << 20).read_to_vec()?)?)
        };
        let all = json(self.manifest)?;
        let version = all["versions"].as_array().and_then(|v| v.iter().find(|v| v["id"] == self.version));
        let version = json(version.and_then(|v| v["url"].as_str()).with_context(|| format!("Mojang doesn't list version {}", self.version))?)?;
        let file = &version["downloads"]["server"];
        ensure!(file["sha1"] == self.sha1, "Mojang offers another file for {} than expected", self.version);
        let url = file["url"].as_str().context("Mojang doesn't say where the server is")?;

        let answer = agent.get(url).header("Range", format!("bytes={}-", jar.len())).call().with_context(|| host(url))?;
        if answer.status() != 206 {
            jar.clear();
        }
        let mut body = answer.into_body().into_reader();
        let mut buffer = vec![0; 64 << 10];
        while jar.len() < self.size {
            let n = body.read(&mut buffer).context("the download broke off")?;
            ensure!(n > 0, "the download broke off");
            jar.extend(&buffer[..n]);
            tell((jar.len() * 100 / self.size).min(100) as u32);
        }
        if !self.check(jar) {
            jar.clear();
            bail!("the download is damaged");
        }
        Ok(())
    }
}

fn host(url: &str) -> String {
    format!("{} can't be reached", url.split('/').nth(2).unwrap_or(url))
}
