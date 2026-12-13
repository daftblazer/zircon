//! Scripted input for smoke tests, the same in every video core:
//!
//! ```text
//! <core> --script "wait 2; down; ok; wait 3; capture /tmp/a.png; quit" DISC
//! ```
//!
//! Steps: `wait <seconds>`, `capture <file.png>` (the window's own frame), or a button name
//! (see `Button::parse`): up down left right ok back popup top main pause chapter-prev
//! chapter-next quit.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use crate::input::Button;

const CAPTURE_SETTLE: Duration = Duration::from_millis(300);

pub enum Step {
    Wait(Duration),
    Do(Button),
    Capture(PathBuf),
}

pub fn parse(script: &str) -> Result<Vec<Step>, String> {
    script
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            let (cmd, arg) = s.split_once(' ').map_or((s, ""), |(c, a)| (c, a.trim()));
            Ok(match cmd {
                "wait" => Step::Wait(Duration::from_secs_f64(
                    arg.parse().map_err(|_| format!("bad wait {arg:?}"))?,
                )),
                "capture" => Step::Capture(PathBuf::from(arg)),
                other => {
                    Step::Do(Button::parse(other).ok_or(format!("unknown script step {other:?}"))?)
                }
            })
        })
        .collect()
}

/// Run steps on the event loop. `act` presses a button; `capture` asks the renderer to save
/// the next frame to a file.
pub fn run(steps: Vec<Step>, act: impl Fn(Button) + 'static, capture: impl Fn(PathBuf) + 'static) {
    let queue = Rc::new(RefCell::new(VecDeque::from(steps)));
    next(queue, Rc::new(act), Rc::new(capture));
}

fn next(queue: Rc<RefCell<VecDeque<Step>>>, act: Rc<dyn Fn(Button)>, capture: Rc<dyn Fn(PathBuf)>) {
    loop {
        let step = queue.borrow_mut().pop_front();
        match step {
            None => return,
            Some(Step::Wait(d)) => {
                slint::Timer::single_shot(d, move || next(queue, act, capture));
                return;
            }
            Some(Step::Do(a)) => act(a),
            Some(Step::Capture(p)) => {
                // Let the requested frame render before later steps change it.
                capture(p);
                slint::Timer::single_shot(CAPTURE_SETTLE, move || next(queue, act, capture));
                return;
            }
        }
    }
}

pub fn write_png(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), width, height);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header().map_err(|e| e.to_string())?;
    w.write_image_data(rgba).map_err(|e| e.to_string())
}
