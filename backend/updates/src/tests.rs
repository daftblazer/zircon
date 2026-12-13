use std::io::Read;

use super::*;

struct Signer {
    kp: minisign::KeyPair,
}

impl Signer {
    fn new() -> Self {
        Signer {
            kp: minisign::KeyPair::generate_unencrypted_keypair().unwrap(),
        }
    }

    fn key(&self) -> Key {
        Key::parse(&self.kp.pk.to_box().unwrap().into_string()).unwrap()
    }

    /// Writes `out` as a package of `payload`, signed by this signer called `name`.
    fn pack(&self, out: &Path, name: &str, h: (&str, &str, &str, &str, &[&str]), payload: &[u8]) {
        let (kind, id, version, arch, requires) = h;
        let header = Header {
            kind: kind.into(),
            id: id.into(),
            version: version.into(),
            arch: arch.into(),
            signer: name.into(),
            requires: requires.iter().map(|r| r.to_string()).collect(),
            payload_size: 0,
        };
        let sign = |file: &Path| {
            minisign::sign(
                Some(&self.kp.pk),
                &self.kp.sk,
                std::fs::File::open(file).map_err(|e| e.to_string())?,
                Some("test"),
                None,
            )
            .map(|s| s.into_string())
            .map_err(|e| e.to_string())
        };
        let mut r = payload;
        pack::write(
            out,
            &header,
            &mut r,
            payload.len() as u64,
            &self.key(),
            &sign,
        )
        .unwrap();
    }
}

fn host() -> &'static str {
    zircon_launch::ids::host_arch()
}

/// The payload of a theme package: a folder in a tar.
fn theme_tar(id: &str, version: &str) -> Vec<u8> {
    let src = tempfile::tempdir().unwrap();
    let top = src.path().join("top");
    std::fs::create_dir_all(top.join("files")).unwrap();
    std::fs::write(top.join("theme.toml"), format!("version = \"{version}\"\n")).unwrap();
    std::fs::write(top.join("files/Home.qml"), b"qml").unwrap();
    std::os::unix::fs::symlink("Home.qml", top.join("files/link.qml")).unwrap();
    let mut b = tar::Builder::new(Vec::new());
    b.follow_symlinks(false);
    b.append_dir_all(format!("{id}-{version}"), &top).unwrap();
    b.into_inner().unwrap()
}

/// `<root>/updates/` holding one theme package per `(id, version, requires)`.
fn medium(root: &Path, s: &Signer, name: &str, themes: &[(&str, &str, Option<&str>)]) {
    let dir = root.join(REPO_DIR);
    std::fs::create_dir_all(&dir).unwrap();
    for (id, version, needs) in themes {
        let requires: Vec<String> = needs.iter().map(|r| format!("theme:{r}")).collect();
        let requires: Vec<&str> = requires.iter().map(String::as_str).collect();
        s.pack(
            &dir.join(format!("theme-{id}-{version}.hpkg")),
            name,
            ("theme", id, version, "any", &requires),
            &theme_tar(id, version),
        );
    }
}

fn open_all(root: &Path) -> Vec<Package> {
    let (packs, bad) = pack::scan(root);
    assert!(bad.is_empty(), "{bad:?}");
    packs
}

/// A package of no real content, for what only its header decides.
fn simple(
    dir: &Path,
    s: &Signer,
    kind: &str,
    id: &str,
    v: &str,
    arch: &str,
    req: &[&str],
) -> Package {
    std::fs::create_dir_all(dir).unwrap();
    let file = dir.join(format!("{kind}-{id}-{v}-{arch}.hpkg"));
    s.pack(&file, "Owner", (kind, id, v, arch, req), b"x");
    Package::open(&file).unwrap()
}

#[test]
fn a_package_reads_back_what_was_written() {
    let t = tempfile::tempdir().unwrap();
    let s = Signer::new();
    medium(t.path(), &s, "Owner", &[("night", "4.0.2", None)]);
    let packs = open_all(t.path());
    assert_eq!(packs.len(), 1);
    let p = &packs[0];
    assert_eq!(
        (p.kind.as_str(), p.id.as_str(), p.version.as_str()),
        ("theme", "night", "4.0.2")
    );
    assert_eq!(p.signer, "Owner");
    assert_eq!(p.key, s.key());
    assert_eq!(p.key.id().len(), 16);
    p.verify().unwrap();
    // The payload is the tar, and nothing else.
    let mut payload = Vec::new();
    p.payload().unwrap().read_to_end(&mut payload).unwrap();
    assert_eq!(payload, theme_tar("night", "4.0.2"));
    assert_eq!(p.payload_len(), payload.len() as u64);
}

#[test]
fn trust_is_asked_once_per_key_and_a_changed_key_blocks() {
    let t = tempfile::tempdir().unwrap();
    let (owner, stranger) = (Signer::new(), Signer::new());
    medium(
        &t.path().join("a"),
        &owner,
        "Owner",
        &[("night", "4.0.2", None)],
    );
    let p = &open_all(&t.path().join("a"))[0];
    let mut store = TrustStore::default();
    assert_eq!(
        store.status(&p.signer, &p.key),
        Trust::Unknown,
        "an unknown key"
    );
    store.trust("Owner", &p.key);
    store.save(t.path()).unwrap();
    let store = TrustStore::load(t.path());
    assert_eq!(store.status(&p.signer, &p.key), Trust::Trusted);
    // The same key under another name is still that key.
    assert_eq!(store.status("Renamed", &p.key), Trust::Trusted);
    // Someone else's package calling itself "Owner".
    medium(
        &t.path().join("b"),
        &stranger,
        "Owner",
        &[("night", "4.0.9", None)],
    );
    let q = &open_all(&t.path().join("b"))[0];
    assert_eq!(store.status(&q.signer, &q.key), Trust::Changed);
    // ... and a stranger under a name nobody knows is just unknown.
    assert_eq!(store.status("Someone else", &q.key), Trust::Unknown);
}

#[test]
fn a_tampered_payload_or_header_or_key_is_refused() {
    let t = tempfile::tempdir().unwrap();
    let s = Signer::new();
    let root = t.path().join("m");
    medium(&root, &s, "Owner", &[("night", "4.0.2", None)]);
    let file = root.join(REPO_DIR).join("theme-night-4.0.2.hpkg");
    let original = std::fs::read(&file).unwrap();
    let data = t.path().join("data");

    // One payload byte changed (same size).
    let mut bytes = original.clone();
    let at = bytes.len() - 600;
    bytes[at] ^= 1;
    std::fs::write(&file, &bytes).unwrap();
    let p = Package::open(&file).unwrap();
    let err = p.verify().unwrap_err();
    assert!(
        err.contains("signature") || err.contains("tampered"),
        "{err}"
    );
    assert!(install(&p, &data).is_err());
    assert!(!data.join("themes/night/4.0.2").exists());

    // The header edited after signing: still a package that reads, but not a signed one.
    let text = String::from_utf8_lossy(&original[..400]).replace("4.0.2", "4.0.9");
    let mut bytes = original.clone();
    bytes[..400].copy_from_slice(text.as_bytes());
    std::fs::write(&file, &bytes).unwrap();
    let p = Package::open(&file).unwrap();
    assert_eq!(p.version, "4.0.9");
    assert!(p.verify().unwrap_err().contains("signature"));

    // Another signer's key put in, to look like a known one: the signature isn't theirs.
    let other = Signer::new();
    let mut bytes = original.clone();
    let me = s.key().base64;
    let them = other.key().base64;
    let pos = bytes
        .windows(me.len())
        .position(|w| w == me.as_bytes())
        .unwrap();
    bytes[pos..pos + me.len()].copy_from_slice(them.as_bytes());
    std::fs::write(&file, &bytes).unwrap();
    let p = Package::open(&file).unwrap();
    assert_eq!(p.key, other.key());
    assert!(p.verify().is_err());

    // Cut short, or with a tail added: not a package at all.
    std::fs::write(&file, &original[..original.len() - 10]).unwrap();
    assert!(Package::open(&file).is_err());
    let mut longer = original.clone();
    longer.extend_from_slice(b"junk");
    std::fs::write(&file, &longer).unwrap();
    assert!(Package::open(&file).is_err());
    std::fs::write(&file, b"PK\x03\x04 a zip, not a package").unwrap();
    assert!(Package::open(&file).is_err());
}

#[test]
fn scanning_lists_packages_and_reports_the_unreadable() {
    let t = tempfile::tempdir().unwrap();
    let s = Signer::new();
    medium(
        t.path(),
        &s,
        "Owner",
        &[("night", "4.0.2", None), ("dusk", "11.0.1", Some("night"))],
    );
    let dir = t.path().join(REPO_DIR);
    std::fs::write(dir.join("broken.hpkg"), b"nope").unwrap();
    std::fs::write(dir.join("._hidden.hpkg"), b"mac junk").unwrap();
    std::fs::write(dir.join("readme.txt"), b"hello").unwrap();
    let (packs, bad) = pack::scan(t.path());
    let ids: Vec<_> = packs.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, ["dusk", "night"]);
    assert_eq!(bad.len(), 1);
    assert!(bad[0].contains("broken.hpkg"), "{bad:?}");
    assert!(has_packs(t.path()));
    // Deleting a file removes the package: there is no index to keep in step.
    std::fs::remove_file(dir.join("theme-dusk-11.0.1.hpkg")).unwrap();
    assert_eq!(pack::scan(t.path()).0.len(), 1);
}

#[test]
fn plans_updates_and_new_things_never_downgrades() {
    let t = tempfile::tempdir().unwrap();
    let s = Signer::new();
    let d = t.path();
    let packages = vec![
        simple(d, &s, "theme", "night", "4.0.5", host(), &[]),
        simple(d, &s, "theme", "night", "4.0.7", host(), &[]),
        simple(d, &s, "theme", "dawn", "3.0.1", host(), &[]),
        simple(
            d,
            &s,
            "theme",
            "dusk",
            "12.0.1",
            host(),
            &["theme:night>=4.0.6"],
        ),
        simple(d, &s, "theme", "dusk", "13.0.1", "riscv64", &[]),
        simple(
            d,
            &s,
            "theme",
            "midnight",
            "1.0.0",
            "any",
            &["theme:nothing"],
        ),
        simple(d, &s, "shell", "zircon", "1.0.0", host(), &[]),
    ];
    let mut have = Installed::default();
    have.add("theme", "night", "4.0.6");
    have.add("theme", "dawn", "3.0.2");
    let p = plan(&packages, &have, host());
    let ids = |v: &[Planned]| -> Vec<String> {
        v.iter()
            .map(|c| format!("{} {}", c.package.id, c.package.version))
            .collect()
    };
    // The newest of each wins; the older 4.0.5 file beside it is simply not chosen.
    assert_eq!(ids(&p.updates), ["night 4.0.7"]);
    assert_eq!(p.updates[0].from.as_deref(), Some("4.0.6"));
    assert_eq!(ids(&p.new), ["dusk 12.0.1"]);
    // dawn 3.0.1 is older than what's installed: never a downgrade, not even listed.
    let skipped: Vec<_> = p
        .skipped
        .iter()
        .map(|(p, why)| format!("{}: {why}", p.id))
        .collect();
    assert_eq!(
        skipped,
        [
            "zircon: shell packages can't be installed from media yet",
            "midnight: needs theme nothing"
        ]
    );

    // Dusk without the newer night it needs (the user said no to it).
    let mut only_dusk = p.new.clone();
    let dropped = drop_unmet(&mut only_dusk, &Installed::default());
    assert!(only_dusk.is_empty());
    assert_eq!(dropped[0].1, "needs theme night 4.0.6+");
}

#[test]
fn older_than_installed_is_skipped_and_the_same_version_too() {
    let t = tempfile::tempdir().unwrap();
    let s = Signer::new();
    let packages = vec![
        simple(t.path(), &s, "theme", "night", "1.0.0", "any", &[]),
        simple(t.path(), &s, "theme", "dawn", "2.0.0", "any", &[]),
    ];
    let mut have = Installed::default();
    have.add("theme", "night", "1.0.1");
    have.add("theme", "dawn", "2.0.0");
    assert!(plan(&packages, &have, host()).is_empty());
}

#[test]
fn installs_unproven_and_finds_it() {
    let t = tempfile::tempdir().unwrap();
    let s = Signer::new();
    let root = t.path().join("m");
    medium(
        &root,
        &s,
        "Owner",
        &[("night", "4.0.2", None), ("dusk", "11.0.5", Some("night"))],
    );
    let packs = open_all(&root);
    let data = t.path().join("data");
    let p = plan(&packs, &Installed::scan(&data), host());
    assert_eq!(p.new.len(), 2);
    for c in &p.new {
        let dir = install(&c.package, &data).unwrap();
        assert!(marks::is_unproven(&dir));
        assert!(dir.join("files/link.qml").is_symlink(), "links stay links");
    }
    let dusk = data.join("themes/dusk/11.0.5");
    assert!(dusk.join("theme.toml").is_file());
    // Installed now: nothing more to do.
    assert!(plan(&packs, &Installed::scan(&data), host()).is_empty());
    // A failed new version is as good as gone, and not offered again.
    marks::mark_failed(&dusk);
    assert!(marks::is_failed(&dusk));
    assert!(plan(&packs, &Installed::scan(&data), host()).is_empty());
}

#[test]
fn a_package_whose_contents_disagree_with_its_header_is_refused() {
    let t = tempfile::tempdir().unwrap();
    let s = Signer::new();
    let file = t.path().join("p.hpkg");
    // Signed correctly, but the folder inside is another version.
    s.pack(
        &file,
        "Owner",
        ("theme", "night", "4.0.9", "any", &[]),
        &theme_tar("night", "4.0.2"),
    );
    let p = Package::open(&file).unwrap();
    p.verify().unwrap();
    let err = install(&p, &t.path().join("data")).unwrap_err();
    assert!(err.contains("doesn't match its header"), "{err}");
}

#[test]
fn requirements_parse() {
    assert_eq!(
        Requirement::parse("theme:night>=4.0.1"),
        Some(Requirement {
            kind: "theme".into(),
            id: "night".into(),
            min: Some("4.0.1".into())
        })
    );
    assert!(Requirement::parse("theme:night").is_some());
    assert!(Requirement::parse("thing:x").is_none());
    assert!(Requirement::parse("theme:Bad Id").is_none());
}

/// A medium holding one system package (an OCI archive) signed by `s`.
fn system_medium(root: &Path, s: &Signer, version: &str) {
    let dir = root.join(REPO_DIR);
    std::fs::create_dir_all(&dir).unwrap();
    let oci = match host() {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        a => a,
    };
    let image = dir.join("image.tmp");
    system::tests::oci_archive(&image, "zircon", version, oci);
    let bytes = std::fs::read(&image).unwrap();
    std::fs::remove_file(&image).unwrap();
    s.pack(
        &dir.join(format!("zircon-{version}.hpkg")),
        "Zircon",
        ("system", "zircon", version, host(), &[]),
        &bytes,
    );
}

fn current(v: &str) -> system::SystemInfo {
    system::SystemInfo {
        id: "zircon".into(),
        version: v.into(),
    }
}

#[test]
fn a_system_image_is_checked_on_roots_own_copy_against_the_images_keys() {
    let t = tempfile::tempdir().unwrap();
    let (project, stranger) = (Signer::new(), Signer::new());
    let medium = t.path().join("drive");
    system_medium(&medium, &project, "2026.12.1");
    let packs = open_all(&medium);

    // An image locked to other keys: refused, even though the drive's own key signed it.
    use system::Choice;
    assert_eq!(
        system::choose(&packs, &current("2026.11.6"), host(), &[stranger.key()]),
        Choice::Untrusted
    );
    assert!(
        matches!(
            system::choose(&packs, &current("2026.11.6"), host(), &[]),
            Choice::Update(p) if p.version == "2026.12.1"
        ),
        "an image without keys isn't locked to a signer"
    );
    let keys = [stranger.key(), project.key()];
    let Choice::Update(p) = system::choose(&packs, &current("2026.11.6"), host(), &keys) else {
        panic!("an update expected")
    };
    let p = p.clone();
    assert_eq!(
        system::choose(&packs, &current("2026.12.1"), host(), &keys),
        Choice::Nothing,
        "never the same version"
    );
    assert_eq!(
        system::choose(&packs, &current("2027.1.1"), host(), &keys),
        Choice::Nothing,
        "never a downgrade"
    );

    let work = t.path().join("work");
    let mut seen: Vec<system::Fetch> = Vec::new();
    let copy = system::fetch_with(&p, &work, &mut |f| seen.push(f)).unwrap();
    assert!(copy.starts_with(&work));
    assert_eq!(system::image_info(&copy).unwrap().version, "2026.12.1");
    std::fs::remove_file(&copy).unwrap();
    // Copying reports rising bytes up to the whole file, then the check of the image's labels.
    let copied: Vec<(u64, u64)> = seen
        .iter()
        .filter_map(|f| match f {
            system::Fetch::Copying { done, total } => Some((*done, *total)),
            system::Fetch::Checking => None,
        })
        .collect();
    assert!(copied.len() > 1, "progress arrives in chunks: {copied:?}");
    assert!(copied.windows(2).all(|w| w[0].0 < w[1].0));
    assert!(copied.iter().all(|(_, t)| *t == copied[0].1));
    assert_eq!(copied.last().map(|(d, t)| d == t), Some(true));
    assert_eq!(seen.last(), Some(&system::Fetch::Checking));

    // Changed on the drive after signing: refused, and no copy is left behind.
    let mut bytes = std::fs::read(&p.file).unwrap();
    let mid = bytes.len() / 2;
    bytes[mid] ^= 0xff;
    std::fs::write(&p.file, &bytes).unwrap();
    assert!(system::fetch(&p, &work).is_err());
    let left = std::fs::read_dir(&work).unwrap().flatten().count();
    assert_eq!(left, 0, "a refused update leaves no copy behind");
}

#[test]
fn only_newer_system_versions_for_this_cpu_and_system() {
    let t = tempfile::tempdir().unwrap();
    let s = Signer::new();
    let d = t.path();
    let packages = vec![
        simple(d, &s, "system", "zircon", "2026.11.1", host(), &[]),
        simple(d, &s, "system", "zircon", "2026.12.1", host(), &[]),
        simple(d, &s, "system", "zircon", "2027.1.1", "riscv64", &[]),
        simple(d, &s, "system", "someone-elses", "2099.1.1", host(), &[]),
    ];
    let keys = [s.key()];
    let pick = |v: &str| match system::choose(&packages, &current(v), host(), &keys) {
        system::Choice::Update(p) => Some(p.version.clone()),
        _ => None,
    };
    assert_eq!(pick("2026.11.6").as_deref(), Some("2026.12.1"));
    assert_eq!(pick("2026.12.1"), None);
}

#[test]
fn system_packages_are_only_updates_of_the_running_appliance() {
    let t = tempfile::tempdir().unwrap();
    let s = Signer::new();
    system_medium(&t.path().join("d"), &s, "2026.12.1");
    let packs = open_all(&t.path().join("d"));
    // A desktop (no system installed): skipped.
    let plan_desktop = plan(&packs, &Installed::default(), host());
    assert!(plan_desktop.is_empty());
    assert_eq!(plan_desktop.skipped.len(), 1);
    // The appliance running an older version: an update.
    let mut appliance = Installed::default();
    appliance.add("system", "zircon", "2026.11.6");
    let plan_appliance = plan(&packs, &appliance, host());
    assert_eq!(plan_appliance.updates.len(), 1);
    assert_eq!(plan_appliance.updates[0].from.as_deref(), Some("2026.11.6"));
}

mod network;

/// bootc ignores a switch to the path the running system came from, so each version's copy has
/// its own name (the second update on a console did nothing before this).
#[test]
fn each_system_version_gets_its_own_copy_name() {
    assert_eq!(
        system::copy_name("2026.12.12.2216"),
        "system-2026.12.12.2216.ociarchive"
    );
    assert_ne!(
        system::copy_name("2026.12.1"),
        system::copy_name("2026.12.2")
    );
    assert_eq!(system::copy_name("../x y"), "system-.._x_y.ociarchive");
}
