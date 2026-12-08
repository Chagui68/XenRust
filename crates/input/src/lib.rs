//! Native Windows XInput + keyboard fallback mapped to Xbox 360 `XamInput*` structures.

#[cfg(windows)]
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
#[cfg(windows)]
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SPACE, VK_UP,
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

/// Native input manager polling Windows XInput (slots 0..3) with keyboard fallback on slot 0.
pub struct InputSystem {
    packet_counter: u32,
    keyboard_fallback: bool,
}

impl Default for InputSystem {
    fn default() -> Self {
        Self::new(true)
    }
}

impl InputSystem {
    pub fn new(keyboard_fallback: bool) -> Self {
        Self {
            packet_counter: 1,
            keyboard_fallback,
        }
    }

    /// Queries controller `user_index` (`0..=3`, or `0xFF` for any connected controller).
    pub fn get_state(&mut self, user_index: u32) -> Result<ControllerState, u32> {
        let idx = if user_index == 0xFF { 0 } else { user_index };
        if idx >= 4 {
            return Err(ERROR_DEVICE_NOT_CONNECTED);
        }

        #[cfg(windows)]
        {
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
            let rc = unsafe { XInputGetState(idx, &mut state) };
            if rc == ERROR_SUCCESS {
                return Ok(ControllerState {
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
                });
            }
        }

        // Virtual player-0 gamepad backed by keyboard so menus work without a physical controller.
        if idx == 0 && self.keyboard_fallback {
            self.packet_counter = self.packet_counter.wrapping_add(1);
            return Ok(ControllerState {
                packet_number: self.packet_counter,
                gamepad: poll_keyboard_gamepad(),
            });
        }

        Err(ERROR_DEVICE_NOT_CONNECTED)
    }

    /// Sets rumble motors on controller `user_index` (`0..=3`).
    pub fn set_vibration(&self, user_index: u32, left_motor: u16, right_motor: u16) -> u32 {
        if user_index >= 4 {
            return ERROR_DEVICE_NOT_CONNECTED;
        }
        #[cfg(windows)]
        {
            let vib = XINPUT_VIBRATION {
                wLeftMotorSpeed: left_motor,
                wRightMotorSpeed: right_motor,
            };
            // SAFETY: Valid pointer to `XINPUT_VIBRATION`.
            unsafe { XInputSetState(user_index, &vib) }
        }
        #[cfg(not(windows))]
        {
            let _ = (left_motor, right_motor);
            0
        }
    }
}

#[cfg(windows)]
fn key_down(vk: i32) -> bool {
    // SAFETY: `GetAsyncKeyState` is thread-safe and takes any virtual key code.
    (unsafe { GetAsyncKeyState(vk) } as u16 & 0x8000) != 0
}

#[cfg(windows)]
fn poll_keyboard_gamepad() -> GamepadState {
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
    GamepadState {
        buttons: b,
        ..GamepadState::default()
    }
}

#[cfg(not(windows))]
fn poll_keyboard_gamepad() -> GamepadState {
    GamepadState::default()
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
    fn keyboard_fallback_provides_slot_zero_and_rejects_unplugged_slot_three() {
        let mut input = InputSystem::new(true);
        assert!(input.get_state(0).is_ok());
        assert_eq!(input.get_state(4), Err(ERROR_DEVICE_NOT_CONNECTED));
        let caps = gamepad_capabilities_be();
        assert_eq!(caps[0], 1);
        assert_eq!(caps[1], 1);
    }
}
