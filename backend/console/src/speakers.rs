//! Settings > Sound > Test speakers: a sound from each speaker of the output's setup in turn, with
//! the speaker's name sent to the screen while it plays.
//!
//! The whole test is one WAV file with the setup's channels, played by one `pw-cat`: a receiver
//! that mutes for a moment when a stream starts does so once, in the silence at the beginning.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::sync::mpsc;
use tokio::time::Instant;

use super::Ui;
use super::sound::Channels;

const RATE: u32 = 48_000;
/// Silence first: receivers take a moment to lock on to a new stream.
const LEAD_IN: Duration = Duration::from_millis(1500);
/// Each speaker's sound, and the silence after it.
const SOUND: Duration = Duration::from_millis(1600);
const GAP: Duration = Duration::from_millis(400);
/// The sound fades in and out over this long (no clicks).
const FADE: Duration = Duration::from_millis(40);
/// The loudest sample of a speaker's sound, of full scale: clearly heard, never startling.
const PEAK: f32 = 0.3;
/// The subwoofer's tone.
const SUB_HZ: f32 = 50.0;
/// How long after its last sound the player may take to end.
const END_WAIT: Duration = Duration::from_secs(5);

/// One speaker: its name on screen and its channel in the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Speaker {
    name: &'static str,
    channel: usize,
    sub: bool,
}

const fn speaker(name: &'static str, channel: usize) -> Speaker {
    Speaker {
        name,
        channel,
        sub: false,
    }
}

const SUB: Speaker = Speaker {
    name: "Subwoofer",
    channel: 3,
    sub: true,
};

/// The file's channels: PipeWire's names in the order WAV files have them, and the same as a WAV
/// speaker mask.
fn layout(c: Channels) -> (&'static str, u32) {
    match c {
        Channels::Stereo => ("FL,FR", 0x3),
        Channels::Surround51 => ("FL,FR,FC,LFE,RL,RR", 0x3f),
        Channels::Surround71 => ("FL,FR,FC,LFE,RL,RR,SL,SR", 0x63f),
    }
}

/// The speakers in the order they are heard: once around the room, then the subwoofer.
fn order(c: Channels) -> &'static [Speaker] {
    const STEREO: &[Speaker] = &[speaker("Front left", 0), speaker("Front right", 1)];
    const S51: &[Speaker] = &[
        speaker("Front left", 0),
        speaker("Center", 2),
        speaker("Front right", 1),
        speaker("Surround right", 5),
        speaker("Surround left", 4),
        SUB,
    ];
    const S71: &[Speaker] = &[
        speaker("Front left", 0),
        speaker("Center", 2),
        speaker("Front right", 1),
        speaker("Side right", 7),
        speaker("Rear right", 5),
        speaker("Rear left", 4),
        speaker("Side left", 6),
        SUB,
    ];
    match c {
        Channels::Stereo => STEREO,
        Channels::Surround51 => S51,
        Channels::Surround71 => S71,
    }
}

fn samples(d: Duration) -> usize {
    (d.as_millis() as usize * RATE as usize) / 1000
}

/// When speaker `i` is heard, from the start of the file.
fn starts(i: usize) -> Duration {
    LEAD_IN + (SOUND + GAP) * i as u32
}

/// Pink noise (Paul Kellet's filter over a fixed pseudo-random sequence): easy to place in a room.
fn noise(n: usize) -> Vec<f32> {
    let mut seed = 0x2545_f491_u32;
    let (mut a, mut b, mut c) = (0.0f32, 0.0f32, 0.0f32);
    (0..n)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let white = seed as f32 / u32::MAX as f32 * 2.0 - 1.0;
            a = 0.997_65 * a + white * 0.099_046;
            b = 0.963 * b + white * 0.296_516_4;
            c = 0.57 * c + white * 1.052_691_3;
            a + b + c + white * 0.184_8
        })
        .collect()
}

fn tone(n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| (i as f32 * SUB_HZ * std::f32::consts::TAU / RATE as f32).sin())
        .collect()
}

/// Brings `s` to [`PEAK`], with its ends faded.
fn shaped(mut s: Vec<f32>) -> Vec<f32> {
    let top = s.iter().fold(f32::EPSILON, |m, v| m.max(v.abs()));
    let (n, fade) = (s.len(), samples(FADE));
    for (i, v) in s.iter_mut().enumerate() {
        let edge = (i.min(n - 1 - i) as f32 / fade as f32).min(1.0);
        *v *= PEAK / top * edge;
    }
    s
}

/// The test as a WAV file: 16 bit, the setup's channels with their speaker mask.
fn wav(c: Channels) -> Vec<u8> {
    let (names, mask) = layout(c);
    let channels = names.split(',').count();
    let speakers = order(c);
    let frames = samples(starts(speakers.len()));
    let mut pcm = vec![0i16; frames * channels];
    let (noise, tone) = (shaped(noise(samples(SOUND))), shaped(tone(samples(SOUND))));
    for (i, s) in speakers.iter().enumerate() {
        let from = samples(starts(i));
        for (k, v) in if s.sub { &tone } else { &noise }.iter().enumerate() {
            pcm[(from + k) * channels + s.channel] = (v * f32::from(i16::MAX)) as i16;
        }
    }
    let data = (pcm.len() * 2) as u32;
    let block = (channels * 2) as u16;
    let mut f = Vec::with_capacity(data as usize + 68);
    f.extend(b"RIFF");
    f.extend((60 + data).to_le_bytes());
    f.extend(b"WAVEfmt ");
    f.extend(40u32.to_le_bytes());
    f.extend(0xfffe_u16.to_le_bytes()); // WAVE_FORMAT_EXTENSIBLE
    f.extend((channels as u16).to_le_bytes());
    f.extend(RATE.to_le_bytes());
    f.extend((RATE * u32::from(block)).to_le_bytes());
    f.extend(block.to_le_bytes());
    f.extend(16u16.to_le_bytes());
    f.extend(22u16.to_le_bytes());
    f.extend(16u16.to_le_bytes());
    f.extend(mask.to_le_bytes());
    // KSDATAFORMAT_SUBTYPE_PCM
    f.extend([
        1, 0, 0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71,
    ]);
    f.extend(b"data");
    f.extend(data.to_le_bytes());
    for s in pcm {
        f.extend(s.to_le_bytes());
    }
    f
}

/// A test that is playing.
pub struct SpeakerTest {
    task: tokio::task::JoinHandle<()>,
    file: PathBuf,
}

impl SpeakerTest {
    /// Plays the test with `player`; the screen hears of each speaker, then of the end.
    pub fn start(player: String, file: PathBuf, c: Channels, ui: mpsc::Sender<Ui>) -> SpeakerTest {
        let path = file.clone();
        let task = tokio::spawn(async move {
            let ok = play(&player, &path, c, &ui).await;
            let _ = std::fs::remove_file(&path);
            let _ = ui.send(Ui::SpeakerTest { speaker: None }).await;
            if !ok {
                let message = "The speaker test couldn't play".into();
                let _ = ui.send(Ui::Info { message }).await;
            }
        });
        SpeakerTest { task, file }
    }

    /// Silence now (the player ends with its task); nothing more is sent to the screen.
    pub async fn stop(self) {
        self.task.abort();
        let _ = self.task.await;
        let _ = std::fs::remove_file(&self.file);
    }
}

/// Whether the player ran and ended well.
async fn play(player: &str, file: &Path, c: Channels, ui: &mpsc::Sender<Ui>) -> bool {
    let say = |s: &str| {
        ui.send(Ui::SpeakerTest {
            speaker: Some(s.into()),
        })
    };
    let _ = say("").await;
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if std::fs::write(file, wav(c)).is_err() {
        return false;
    }
    let Ok(mut child) = tokio::process::Command::new(player)
        .args(["--playback", "--channel-map", layout(c).0])
        .arg(file)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
    else {
        return false;
    };
    let begin = Instant::now();
    for (i, s) in order(c).iter().enumerate() {
        tokio::select! {
            end = child.wait() => return end.is_ok_and(|e| e.success()),
            () = tokio::time::sleep_until(begin + starts(i)) => {}
        }
        let _ = say(s.name).await;
    }
    let end = begin + starts(order(c).len()) + END_WAIT;
    match tokio::time::timeout_at(end, child.wait()).await {
        Ok(end) => end.is_ok_and(|e| e.success()),
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Which channels have sound between two moments of the file.
    fn heard(file: &[u8], channels: usize, from: Duration, to: Duration) -> Vec<usize> {
        let frame = |i: usize, c: usize| {
            let at = 68 + (i * channels + c) * 2;
            i16::from_le_bytes([file[at], file[at + 1]])
        };
        (0..channels)
            .filter(|c| (samples(from)..samples(to)).any(|i| frame(i, *c) != 0))
            .collect()
    }

    #[test]
    fn each_speaker_is_heard_alone_at_its_time() {
        for c in Channels::ALL {
            let (names, mask) = layout(c);
            let channels = names.split(',').count();
            assert_eq!(mask.count_ones() as usize, channels);
            let file = wav(c);
            assert_eq!(heard(&file, channels, Duration::ZERO, LEAD_IN), [0usize; 0]);
            for (i, s) in order(c).iter().enumerate() {
                let (from, to) = (starts(i), starts(i) + SOUND);
                assert_eq!(heard(&file, channels, from, to), [s.channel], "{}", s.name);
                assert_eq!(heard(&file, channels, to, to + GAP), [0usize; 0]);
            }
            // Every channel has its turn, once.
            let mut all: Vec<usize> = order(c).iter().map(|s| s.channel).collect();
            all.sort_unstable();
            assert_eq!(all, (0..channels).collect::<Vec<_>>());
            assert_eq!(
                names.split(',').position(|n| n == "LFE").is_some(),
                channels > 2
            );
        }
    }

    #[tokio::test]
    async fn the_screen_hears_of_the_end_and_of_a_player_that_fails() {
        let dir = std::env::temp_dir().join(format!("zircon-speakers-{}", std::process::id()));
        for (player, fails) in [("true", false), ("false", true), ("/no/such/player", true)] {
            let (tx, mut rx) = mpsc::channel(8);
            let file = dir.join("t.wav");
            let test = SpeakerTest::start(player.into(), file.clone(), Channels::Stereo, tx);
            let mut got = Vec::new();
            while let Some(u) = rx.recv().await {
                got.push(match u {
                    Ui::SpeakerTest { speaker } => format!("{speaker:?}"),
                    Ui::Info { .. } => "failed".into(),
                    _ => "other".into(),
                });
            }
            let mut want = vec!["Some(\"\")", "None"];
            if fails {
                want.push("failed");
            }
            assert_eq!(got, want, "{player}");
            assert!(!file.exists());
            test.stop().await;
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
