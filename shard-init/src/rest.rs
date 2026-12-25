//! Protects the OLED panel: the screen dims and then goes dark when nobody touches the device.
use std::time::Duration;

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Light {
    Full,
    Dim,
    Dark,
}

/// Until dim, until dark. Shard's own pictures stand still, so they go soon; a game may be showing a long scene.
const OURS: [Duration; 2] = [Duration::from_secs(30), Duration::from_secs(60)];
const PROGRAM: [Duration; 2] = [Duration::from_secs(300), Duration::from_secs(600)];

pub fn light(untouched: Duration, screen_is_ours: bool) -> Light {
    let [dim, dark] = if screen_is_ours { OURS } else { PROGRAM };
    match untouched {
        t if t >= dark => Light::Dark,
        t if t >= dim => Light::Dim,
        _ => Light::Full,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_still_picture_goes_sooner_than_a_game() {
        let at = |s, ours| light(Duration::from_secs(s), ours);
        assert_eq!([at(29, true), at(30, true), at(60, true)], [Light::Full, Light::Dim, Light::Dark]);
        assert_eq!([at(299, false), at(300, false), at(600, false)], [Light::Full, Light::Dim, Light::Dark]);
    }
}
