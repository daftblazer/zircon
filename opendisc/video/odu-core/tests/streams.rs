//! Reading the synthetic test disc's streams (made by tests/make-video-test-disc.sh; skipped
//! when its media hasn't been generated).

use std::path::Path;

use odu_core::streams;

#[test]
fn synthetic_disc_is_baseline() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../test-discs/synthetic");
    if !root.join("ODISC/STREAM/ep01.mkv").exists() {
        eprintln!("skipped: run tests/make-video-test-disc.sh");
        return;
    }
    let loaded = odu_core::load(&root).unwrap();
    let s = streams::read(&loaded.disc, &loaded.root);
    assert!(s.issues.is_empty(), "{:?}", s.issues);
    assert_eq!(
        s.used.iter().copied().collect::<Vec<_>>(),
        ["av1", "opus", "srt"]
    );
    assert!(s.is_baseline());
    assert!(streams::check(&loaded.disc, &s).is_empty());

    // Claiming HEVC it doesn't use is a warning; using AC-3 without saying so is an error.
    let mut d = loaded.disc.clone();
    d.requires = vec!["codec:hevc".into()];
    let mut s2 = streams::read(&d, &loaded.root);
    s2.used.insert("ac3");
    let issues = streams::check(&d, &s2);
    assert!(
        issues
            .iter()
            .any(|i| i.severity == odu_core::Severity::Error && i.message.contains("codec:ac3"))
    );
    assert!(
        issues
            .iter()
            .any(|i| i.severity == odu_core::Severity::Warning && i.message.contains("codec:hevc"))
    );
}
