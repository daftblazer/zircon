//! The processors' clocks while a game runs. Left alone they drop so low between two pictures that the next one comes late:
//! a light 3D test got 100 pictures a second instead of 120. With this floor it gets all of them,
//! for about 10 mA more from the battery.
use std::fs;

const FLOOR_KHZ: u64 = 1_150_000;

/// The lowest of a cluster's clocks that isn't below `least`.
fn floor(clocks: &str, least: u64) -> Option<u64> {
    clocks.split_whitespace().filter_map(|c| c.parse().ok()).filter(|&c| c >= least).min()
}

pub fn keep_awake(yes: bool) {
    for cluster in fs::read_dir("/sys/devices/system/cpu/cpufreq").into_iter().flatten().flatten().map(|e| e.path()) {
        let clocks = fs::read_to_string(cluster.join("scaling_available_frequencies")).unwrap_or_default();
        if let Some(to) = floor(&clocks, if yes { FLOOR_KHZ } else { 0 }) {
            let _ = fs::write(cluster.join("scaling_min_freq"), to.to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{FLOOR_KHZ, floor};

    #[test]
    fn floor_is_the_next_clock_the_cluster_has() {
        assert_eq!(floor("595200 1132800 1248000 2956800", FLOOR_KHZ), Some(1_248_000));
        assert_eq!(floor("595200 1132800 1248000 2956800", 0), Some(595_200));
        assert_eq!(floor("", FLOOR_KHZ), None);
    }
}
