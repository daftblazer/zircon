//! Protects the OLED panel: the screen dims and then goes dark when nobody touches the device.
use std::time::Duration;

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Light {
    Full,
    Dim,
    Dark,
}

/// Without a button or stick. Long enough for a game's scenes.
const DIM_AFTER: Duration = Duration::from_secs(300);
const DARK_AFTER: Duration = Duration::from_secs(600);

pub fn light(untouched: Duration) -> Light {
    match untouched {
        t if t >= DARK_AFTER => Light::Dark,
        t if t >= DIM_AFTER => Light::Dim,
        _ => Light::Full,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_dim_then_dark() {
        let at = |s| light(Duration::from_secs(s));
        assert_eq!([at(299), at(300), at(599), at(600)], [Light::Full, Light::Dim, Light::Dim, Light::Dark]);
    }
}
