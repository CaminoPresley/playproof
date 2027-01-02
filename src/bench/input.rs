//! Recordings of a player's inputs. Each system's own code is in `input_<system>.rs`.
use anyhow::{Context as _, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[cfg(windows)]
pub use super::input_windows::{Replay, is_hung, record};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Input {
    /// A key's place on the keyboard (scan code), plus 0xE000 for the extended keys such as the arrows.
    Key { code: u16, down: bool },
    /// 1 left, 2 right, 3 middle, 4 and 5 the side buttons.
    Button { button: u8, down: bool },
    /// 120 is one notch.
    Wheel { amount: i32, sideways: bool },
    /// The pointer's place in the window: 0,0 is the top left corner and 1,1 the bottom right.
    Point { x: f64, y: f64 },
    /// Mouse movement while the game hides the pointer, as in a first-person game.
    Look { dx: i32, dy: i32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Event {
    /// Seconds since the game's window first came to the front.
    pub at: f64,
    #[serde(flatten)]
    pub input: Input,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Recording {
    /// Scan codes mean the same on every Windows PC, but not on other systems.
    pub system: String,
    pub events: Vec<Event>,
}

const ALT: [u16; 2] = [0x38, 0xE038];
const CONTROL: [u16; 2] = [0x1D, 0xE01D];
pub const TAB: u16 = 0x0F;
const ESCAPE: u16 = 0x01;
/// Left and right Windows key, and the menu key.
const SYSTEM_KEYS: [u16; 3] = [0xE05B, 0xE05C, 0xE05D];

/// Whether this is a key that a game can use.
fn is_key(code: u16) -> bool {
    let real = (1..0xFF).contains(&(code & 0xFF)) && [0, 0xE0].contains(&(code >> 8));
    let fake_shift = code == 0xE02A; // Some keyboards send it around the arrows.
    real && !SYSTEM_KEYS.contains(&code) && !fake_shift
}

/// Whether this is a key for the game, and not one that Windows itself acts on while `held` is down.
pub fn for_the_game(code: u16, held: &Held) -> bool {
    let (alt, control) = (held.has(&ALT), held.has(&CONTROL));
    is_key(code) && !(code == TAB && alt) && !(code == ESCAPE && (alt || control))
}

/// What is wrong with a recording somebody may have edited. It must never do more than a recorder writes down.
fn wrong(events: &[Event]) -> Option<String> {
    let mut held = Held::default();
    events.iter().find_map(|event| {
        let fine = event.at.is_finite()
            && event.at >= 0.0
            && match event.input {
                Input::Key { code, down } => {
                    if down {
                        for_the_game(code, &held)
                    } else {
                        is_key(code)
                    }
                }
                Input::Button { button, .. } => (1..=5).contains(&button),
                Input::Wheel { amount, .. } => amount.unsigned_abs() <= 32_767,
                Input::Point { x, y } => [x, y].iter().all(|place| (0.0..=1.0).contains(place)),
                Input::Look { dx, dy } => dx.unsigned_abs() <= 32_767 && dy.unsigned_abs() <= 32_767,
            };
        held.note(event.input);
        (!fine).then(|| format!("{:?} at {} s is not an input for a game", event.input, event.at))
    })
}

impl Recording {
    pub fn load(path: &Path) -> Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("cannot read the inputs in {}", path.display()))?;
        let mut recording: Self =
            serde_json::from_str(&text).with_context(|| format!("{} is not an input recording", path.display()))?;
        ensure!(
            recording.system == std::env::consts::OS,
            "{} was recorded on {}, and replays only there",
            path.display(),
            recording.system
        );
        recording.events.sort_by(|a, b| a.at.total_cmp(&b.at));
        if let Some(why) = wrong(&recording.events) {
            bail!("{} cannot be replayed: {why}", path.display());
        }
        Ok(recording)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        // One event per line, so that people and agents can read and change it.
        let events: Result<Vec<String>, _> = self.events.iter().map(serde_json::to_string).collect();
        let system = serde_json::to_string(&self.system)?;
        let text = format!("{{\"system\":{system},\"events\":[\n{}\n]}}\n", events?.join(",\n"));
        std::fs::write(path, text).with_context(|| format!("cannot write {}", path.display()))
    }
}

/// Keys and buttons that are down.
#[derive(Default)]
pub struct Held(Vec<Input>);

impl Held {
    pub fn note(&mut self, input: Input) {
        let (up, down) = match input {
            Input::Key { code, down } => (Input::Key { code, down: false }, down),
            Input::Button { button, down } => (Input::Button { button, down: false }, down),
            _ => return,
        };
        self.0.retain(|held| *held != up);
        if down {
            self.0.push(up);
        }
    }

    pub fn has(&self, codes: &[u16]) -> bool {
        self.0.iter().any(|held| matches!(held, Input::Key { code, .. } if codes.contains(code)))
    }

    /// What lets go of everything.
    pub fn release(&mut self) -> Vec<Input> {
        std::mem::take(&mut self.0)
    }
}

#[cfg(not(windows))]
mod elsewhere {
    use super::*;
    use crate::bench::play::Game;
    use std::sync::{Arc, Mutex};

    const WHY: &str = "recording and replaying inputs works only on Windows so far: here playproof cannot reliably \
                       tell that the game's own window is in front, and it must never record or type anywhere else";

    pub enum Replay {}

    impl Replay {
        pub fn start(_recording: &Recording, _game: Arc<Mutex<Vec<u32>>>) -> Result<Self> {
            bail!(WHY)
        }

        pub fn stop(self) -> Result<(), String> {
            match self {}
        }
    }

    pub fn record(_game: &mut Game) -> Result<Recording> {
        bail!(WHY)
    }

    /// Nobody to ask on this system.
    pub fn is_hung(_game: &[u32]) -> bool {
        false
    }

    pub fn supported() -> Result<()> {
        bail!(WHY)
    }
}
#[cfg(not(windows))]
pub use elsewhere::{Replay, is_hung, record, supported};

#[cfg(windows)]
pub fn supported() -> Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recordings_survive_the_file() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("inputs.json");
        let inputs = [
            Input::Key { code: 0xE048, down: true },
            Input::Button { button: 1, down: false },
            Input::Wheel { amount: -120, sideways: false },
            Input::Point { x: 0.25, y: 0.5 },
            Input::Look { dx: -3, dy: 4 },
        ];
        let events = inputs.into_iter().enumerate().map(|(n, input)| Event { at: n as f64, input }).collect();
        let mut recording = Recording { system: std::env::consts::OS.into(), events };
        recording.save(&path).unwrap();
        assert_eq!(Recording::load(&path).unwrap(), recording);
        recording.system = "amiga".into();
        recording.save(&path).unwrap();
        assert!(Recording::load(&path).is_err());
    }

    #[test]
    fn only_inputs_for_the_game_are_replayed() {
        let key = |code| Input::Key { code, down: true };
        let wrong = |inputs: &[Input]| {
            let events: Vec<Event> = inputs.iter().map(|&input| Event { at: 1.0, input }).collect();
            super::wrong(&events).is_some()
        };
        assert!(!wrong(&[key(TAB), key(ESCAPE), key(0x38), key(0x1F), Input::Point { x: 0.0, y: 1.0 }]));
        for bad in [
            &[key(0xE05B)][..],
            &[key(0x38), key(TAB)],
            &[key(0x1D), key(ESCAPE)],
            &[key(0)],
            &[key(0x1234)],
            &[Input::Button { button: 9, down: true }],
            &[Input::Point { x: 5.0, y: 0.5 }],
            &[Input::Key { code: 0xE05B, down: false }],
            &[Input::Key { code: 0xFFFF, down: false }],
            &[Input::Look { dx: i32::MIN, dy: 0 }],
            &[Input::Wheel { amount: i32::MIN, sideways: false }],
        ] {
            assert!(wrong(bad), "{bad:?}");
        }
        assert!(super::wrong(&[Event { at: f64::NAN, input: key(TAB) }]).is_some());
    }

    #[test]
    fn everything_held_is_let_go_once() {
        let mut held = Held::default();
        for down in [true, true, false] {
            held.note(Input::Key { code: 30, down });
        }
        held.note(Input::Key { code: 17, down: true });
        held.note(Input::Key { code: 17, down: true });
        held.note(Input::Button { button: 1, down: true });
        assert!(held.has(&[17]) && !held.has(&[30]));
        assert_eq!(held.release().len(), 2);
        assert!(held.release().is_empty());
    }
}
