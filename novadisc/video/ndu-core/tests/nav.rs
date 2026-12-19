use std::path::Path;

use ndu_core::manifest::*;
use ndu_core::nav::{Mode, Subtitle, TrackSelection};
use ndu_core::{Command, Disc, DiscState, Input, Navigator};

fn sample() -> Disc {
    ndu_core::load(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../test-discs/series-13"))
        .unwrap()
        .disc
}

fn started(disc: Disc, state: DiscState) -> Navigator {
    let mut nav = Navigator::new(disc, state);
    nav.start();
    nav
}

/// (scene id, focused button id) of what's on screen.
fn screen(nav: &Navigator) -> Option<(String, String)> {
    let v = nav.view()?;
    let focused = v
        .buttons
        .iter()
        .find(|b| b.focused)
        .map(|b| b.button.id.clone());
    Some((v.id.to_string(), focused.unwrap_or_default()))
}

fn at(scene: &str, focus: &str) -> Option<(String, String)> {
    Some((scene.into(), focus.into()))
}

fn press(nav: &mut Navigator, inputs: &[Input]) -> Vec<Command> {
    inputs.iter().flat_map(|i| nav.handle(*i)).collect()
}

fn played(cmds: &[Command]) -> Option<(&str, f64)> {
    cmds.iter().find_map(|c| match c {
        Command::Play { title, start } => Some((title.as_str(), *start)),
        _ => None,
    })
}

#[test]
fn starts_on_top_menu_and_skips_hidden_resume() {
    let mut nav = started(sample(), DiscState::default());
    assert_eq!(screen(&nav), at("top", "play"));
    // Resume is hidden with nothing to resume, so Down jumps to Episodes.
    press(&mut nav, &[Input::Down]);
    assert_eq!(screen(&nav), at("top", "episodes"));
    press(&mut nav, &[Input::Up]);
    assert_eq!(screen(&nav), at("top", "play"));
}

#[test]
fn episode_select_and_back() {
    let mut nav = started(sample(), DiscState::default());
    press(&mut nav, &[Input::Down, Input::Ok]);
    assert_eq!(screen(&nav), at("episodes", "ep01"));
    press(&mut nav, &[Input::Right, Input::Down]);
    assert_eq!(screen(&nav), at("episodes", "ep09"));
    press(&mut nav, &[Input::Back]);
    assert_eq!(screen(&nav), at("top", "play"));
}

#[test]
fn episode_plays_then_returns_to_episode_select_marked_watched() {
    let mut nav = started(sample(), DiscState::default());
    let cmds = press(
        &mut nav,
        &[Input::Down, Input::Ok, Input::Down, Input::Down, Input::Ok],
    );
    assert_eq!(played(&cmds), Some(("ep03", 0.0)));
    assert!(cmds.contains(&Command::SetTracks(TrackSelection {
        audio: Some("jpn".into()),
        subtitle: Subtitle::Track("eng".into()),
    })));
    assert!(nav.view().is_none(), "no menu over plain playback");

    let cmds = press(&mut nav, &[Input::TitleEnded]);
    assert!(cmds.contains(&Command::SaveState));
    assert_eq!(screen(&nav), at("episodes", "ep03"));
    assert!(nav.state().watched.contains("ep03"));
    assert!(nav.state().resume.is_none());
    let v = nav.view().unwrap();
    assert!(
        v.buttons
            .iter()
            .find(|b| b.button.id == "ep03")
            .unwrap()
            .selected
    );
}

#[test]
fn popup_changes_audio_during_playback() {
    let mut nav = started(sample(), DiscState::default());
    press(&mut nav, &[Input::Ok]); // Play All
    press(&mut nav, &[Input::Popup]);
    assert_eq!(screen(&nav), at("popup", "continue"));
    let cmds = press(&mut nav, &[Input::Right, Input::Ok]);
    assert_eq!(
        cmds.iter().find(|c| matches!(c, Command::SetTracks(_))),
        Some(&Command::SetTracks(TrackSelection {
            audio: Some("eng".into()),
            subtitle: Subtitle::Track("eng".into()),
        }))
    );
    press(&mut nav, &[Input::Back]);
    assert!(nav.view().is_none());
    assert_eq!(nav.state().vars["audio"], "en");
}

#[test]
fn leaving_playback_records_resume_point() {
    let mut nav = started(sample(), DiscState::default());
    press(&mut nav, &[Input::Down, Input::Ok, Input::Ok]); // ep01
    for t in 1..=600 {
        nav.tick(t as f64 * 0.5);
    }
    let cmds = press(&mut nav, &[Input::TopMenu]);
    assert!(cmds.contains(&Command::Stop));
    assert_eq!(screen(&nav), at("top", "play"));
    assert_eq!(nav.state().resume.as_ref().unwrap().position, 300.0);

    // Resume is now visible and reachable.
    let cmds = press(&mut nav, &[Input::Down, Input::Ok]);
    assert_eq!(played(&cmds), Some(("ep01", 300.0)));
}

#[test]
fn periodic_save_during_playback() {
    let mut nav = started(sample(), DiscState::default());
    press(&mut nav, &[Input::Ok]);
    let saves = (1..=40)
        .flat_map(|t| nav.tick(t as f64 * 0.5))
        .filter(|c| *c == Command::SaveState)
        .count();
    assert_eq!(saves, 2); // at 10s and 20s
}

#[test]
fn setup_choice_shows_selected_and_persists_across_sessions() {
    let mut nav = started(sample(), DiscState::default());
    press(&mut nav, &[Input::Down, Input::Down, Input::Ok]);
    assert_eq!(screen(&nav), at("setup", "audio-ja"));
    press(&mut nav, &[Input::Down, Input::Right, Input::Ok]);
    let v = nav.view().unwrap();
    let selected: Vec<_> = v
        .buttons
        .iter()
        .filter(|b| b.selected)
        .map(|b| b.button.id.as_str())
        .collect();
    assert_eq!(selected, ["audio-ja", "subs-off"]);

    let dir = std::env::temp_dir().join(format!("ndu-test-{}", std::process::id()));
    nav.state().save(&dir, &nav.disc().id).unwrap();
    let state = DiscState::load(&dir, &nav.disc().id);
    std::fs::remove_dir_all(&dir).unwrap();
    let nav = started(sample(), state);
    assert_eq!(nav.tracks().subtitle, Subtitle::Off);
}

#[test]
fn stale_saved_state_is_dropped() {
    let mut state = DiscState::default();
    state.vars.insert("audio".into(), "fr".into());
    state.vars.insert("bogus".into(), "1".into());
    state.watched.insert("ep99".into());
    let nav = started(sample(), state);
    assert_eq!(nav.state().vars["audio"], "ja");
    assert!(!nav.state().vars.contains_key("bogus"));
    assert!(nav.state().watched.is_empty());
}

#[test]
fn skip_to_main_works_from_a_submenu() {
    let mut nav = started(sample(), DiscState::default());
    press(&mut nav, &[Input::Down, Input::Down, Input::Ok]);
    let cmds = press(&mut nav, &[Input::SkipToMain]);
    assert_eq!(played(&cmds), Some(("all", 0.0)));
}

#[test]
fn timeline_events_fire_on_playback_but_not_on_seek() {
    let mut disc = sample();
    disc.vars.insert("seen".into(), "no".into());
    let set = Action::Set(SetAction {
        var: "seen".into(),
        value: "yes".into(),
    });
    disc.titles.get_mut("ep01").unwrap().events = vec![TimelineEvent {
        at: 60.0,
        actions: vec![set],
    }];

    let mut nav = started(disc, DiscState::default());
    press(&mut nav, &[Input::Down, Input::Ok, Input::Ok]); // ep01

    nav.tick(10.0);
    nav.tick(100.0); // seek past the event
    assert_eq!(nav.state().vars["seen"], "no");
    nav.tick(59.5); // seek back
    nav.tick(60.0);
    assert_eq!(nav.state().vars["seen"], "yes");
}

fn menuless_disc(count: u32) -> Disc {
    let mut titles = std::collections::BTreeMap::new();
    for n in 1..=count {
        titles.insert(
            format!("ep{n:02}"),
            Title {
                name: format!("Episode {n}"),
                number: Some(n),
                playlist: vec![PlayItem {
                    file: format!("STREAM/ep{n:02}.mkv"),
                    in_: None,
                    out: None,
                }],
                events: vec![],
                on_end: None,
                popup: None,
            },
        );
    }
    Disc::from_json(
        &serde_json::json!({
            "ndu": "0.1-dev",
            "id": "00000000-0000-4000-8000-000000000000",
            "title": "No menus",
            "titles": titles,
            "main": "ep01",
        })
        .to_string(),
    )
    .unwrap()
}

#[test]
fn auto_menu_pages_and_plays() {
    let mut nav = started(menuless_disc(25), DiscState::default());
    assert_eq!(screen(&nav), at("_auto1", "t0"));
    assert_eq!(nav.view().unwrap().buttons.len(), 21); // 20 titles + Next

    // Bottom of the left column, then down to Next, onto page 2.
    press(&mut nav, &[Input::Down; 10]);
    assert_eq!(screen(&nav), at("_auto1", "next"));
    press(&mut nav, &[Input::Ok]);
    assert_eq!(screen(&nav), at("_auto2", "t0"));
    let cmds = press(&mut nav, &[Input::Ok]);
    assert_eq!(played(&cmds), Some(("ep21", 0.0)));

    // Back on page 2 after the episode, and Back goes to page 1.
    press(&mut nav, &[Input::TitleEnded]);
    assert_eq!(screen(&nav), at("_auto2", "t0"));
    press(&mut nav, &[Input::Back]);
    assert_eq!(screen(&nav).unwrap().0, "_auto1");
}

#[test]
fn auto_menu_buttons_stay_on_canvas() {
    let nav = started(menuless_disc(45), DiscState::default());
    let disc = nav.disc();
    for scene in disc.scenes.values() {
        for b in &scene.buttons {
            let [x, y, w, h] = b.rect;
            assert!(
                x + w <= disc.canvas.width && y + h <= disc.canvas.height,
                "{}",
                b.id
            );
        }
    }
    assert_eq!(disc.scenes.len(), 3);
    assert!(matches!(nav.mode(), Mode::Menu(_)));
}

/// A disc reads the player's language in `first_play` to pick its default tracks (as Blu-ray
/// discs read the player's language registers); the variable is read-only and never saved.
#[test]
fn first_play_picks_tracks_by_the_players_language() {
    let mut json = serde_json::to_value(sample()).unwrap();
    json["first_play"] = serde_json::json!([
        {"if": {"cond": {"eq": ["player_language", "eng"]},
                "then": [{"set": {"var": "audio", "value": "en"}}]}},
        {"goto": "top"}
    ]);
    let disc: Disc = serde_json::from_value(json).unwrap();
    assert!(
        ndu_core::validate(&disc, None)
            .iter()
            .all(|i| i.severity != ndu_core::Severity::Error),
        "{:?}",
        ndu_core::validate(&disc, None)
    );
    for (lang, audio) in [("eng", "en"), ("jpn", "ja"), ("", "ja")] {
        let mut nav = Navigator::new(disc.clone(), DiscState::default());
        nav.set_player_language(lang);
        nav.start();
        assert_eq!(nav.state().vars["audio"], audio, "player language {lang:?}");
        assert!(!nav.state().vars.contains_key("player_language"));
    }

    let mut bad = disc.clone();
    bad.vars.insert("player_language".into(), "eng".into());
    bad.first_play = vec![Action::Set(SetAction {
        var: "player_language".into(),
        value: "jpn".into(),
    })];
    let errors: Vec<_> = ndu_core::validate(&bad, None)
        .into_iter()
        .filter(|i| i.severity == ndu_core::Severity::Error)
        .collect();
    assert_eq!(errors.len(), 2, "{errors:?}");
}
