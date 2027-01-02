//! Native Windows XInput + keyboard fallback mapped to Xbox 360 `XamInput*` structures.

use std::time::{Duration, Instant};

#[cfg(windows)]
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
#[cfg(windows)]
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_BACK, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SPACE, VK_UP,
};
#[cfg(windows)]
use windows_sys::Win32::UI::Input::XboxController::{
    XINPUT_GAMEPAD, XINPUT_STATE, XINPUT_VIBRATION, XInputGetState, XInputSetState,
};

/// Xbox 360 gamepad button bitmasks (identical to Windows XInput).
pub mod buttons {
    pub const DPAD_UP: u16 = 0x0001;
    pub const DPAD_DOWN: u16 = 0x0002;
    pub const DPAD_LEFT: u16 = 0x0004;
    pub const DPAD_RIGHT: u16 = 0x0008;
    pub const START: u16 = 0x0010;
    pub const BACK: u16 = 0x0020;
    pub const LEFT_THUMB: u16 = 0x0040;
    pub const RIGHT_THUMB: u16 = 0x0080;
    pub const LEFT_SHOULDER: u16 = 0x0100;
    pub const RIGHT_SHOULDER: u16 = 0x0200;
    pub const A: u16 = 0x1000;
    pub const B: u16 = 0x2000;
    pub const X: u16 = 0x4000;
    pub const Y: u16 = 0x8000;
}

pub const ERROR_DEVICE_NOT_CONNECTED: u32 = 1167;

/// Host-endian representation of Xbox 360 `X_INPUT_GAMEPAD` (12 bytes on guest).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GamepadState {
    pub buttons: u16,
    pub left_trigger: u8,
    pub right_trigger: u8,
    pub thumb_lx: i16,
    pub thumb_ly: i16,
    pub thumb_rx: i16,
    pub thumb_ry: i16,
}

/// Host-endian representation of Xbox 360 `X_INPUT_STATE` (16 bytes big-endian on guest).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ControllerState {
    pub packet_number: u32,
    pub gamepad: GamepadState,
}

impl ControllerState {
    /// Serializes to the exact 16-byte big-endian `X_INPUT_STATE` layout expected by Xbox 360 games.
    pub fn to_guest_be(&self) -> [u8; 16] {
        let mut out = [0u8; 16];
        out[0..4].copy_from_slice(&self.packet_number.to_be_bytes());
        out[4..6].copy_from_slice(&self.gamepad.buttons.to_be_bytes());
        out[6] = self.gamepad.left_trigger;
        out[7] = self.gamepad.right_trigger;
        out[8..10].copy_from_slice(&self.gamepad.thumb_lx.to_be_bytes());
        out[10..12].copy_from_slice(&self.gamepad.thumb_ly.to_be_bytes());
        out[12..14].copy_from_slice(&self.gamepad.thumb_rx.to_be_bytes());
        out[14..16].copy_from_slice(&self.gamepad.thumb_ry.to_be_bytes());
        out
    }
}

/// Serializes standard Xbox 360 gamepad `X_INPUT_CAPABILITIES` (20 bytes big-endian).
pub fn gamepad_capabilities_be() -> [u8; 20] {
    let mut out = [0u8; 20];
    out[0] = 0x01; // XINPUT_DEVTYPE_GAMEPAD
    out[1] = 0x01; // XINPUT_DEVSUBTYPE_GAMEPAD
    out[2..4].copy_from_slice(&0u16.to_be_bytes()); // flags
    // Supported buttons + triggers + sticks + vibration
    out[4..6].copy_from_slice(&0xF3FFu16.to_be_bytes());
    out[6] = 0xFF;
    out[7] = 0xFF;
    out[8..10].copy_from_slice(&(-64i16).to_be_bytes());
    out[10..12].copy_from_slice(&(-64i16).to_be_bytes());
    out[12..14].copy_from_slice(&(-64i16).to_be_bytes());
    out[14..16].copy_from_slice(&(-64i16).to_be_bytes());
    out[16..18].copy_from_slice(&0xFFFFu16.to_be_bytes());
    out[18..20].copy_from_slice(&0xFFFFu16.to_be_bytes());
    out
}

/// Asks Windows about the controller in slot `idx`. For an empty one that takes about 0.1 ms.
#[cfg(windows)]
fn xinput_state(idx: u32) -> Result<ControllerState, u32> {
    let mut state = XINPUT_STATE {
        dwPacketNumber: 0,
        Gamepad: XINPUT_GAMEPAD {
            wButtons: 0,
            bLeftTrigger: 0,
            bRightTrigger: 0,
            sThumbLX: 0,
            sThumbLY: 0,
            sThumbRX: 0,
            sThumbRY: 0,
        },
    };
    // SAFETY: Valid pointer to stack-allocated `XINPUT_STATE`.
    match unsafe { XInputGetState(idx, &mut state) } {
        ERROR_SUCCESS => Ok(ControllerState {
            packet_number: state.dwPacketNumber,
            gamepad: GamepadState {
                buttons: state.Gamepad.wButtons,
                left_trigger: state.Gamepad.bLeftTrigger,
                right_trigger: state.Gamepad.bRightTrigger,
                thumb_lx: state.Gamepad.sThumbLX,
                thumb_ly: state.Gamepad.sThumbLY,
                thumb_rx: state.Gamepad.sThumbRX,
                thumb_ry: state.Gamepad.sThumbRY,
            },
        }),
        error => Err(error),
    }
}

#[cfg(not(windows))]
fn xinput_state(_idx: u32) -> Result<ControllerState, u32> {
    Err(ERROR_DEVICE_NOT_CONNECTED)
}

/// Polls which physical Xbox/XInput controllers (slots 0..=3) are currently connected.
pub fn connected_controllers() -> [bool; 4] {
    [0, 1, 2, 3].map(|idx| xinput_state(idx).is_ok())
}

/// How long a slot found empty is left alone. Games ask up to ten times for every picture.
const EMPTY_SLOT_REST: Duration = Duration::from_secs(1);

/// How long [`InputSystem::press`] holds its buttons.
const PRESS: Duration = Duration::from_millis(250);
/// A game that doesn't look at the buttons meanwhile, as when it loads, still gets the press within
/// this time.
const PRESS_WAITS: Duration = Duration::from_secs(2);

/// Native input manager polling Windows XInput (slots 0..3) with keyboard fallback on slot 0.
pub struct InputSystem {
    packet_counter: u32,
    keyboard_fallback: bool,
    /// `XENRUST_PRESS` presses on the slot-0 pad, timed from `start`, for unattended runs.
    pub script: Vec<(f32, u16)>,
    start: Instant,
    /// Buttons [`InputSystem::press`] pressed last, and when.
    pressed: Option<(Instant, u16)>,
    /// Whether those buttons were down at the last look, and how often that has changed: a game may
    /// look at the buttons only when the packet number is new.
    press_seen: (bool, u32),
    /// Buttons each slot last reported through `get_keystroke`.
    keys_last: [u16; 4],
    /// When each slot was last found empty.
    found_empty: [Option<Instant>; 4],
}

impl Default for InputSystem {
    fn default() -> Self {
        Self::new(true)
    }
}

impl InputSystem {
    pub fn new(keyboard_fallback: bool) -> Self {
        let script =
            std::env::var("XENRUST_PRESS").map_or(Ok(Vec::new()), |s| parse_press_script(&s));
        Self {
            packet_counter: 1,
            keyboard_fallback,
            script: script.unwrap_or_else(|e| {
                eprintln!("XENRUST_PRESS ignored: {e}");
                Vec::new()
            }),
            start: Instant::now(),
            pressed: None,
            press_seen: (false, 0),
            keys_last: [0; 4],
            found_empty: [None; 4],
        }
    }

    /// Queries controller `user_index` (`0..=3`, or `0xFF` for any connected controller).
    pub fn get_state(&mut self, user_index: u32) -> Result<ControllerState, u32> {
        let idx = if user_index == 0xFF { 0 } else { user_index };
        let state = self.poll(idx)?;
        Ok(self.with_presses(idx, state))
    }

    /// `state` of slot `idx` with what the script and the program press on slot 0.
    fn with_presses(&mut self, idx: u32, mut state: ControllerState) -> ControllerState {
        if idx == 0 {
            state.gamepad.buttons |=
                scripted_buttons(&self.script, self.start.elapsed().as_secs_f32());
            let (before, changes) = &mut self.press_seen;
            let time = if *before { PRESS } else { PRESS_WAITS };
            self.pressed = self.pressed.filter(|(at, _)| at.elapsed() < time);
            let down = self.pressed.is_some();
            if let Some((at, buttons)) = &mut self.pressed {
                if !*before {
                    *at = Instant::now(); // a quarter second from the game's first look
                }
                state.gamepad.buttons |= *buttons;
            }
            if std::mem::replace(before, down) != down {
                *changes = changes.wrapping_add(1);
            }
            state.packet_number = state.packet_number.wrapping_add(*changes);
        }
        state
    }

    /// Presses `buttons` on the slot-0 pad for a quarter second, on top of what is held: from
    /// the game's first look on, if that comes within [`PRESS_WAITS`].
    pub fn press(&mut self, buttons: u16) {
        self.pressed = Some((Instant::now(), buttons));
    }

    /// Next `XamInputGetKeystroke` event of `user_index` as (`VK_PAD_*`, flags, slot), one button
    /// change per call. shortcut: no auto-repeat while held, add it if menus need held scrolling.
    pub fn get_keystroke(&mut self, user_index: u32) -> Result<Option<(u16, u16, u8)>, u32> {
        let idx = if user_index == 0xFF { 0 } else { user_index };
        let buttons = self.get_state(idx)?.gamepad.buttons;
        Ok(next_keystroke(&mut self.keys_last[idx as usize], buttons)
            .map(|(vk, f)| (vk, f, idx as u8)))
    }

    /// Marks any currently held buttons on slot 0 as already seen so closing a host overlay
    /// (such as the Kinect Guide or Tuner) does not leak a trailing `Enter`/`Esc`/`B` keydown
    /// into the game behind it.
    pub fn suppress_currently_held(&mut self) {
        if let Ok(state) = self.poll(0) {
            self.keys_last[0] = state.gamepad.buttons;
        }
    }

    /// Asks about slot `idx` with `call`, unless it was found empty a moment ago.
    fn ask<T>(
        &mut self,
        idx: u32,
        now: Instant,
        call: impl FnOnce() -> Result<T, u32>,
    ) -> Result<T, u32> {
        let found_empty = &mut self.found_empty[idx as usize];
        if found_empty.is_some_and(|at| now - at < EMPTY_SLOT_REST) {
            return Err(ERROR_DEVICE_NOT_CONNECTED);
        }
        let answer = call();
        let empty = matches!(answer, Err(ERROR_DEVICE_NOT_CONNECTED));
        *found_empty = empty.then_some(now);
        answer
    }

    fn poll(&mut self, idx: u32) -> Result<ControllerState, u32> {
        if idx >= 4 {
            return Err(ERROR_DEVICE_NOT_CONNECTED);
        }

        if let Ok(state) = self.ask(idx, Instant::now(), || xinput_state(idx)) {
            return Ok(state);
        }

        // Virtual player-0 gamepad backed by keyboard so menus work without a physical controller.
        // `GetAsyncKeyState` sees keys typed in any window: a scripted run reads only its script.
        if idx == 0 && self.keyboard_fallback {
            self.packet_counter = self.packet_counter.wrapping_add(1);
            return Ok(ControllerState {
                packet_number: self.packet_counter,
                gamepad: if self.script.is_empty() {
                    poll_keyboard_gamepad()
                } else {
                    GamepadState::default()
                },
            });
        }

        Err(ERROR_DEVICE_NOT_CONNECTED)
    }

    /// Sets rumble motors on controller `user_index` (`0..=3`).
    pub fn set_vibration(&mut self, user_index: u32, left_motor: u16, right_motor: u16) -> u32 {
        if user_index >= 4 {
            return ERROR_DEVICE_NOT_CONNECTED;
        }
        #[cfg(windows)]
        {
            let vib = XINPUT_VIBRATION {
                wLeftMotorSpeed: left_motor,
                wRightMotorSpeed: right_motor,
            };
            let set = || {
                // SAFETY: Valid pointer to `XINPUT_VIBRATION`.
                match unsafe { XInputSetState(user_index, &vib) } {
                    ERROR_SUCCESS => Ok(()),
                    error => Err(error),
                }
            };
            self.ask(user_index, Instant::now(), set)
                .err()
                .unwrap_or(ERROR_SUCCESS)
        }
        #[cfg(not(windows))]
        {
            let _ = (left_motor, right_motor);
            0
        }
    }
}

pub const KEYSTROKE_KEYDOWN: u16 = 0x0001;
pub const KEYSTROKE_KEYUP: u16 = 0x0002;

/// XInput `VK_PAD_*` code of each `buttons` bit, low bit first; 0 for the unused bit.
const PAD_VK: [u16; 16] = [
    0x5810, 0x5811, 0x5812, 0x5813, 0x5814, 0x5815, 0x5816, 0x5817, 0x5805, 0x5804, 0x5838, 0,
    0x5800, 0x5801, 0x5802, 0x5803,
];

/// Reports one change between `last` and `buttons` as (`VK_PAD_*`, flags), releases first like XInput.
pub fn next_keystroke(last: &mut u16, buttons: u16) -> Option<(u16, u16)> {
    let changed = (buttons ^ *last) & !0x0800;
    let ups = changed & !buttons;
    let pick = if ups != 0 { ups } else { changed };
    if pick == 0 {
        return None;
    }
    let i = pick.trailing_zeros();
    *last ^= 1 << i;
    let flags = if buttons & 1 << i != 0 {
        KEYSTROKE_KEYDOWN
    } else {
        KEYSTROKE_KEYUP
    };
    Some((PAD_VK[i as usize], flags))
}

/// Parses `secs:button` pairs separated by commas (`40:A,46:down`); buttons are A B X Y START BACK
/// UP DOWN LEFT RIGHT.
pub fn parse_press_script(s: &str) -> Result<Vec<(f32, u16)>, String> {
    s.split(',')
        .map(|item| {
            let (t, name) = item
                .trim()
                .split_once(':')
                .ok_or_else(|| format!("`{item}`: want secs:button"))?;
            let t: f32 = t
                .trim()
                .parse()
                .map_err(|_| format!("`{item}`: bad time"))?;
            let b = match name.trim().to_ascii_uppercase().as_str() {
                "A" => buttons::A,
                "B" => buttons::B,
                "X" => buttons::X,
                "Y" => buttons::Y,
                "START" => buttons::START,
                "BACK" => buttons::BACK,
                "UP" => buttons::DPAD_UP,
                "DOWN" => buttons::DPAD_DOWN,
                "LEFT" => buttons::DPAD_LEFT,
                "RIGHT" => buttons::DPAD_RIGHT,
                other => return Err(format!("`{other}`: unknown button")),
            };
            Ok((t, b))
        })
        .collect()
}

/// Buttons a press script holds at `t` seconds: each press lasts a quarter second.
pub fn scripted_buttons(script: &[(f32, u16)], t: f32) -> u16 {
    script
        .iter()
        .filter(|&&(at, _)| (at..at + 0.25).contains(&t))
        .fold(0, |b, &(_, x)| b | x)
}

/// True while the window in front belongs to this process: keys typed in a browser or any
/// other window are not the player's.
#[cfg(windows)]
fn game_in_front() -> bool {
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowThreadProcessId,
    };
    let mut pid = 0u32;
    // SAFETY: plain calls; `pid` is a valid out pointer.
    unsafe {
        let hwnd = GetForegroundWindow();
        !hwnd.is_null()
            && GetWindowThreadProcessId(hwnd, &mut pid) != 0
            && pid == GetCurrentProcessId()
    }
}

#[cfg(windows)]
fn key_down(vk: i32) -> bool {
    // SAFETY: `GetAsyncKeyState` is thread-safe and takes any virtual key code.
    (unsafe { GetAsyncKeyState(vk) } as u16 & 0x8000) != 0
}

#[cfg(windows)]
fn poll_keyboard_gamepad() -> GamepadState {
    if !game_in_front() {
        return GamepadState::default();
    }
    let mut b = 0u16;
    if key_down(i32::from(VK_UP)) {
        b |= buttons::DPAD_UP;
    }
    if key_down(i32::from(VK_DOWN)) {
        b |= buttons::DPAD_DOWN;
    }
    if key_down(i32::from(VK_LEFT)) {
        b |= buttons::DPAD_LEFT;
    }
    if key_down(i32::from(VK_RIGHT)) {
        b |= buttons::DPAD_RIGHT;
    }
    if key_down(i32::from(VK_RETURN)) {
        b |= buttons::A;
    }
    if key_down(i32::from(VK_ESCAPE)) {
        b |= buttons::B;
    }
    if key_down(i32::from(VK_SPACE)) {
        b |= buttons::START;
    }
    if key_down(i32::from(VK_BACK)) {
        b |= buttons::BACK;
    }
    if key_down(0x58) {
        // 'X'
        b |= buttons::X;
    }
    if key_down(0x59) {
        // 'Y' (e.g. "Press Y to launch the Kinect Tuner" on Kinect Sports title screen)
        b |= buttons::Y;
    }
    GamepadState {
        buttons: b,
        ..GamepadState::default()
    }
}

#[cfg(not(windows))]
fn poll_keyboard_gamepad() -> GamepadState {
    GamepadState::default()
}

/// Virtual-key codes of keys the gamepad mapping leaves free.
pub mod keys {
    pub const PAGE_UP: u16 = 0x21;
    pub const PAGE_DOWN: u16 = 0x22;
    pub const HOME: u16 = 0x24;
}

/// True while key `vk` is held with the game's window in front.
#[cfg(windows)]
pub fn game_key_down(vk: u16) -> bool {
    game_in_front() && key_down(i32::from(vk))
}

#[cfg(not(windows))]
pub fn game_key_down(_vk: u16) -> bool {
    false
}

/// Polls the live XInput button bitmask of physical controller `idx` (`0..=3`), bypassing game-side
/// UI suppression so host overlays (Kinect Guide/Tuner) remain navigable with a gamepad.
pub fn poll_xinput_buttons(idx: u32) -> u16 {
    xinput_state(idx).map_or(0, |state| state.gamepad.buttons)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_xinput_state_big_endian() {
        let state = ControllerState {
            packet_number: 0x0102_0304,
            gamepad: GamepadState {
                buttons: buttons::A | buttons::DPAD_UP,
                left_trigger: 0x80,
                right_trigger: 0xFF,
                thumb_lx: 0x1234,
                thumb_ly: -0x1234,
                thumb_rx: 0,
                thumb_ry: 0x7FFF,
            },
        };
        let bytes = state.to_guest_be();
        assert_eq!(&bytes[0..4], &[0x01, 0x02, 0x03, 0x04]);
        assert_eq!(u16::from_be_bytes([bytes[4], bytes[5]]), 0x1001);
        assert_eq!(bytes[6], 0x80);
        assert_eq!(bytes[7], 0xFF);
        assert_eq!(i16::from_be_bytes([bytes[8], bytes[9]]), 0x1234);
        assert_eq!(i16::from_be_bytes([bytes[10], bytes[11]]), -0x1234);
    }

    #[test]
    fn a_press_from_the_program_reaches_the_first_pad_only() {
        let mut input = InputSystem::new(true);
        input.press(buttons::START);
        input.press_seen.1 = 7;
        let _ = input.get_state(0);
        // Not over before the test has looked again, however slow this PC is.
        input.pressed.as_mut().unwrap().0 += Duration::from_secs(60);
        let _ = input.get_state(0);
        assert_eq!(input.press_seen, (true, 8), "one new packet for the press");
        assert_eq!(
            input.get_state(0).unwrap().gamepad.buttons & buttons::START,
            buttons::START
        );
        let idle = ControllerState::default();
        assert_eq!(input.with_presses(1, idle), idle, "not on a second pad");
        input.pressed = Instant::now()
            .checked_sub(PRESS)
            .map(|at| (at, buttons::START));
        assert_eq!(
            input.get_state(0).unwrap().gamepad.buttons & buttons::START,
            0
        );
        assert_eq!(input.press_seen, (false, 9), "and one for its end");
        // A game that was busy gets it late, for as long. One that was busy for long doesn't.
        for (late, gets_it) in [(PRESS * 2, true), (PRESS_WAITS, false)] {
            let at = Instant::now().checked_sub(late).unwrap();
            input.pressed = Some((at, buttons::START));
            let state = input.get_state(0).unwrap();
            assert_eq!(state.gamepad.buttons & buttons::START != 0, gets_it);
            let left = input.pressed.map(|(from, _)| from > at);
            assert_eq!(left, gets_it.then_some(true), "begins with the first look");
            (input.pressed, input.press_seen.0) = (None, false);
        }
    }

    #[test]
    fn a_press_script_holds_each_button_for_a_quarter_second_from_its_time() {
        let script = parse_press_script("1.5:A, 3:start,4:down").unwrap();
        assert_eq!(scripted_buttons(&script, 1.4), 0);
        assert_eq!(scripted_buttons(&script, 1.6), buttons::A);
        assert_eq!(
            scripted_buttons(&script, 1.8),
            0,
            "released, so the game sees a new press next time"
        );
        assert_eq!(scripted_buttons(&script, 3.1), buttons::START);
        assert_eq!(scripted_buttons(&script, 4.0), buttons::DPAD_DOWN);
        assert!(parse_press_script("2:Z").is_err());
    }

    #[test]
    fn keystrokes_report_each_button_change_once_releases_first() {
        let mut last = 0u16;
        assert_eq!(
            next_keystroke(&mut last, buttons::A),
            Some((0x5800, KEYSTROKE_KEYDOWN))
        );
        assert_eq!(next_keystroke(&mut last, buttons::A), None);
        assert_eq!(
            next_keystroke(&mut last, buttons::DPAD_DOWN | buttons::START),
            Some((0x5800, KEYSTROKE_KEYUP))
        );
        assert_eq!(
            next_keystroke(&mut last, buttons::DPAD_DOWN | buttons::START),
            Some((0x5811, KEYSTROKE_KEYDOWN))
        );
        assert_eq!(
            next_keystroke(&mut last, buttons::DPAD_DOWN | buttons::START),
            Some((0x5814, KEYSTROKE_KEYDOWN))
        );
        assert_eq!(
            next_keystroke(&mut last, buttons::DPAD_DOWN | buttons::START),
            None
        );
    }

    #[test]
    fn a_scripted_press_arrives_as_a_keystroke_on_slot_zero() {
        let mut input = InputSystem::new(true);
        input.script = vec![(0.0, buttons::Y)];
        assert_eq!(
            input.get_keystroke(0xFF),
            Ok(Some((0x5803, KEYSTROKE_KEYDOWN, 0)))
        );
        assert_eq!(input.get_keystroke(0), Ok(None));
    }

    #[test]
    fn an_empty_slot_is_asked_once_a_second() {
        let mut input = InputSystem::new(false);
        let start = Instant::now();
        let mut asked = Vec::new();
        let mut ask = |idx, ms, answer: Result<u8, u32>| {
            input.ask(idx, start + Duration::from_millis(ms), || {
                asked.push((idx, ms));
                answer
            })
        };
        const EMPTY: Result<u8, u32> = Err(ERROR_DEVICE_NOT_CONNECTED);
        assert_eq!(ask(1, 0, EMPTY), EMPTY);
        assert_eq!(ask(1, 16, Ok(1)), EMPTY);
        assert_eq!(ask(2, 16, Ok(2)), Ok(2));
        assert_eq!(ask(1, 999, Ok(1)), EMPTY);
        // It was connected in the meantime: from now on it is asked every time, until it is gone.
        assert_eq!(ask(1, 1000, Ok(1)), Ok(1));
        assert_eq!(ask(1, 1001, Ok(1)), Ok(1));
        assert_eq!(ask(1, 1002, EMPTY), EMPTY);
        assert_eq!(ask(1, 1003, Ok(1)), EMPTY);
        // Another error is not an empty slot.
        assert_eq!(ask(3, 1003, Err(5)), Err(5));
        assert_eq!(ask(3, 1004, Ok(3)), Ok(3));
        let expected = [
            (1, 0),
            (2, 16),
            (1, 1000),
            (1, 1001),
            (1, 1002),
            (3, 1003),
            (3, 1004),
        ];
        assert_eq!(asked, expected);
    }

    #[test]
    fn keyboard_fallback_provides_slot_zero_and_rejects_unplugged_slot_three() {
        let mut input = InputSystem::new(true);
        assert!(input.get_state(0).is_ok());
        assert_eq!(input.get_state(4), Err(ERROR_DEVICE_NOT_CONNECTED));
        let caps = gamepad_capabilities_be();
        assert_eq!(caps[0], 1);
        assert_eq!(caps[1], 1);
    }
}
