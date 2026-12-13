//! Menus that behave like Blu-ray menus: the selected-button register, intros, timeouts,
//! per-title pop-ups, and tracks matched by name and forced flag.

use odu_core::nav::{Mode, Subtitle, TrackMatch};
use odu_core::{Command, Disc, DiscState, Input, Navigator};

fn disc() -> Disc {
    Disc::from_json(
        &serde_json::json!({
            "odu": odu_core::FORMAT_VERSION,
            "id": "3b6f1c2e-0000-4000-8000-000000000001",
            "title": "Test",
            "profile": "ODV 1.0",
            "tracks": {
                "audio": [{"id": "jpn", "lang": "jpn", "label": "Japanese"}],
                "subtitle": [
                    {"id": "eng", "lang": "eng", "label": "English"},
                    {"id": "eng-signs", "lang": "eng", "label": "Signs & Songs", "title": "signs"}
                ]
            },
            "vars": {"audio": "jpn", "subs": "eng"},
            "titles": {
                "t1": {"name": "One", "playlist": [{"file": "STREAM/t1.mkv"}]},
                "t2": {"name": "Two", "playlist": [{"file": "STREAM/t2.mkv"}], "popup": "pop2"}
            },
            "main": "t1",
            "top_menu": "top",
            "popup": "pop",
            "scenes": {
                "top": {
                    "background": {"image": "ART/top.png"},
                    "intro": "MENU/intro.mkv",
                    "timeout": {"seconds": 30, "actions": [{"play": {"title": "t1"}}]},
                    "fade_in": 0.5,
                    "focus": "a",
                    "buttons": [
                        {"id": "a", "label": "One", "rect": [0, 0, 10, 10], "down": "b", "actions": [{"play": {"title": "t1"}}]},
                        {"id": "b", "label": "Two", "rect": [0, 20, 10, 10], "up": "a", "down": "c", "actions": [{"play": {"title": "t2"}}]},
                        {"id": "c", "label": "Other", "rect": [0, 40, 10, 10], "up": "b", "actions": [{"goto": "other"}]}
                    ]
                },
                "other": {
                    "background": {"image": "ART/other.png"},
                    "always_focus": true,
                    "focus": "x",
                    "back": [{"goto": "top"}],
                    "buttons": [
                        {"id": "x", "label": "X", "rect": [0, 0, 10, 10], "down": "y"},
                        {"id": "y", "label": "Y", "rect": [0, 20, 10, 10], "up": "x", "actions": [{"play": {"title": "t1"}}]}
                    ]
                },
                "pop": {"overlay": true, "focus": "p", "buttons": [{"id": "p", "label": "P", "rect": [0, 0, 10, 10]}]},
                "pop2": {"overlay": true, "focus": "q", "buttons": [{"id": "q", "label": "Q", "rect": [0, 0, 10, 10]}]}
            }
        })
        .to_string(),
    )
    .unwrap()
}

fn screen(nav: &Navigator) -> Option<(String, String)> {
    let v = nav.view()?;
    let f = v
        .buttons
        .iter()
        .find(|b| b.focused)
        .map(|b| b.button.id.clone())
        .unwrap_or_default();
    Some((v.id.to_string(), f))
}

fn at(scene: &str, focus: &str) -> Option<(String, String)> {
    Some((scene.into(), focus.into()))
}

fn press(nav: &mut Navigator, inputs: &[Input]) -> Vec<Command> {
    inputs.iter().flat_map(|i| nav.handle(*i)).collect()
}

fn started() -> (Navigator, Vec<Command>) {
    let mut nav = Navigator::new(disc(), DiscState::default());
    let cmds = nav.start();
    (nav, cmds)
}

#[test]
fn the_disc_is_valid() {
    let issues: Vec<_> = odu_core::validate(&disc(), None)
        .into_iter()
        .filter(|i| i.severity == odu_core::Severity::Error)
        .collect();
    assert!(issues.is_empty(), "{issues:?}");
}

#[test]
fn intro_plays_once_then_the_menu() {
    let (mut nav, cmds) = started();
    assert_eq!(
        cmds,
        vec![Command::PlayIntro {
            file: "MENU/intro.mkv".into()
        }]
    );
    assert!(matches!(nav.mode(), Mode::Intro(_)));
    assert!(nav.view().is_none(), "nothing is drawn over an intro");
    assert!(
        press(&mut nav, &[Input::Down]).is_empty(),
        "buttons wait for the menu"
    );
    press(&mut nav, &[Input::IntroEnded]);
    assert_eq!(screen(&nav), at("top", "a"));
    // Once per insert: coming back doesn't play it again.
    press(&mut nav, &[Input::Down, Input::Down, Input::Ok]);
    assert_eq!(screen(&nav), at("other", "x"));
    let cmds = press(&mut nav, &[Input::Back]);
    assert!(!cmds.iter().any(|c| matches!(c, Command::PlayIntro { .. })));
    assert!(matches!(nav.mode(), Mode::Menu(_)));
}

#[test]
fn ok_skips_the_intro() {
    let (mut nav, _) = started();
    press(&mut nav, &[Input::Ok]);
    assert_eq!(screen(&nav), at("top", "a"));
}

#[test]
fn a_menu_reopens_on_the_last_selected_button_like_psr10() {
    let (mut nav, _) = started();
    press(&mut nav, &[Input::IntroEnded, Input::Down]);
    let cmds = press(&mut nav, &[Input::Ok]); // plays t2
    assert!(
        cmds.iter()
            .any(|c| matches!(c, Command::Play { title, .. } if title == "t2"))
    );
    press(&mut nav, &[Input::TitleEnded]);
    assert_eq!(
        screen(&nav),
        at("top", "b"),
        "back on the button that played it"
    );

    // Another menu in between: the register is that menu's now, so top opens on its default.
    press(&mut nav, &[Input::Down, Input::Ok]); // other
    assert_eq!(screen(&nav), at("other", "x"));
    press(&mut nav, &[Input::Back]);
    assert_eq!(
        screen(&nav),
        at("top", "a"),
        "a jump to top: the register is other's, so top's default"
    );
    press(
        &mut nav,
        &[Input::Down, Input::Down, Input::Ok, Input::Down, Input::Ok],
    ); // other, then y plays t1
    press(&mut nav, &[Input::TitleEnded]);
    assert_eq!(
        screen(&nav),
        at("other", "x"),
        "always_focus ignores the register"
    );
    press(&mut nav, &[Input::TopMenu]);
    assert_eq!(screen(&nav), at("top", "a"), "the register was other's");
}

#[test]
fn timeout_runs_the_scene_s_actions() {
    let (mut nav, _) = started();
    press(&mut nav, &[Input::IntroEnded]);
    let cmds = press(&mut nav, &[Input::Timeout]);
    assert!(
        cmds.iter()
            .any(|c| matches!(c, Command::Play { title, .. } if title == "t1"))
    );
}

#[test]
fn each_title_can_have_its_own_popup() {
    let (mut nav, _) = started();
    press(&mut nav, &[Input::IntroEnded, Input::Ok, Input::Popup]);
    assert_eq!(screen(&nav), at("pop", "p"));
    press(
        &mut nav,
        &[
            Input::Popup,
            Input::TopMenu,
            Input::Down,
            Input::Ok,
            Input::Popup,
        ],
    );
    assert_eq!(screen(&nav), at("pop2", "q"), "t2 has its own pop-up");
}

#[test]
fn tracks_match_by_name_too() {
    let (mut nav, _) = started();
    press(&mut nav, &[Input::IntroEnded]);
    let t = nav.tracks();
    assert_eq!(t.audio, Some(TrackMatch::from("jpn")));
    assert_eq!(t.subtitle, Subtitle::Track(TrackMatch::from("eng")));
    let signs = TrackMatch {
        lang: "eng".into(),
        title: Some("signs".into()),
        forced: None,
    };
    assert!(signs.matches_rest("English [Signs & Songs]", false));
    assert!(!signs.matches_rest("English", false));
}

#[test]
fn a_profile_disc_may_only_use_the_profile_s_codecs() {
    let mut d = disc();
    d.requires = vec!["codec:hevc".into()];
    let errors: Vec<_> = odu_core::validate(&d, None)
        .into_iter()
        .filter(|i| i.severity == odu_core::Severity::Error && i.path == "requires[0]")
        .collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    d.profile = Some("ODV 2.0".into());
    assert!(
        odu_core::validate(&d, None)
            .iter()
            .any(|i| i.path == "profile")
    );
}

#[test]
fn a_scene_without_buttons_is_a_still_screen() {
    let mut d = disc();
    let s = d.scenes.get_mut("other").unwrap();
    s.buttons.clear();
    s.focus.clear();
    let issues = odu_core::validate(&d, None);
    assert!(
        !issues
            .iter()
            .any(|i| i.severity == odu_core::Severity::Error && i.path.starts_with("scenes.other")),
        "{issues:?}"
    );
    let mut nav = Navigator::new(d, DiscState::default());
    nav.start();
    press(
        &mut nav,
        &[Input::IntroEnded, Input::Down, Input::Down, Input::Ok],
    );
    assert_eq!(screen(&nav), at("other", ""));
    press(&mut nav, &[Input::Down, Input::Ok, Input::Back]);
    assert_eq!(screen(&nav), at("top", "a"), "Back still leaves it");
}
