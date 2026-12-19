//! ndu-check: validate a disc, or print the disc.json JSON Schema.
//!
//!     ndu-check <disc folder | NDISC folder | disc.json>
//!     ndu-check --schema

use std::path::Path;
use std::process::ExitCode;

use ndu_core::{Disc, Severity};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [flag] if flag == "--schema" => {
            println!(
                "{}",
                serde_json::to_string_pretty(&Disc::json_schema()).unwrap()
            );
            ExitCode::SUCCESS
        }
        [path] if !path.starts_with('-') => check(Path::new(path)),
        _ => {
            eprintln!(
                "usage: ndu-check <disc folder | NDISC folder | disc.json>\n       ndu-check --schema"
            );
            ExitCode::from(2)
        }
    }
}

fn check(path: &Path) -> ExitCode {
    let loaded = match ndu_core::load(path) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    let d = &loaded.disc;
    let scenes = if d.scenes.is_empty() {
        "auto menu".to_string()
    } else {
        format!("{} scenes", d.scenes.len())
    };
    println!("{} ({})", d.title, d.id);
    println!(
        "  {} titles, {} groups, {scenes}, root {}",
        d.titles.len(),
        d.groups.len(),
        loaded.root.display()
    );

    let issues = loaded.validate();
    for i in &issues {
        println!("{i}");
    }
    let errors = issues
        .iter()
        .filter(|i| i.severity == Severity::Error)
        .count();
    println!("{errors} errors, {} warnings", issues.len() - errors);
    if errors > 0 {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
