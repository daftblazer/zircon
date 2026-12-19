use std::path::{Path, PathBuf};

use ndu_core::manifest::*;
use ndu_core::{Disc, Severity, validate};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn sample() -> Disc {
    ndu_core::load(&repo().join("test-discs/series-13"))
        .expect("sample disc loads")
        .disc
}

fn errors(disc: &Disc) -> Vec<String> {
    validate(disc, None)
        .into_iter()
        .filter(|i| i.severity == Severity::Error)
        .map(|i| i.to_string())
        .collect()
}

fn assert_error(disc: &Disc, needle: &str) {
    let errs = errors(disc);
    assert!(
        errs.iter().any(|e| e.contains(needle)),
        "expected an error containing {needle:?}, got {errs:#?}"
    );
}

#[test]
fn sample_disc_is_valid() {
    let disc = sample();
    assert_eq!(errors(&disc), Vec::<String>::new());
    assert_eq!(disc.titles.len(), 14);
    assert_eq!(disc.main, "all");
}

#[test]
fn sample_round_trips() {
    let disc = sample();
    let json = serde_json::to_string(&disc).unwrap();
    assert_eq!(Disc::from_json(&json).unwrap(), disc);
}

/// Regenerate with: cargo run --bin ndu-check -- --schema > schema/disc.schema.json
#[test]
fn committed_schema_is_current() {
    let generated = serde_json::to_value(Disc::json_schema()).unwrap();
    let committed: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(repo().join("schema/disc.schema.json")).unwrap(),
    )
    .unwrap();
    assert!(
        generated == committed,
        "schema/disc.schema.json is stale; regenerate it"
    );
}

#[test]
fn unknown_fields_are_rejected() {
    let json = r#"{"ndu":"0.1-dev","id":"x","title":"t","titles":{},"main":"m","typo":1}"#;
    let err = Disc::from_json(json).unwrap_err().to_string();
    assert!(err.contains("typo"), "{err}");
}

#[test]
fn minimal_disc_without_menus_is_valid() {
    let json = r#"{
        "ndu": "0.1-dev",
        "id": "00000000-0000-4000-8000-000000000000",
        "title": "Minimal",
        "titles": { "movie": { "name": "Movie", "playlist": [ { "file": "STREAM/movie.mkv" } ] } },
        "main": "movie"
    }"#;
    let disc = Disc::from_json(json).unwrap();
    assert_eq!(errors(&disc), Vec::<String>::new());
    assert_eq!(disc.canvas, Canvas::default());
}

#[test]
fn broken_references_are_errors() {
    let mut disc = sample();
    disc.main = "nope".into();
    disc.scenes.get_mut("top").unwrap().buttons[0].down = Some("missing".into());
    disc.scenes.get_mut("top").unwrap().buttons[0].actions = vec![Action::Goto("nowhere".into())];
    assert_error(&disc, "main: no title \"nope\"");
    assert_error(
        &disc,
        "scenes.top.buttons[play].down: no button \"missing\"",
    );
    assert_error(&disc, "no scene \"nowhere\"");
}

#[test]
fn track_variables_must_name_declared_tracks() {
    let mut disc = sample();
    disc.vars.insert("audio".into(), "fr".into());
    assert_error(&disc, "vars.audio: \"fr\" is not a declared audio track");

    let mut disc = sample();
    disc.vars.insert("subs".into(), "off".into());
    assert_eq!(errors(&disc), Vec::<String>::new());
}

#[test]
fn popup_must_be_overlay() {
    let mut disc = sample();
    disc.scenes.get_mut("popup").unwrap().overlay = false;
    assert_error(&disc, "must have \"overlay\": true");
}

#[test]
fn paths_must_stay_inside_ndisc() {
    let mut disc = sample();
    disc.titles.get_mut("ep01").unwrap().playlist[0].file = "../secret.mkv".into();
    assert_error(&disc, "plain relative path inside /NDISC");
}

#[test]
fn bad_times_are_errors() {
    let mut disc = sample();
    let item = &mut disc.titles.get_mut("ep01").unwrap().playlist[0];
    item.in_ = Some(10.0);
    item.out = Some(5.0);
    assert_error(&disc, "must be after `in`");
}

#[test]
fn underscore_scene_ids_are_reserved() {
    let mut disc = sample();
    let top = disc.scenes.remove("top").unwrap();
    disc.scenes.insert("_top".into(), top);
    assert_error(&disc, "reserved for the player");
}
