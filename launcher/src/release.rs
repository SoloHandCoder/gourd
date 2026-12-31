//! Looks up releases on GitHub and downloads their files.
use anyhow::{Context, Result, anyhow, bail, ensure};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use ureq::tls::{RootCerts, TlsConfig};

pub const REPOSITORY: &str = "SoloHandCoder/gourd";
/// Points the launcher at another server, for tests.
pub const BASE_VARIABLE: &str = "GOURD_RELEASES_URL";
pub const CHECKSUMS: &str = "SHA256SUMS";
const MAX_DOWNLOAD: u64 = 300 << 20;
/// Applies to what the server downloads from Mojang.
pub const EULA: &str = "https://aka.ms/MinecraftEULA";
/// Release notes longer than this are only linked.
const SHORT_NOTES: usize = 1200;

#[derive(Clone, Debug, Deserialize)]
pub struct Asset {
    pub name: String,
    pub size: u64,
    #[serde(rename = "browser_download_url")]
    pub url: String,
    /// `sha256:` and the sum, which GitHub makes itself.
    #[serde(default)]
    pub digest: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Release {
    pub version: Version,
    pub notes: String,
    pub page: String,
    pub assets: Vec<Asset>,
}

impl Release {
    pub fn asset(&self, name: &str) -> Option<&Asset> {
        self.assets.iter().find(|a| a.name == name)
    }
    /// The notes, if they are short enough to be shown.
    pub fn short_notes(&self) -> Option<&str> {
        let notes = self.notes.trim();
        (!notes.is_empty() && notes.len() <= SHORT_NOTES).then_some(notes)
    }
}

/// `windows-x64`, `linux-x64`, `macos-arm64` or `macos-x64`
pub fn system() -> String {
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => other,
    };
    format!("{}-{arch}", std::env::consts::OS)
}
pub fn server_asset() -> String {
    format!("gourd-server-{}.tar.gz", system())
}
/// Windows gets the bare program. Elsewhere an archive is needed to keep it executable.
pub fn launcher_asset() -> String {
    format!("gourd-launcher-{}{}", system(), if cfg!(windows) { ".exe" } else { ".tar.gz" })
}

/// Where releases come from.
#[derive(Clone)]
pub struct Source {
    base: String,
    agent: ureq::Agent,
}

impl Source {
    /// GitHub, unless `base` or the environment names another address.
    pub fn new(base: Option<String>) -> Self {
        let base = base
            .or_else(|| std::env::var(BASE_VARIABLE).ok().filter(|b| !b.is_empty()))
            .unwrap_or_else(|| format!("https://api.github.com/repos/{REPOSITORY}"));
        let tls = TlsConfig::builder().root_certs(RootCerts::PlatformVerifier).build();
        let agent = ureq::Agent::config_builder()
            .https_only(base.starts_with("https:"))
            .tls_config(tls)
            .user_agent(concat!("gourd-launcher/", env!("CARGO_PKG_VERSION")))
            .timeout_connect(Some(Duration::from_secs(5)))
            .timeout_per_read(Some(Duration::from_secs(20)))
            .http_status_as_error(false)
            .build()
            .new_agent();
        Self { base: base.trim_end_matches('/').to_owned(), agent }
    }

    /// The same for another repository of the same owner.
    pub fn of(&self, repository: &str) -> Self {
        // a stand-in for tests has a folder for each
        let owner = self.base.strip_suffix("/gourd").unwrap_or(&self.base);
        Self { base: format!("{owner}/{repository}"), agent: self.agent.clone() }
    }

    /// The newest published release. Gives up after a few seconds.
    pub fn latest(&self) -> Result<Release> {
        #[derive(Deserialize)]
        struct Answer {
            tag_name: String,
            #[serde(default)]
            body: Option<String>,
            #[serde(default)]
            html_url: String,
            assets: Vec<Asset>,
        }
        let request = self.agent.get(format!("{}/releases/latest", self.base)).header("Accept", "application/vnd.github+json");
        let mut answer = request.config().timeout_global(Some(Duration::from_secs(8))).build().call().map_err(unreachable)?;
        match answer.status().as_u16() {
            200 => {}
            404 => bail!("There is no published version to download yet."),
            403 | 429 => bail!("The download page got too many requests from your network. Try again in an hour."),
            code => bail!("The download page has a problem right now (error {code})."),
        }
        let a: Answer = answer.body_mut().with_config().limit(4 << 20).read_json().context("The download page sent something unexpected.")?;
        let version = a.tag_name.strip_prefix('v').unwrap_or(&a.tag_name);
        let version =
            Version::parse(version).map_err(|_| anyhow!("The newest release has a version this launcher doesn't understand: {}", a.tag_name))?;
        Ok(Release { version, notes: a.body.unwrap_or_default().replace('\r', ""), page: a.html_url, assets: a.assets })
    }

    /// Downloads a file, checks its size and returns its SHA-256.
    pub fn download(&self, asset: &Asset, to: &mut impl Write, cancel: &AtomicBool, progress: &dyn Fn(f32)) -> Result<String> {
        ensure!(asset.size <= MAX_DOWNLOAD, "{} is far too big ({}). It was not downloaded.", asset.name, megabytes(asset.size));
        let answer = self.agent.get(&asset.url).call().map_err(unreachable)?;
        ensure!(answer.status() == 200, "{} can't be downloaded right now (error {}).", asset.name, answer.status().as_u16());
        // one byte more than expected is enough to notice a wrong size
        let mut body = answer.into_body().into_reader().take(asset.size + 1);
        let (mut hash, mut done, mut buffer) = (Sha256::new(), 0, vec![0; 64 << 10]);
        loop {
            ensure!(!cancel.load(Ordering::Relaxed), "The download was cancelled.");
            let n = body.read(&mut buffer).map_err(|e| anyhow!("The download broke off. ({e})"))?;
            if n == 0 {
                break;
            }
            hash.update(&buffer[..n]);
            to.write_all(&buffer[..n]).context("The download can't be saved. Is the disk full?")?;
            done += n as u64;
            progress(done as f32 / asset.size as f32);
        }
        ensure!(done >= asset.size, "The download broke off after {} of {}.", megabytes(done), megabytes(asset.size));
        ensure!(done == asset.size, "{} is bigger than announced. It was not used.", asset.name);
        Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
    }

    /// The published SHA-256 sums of a release.
    pub fn checksums(&self, release: &Release) -> Result<Checksums> {
        let asset = release.asset(CHECKSUMS).with_context(|| format!("Version {} has no checksums, so it can't be verified.", release.version))?;
        ensure!(asset.size < 64 << 10, "The checksums of version {} are damaged.", release.version);
        let mut text = vec![];
        self.download(asset, &mut text, &AtomicBool::new(false), &|_| {})?;
        Ok(Checksums(String::from_utf8_lossy(&text).into_owned()))
    }
}

/// A file as `sha256sum` writes it.
pub struct Checksums(String);

impl Checksums {
    pub fn check(&self, name: &str, hash: &str) -> Result<()> {
        let expected = self.0.lines().find_map(|l| l.split_once(' ').filter(|(_, n)| n.trim_start_matches([' ', '*']) == name));
        let (expected, _) = expected.with_context(|| format!("There is no checksum for {name}, so it can't be verified."))?;
        ensure!(expected.eq_ignore_ascii_case(hash), "The download is damaged: {name} doesn't match its checksum. It was not installed.");
        Ok(())
    }
}

fn unreachable(e: ureq::Error) -> anyhow::Error {
    anyhow!("The download page can't be reached. Are you connected to the internet? ({e})")
}

pub fn megabytes(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1e6)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksums_are_found_by_exact_name() {
        let sums = Checksums("AA11  gourd.tar.gz\nbb22 *other.tar.gz\n".into());
        assert!(sums.check("gourd.tar.gz", "aa11").is_ok());
        assert!(sums.check("other.tar.gz", "bb22").is_ok());
        assert!(sums.check("other.tar.gz", "aa11").is_err());
        assert!(sums.check("tar.gz", "aa11").is_err());
    }
}
