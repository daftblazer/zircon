//! The few btrfs operations saves need, through the filesystem's own ioctls (no `btrfs` program).
//!
//! All of them work for an ordinary user on a folder they can write to:
//! * creating a subvolume or a snapshot needs write access to the parent folder;
//! * switching a subvolume's read-only flag needs to own it;
//! * deleting a subvolume the unprivileged way: clear the flag, empty it, `rmdir` it
//!   (`BTRFS_IOC_SNAP_DESTROY` needs root or the `user_subvol_rm_allowed` mount option).

use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

/// The inode number of every subvolume's root folder (`BTRFS_FIRST_FREE_OBJECTID`).
const SUBVOL_ROOT_INO: u64 = 256;
const SUBVOL_RDONLY: u64 = 1 << 1;
const NAME_MAX: usize = 4039;

/// `struct btrfs_ioctl_vol_args_v2`, 4096 bytes.
#[repr(C)]
struct VolArgsV2 {
    fd: i64,
    transid: u64,
    flags: u64,
    unused: [u64; 4],
    name: [u8; 4040],
}

// _IOW(0x94, 23, VolArgsV2), _IOW(0x94, 24, ..), _IOR(0x94, 25, u64), _IOW(0x94, 26, u64).
const IOC_SNAP_CREATE_V2: libc::c_ulong = 0x5000_9417;
const IOC_SUBVOL_CREATE_V2: libc::c_ulong = 0x5000_9418;
const IOC_SUBVOL_GETFLAGS: libc::c_ulong = 0x8008_9419;
const IOC_SUBVOL_SETFLAGS: libc::c_ulong = 0x4008_941a;

pub use zircon_media::is_btrfs;

/// Whether `path` is the root of a btrfs subvolume (on btrfs; `false` elsewhere).
pub fn is_subvolume(path: &Path) -> bool {
    path.symlink_metadata()
        .is_ok_and(|m| m.is_dir() && m.ino() == SUBVOL_ROOT_INO)
        && is_btrfs(path)
}

fn vol_args(name: &OsStr, fd: i64) -> io::Result<VolArgsV2> {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > NAME_MAX || bytes.contains(&b'/') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "bad subvolume name",
        ));
    }
    let mut args = VolArgsV2 {
        fd,
        transid: 0,
        flags: 0,
        unused: [0; 4],
        name: [0; 4040],
    };
    args.name[..bytes.len()].copy_from_slice(bytes);
    Ok(args)
}

fn ioctl<T>(fd: &File, req: libc::c_ulong, arg: &mut T) -> io::Result<()> {
    if unsafe { libc::ioctl(fd.as_raw_fd(), req as _, arg as *mut T) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn split(path: &Path) -> io::Result<(&Path, &OsStr)> {
    match (path.parent(), path.file_name()) {
        (Some(p), Some(n)) => Ok((
            if p.as_os_str().is_empty() {
                Path::new(".")
            } else {
                p
            },
            n,
        )),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "no parent folder",
        )),
    }
}

/// Creates an empty, writable subvolume at `path`.
pub fn create_subvolume(path: &Path) -> io::Result<()> {
    let (parent, name) = split(path)?;
    let dir = File::open(parent)?;
    ioctl(&dir, IOC_SUBVOL_CREATE_V2, &mut vol_args(name, 0)?)
}

/// Makes `dst` a writable snapshot of the subvolume `src` (which may be read-only).
pub fn snapshot(src: &Path, dst: &Path) -> io::Result<()> {
    let (parent, name) = split(dst)?;
    let dir = File::open(parent)?;
    let src = File::open(src)?;
    ioctl(
        &dir,
        IOC_SNAP_CREATE_V2,
        &mut vol_args(name, src.as_raw_fd() as i64)?,
    )
}

fn flags(subvol: &File) -> io::Result<u64> {
    let mut f = 0u64;
    ioctl(subvol, IOC_SUBVOL_GETFLAGS, &mut f)?;
    Ok(f)
}

/// Whether the subvolume at `path` is read-only.
pub fn is_readonly(path: &Path) -> io::Result<bool> {
    Ok(flags(&File::open(path)?)? & SUBVOL_RDONLY != 0)
}

/// Sets or clears the read-only flag of the subvolume at `path` (a subvolume root: the flag
/// belongs to the whole subvolume, whatever folder the ioctl is given).
pub fn set_readonly(path: &Path, readonly: bool) -> io::Result<()> {
    let f = File::open(path)?;
    let old = flags(&f)?;
    let mut new = if readonly {
        old | SUBVOL_RDONLY
    } else {
        old & !SUBVOL_RDONLY
    };
    if new == old {
        return Ok(());
    }
    ioctl(&f, IOC_SUBVOL_SETFLAGS, &mut new)
}
