//! Installing plugins from a stand-in for GitHub.
mod common;
use common::{Releases, folder, listing};
use gourd_launcher::plugins::{OFFERS, Offer, config_file, list};
use gourd_launcher::settings::Settings;
use sha2::{Digest, Sha256};

fn publish(r: &Releases, o: &Offer, version: &str, content: &[u8], digest: bool) {
    let path = format!("/{}/{version}/{}", o.repository, o.file);
    let sum: String = Sha256::digest(content).iter().map(|b| format!("{b:02x}")).collect();
    let digest = digest.then(|| format!("sha256:{sum}"));
    let asset = serde_json::json!({ "name": o.file, "size": content.len(), "browser_download_url": format!("{}{path}", r.url), "digest": digest });
    let release = serde_json::json!({ "tag_name": format!("v{version}"), "assets": [asset] });
    r.put(&path, 200, content.to_vec());
    r.put(&format!("/{}/releases/latest", o.repository), 200, release.to_string().into_bytes());
}

#[test]
fn one_click_installs() {
    let r = Releases::new();
    let (_dir, folder) = folder();
    let plugins = folder.path.join("plugins");
    std::fs::write(folder.path.join("gourd.toml"), "motd = \"mine\" # keep\n").unwrap();
    for o in &OFFERS {
        assert!(o.latest(&r.source()).unwrap_err().to_string().contains("no published version"));
        publish(&r, o, "0.1.0", format!("first {}", o.name).as_bytes(), true);
        let found = o.latest(&r.source()).unwrap();
        o.install(&found, &folder.path, &plugins, &r.source(), &|_| {}).unwrap();
        assert_eq!(std::fs::read(plugins.join(o.file)).unwrap(), format!("first {}", o.name).as_bytes());
    }
    // what every plugin asks for in its instructions
    let toml = std::fs::read_to_string(folder.path.join("gourd.toml")).unwrap();
    let wanted = r#"motd = "mine" # keep

[plugins."Simple Voice Chat"]
listen = ["udp:24454"]

[plugins.ViaVersion]
translate = true

[plugins.Geyser]
listen = ["udp:19132", "tcp:19132"]
connect = ["client.discovery.minecraft-services.net:443", "authorization.franchise.minecraft-services.net:443"]
virtual_players = true
"#;
    assert_eq!(toml, wanted);
    Settings::load(&folder.path).unwrap();

    // an update, and a list that knows the difference
    let o = &OFFERS[0];
    let own = |known: &[_]| list(&plugins, known).into_iter().find(|p| p.file == o.file).unwrap();
    let first = own(&[]);
    assert_eq!((first.name(), first.is_older(&o.latest(&r.source()).unwrap())), (Some("Skript"), false));
    publish(&r, o, "0.2.0", b"second one", true);
    let newer = o.latest(&r.source()).unwrap();
    assert!(first.is_older(&newer));
    o.install(&newer, &folder.path, &plugins, &r.source(), &|_| {}).unwrap();
    assert!(!own(&[first]).is_older(&newer));
}

#[test]
fn a_bad_download_changes_nothing() {
    let r = Releases::new();
    let (_dir, folder) = folder();
    let (o, plugins) = (&OFFERS[1], folder.path.join("plugins"));
    std::fs::create_dir(&plugins).unwrap();
    std::fs::write(plugins.join(o.file), "the old one").unwrap();
    std::fs::write(folder.path.join("gourd.toml"), "").unwrap();
    let before = listing(&folder.path);
    let fails = |why: &str| {
        let e = o.install(&o.latest(&r.source()).unwrap(), &folder.path, &plugins, &r.source(), &|_| {}).unwrap_err();
        assert!(e.to_string().contains(why), "{e:#}");
        assert_eq!(listing(&folder.path), before);
        assert_eq!(std::fs::read_to_string(folder.path.join("gourd.toml")).unwrap(), "");
    };
    publish(&r, o, "1.0.0", b"some new plugin", true);
    r.corrupt(&format!("/{}/1.0.0/{}", o.repository, o.file));
    fails("doesn't match its checksum");
    publish(&r, o, "1.0.1", b"some new plugin", false);
    fails("no checksum");
    publish(&r, o, "1.0.2", b"some new plugin", true);
    r.cut(&format!("/{}/1.0.2/{}", o.repository, o.file));
    fails("broke off");
    // a settings file with a mistake isn't touched either
    publish(&r, o, "1.0.3", b"some new plugin", true);
    std::fs::write(folder.path.join("gourd.toml"), "x = [").unwrap();
    assert!(o.install(&o.latest(&r.source()).unwrap(), &folder.path, &plugins, &r.source(), &|_| {}).is_err());
    assert_eq!(std::fs::read(plugins.join(o.file)).unwrap(), b"the old one");
}

#[test]
fn folders_of_plugins_are_found_like_the_server_does() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(config_file(dir.path(), "Skript"), dir.path().join("Skript/config.toml"));
    std::fs::create_dir(dir.path().join("skript")).unwrap();
    assert!(config_file(dir.path(), "Skript").parent().unwrap().is_dir());
}
