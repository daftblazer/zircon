//! Builds the conformance kit (`conformance/make.sh`) and runs `opendisc-maker check` on every
//! medium: valid ones must pass, invalid ones must fail with their reason. Parts of the kit that
//! need a C compiler with SDL3 or clang are skipped by `make.sh` when those are missing; the test
//! prints what was skipped (a skipped part is not a pass).

use std::path::{Path, PathBuf};
use std::process::Command;

const MAKER: &str = env!("CARGO_BIN_EXE_opendisc-maker");

fn kit_script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/make.sh")
}

/// Runs `check` on a medium: (exit code, everything it printed).
fn check(dir: &Path) -> (i32, String) {
    let o = Command::new(MAKER).arg("check").arg(dir).output().unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    (o.status.code().unwrap_or(-1), text)
}

fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .map(|r| {
            r.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

#[test]
fn the_conformance_kit_checks_out() {
    let out = tempfile::tempdir().unwrap();
    let kit = out.path().join("kit");
    let made = Command::new(kit_script())
        .arg(&kit)
        .env("OPENDISC_MAKER", MAKER)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "make.sh failed:\n{}",
        String::from_utf8_lossy(&made.stderr)
    );

    let skipped = std::fs::read_to_string(kit.join("SKIPPED")).unwrap_or_default();
    for line in skipped.lines() {
        println!("conformance SKIPPED: {line}");
    }
    let skipped_part = |name: &str| skipped.contains(&format!("valid/{name}"));

    // Every valid disc passes `check`.
    let valid = names(&kit.join("valid"));
    for must in [
        "shell-linux",
        "multi-launch",
        "set-1of2",
        "set-2of2",
        "with-art",
        "unknown-entry",
    ] {
        assert!(valid.iter().any(|n| n == must), "valid/{must} is missing");
    }
    for part in ["protocol-game", "windows-game"] {
        assert!(
            valid.iter().any(|n| n == part) != skipped_part(part),
            "valid/{part} must exist or be listed as skipped"
        );
    }
    for name in &valid {
        let (code, text) = check(&kit.join("valid").join(name));
        assert_eq!(code, 0, "valid/{name} should pass:\n{text}");
        println!("conformance ran: valid/{name}");
    }

    // Every invalid disc fails, for its own reason.
    let reasons = [
        ("old-format", "experimental format"),
        ("unknown-platform", "newer player"),
        ("runtime-field", "`runtime`"),
        ("saves-field", "`saves`"),
        ("tested-with-field", "`tested_with`"),
        ("symlink", "a symlink"),
        ("stray-root-file", "not part of a game disc"),
        ("missing-exec", "does not exist"),
        ("exec-outside-game", "inside game/"),
        ("no-launch", "no [[launch]]"),
        ("newer-format", "newer player"),
        ("bad-id-bare-uuid", "is not valid"),
        ("bad-id-empty-store-id", "is not valid"),
        ("bad-id-uppercase-store", "is not valid"),
        ("bad-id-long-variant", "is not valid"),
    ];
    assert_eq!(
        names(&kit.join("invalid")).len(),
        reasons.len(),
        "invalid discs and expected reasons differ"
    );
    for (name, why) in reasons {
        let (code, text) = check(&kit.join("invalid").join(name));
        assert_eq!(code, 1, "invalid/{name} should fail:\n{text}");
        assert!(
            text.contains(why),
            "invalid/{name}: want \"{why}\" in:\n{text}"
        );
        println!("conformance ran: invalid/{name}");
    }

    // The ids of the valid discs show every form: steam:, gog:, uuid:, and a +variant.
    let ids: Vec<String> = valid
        .iter()
        .map(|n| std::fs::read_to_string(kit.join("valid").join(n).join("opendisc.toml")).unwrap())
        .collect();
    for want in [
        "id = \"steam:",
        "id = \"gog:",
        "id = \"uuid:",
        "+hd-patch\"",
    ] {
        assert!(
            ids.iter().any(|t| t.contains(want)),
            "no valid disc has an id like {want}"
        );
    }
    // The card keeps the shell game's save in the folder form of its id.
    assert!(
        kit.join("cards/with-save/saves/steam-3000001/save")
            .is_dir(),
        "the card's save folder is missing"
    );

    // Both cards pass `check`.
    for name in ["blank", "with-save"] {
        let (code, text) = check(&kit.join("cards").join(name));
        assert_eq!(code, 0, "cards/{name} should pass:\n{text}");
    }
}
