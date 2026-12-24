//! What the log and the picture say about the device.

use std::fs;

fn read(path: &str) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

/// Seconds since the kernel started.
pub fn uptime() -> f64 {
    read("/proc/uptime").split(' ').next().and_then(|s| s.parse().ok()).unwrap_or(0.0)
}

/// Seconds on the chip's own counter, which runs from power-on, before any firmware.
#[cfg(target_arch = "aarch64")]
pub fn since_power_on() -> f64 {
    let (count, freq): (u64, u64);
    unsafe {
        std::arch::asm!("isb", "mrs {c}, cntvct_el0", "mrs {f}, cntfrq_el0", c = out(reg) count, f = out(reg) freq);
    }
    count as f64 / freq as f64
}
#[cfg(not(target_arch = "aarch64"))]
pub fn since_power_on() -> f64 {
    0.0
}

fn meminfo(key: &str) -> u64 {
    read("/proc/meminfo")
        .lines()
        .find_map(|l| l.strip_prefix(key)?.strip_prefix(':')?.split_whitespace().next()?.parse().ok())
        .unwrap_or(0)
}

/// Whole disks the kernel knows, with their size in MiB.
fn disks() -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir("/sys/block")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let sectors: u64 = read(&format!("/sys/block/{name}/size")).trim().parse().unwrap_or(0);
            (sectors > 0).then(|| format!("{name} {} MiB", sectors / 2048))
        })
        .collect();
    v.sort();
    v
}

pub fn temperatures() -> Vec<(String, f64)> {
    fs::read_dir("/sys/class/thermal")
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("thermal_zone"))
        .filter_map(|e| {
            let p = e.path();
            let t: f64 = fs::read_to_string(p.join("temp")).ok()?.trim().parse().ok()?;
            let kind = fs::read_to_string(p.join("type")).ok()?.trim().to_string();
            Some((kind, t / 1000.0))
        })
        .collect()
}

pub fn hottest() -> Option<(String, f64)> {
    temperatures().into_iter().max_by(|a, b| a.1.total_cmp(&b.1))
}

fn first_picture(at: Option<(f64, f64)>) -> String {
    match at {
        Some((k, c)) => format!("first picture: {c:.2} s, {k:.2} s of it Linux"),
        None => "first picture: none yet".into(),
    }
}

/// The lines on the test picture.
pub fn lines(picture_at: Option<(f64, f64)>, left: u64) -> Vec<String> {
    let hot = hottest().map(|(z, t)| format!("{t:.0} C ({z})")).unwrap_or("no reading".into());
    vec![
        first_picture(picture_at),
        format!("memory: {} MiB, {} MiB free", meminfo("MemTotal") / 1024, meminfo("MemAvailable") / 1024),
        format!("disks: {}", disks().join(", ")),
        format!("hottest: {hot}"),
        String::new(),
        "Tap the power button to switch off.".into(),
        format!("Switches itself off in {}:{:02}.", left / 60, left % 60),
    ]
}

pub fn summary(picture_at: Option<(f64, f64)>) -> String {
    let kernel = read("/proc/version");
    format!(
        "{}\nMemTotal: {} kB\nMemAvailable: {} kB\ndisks: {}\nrunning for: {:.0} s\nmodel: {}\nkernel: {}command line: {}",
        first_picture(picture_at),
        meminfo("MemTotal"),
        meminfo("MemAvailable"),
        disks().join(", "),
        uptime(),
        read("/proc/device-tree/model").trim_end_matches('\0'),
        kernel,
        read("/proc/cmdline"),
    )
}

/// The kernel's whole log.
pub fn kernel_log() -> Vec<u8> {
    const READ_ALL: libc::c_int = 3;
    let mut buf = vec![0u8; 4 << 20];
    let n = unsafe { libc::klogctl(READ_ALL, buf.as_mut_ptr().cast(), buf.len() as libc::c_int) };
    buf.truncate(n.max(0) as usize);
    buf
}

/// What helps when something doesn't work: drivers still waiting, display and power state, temperatures.
pub fn details() -> String {
    let mut out = String::new();
    let mut add = |p: &str| {
        let text = read(p);
        if !text.is_empty() {
            out += &format!("== {p}\n{}\n", text.trim_end());
        }
    };
    for p in ["/proc/iomem", "/proc/meminfo", "/proc/partitions", "/proc/interrupts", "/sys/kernel/debug/devices_deferred", "/sys/kernel/debug/regulator/regulator_summary"] {
        add(p);
    }
    for dir in ["/sys/kernel/debug/dri/0", "/sys/kernel/debug/dri/1"] {
        for f in ["state", "kms"] {
            add(&format!("{dir}/{f}"));
        }
    }
    for e in fs::read_dir("/sys/class/backlight").into_iter().flatten().flatten() {
        for f in ["actual_brightness", "brightness", "max_brightness", "bl_power"] {
            add(&e.path().join(f).to_string_lossy());
        }
    }
    out += "== temperatures\n";
    for (kind, t) in temperatures() {
        out += &format!("{kind} {t:.1}\n");
    }
    out
}
