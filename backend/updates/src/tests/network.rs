//! Update packages over HTTP: the listing, picking, resuming, refusing.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use super::*;
use crate::net;

/// A small HTTP server on 127.0.0.1 for the files it's given; honours `Range`, and can cut a
/// body short once (`cut`: a file name and how many bytes of it to send before hanging up).
struct Server {
    base: String,
    files: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    cut: Arc<Mutex<Option<(String, usize)>>>,
    ranges: Arc<Mutex<Vec<String>>>,
}

impl Server {
    fn start() -> Server {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let s = Server {
            base: format!("http://{}/updates", l.local_addr().unwrap()),
            files: Default::default(),
            cut: Default::default(),
            ranges: Default::default(),
        };
        let (files, cut, ranges) = (s.files.clone(), s.cut.clone(), s.ranges.clone());
        std::thread::spawn(move || {
            for conn in l.incoming().flatten() {
                let (files, cut, ranges) = (files.clone(), cut.clone(), ranges.clone());
                std::thread::spawn(move || answer(conn, &files, &cut, &ranges));
            }
        });
        s
    }

    fn put(&self, name: &str, bytes: Vec<u8>) {
        self.files.lock().unwrap().insert(name.into(), bytes);
    }
}

fn answer(
    conn: std::net::TcpStream,
    files: &Mutex<HashMap<String, Vec<u8>>>,
    cut: &Mutex<Option<(String, usize)>>,
    ranges: &Mutex<Vec<String>>,
) {
    let mut r = BufReader::new(conn.try_clone().unwrap());
    let mut line = String::new();
    r.read_line(&mut line).unwrap();
    let path = line.split_whitespace().nth(1).unwrap_or("/");
    let name = path.rsplit('/').next().unwrap().to_string();
    let mut from = 0usize;
    loop {
        let mut h = String::new();
        r.read_line(&mut h).unwrap();
        if h.trim().is_empty() {
            break;
        }
        if let Some(v) = h.to_ascii_lowercase().strip_prefix("range: bytes=") {
            ranges.lock().unwrap().push(v.trim().to_string());
            from = v.trim().trim_end_matches('-').parse().unwrap();
        }
    }
    let mut w = conn;
    let Some(body) = files.lock().unwrap().get(&name).cloned() else {
        let _ = w.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
        return;
    };
    let rest = &body[from.min(body.len())..];
    let head = if from > 0 {
        format!(
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {from}-{}/{}\r\n",
            body.len() - 1,
            body.len()
        )
    } else {
        "HTTP/1.1 200 OK\r\n".to_string()
    };
    let _ = write!(
        w,
        "{head}Content-Length: {}\r\nConnection: close\r\n\r\n",
        rest.len()
    );
    let mut send = rest;
    let mut c = cut.lock().unwrap();
    if let Some((_, n)) = c.clone().filter(|(f, _)| *f == name) {
        send = &rest[..n.min(rest.len())];
        *c = None;
    }
    let _ = w.write_all(send);
}

/// A signed system package in `dir`: its file name and bytes.
fn system_pkg(dir: &Path, s: &Signer, version: &str, size: usize) -> (String, Vec<u8>) {
    let file = format!("system-zircon-{version}-{}.hpkg", host());
    s.pack(
        &dir.join(&file),
        "Project",
        ("system", "zircon", version, host(), &[]),
        &vec![5u8; size],
    );
    let bytes = std::fs::read(dir.join(&file)).unwrap();
    (file, bytes)
}

/// Puts `dir`'s packages and their listing on the server.
fn serve(srv: &Server, dir: &Path) {
    net::write_index(dir).unwrap();
    for f in std::fs::read_dir(dir).unwrap().flatten() {
        srv.put(
            f.file_name().to_str().unwrap(),
            std::fs::read(f.path()).unwrap(),
        );
    }
}

fn running() -> Installed {
    let mut i = Installed::default();
    i.add("system", "zircon", "2026.11.1");
    i
}

fn run(srv: &Server, cache: &Path) -> Result<net::Fetched, String> {
    net::fetch(&srv.base, &running(), host(), cache, &mut |_| {})
}

fn dirs() -> (tempfile::TempDir, tempfile::TempDir, Signer) {
    (
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        Signer::new(),
    )
}

#[test]
fn an_address_is_a_plain_http_folder() {
    assert_eq!(
        net::parse_source("\n https://u.example.org/zircon/ \nignored").unwrap(),
        "https://u.example.org/zircon"
    );
    for bad in [
        "",
        "ftp://x/y",
        "u.example.org",
        "https://",
        "https://user:pw@host/x",
        "https://host/a b",
        "https://host/x?y=1",
    ] {
        assert!(net::parse_source(bad).is_err(), "{bad}");
    }
}

#[test]
fn only_newer_versions_of_installed_things_are_picked() {
    let t = tempfile::tempdir().unwrap();
    let s = Signer::new();
    system_pkg(t.path(), &s, "2026.10.1", 10);
    system_pkg(t.path(), &s, "2026.12.1", 10);
    system_pkg(t.path(), &s, "2026.12.2", 10);
    simple(t.path(), &s, "theme", "newthing", "1", host(), &[]);
    let (p, _) = pack::scan_dir(t.path());
    let got = net::select(&net::Index::of(&p), &running(), host());
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].version, "2026.12.2");
}

#[test]
fn a_package_is_fetched_verified_and_kept() {
    let (t, cache, s) = dirs();
    let (file, bytes) = system_pkg(t.path(), &s, "2026.12.1", 300_000);
    let srv = Server::start();
    serve(&srv, t.path());
    let got = run(&srv, cache.path()).unwrap();
    assert_eq!(got.ready, vec![file.clone()]);
    let dir = cache.path().join("updates");
    assert_eq!(std::fs::read(dir.join(&file)).unwrap(), bytes);
    assert!(!dir.join(format!("{file}.part")).exists());
    // The cache is a medium: the console reads it like a drive.
    assert_eq!(open_all(cache.path()).len(), 1);
}

#[test]
fn a_tampered_package_is_refused_and_leaves_nothing() {
    let (t, cache, s) = dirs();
    let (file, mut bytes) = system_pkg(t.path(), &s, "2026.12.1", 300_000);
    let srv = Server::start();
    serve(&srv, t.path());
    let mid = bytes.len() / 2;
    bytes[mid] ^= 0xff;
    srv.put(&file, bytes);
    let got = run(&srv, cache.path()).unwrap();
    assert!(got.ready.is_empty());
    assert_eq!(got.refused.len(), 1, "{got:?}");
    let left: Vec<_> = std::fs::read_dir(cache.path().join("updates"))
        .unwrap()
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn a_package_that_isnt_what_the_listing_says_is_refused() {
    let (t, cache, s) = dirs();
    let (file, _) = system_pkg(t.path(), &s, "2026.12.1", 1000);
    let srv = Server::start();
    serve(&srv, t.path());
    // A validly signed package of the same size but another version under the listed name.
    let other = tempfile::tempdir().unwrap();
    let (_, other_ver) = system_pkg(other.path(), &s, "2026.12.9", 1000);
    srv.put(&file, other_ver);
    let got = run(&srv, cache.path()).unwrap();
    assert_eq!(got.refused.len(), 1, "{got:?}");
}

#[test]
fn a_broken_transfer_resumes_where_it_stopped() {
    let (t, cache, s) = dirs();
    let (file, bytes) = system_pkg(t.path(), &s, "2026.12.1", 500_000);
    let srv = Server::start();
    serve(&srv, t.path());
    *srv.cut.lock().unwrap() = Some((file.clone(), 200_000));
    let got = run(&srv, cache.path()).unwrap();
    assert!(got.ready.is_empty());
    assert_eq!(got.interrupted.len(), 1, "{got:?}");
    let dir = cache.path().join("updates");
    // The half is not a package anyone reads.
    assert!(!dir.join(&file).exists());
    assert!(pack::scan_dir(&dir).0.is_empty());
    let part = dir.join(format!("{file}.part"));
    assert_eq!(std::fs::metadata(&part).unwrap().len(), 200_000);
    let got = run(&srv, cache.path()).unwrap();
    assert_eq!(got.ready, vec![file.clone()]);
    assert_eq!(*srv.ranges.lock().unwrap(), vec!["200000-".to_string()]);
    assert_eq!(std::fs::read(dir.join(&file)).unwrap(), bytes);
}

#[test]
fn a_server_that_isnt_there_is_an_error_not_a_crash() {
    let cache = tempfile::tempdir().unwrap();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/updates", l.local_addr().unwrap());
    drop(l);
    let e = net::fetch(&base, &running(), host(), cache.path(), &mut |_| {}).unwrap_err();
    assert!(e.contains("can't reach"), "{e}");
    let srv = Server::start(); // up, but no listing
    assert!(run(&srv, cache.path()).unwrap_err().contains("404"));
}

#[test]
fn older_files_in_the_cache_are_cleared() {
    let (t, cache, s) = dirs();
    system_pkg(t.path(), &s, "2026.12.1", 1000);
    let srv = Server::start();
    serve(&srv, t.path());
    let dir = cache.path().join("updates");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("system-zircon-2026.11.9-x.hpkg"), b"old").unwrap();
    std::fs::write(dir.join("stray.part"), b"x").unwrap();
    run(&srv, cache.path()).unwrap();
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
}
