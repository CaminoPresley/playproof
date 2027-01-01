//! Records and replays inputs on Windows, only ever while the game's own window is in front.
use super::input::{Event, Held, Input, Recording};
use super::play::Game;
use anyhow::{Result, ensure};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Gdi::{ClientToScreen, ScreenToClient};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Input::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, w};

const ALT: [u16; 2] = [0x38, 0xE038];
const CONTROL: [u16; 2] = [0x1D, 0xE01D];
const TAB: u16 = 0x0F;
const ESCAPE: u16 = 0x01;
/// Left and right Windows key, and the menu key.
const SYSTEM_KEYS: [u16; 3] = [0xE05B, 0xE05C, 0xE05D];
/// Mouse movements closer together than this are stored as one.
const MERGE: f64 = 0.004;

/// The game's window, when it is the one in front.
fn front(game: &[u32]) -> Option<HWND> {
    let window = unsafe { GetForegroundWindow() };
    belongs(window, game).then_some(window)
}

fn belongs(window: HWND, game: &[u32]) -> bool {
    let mut pid = 0;
    !window.is_invalid() && unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) } != 0 && game.contains(&pid)
}

/// Whether a visible window of the game has stopped answering Windows.
pub fn is_hung(game: &[u32]) -> bool {
    unsafe extern "system" fn look(window: HWND, state: LPARAM) -> BOOL {
        let (game, hung) = unsafe { &mut *(state.0 as *mut (&[u32], bool)) };
        *hung =
            belongs(window, game) && unsafe { IsWindowVisible(window).as_bool() && IsHungAppWindow(window).as_bool() };
        (!*hung).into()
    }
    let mut state = (game, false);
    // It reports an error when `look` stops early, which is how a hung window is found.
    let _ = unsafe { EnumWindows(Some(look), LPARAM(&raw mut state as isize)) };
    state.1
}

/// The pointer, when the game shows it.
fn pointer() -> Option<POINT> {
    let mut info = CURSORINFO { cbSize: size_of::<CURSORINFO>() as u32, ..Default::default() };
    unsafe { GetCursorInfo(&mut info) }.ok()?;
    (info.flags == CURSOR_SHOWING).then_some(info.ptScreenPos)
}

/// A point on the screen as a share of the window, when the game's window is what is there.
fn share(window: HWND, mut point: POINT, game: &[u32]) -> Option<(f64, f64)> {
    let mut size = RECT::default();
    unsafe {
        if !belongs(WindowFromPoint(point), game) || !ScreenToClient(window, &mut point).as_bool() {
            return None;
        }
        GetClientRect(window, &mut size).ok()?;
    }
    let (x, y) = (f64::from(point.x) / f64::from(size.right), f64::from(point.y) / f64::from(size.bottom));
    // Outside is the window's frame, with its close button.
    ((0.0..1.0).contains(&x) && (0.0..1.0).contains(&y)).then_some((x, y))
}

/// Records until the game ends. Windows is asked for inputs only while the game is in front, so what is typed
/// anywhere else never even reaches playproof.
pub fn record(game: &mut Game) -> Result<Recording> {
    let mut recorder = Recorder::new()?;
    let mut checked = Instant::now();
    loop {
        let alive = game.family.alive.lock().unwrap().clone();
        recorder.listen(front(&alive), &alive)?;
        recorder.take_waiting(&alive);
        if checked.elapsed() > Duration::from_millis(500) {
            checked = Instant::now();
            game.family.update();
            if game.ended()?.is_some() {
                break;
            }
        }
        // Wakes up at once for an input, and otherwise to look whether the game is still in front.
        unsafe { MsgWaitForMultipleObjects(None, false, 5, QS_ALLINPUT) };
    }
    recorder.listen(None, &[])?;
    Ok(Recording { system: "windows".into(), events: std::mem::take(&mut recorder.events) })
}

struct Recorder {
    /// An invisible window that Windows sends the inputs to.
    inbox: HWND,
    listening: Option<HWND>,
    /// When the game first came to the front.
    start: Option<Instant>,
    held: Held,
    events: Vec<Event>,
}

impl Recorder {
    fn new() -> Result<Self> {
        let inbox = unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let style = (WINDOW_EX_STYLE(0), WINDOW_STYLE(0));
            CreateWindowExW(style.0, w!("STATIC"), None, style.1, 0, 0, 0, 0, Some(HWND_MESSAGE), None, None, None)?
        };
        Ok(Self { inbox, listening: None, start: None, held: Held::default(), events: vec![] })
    }

    /// Starts listening when the game comes to the front, and stops when it leaves.
    fn listen(&mut self, front: Option<HWND>, game: &[u32]) -> Result<()> {
        if front.is_some() != self.listening.is_some() {
            let (flags, target) =
                if front.is_some() { (RIDEV_INPUTSINK, self.inbox) } else { (RIDEV_REMOVE, HWND::default()) };
            // Usage 6 is a keyboard and 2 a mouse.
            let device = |usage| RAWINPUTDEVICE { usUsagePage: 1, usUsage: usage, dwFlags: flags, hwndTarget: target };
            unsafe { RegisterRawInputDevices(&[device(6), device(2)], size_of::<RAWINPUTDEVICE>() as u32)? };
            if front.is_none() {
                self.take_waiting(game);
                // Nobody will tell us when these are let go.
                for input in self.held.release() {
                    self.push(input);
                }
            } else if self.start.is_none() {
                self.start = Some(Instant::now());
            }
        }
        self.listening = front;
        Ok(())
    }

    fn take_waiting(&mut self, game: &[u32]) {
        let mut message = MSG::default();
        while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
            if message.message == WM_INPUT {
                // Checked for every single input, because the player may have switched a moment ago.
                if let (Some(window), Some(data)) = (front(game), read(HRAWINPUT(message.lParam.0 as _))) {
                    self.take(&data, window, game);
                }
            }
            // Windows cleans up after an input here.
            unsafe { DispatchMessageW(&message) };
        }
    }

    fn take(&mut self, data: &RAWINPUT, window: HWND, game: &[u32]) {
        if data.header.dwType == RIM_TYPEKEYBOARD.0 {
            let key = unsafe { data.data.keyboard };
            if let Some(input) = self.key(key.MakeCode, u32::from(key.Flags)) {
                self.push(input);
            }
        } else if data.header.dwType == RIM_TYPEMOUSE.0 {
            let mouse = unsafe { data.data.mouse };
            let buttons = unsafe { mouse.Anonymous.Anonymous };
            match pointer() {
                Some(point) => match share(window, point, game) {
                    Some((x, y)) => self.push(Input::Point { x, y }),
                    // On another window or the frame. Only letting go still counts.
                    None => return self.buttons(buttons.usButtonFlags, buttons.usButtonData, false),
                },
                None if mouse.usFlags.0 & MOUSE_MOVE_ABSOLUTE.0 == 0 && (mouse.lLastX, mouse.lLastY) != (0, 0) => {
                    self.push(Input::Look { dx: mouse.lLastX, dy: mouse.lLastY });
                }
                None => {}
            }
            self.buttons(buttons.usButtonFlags, buttons.usButtonData, true);
        }
    }

    /// None for keys that belong to Windows, not to the game.
    fn key(&self, code: u16, flags: u32) -> Option<Input> {
        // 0xE1 starts the Pause key's odd sequence. 0 and 0xFF are not real keys.
        if flags & RI_KEY_E1 != 0 || code == 0 || code >= 0xFF {
            return None;
        }
        let code = if flags & RI_KEY_E0 != 0 { code | 0xE000 } else { code };
        let down = flags & RI_KEY_BREAK == 0;
        let (alt, control) = (self.held.has(&ALT), self.held.has(&CONTROL));
        let switches = SYSTEM_KEYS.contains(&code)
            || code == 0xE02A // A fake Shift some keyboards send around the arrows.
            || (code == TAB && alt)
            || (code == ESCAPE && (alt || control));
        (!switches).then_some(Input::Key { code, down })
    }

    fn buttons(&mut self, flags: u16, data: u16, on_game: bool) {
        for button in 0..5u8 {
            let (down, up) = (flags >> (button * 2) & 1 != 0, flags >> (button * 2 + 1) & 1 != 0);
            if down && on_game {
                self.push(Input::Button { button: button + 1, down: true });
            }
            if up {
                self.push(Input::Button { button: button + 1, down: false });
            }
        }
        for (flag, sideways) in [(0x400, false), (0x800, true)] {
            if flags & flag != 0 && on_game {
                self.push(Input::Wheel { amount: i32::from(data as i16), sideways });
            }
        }
    }

    fn push(&mut self, input: Input) {
        let Some(start) = self.start else { return };
        let at = (start.elapsed().as_secs_f64() * 10_000.0).round() / 10_000.0;
        self.held.note(input);
        // A mouse reports up to 8000 times a second.
        if let Some(last) = self.events.last_mut().filter(|last| at - last.at < MERGE) {
            match (&mut last.input, input) {
                (Input::Look { dx, dy }, Input::Look { dx: x, dy: y }) => {
                    (*dx, *dy) = (*dx + x, *dy + y);
                    return;
                }
                (old @ Input::Point { .. }, Input::Point { .. }) => {
                    *old = input;
                    return;
                }
                _ => {}
            }
        }
        if let Input::Point { .. } = input
            && self.events.iter().rev().find(|event| matches!(event.input, Input::Point { .. })).map(|e| e.input)
                == Some(input)
        {
            return;
        }
        self.events.push(Event { at, input });
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        let _ = self.listen(None, &[]);
        let _ = unsafe { DestroyWindow(self.inbox) };
    }
}

fn read(handle: HRAWINPUT) -> Option<RAWINPUT> {
    let mut data = RAWINPUT::default();
    let mut size = size_of::<RAWINPUT>() as u32;
    let header = size_of::<RAWINPUTHEADER>() as u32;
    let read = unsafe { GetRawInputData(handle, RID_INPUT, Some((&raw mut data).cast()), &mut size, header) };
    (read != u32::MAX && read > 0).then_some(data)
}

/// Sends a recording to the game, in its own thread.
pub struct Replay {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<Result<(), String>>,
}

impl Replay {
    pub fn start(recording: &Recording, game: Arc<Mutex<Vec<u32>>>) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let (events, flag) = (recording.events.clone(), stop.clone());
        ensure!(!events.is_empty(), "the input recording is empty");
        let thread = std::thread::spawn(move || {
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
            let mut held = Held::default();
            let result = replay(&events, &game, &flag, &mut held);
            // A key left down would go on in whatever the user does next. Letting go is the one thing that is sent
            // wherever the focus is.
            for input in held.release() {
                let _ = send(input, None);
            }
            result
        });
        Ok(Self { stop, thread })
    }

    /// Ends the replay with the run. An error says why the game did not get all inputs that were due.
    pub fn stop(self) -> Result<(), String> {
        self.stop.store(true, Ordering::Relaxed);
        self.thread.join().unwrap_or_else(|_| Err("the input replay crashed".into()))
    }
}

fn replay(events: &[Event], game: &Mutex<Vec<u32>>, stop: &AtomicBool, held: &mut Held) -> Result<(), String> {
    let in_front = || front(&game.lock().unwrap());
    while in_front().is_none() {
        if stop.load(Ordering::Relaxed) {
            return Err("no input was sent, because the game's window never came to the front".into());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let start = Instant::now();
    for event in events {
        loop {
            let left = event.at - start.elapsed().as_secs_f64();
            if stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            // Looked at while waiting too, so leaving and coming back in between is noticed.
            let Some(window) = in_front() else {
                // The end of the game takes its window away a moment before the run is over.
                std::thread::sleep(Duration::from_millis(500));
                if stop.load(Ordering::Relaxed) || game.lock().unwrap().is_empty() {
                    return Ok(());
                }
                let at = start.elapsed().as_secs_f64();
                return Err(format!(
                    "the input replay stopped after {at:.1} s, because the game was no longer in front"
                ));
            };
            if left > 0.0 {
                std::thread::sleep(Duration::from_secs_f64(left.min(0.01)));
                continue;
            }
            let pressed = matches!(event.input, Input::Button { down: true, .. } | Input::Wheel { .. });
            if pressed && !under_pointer(&game.lock().unwrap()) {
                return Err(format!(
                    "the input replay stopped at {:.1} s: a click would have missed the game",
                    event.at
                ));
            }
            held.note(event.input);
            send(event.input, Some(window))?;
            break;
        }
    }
    Ok(())
}

fn under_pointer(game: &[u32]) -> bool {
    let mut point = POINT::default();
    unsafe { GetCursorPos(&mut point).is_ok() && belongs(WindowFromPoint(point), game) }
}

fn send(input: Input, window: Option<HWND>) -> Result<(), String> {
    let packet = match input {
        Input::Key { code, down } => {
            let extended = if code & 0xE000 != 0 { KEYEVENTF_EXTENDEDKEY } else { KEYBD_EVENT_FLAGS(0) };
            let up = if down { KEYBD_EVENT_FLAGS(0) } else { KEYEVENTF_KEYUP };
            let ki =
                KEYBDINPUT { wScan: code & 0xFF, dwFlags: KEYEVENTF_SCANCODE | extended | up, ..Default::default() };
            INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki } }
        }
        Input::Button { button, down } => {
            let (press, release, data) = match button {
                1 => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, 0),
                2 => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, 0),
                3 => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, 0),
                side => (MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, i32::from(side) - 3),
            };
            mouse(0, 0, data, if down { press } else { release })
        }
        Input::Wheel { amount, sideways } => {
            mouse(0, 0, amount, if sideways { MOUSEEVENTF_HWHEEL } else { MOUSEEVENTF_WHEEL })
        }
        Input::Look { dx, dy } => mouse(dx, dy, 0, MOUSEEVENTF_MOVE),
        Input::Point { x, y } => {
            let Some((x, y)) = window.and_then(|window| on_screen(window, x, y)) else { return Ok(()) };
            mouse(x, y, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK)
        }
    };
    match unsafe { SendInput(&[packet], size_of::<INPUT>() as i32) } {
        0 => Err("Windows refused the input, as it does when the game runs as administrator".into()),
        _ => Ok(()),
    }
}

fn mouse(dx: i32, dy: i32, data: i32, flags: MOUSE_EVENT_FLAGS) -> INPUT {
    let mi = MOUSEINPUT { dx, dy, mouseData: data as u32, dwFlags: flags, ..Default::default() };
    INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi } }
}

/// A place in the window, in the 0 to 65535 that Windows spreads over all screens.
fn on_screen(window: HWND, x: f64, y: f64) -> Option<(i32, i32)> {
    let mut size = RECT::default();
    unsafe { GetClientRect(window, &mut size) }.ok()?;
    let mut point = POINT { x: (x * f64::from(size.right)) as i32, y: (y * f64::from(size.bottom)) as i32 };
    let all = |metric| unsafe { GetSystemMetrics(metric) };
    let place = |at: i32, from: i32, size: i32| ((f64::from(at - from) + 0.5) * 65536.0 / f64::from(size)) as i32;
    unsafe { ClientToScreen(window, &mut point) }.as_bool().then(|| {
        (
            place(point.x, all(SM_XVIRTUALSCREEN), all(SM_CXVIRTUALSCREEN)),
            place(point.y, all(SM_YVIRTUALSCREEN), all(SM_CYVIRTUALSCREEN)),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recorder() -> Recorder {
        let mut recorder = Recorder::new().unwrap();
        recorder.start = Some(Instant::now());
        recorder
    }

    #[test]
    fn keys_of_windows_itself_are_left_out() {
        let mut recorder = recorder();
        assert_eq!(recorder.key(0x11, 0), Some(Input::Key { code: 0x11, down: true }));
        assert_eq!(recorder.key(0x48, RI_KEY_E0 | RI_KEY_BREAK), Some(Input::Key { code: 0xE048, down: false }));
        assert_eq!(recorder.key(0x5B, RI_KEY_E0), None);
        assert!(recorder.key(TAB, 0).is_some());
        recorder.push(Input::Key { code: 0x38, down: true });
        assert_eq!(recorder.key(TAB, 0), None);
    }

    #[test]
    fn leaving_the_game_lets_go_of_every_key() {
        let mut recorder = recorder();
        recorder.push(Input::Key { code: 0x11, down: true });
        // Nothing is registered with Windows here, as the window was never really in front.
        recorder.listening = Some(HWND::default());
        recorder.listen(None, &[]).unwrap();
        assert_eq!(recorder.events.last().unwrap().input, Input::Key { code: 0x11, down: false });
    }

    #[test]
    fn nothing_is_recorded_or_sent_without_the_game_in_front() {
        // Process 0 owns no window.
        assert!(front(&[0]).is_none() && !is_hung(&[0]));
        let event = Event { at: 0.0, input: Input::Key { code: 0x11, down: true } };
        let recording = Recording { system: "windows".into(), events: vec![event] };
        let replay = Replay::start(&recording, Arc::new(Mutex::new(vec![0]))).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        assert!(replay.stop().unwrap_err().contains("never came to the front"));
    }

    #[test]
    fn fast_mouse_movement_is_merged() {
        let mut recorder = recorder();
        for _ in 0..3 {
            recorder.push(Input::Look { dx: 2, dy: -1 });
        }
        let total: i32 =
            recorder.events.iter().map(|e| if let Input::Look { dx, .. } = e.input { dx } else { 0 }).sum();
        assert_eq!(total, 6);
        recorder.buttons(0b01, 0, true);
        recorder.buttons(0b10, 0, true);
        recorder.buttons(0b01, 0, false);
        let clicks = recorder.events.iter().filter(|event| matches!(event.input, Input::Button { .. })).count();
        assert_eq!(clicks, 2, "a click beside the game is not recorded");
    }
}
