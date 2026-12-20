//! Remote debugging (see "Debug mode" in docs/repository-format.md): one SSH public key brought
//! on a drive (`zircon-debug.pub`), confirmed on the screen, lets one person log in as the
//! console user. The root helper (`zircon debug`) does the work; this holds what the console
//! and the helper both need: checking the key, the files, the console's addresses.

use std::path::{Path, PathBuf};

/// The file in a drive's root that carries the key.
pub const DRIVE_FILE: &str = "zircon-debug.pub";
/// In the console's run folder: the key the helper is asked to install.
pub const REQUEST_KEY: &str = "debug-key.pub";
/// The one allowed key, which the helper writes while debug mode is on and removes when it goes
/// off (0644 in a 0755 folder, so the console can see the mode without asking). Not the sshd
/// drop-in: Fedora's `/etc/ssh/sshd_config.d` is root-only, and the console read "off" there.
pub const DEBUG_KEYS_FILE: &str = "/etc/zircon/debug_authorized_keys";

/// What debug mode needs on the appliance.
#[derive(Debug, Clone)]
pub struct DebugSetup {
    /// Run as `<request...> enable` or `<request...> disable`: asks the root helper, and returns
    /// when it's done.
    pub request: Vec<String>,
    /// The folder the key request goes in (`/run/zircon`).
    pub run_dir: PathBuf,
    /// The file that holds the allowed key, there only while debug mode is on.
    pub marker: PathBuf,
    /// Who a person logs in as.
    pub user: String,
}

impl DebugSetup {
    pub fn is_on(&self) -> bool {
        self.marker.exists()
    }

    /// Whether debug mode is on for this very key (its comment is only a label).
    pub fn allows(&self, key: &DebugKey) -> bool {
        std::fs::read_to_string(&self.marker)
            .ok()
            .and_then(|t| validate_key(&t).ok())
            .is_some_and(|k| k.kind == key.kind && k.base64 == key.base64)
    }
}

/// The key types accepted (OpenSSH names). Hardware-backed `sk-` keys and certificates are out:
/// they need client support the debugging person may not have, and a plain key is enough.
const KEY_TYPES: &[&str] = &[
    "ssh-ed25519",
    "ecdsa-sha2-nistp256",
    "ecdsa-sha2-nistp384",
    "ecdsa-sha2-nistp521",
    "ssh-rsa",
];
/// A key line is a few hundred bytes; a 16 kbit RSA key is about 3 KB.
const MAX_FILE: u64 = 8192;
/// RSA below 2048 bits (a blob of about 270 bytes) is refused.
const MIN_RSA_BLOB: usize = 270;

/// One valid OpenSSH public key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DebugKey {
    pub kind: String,
    pub base64: String,
    pub comment: String,
}

impl DebugKey {
    /// The line for `authorized_keys`: type, key, comment. No options of any kind.
    pub fn line(&self) -> String {
        if self.comment.is_empty() {
            format!("{} {}", self.kind, self.base64)
        } else {
            format!("{} {} {}", self.kind, self.base64, self.comment)
        }
    }

    /// `SHA256:...`, the fingerprint `ssh-keygen -l` shows, so the person can compare.
    pub fn fingerprint(&self) -> String {
        use sha2::Digest;
        let blob = decode_base64(&self.base64).unwrap_or_default();
        let digest = sha2::Sha256::digest(blob);
        format!("SHA256:{}", encode_base64(&digest))
    }
}

/// Checks the text of a key file: exactly one key line (blank lines around it are fine), of an
/// accepted type, written `<type> <base64> [comment]` with nothing before the type (no `command=`
/// or other options), whose key data says the same type.
pub fn validate_key(text: &str) -> Result<DebugKey, String> {
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let line = lines.next().ok_or("the file is empty")?;
    if lines.next().is_some() {
        return Err("the file must hold one key only".into());
    }
    if line.chars().any(char::is_control) || line.len() > 4096 {
        return Err("not an SSH public key".into());
    }
    let mut parts = line.splitn(3, [' ', '\t']);
    let kind = parts.next().unwrap_or_default();
    if !KEY_TYPES.contains(&kind) {
        return Err(
            "the key must start with ssh-ed25519, ecdsa-sha2-nistp… or ssh-rsa (no options)".into(),
        );
    }
    let b64 = parts.next().unwrap_or_default();
    let blob = decode_base64(b64).ok_or("the key data isn't valid")?;
    // The blob starts with its own type name, length first.
    let named = blob
        .get(..4)
        .map(|n| u32::from_be_bytes(n.try_into().expect("4 bytes")) as usize)
        .and_then(|n| blob.get(4..4 + n));
    if named != Some(kind.as_bytes()) {
        return Err("the key data doesn't match its type".into());
    }
    if kind == "ssh-rsa" && blob.len() < MIN_RSA_BLOB {
        return Err("RSA keys under 2048 bits aren't accepted".into());
    }
    // A comment is only a label: keep it short and plain.
    let comment: String = parts
        .next()
        .unwrap_or_default()
        .trim()
        .chars()
        .take(100)
        .collect();
    Ok(DebugKey {
        kind: kind.into(),
        base64: b64.into(),
        comment,
    })
}

/// What a drive's `zircon-debug.pub` holds: `None` if it has none, else the key or why not.
pub fn read_drive_key(root: &Path) -> Option<Result<DebugKey, String>> {
    use std::io::Read;
    let f = std::fs::File::open(root.join(DRIVE_FILE)).ok()?;
    let mut text = Vec::new();
    f.take(MAX_FILE + 1).read_to_end(&mut text).ok()?;
    if text.len() as u64 > MAX_FILE {
        return Some(Err("the file is too big for a key".into()));
    }
    Some(
        String::from_utf8(text)
            .map_err(|_| "not an SSH public key".to_string())
            .and_then(|t| validate_key(&t)),
    )
}

fn decode_base64(s: &str) -> Option<Vec<u8>> {
    let s = s.trim_end_matches('=');
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        acc = acc << 6 | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    (!out.is_empty()).then_some(out)
}

/// Standard base64 without padding (how OpenSSH prints fingerprints).
fn encode_base64(data: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let n = chunk.iter().fold(0u32, |a, b| a << 8 | u32::from(*b)) << (8 * (3 - chunk.len()));
        for i in 0..=chunk.len() {
            out.push(ABC[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}

/// The console's addresses a person can log in to: IPv4 and IPv6 of interfaces that are up,
/// without loopback and link-local ones.
pub fn addresses() -> Vec<String> {
    let mut found: Vec<String> = addresses_by_interface()
        .into_iter()
        .map(|(_, a)| a)
        .collect();
    found.sort_by_key(|a| a.contains(':')); // IPv4 first
    found.dedup();
    found
}

/// [`addresses`] with the interface each is on: `(interface, address)`, IPv4 first.
pub fn addresses_by_interface() -> Vec<(String, String)> {
    let mut found = Vec::new();
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs fills a list we only read and free with freeifaddrs.
    unsafe {
        if libc::getifaddrs(&mut list) != 0 {
            return found;
        }
        let mut p = list;
        while !p.is_null() {
            let a = &*p;
            p = a.ifa_next;
            if a.ifa_addr.is_null() || a.ifa_flags & libc::IFF_UP as u32 == 0 {
                continue;
            }
            if a.ifa_flags & libc::IFF_LOOPBACK as u32 != 0 {
                continue;
            }
            let addr = match i32::from((*a.ifa_addr).sa_family) {
                libc::AF_INET => {
                    let s = &*(a.ifa_addr as *const libc::sockaddr_in);
                    std::net::IpAddr::from(u32::from_be(s.sin_addr.s_addr).to_be_bytes())
                }
                libc::AF_INET6 => {
                    let s = &*(a.ifa_addr as *const libc::sockaddr_in6);
                    std::net::IpAddr::from(s.sin6_addr.s6_addr)
                }
                _ => continue,
            };
            if usable(&addr) {
                let name = std::ffi::CStr::from_ptr(a.ifa_name).to_string_lossy();
                found.push((name.into_owned(), addr.to_string()));
            }
        }
        libc::freeifaddrs(list);
    }
    found.sort_by_key(|(_, a)| a.contains(':')); // IPv4 first
    found.dedup();
    found
}

fn usable(a: &std::net::IpAddr) -> bool {
    match a {
        std::net::IpAddr::V4(v) => !v.is_link_local() && !v.is_unspecified(),
        std::net::IpAddr::V6(v) => !v.is_unspecified() && (v.segments()[0] & 0xffc0) != 0xfe80,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A well-formed ed25519 public key line (made up for this test: only its shape is checked).
    const ED: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKsiVGZvDkCKDDkDt1X8lWuS5 player@laptop";

    fn blob(kind: &str, extra: usize) -> String {
        let mut b = (kind.len() as u32).to_be_bytes().to_vec();
        b.extend(kind.as_bytes());
        b.extend(vec![7u8; extra]);
        encode_base64(&b)
    }

    #[test]
    fn a_plain_key_passes_with_its_comment() {
        let k = validate_key(&format!("\n{ED}\n\n")).unwrap();
        assert_eq!(k.kind, "ssh-ed25519");
        assert_eq!(k.comment, "player@laptop");
        assert_eq!(k.line(), ED);
        assert!(k.fingerprint().starts_with("SHA256:"));
        assert_eq!(k.fingerprint().len(), 7 + 43);
    }

    #[test]
    fn only_the_allowed_key_is_already_allowed() {
        let dir = tempfile::tempdir().unwrap();
        let setup = DebugSetup {
            request: Vec::new(),
            run_dir: dir.path().into(),
            marker: dir.path().join("keys"),
            user: "zircon".into(),
        };
        let key = validate_key(ED).unwrap();
        assert!(!setup.allows(&key), "debug mode is off");
        std::fs::write(&setup.marker, format!("{ED}\n")).unwrap();
        assert!(setup.allows(&key));
        let renamed = validate_key(&ED.replace("player@laptop", "other")).unwrap();
        assert!(setup.allows(&renamed), "the comment is only a label");
        let other = validate_key(&ED.replace("IOMq", "IOMr")).unwrap();
        assert!(!setup.allows(&other));
        std::fs::write(&setup.marker, "").unwrap();
        assert!(!setup.allows(&key), "a file without a key allows none");
    }

    #[test]
    fn the_types_that_are_allowed() {
        for (kind, extra) in [
            ("ecdsa-sha2-nistp256", 65),
            ("ecdsa-sha2-nistp384", 97),
            ("ssh-rsa", 270),
        ] {
            let line = format!("{kind} {}", blob(kind, extra));
            assert!(validate_key(&line).is_ok(), "{kind}");
        }
        // a short RSA key, a DSA key, a hardware key
        let short = format!("ssh-rsa {}", blob("ssh-rsa", 100));
        assert!(validate_key(&short).is_err());
        let dss = format!("ssh-dss {}", blob("ssh-dss", 300));
        assert!(validate_key(&dss).is_err());
        let sk = format!(
            "sk-ssh-ed25519@openssh.com {}",
            blob("sk-ssh-ed25519@openssh.com", 40)
        );
        assert!(validate_key(&sk).is_err());
    }

    #[test]
    fn options_and_extra_keys_are_refused() {
        for bad in [
            format!("command=\"/bin/sh\" {ED}"),
            format!("no-pty,from=\"*\" {ED}"),
            format!("{ED}\n{ED}"),
            format!("{ED}\nssh-ed25519 AAAA"),
            "ssh-ed25519".to_string(),
            "ssh-ed25519 not*base64".to_string(),
            "".to_string(),
            "# only a comment".to_string(),
            // the key data names another type than the line does
            format!("ssh-ed25519 {}", blob("ssh-rsa", 270)),
            // a newline smuggled into the comment can't exist (lines are split), a control
            // character can
            format!("{ED}\u{1b}[0m"),
        ] {
            assert!(validate_key(&bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_drive_without_the_file_has_no_key() {
        let t = tempfile::tempdir().unwrap();
        assert!(read_drive_key(t.path()).is_none());
        std::fs::write(t.path().join(DRIVE_FILE), ED).unwrap();
        assert!(read_drive_key(t.path()).unwrap().is_ok());
        std::fs::write(t.path().join(DRIVE_FILE), vec![b'a'; 20000]).unwrap();
        assert!(read_drive_key(t.path()).unwrap().is_err());
    }

    #[test]
    fn base64_round_trips() {
        for n in 0..10 {
            let data: Vec<u8> = (0..n).map(|i| (i * 37 + 5) as u8).collect();
            if !data.is_empty() {
                assert_eq!(decode_base64(&encode_base64(&data)).unwrap(), data);
            }
        }
    }
}
