//! The writable overlay on a read-only folder (needs FUSE and fusermount3, like the cache view).

use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Instant;

use zircon_install::Overlay;

struct Setup {
    _root: tempfile::TempDir,
    lower: PathBuf,
    upper: PathBuf,
    deleted: PathBuf,
    mnt: PathBuf,
}

/// Test folders go on disk (the target dir), never into /tmp's RAM disk.
fn setup() -> Setup {
    let root = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let p = root.path().to_path_buf();
    let s = Setup {
        lower: p.join("lower"),
        upper: p.join("save/game-dir"),
        deleted: p.join("save/game-dir.deleted"),
        mnt: p.join("mnt"),
        _root: root,
    };
    for d in [&s.lower, &s.mnt, s.deleted.parent().unwrap()] {
        fs::create_dir_all(d).unwrap();
    }
    s
}

fn mount(s: &Setup) -> Overlay {
    Overlay::mount(&s.lower, &s.upper, &s.deleted, &s.mnt).expect("mount (fusermount3 needed)")
}

fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

fn lower_files(s: &Setup) {
    fs::create_dir_all(s.lower.join("data/sub")).unwrap();
    fs::write(s.lower.join("game.exe"), b"MZ-lower").unwrap();
    fs::write(s.lower.join("config.ini"), b"volume=5\n").unwrap();
    fs::write(s.lower.join("data/a.pak"), b"pak-a").unwrap();
    fs::write(s.lower.join("data/sub/b.pak"), b"pak-b").unwrap();
    // A disc: nothing writable.
    for f in ["game.exe", "config.ini", "data/a.pak", "data/sub/b.pak"] {
        fs::set_permissions(s.lower.join(f), fs::Permissions::from_mode(0o444)).unwrap();
    }
}

#[test]
fn reads_lower_and_copies_up_on_write() {
    let s = setup();
    lower_files(&s);
    let _o = mount(&s);
    assert_eq!(fs::read(s.mnt.join("data/a.pak")).unwrap(), b"pak-a");
    assert!(
        !s.upper.join("data/a.pak").exists(),
        "a read copies nothing"
    );

    // Append: the old content stays, the lower file is untouched.
    let mut f = fs::OpenOptions::new()
        .append(true)
        .open(s.mnt.join("config.ini"))
        .unwrap();
    f.write_all(b"extra=1\n").unwrap();
    drop(f);
    assert_eq!(
        fs::read(s.mnt.join("config.ini")).unwrap(),
        b"volume=5\nextra=1\n"
    );
    assert_eq!(
        fs::read(s.upper.join("config.ini")).unwrap(),
        b"volume=5\nextra=1\n"
    );
    assert_eq!(fs::read(s.lower.join("config.ini")).unwrap(), b"volume=5\n");

    // Truncate through setattr: copies up as well.
    fs::OpenOptions::new()
        .write(true)
        .open(s.mnt.join("data/a.pak"))
        .unwrap()
        .set_len(3)
        .unwrap();
    assert_eq!(fs::read(s.mnt.join("data/a.pak")).unwrap(), b"pak");
    assert_eq!(fs::read(s.lower.join("data/a.pak")).unwrap(), b"pak-a");

    // Overwrite in the middle.
    let mut f = fs::OpenOptions::new()
        .write(true)
        .open(s.mnt.join("game.exe"))
        .unwrap();
    f.seek(SeekFrom::Start(3)).unwrap();
    f.write_all(b"NEW").unwrap();
    drop(f);
    assert_eq!(fs::read(s.mnt.join("game.exe")).unwrap(), b"MZ-NEWer");
}

#[test]
fn creates_and_merges_directories() {
    let s = setup();
    lower_files(&s);
    let _o = mount(&s);
    fs::write(s.mnt.join("beside-exe.txt"), "1").unwrap();
    fs::create_dir(s.mnt.join("saves")).unwrap();
    fs::write(s.mnt.join("saves/slot1.sav"), "s").unwrap();
    fs::write(s.mnt.join("data/new.pak"), "n").unwrap();
    assert_eq!(
        names(&s.mnt),
        ["beside-exe.txt", "config.ini", "data", "game.exe", "saves"]
    );
    assert_eq!(names(&s.mnt.join("data")), ["a.pak", "new.pak", "sub"]);
    assert!(s.upper.join("data/new.pak").is_file());
    assert!(!s.lower.join("data/new.pak").exists());
    // A new file in a lower folder the upper layer doesn't have yet.
    fs::write(s.mnt.join("data/sub/c.pak"), "c").unwrap();
    assert_eq!(names(&s.mnt.join("data/sub")), ["b.pak", "c.pak"]);
    // The upper layer wins over the lower one by name.
    fs::write(s.mnt.join("config.ini"), "replaced").unwrap();
    assert_eq!(
        fs::read_to_string(s.mnt.join("config.ini")).unwrap(),
        "replaced"
    );
    assert_eq!(
        names(&s.mnt).iter().filter(|n| *n == "config.ini").count(),
        1
    );
}

#[test]
fn deleting_lower_files_is_recorded_in_a_text_file() {
    let s = setup();
    lower_files(&s);
    let _o = mount(&s);
    fs::remove_file(s.mnt.join("config.ini")).unwrap();
    assert!(!s.mnt.join("config.ini").exists());
    assert!(s.lower.join("config.ini").exists());
    // A file changed and then deleted.
    fs::write(s.mnt.join("data/a.pak"), "x").unwrap();
    fs::remove_file(s.mnt.join("data/a.pak")).unwrap();
    assert_eq!(names(&s.mnt.join("data")), ["sub"]);
    // A folder must be emptied first.
    assert!(fs::remove_dir(s.mnt.join("data")).is_err());
    fs::remove_file(s.mnt.join("data/sub/b.pak")).unwrap();
    fs::remove_dir(s.mnt.join("data/sub")).unwrap();
    fs::remove_dir(s.mnt.join("data")).unwrap();
    assert_eq!(names(&s.mnt), ["game.exe"]);
    let list = fs::read_to_string(&s.deleted).unwrap();
    assert_eq!(
        list.lines().collect::<Vec<_>>(),
        [
            "config.ini",
            "data",
            "data/a.pak",
            "data/sub",
            "data/sub/b.pak"
        ]
    );
    // A deleted name can be created again, and a deleted folder comes back empty.
    fs::write(s.mnt.join("config.ini"), "again").unwrap();
    assert_eq!(
        fs::read_to_string(s.mnt.join("config.ini")).unwrap(),
        "again"
    );
    fs::create_dir(s.mnt.join("data")).unwrap();
    assert!(names(&s.mnt.join("data")).is_empty());
    assert!(!s.mnt.join("data/a.pak").exists());
}

#[test]
fn rename_moves_lower_and_upper_files() {
    let s = setup();
    lower_files(&s);
    let _o = mount(&s);
    fs::rename(s.mnt.join("config.ini"), s.mnt.join("config.bak")).unwrap();
    assert!(!s.mnt.join("config.ini").exists());
    assert_eq!(
        fs::read_to_string(s.mnt.join("config.bak")).unwrap(),
        "volume=5\n"
    );
    assert!(s.lower.join("config.ini").exists());
    // An upper-only file, into another folder, over an existing lower one.
    fs::write(s.mnt.join("tmp.dat"), "t").unwrap();
    fs::rename(s.mnt.join("tmp.dat"), s.mnt.join("data/a.pak")).unwrap();
    assert_eq!(fs::read_to_string(s.mnt.join("data/a.pak")).unwrap(), "t");
    assert!(!s.mnt.join("tmp.dat").exists());
    // An upper-only folder moves; a lower folder doesn't (EXDEV).
    fs::create_dir(s.mnt.join("new")).unwrap();
    fs::write(s.mnt.join("new/f"), "f").unwrap();
    fs::rename(s.mnt.join("new"), s.mnt.join("renamed")).unwrap();
    assert_eq!(fs::read_to_string(s.mnt.join("renamed/f")).unwrap(), "f");
    let e = fs::rename(s.mnt.join("data"), s.mnt.join("data2")).unwrap_err();
    assert_eq!(e.raw_os_error(), Some(libc::EXDEV));
}

#[test]
fn changes_survive_a_remount() {
    let s = setup();
    lower_files(&s);
    {
        let _o = mount(&s);
        fs::write(s.mnt.join("beside-exe.txt"), "7").unwrap();
        fs::write(s.mnt.join("config.ini"), "changed").unwrap();
        fs::remove_file(s.mnt.join("game.exe")).unwrap();
        fs::remove_file(s.mnt.join("data/sub/b.pak")).unwrap();
    }
    let _o = mount(&s);
    assert_eq!(
        fs::read_to_string(s.mnt.join("beside-exe.txt")).unwrap(),
        "7"
    );
    assert_eq!(
        fs::read_to_string(s.mnt.join("config.ini")).unwrap(),
        "changed"
    );
    assert!(!s.mnt.join("game.exe").exists());
    assert!(names(&s.mnt.join("data/sub")).is_empty());
    assert_eq!(fs::read(s.mnt.join("data/a.pak")).unwrap(), b"pak-a");
}

/// Reading a big lower-only file through the overlay against reading it directly, the lower file
/// in the page cache and the overlay's own cache cold. `OVERLAY_BENCH_MB` sets the size (default
/// 256; the measure in the packet is 1024).
#[test]
fn lower_reads_cost_little() {
    let s = setup();
    let mb: usize = std::env::var("OVERLAY_BENCH_MB")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(256);
    {
        let mut f = fs::File::create(s.lower.join("big.pak")).unwrap();
        let chunk: Vec<u8> = (0..1 << 20).map(|i| (i * 7 % 251) as u8).collect();
        for _ in 0..mb {
            f.write_all(&chunk).unwrap();
        }
    }
    let _o = mount(&s);
    let read_all = |p: &Path, drop_cache: bool| -> f64 {
        let mut f = fs::File::open(p).unwrap();
        let mut buf = vec![0u8; 1 << 20];
        let t = Instant::now();
        let mut n = 0;
        loop {
            let r = f.read(&mut buf).unwrap();
            if r == 0 {
                break;
            }
            n += r;
        }
        let secs = t.elapsed().as_secs_f64();
        // Drop this file's cached pages, so the next read asks the filesystem again.
        // SAFETY: a valid descriptor.
        if drop_cache {
            unsafe {
                libc::posix_fadvise(
                    std::os::fd::AsRawFd::as_raw_fd(&f),
                    0,
                    0,
                    libc::POSIX_FADV_DONTNEED,
                );
            }
        }
        n as f64 / 1e6 / secs
    };
    let direct = s.lower.join("big.pak");
    let over = s.mnt.join("big.pak");
    read_all(&direct, false); // the lower file's pages are warm from here on
    // cold: through the filesystem every time; warm: the overlay's own page cache has the file.
    let (mut d, mut cold, mut warm) = (Vec::new(), Vec::new(), Vec::new());
    for _ in 0..3 {
        cold.push(read_all(&over, true));
        d.push(read_all(&direct, false));
        read_all(&over, false); // fills the overlay's page cache
        warm.push(read_all(&over, true));
    }
    let med = |v: &mut Vec<f64>| {
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        v[v.len() / 2]
    };
    let (d, cold, warm) = (med(&mut d), med(&mut cold), med(&mut warm));
    println!(
        "overlay read, through the filesystem: {cold:.0} MB/s; from the overlay's page cache: \
         {warm:.0} MB/s; direct (page cache): {d:.0} MB/s; through the filesystem = {:.0}% of \
         direct ({mb} MB)",
        cold / d * 100.0
    );
    assert!(cold > 50.0, "the overlay read is far too slow");
}
