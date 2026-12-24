//! A release server on this computer, and programs to install from it.
#![allow(dead_code)] // every test file uses its own part of this
use gourd_launcher::install::Folder;
use gourd_launcher::release::{CHECKSUMS, Source, launcher_asset, server_asset};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use tempfile::TempDir;

pub const PROGRAM: &str = if cfg!(windows) { "gourd.exe" } else { "gourd" };
const LAUNCHER: &str = if cfg!(windows) { "gourd-launcher.exe" } else { "gourd-launcher" };

/// Compiles a stand-in. `name` is `server`, `launcher`, `picky`, `broken`, `offline`, `slow` or `old`, see fake.rs.
pub fn fake(name: &str, version: &str) -> Vec<u8> {
    static BUILT: Mutex<Option<HashMap<String, Vec<u8>>>> = Mutex::new(None);
    let mut built = BUILT.lock().unwrap_or_else(|e| e.into_inner());
    let key = format!("{name} {version}");
    let build = || {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join(PROGRAM);
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/common/fake.rs");
        let mut rustc = Command::new("rustc");
        rustc.args(["--edition=2024", "-Cstrip=symbols", "-o"]).arg(&out).arg(source).env("FAKE_NAME", name).env("FAKE_VERSION", version);
        assert!(rustc.status().unwrap().success());
        std::fs::read(out).unwrap()
    };
    built.get_or_insert_default().entry(key).or_insert_with(build).clone()
}

pub fn pack(name: &str, program: &[u8]) -> Vec<u8> {
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(vec![], flate2::Compression::fast()));
    let mut header = tar::Header::new_gnu();
    header.set_size(program.len() as u64);
    header.set_mode(0o755);
    tar.append_data(&mut header, name, program).unwrap();
    tar.into_inner().unwrap().finish().unwrap()
}

#[derive(Default)]
struct Served {
    /// Path to status and content.
    files: HashMap<String, (u16, Vec<u8>)>,
    /// Files whose transfer stops halfway.
    cut: Vec<String>,
}

pub struct Releases {
    pub url: String,
    served: Arc<Mutex<Served>>,
}

impl Releases {
    pub fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let served = Arc::new(Mutex::new(Served::default()));
        let s = served.clone();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let s = s.clone();
                std::thread::spawn(move || {
                    let mut lines = BufReader::new(stream.try_clone().unwrap()).lines().map_while(Result::ok);
                    let path = lines.next().and_then(|l| Some(l.split(' ').nth(1)?.to_owned())).unwrap_or_default();
                    lines.by_ref().find(|l| l.is_empty());
                    let s = s.lock().unwrap();
                    let (status, body) = s.files.get(&path).cloned().unwrap_or((404, vec![]));
                    let sent = if s.cut.contains(&path) { &body[..body.len() / 2] } else { &body[..] };
                    let _ = write!(stream, "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    let _ = stream.write_all(sent);
                });
            }
        });
        Self { url, served }
    }
    pub fn source(&self) -> Source {
        Source::new(Some(self.url.clone()))
    }

    /// Publishes a version with the given server and launcher.
    pub fn publish(&self, version: &str, server: &[u8], launcher: &[u8]) {
        let launcher = if cfg!(windows) { launcher.to_vec() } else { pack(LAUNCHER, launcher) };
        let files = [(server_asset(), pack(PROGRAM, server)), (launcher_asset(), launcher)];
        let sum = |data: &[u8]| Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect::<String>();
        let sums: String = files.iter().map(|(name, data)| format!("{}  {name}\n", sum(data))).collect();
        let mut assets = vec![];
        for (name, data) in files.into_iter().chain([(CHECKSUMS.to_owned(), sums.into_bytes())]) {
            let path = format!("/{version}/{name}");
            assets.push(serde_json::json!({ "name": name, "size": data.len(), "browser_download_url": format!("{}{path}", self.url) }));
            self.put(&path, 200, data);
        }
        let page = format!("https://example.com/v{version}");
        let release =
            serde_json::json!({ "tag_name": format!("v{version}"), "body": "- Faster\r\n- Fewer bugs", "html_url": page, "assets": assets });
        self.put("/releases/latest", 200, release.to_string().into_bytes());
    }
    /// Publishes stand-ins of this version.
    pub fn publish_fake(&self, version: &str) {
        self.publish(version, &fake("server", version), &fake("launcher", version));
    }

    pub fn put(&self, path: &str, status: u16, body: Vec<u8>) {
        self.served.lock().unwrap().files.insert(path.into(), (status, body));
    }
    /// Damages a file after its checksum was made.
    pub fn corrupt(&self, path: &str) {
        let mut s = self.served.lock().unwrap();
        let body = &mut s.files.get_mut(path).unwrap().1;
        let middle = body.len() / 2;
        body[middle] ^= 0xff;
    }
    pub fn cut(&self, path: &str) {
        self.served.lock().unwrap().cut.push(path.into());
    }
}

/// An empty folder with a launcher in it.
pub fn folder() -> (TempDir, Folder) {
    let dir = tempfile::Builder::new().prefix("Größe 日本 'a' ").tempdir().unwrap();
    let launcher = dir.path().join(LAUNCHER);
    std::fs::write(&launcher, "the old launcher").unwrap();
    let folder = Folder { path: dir.path().into(), launcher };
    (dir, folder)
}

/// Everything in a folder, with sizes.
pub fn listing(dir: &Path) -> Vec<(PathBuf, u64)> {
    let mut all = vec![];
    let mut open = vec![dir.to_owned()];
    while let Some(d) = open.pop() {
        for e in std::fs::read_dir(d).unwrap().flatten() {
            let m = e.metadata().unwrap();
            if m.is_dir() {
                open.push(e.path());
            }
            all.push((e.path(), if m.is_dir() { 0 } else { m.len() }));
        }
    }
    all.sort();
    all
}
