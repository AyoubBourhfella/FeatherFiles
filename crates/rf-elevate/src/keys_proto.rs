//! Fixed-size binary frames for the elevated keyboard-hook named pipe (`keys_pipe_name`).
//!
//! Pure Rust with no Win32 dependencies so both `rf-elevate` and `rf-app` can test round-trips anywhere.

/// Control frame length: UI process -> elevated helper.
pub const CTRL_FRAME_LEN: usize = 8;

/// Event frame length: elevated helper -> UI process (little-endian `u32` `Posted::encode`).
pub const EVENT_FRAME_LEN: usize = 4;

const TAG_STATE: u8 = 1;
const TAG_RESET: u8 = 2;
const TAG_STOP: u8 = 3;

/// Desired configuration and state sent from the UI process to the elevated keyboard hook.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeysState {
    pub win: bool,
    pub alt: bool,
    pub combos: bool,
    pub win_e: bool,
    pub digits: bool,
    pub search: bool,
    pub fullscreen: bool,
    pub log_only: bool,
}

impl KeysState {
    /// Whether any shortcut handled by the keyboard layer is enabled.
    pub fn any_wanted(self) -> bool {
        self.win || self.alt || self.win_e || self.search
    }

    pub const fn bits(self) -> u8 {
        (self.win as u8)
            | ((self.alt as u8) << 1)
            | ((self.combos as u8) << 2)
            | ((self.win_e as u8) << 3)
            | ((self.digits as u8) << 4)
            | ((self.search as u8) << 5)
            | ((self.fullscreen as u8) << 6)
            | ((self.log_only as u8) << 7)
    }

    pub const fn from_bits(b: u8) -> Self {
        KeysState {
            win: b & (1 << 0) != 0,
            alt: b & (1 << 1) != 0,
            combos: b & (1 << 2) != 0,
            win_e: b & (1 << 3) != 0,
            digits: b & (1 << 4) != 0,
            search: b & (1 << 5) != 0,
            fullscreen: b & (1 << 6) != 0,
            log_only: b & (1 << 7) != 0,
        }
    }
}

/// Control messages sent from the UI process to the elevated keyboard hook.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeysCtrl {
    State(KeysState),
    Reset { seq: u16, give_up: bool },
    Stop,
}

impl KeysCtrl {
    pub const fn encode(self) -> [u8; CTRL_FRAME_LEN] {
        match self {
            KeysCtrl::State(s) => [TAG_STATE, s.bits(), 0, 0, 0, 0, 0, 0],
            KeysCtrl::Reset { seq, give_up } => [TAG_RESET, give_up as u8, (seq & 0xFF) as u8, (seq >> 8) as u8, 0, 0, 0, 0],
            KeysCtrl::Stop => [TAG_STOP, 0, 0, 0, 0, 0, 0, 0],
        }
    }

    pub fn decode(buf: [u8; CTRL_FRAME_LEN]) -> Option<Self> {
        match buf[0] {
            TAG_STATE if buf[2..] == [0; 6] => Some(KeysCtrl::State(KeysState::from_bits(buf[1]))),
            TAG_RESET if buf[1] <= 1 && buf[4..] == [0; 4] => {
                Some(KeysCtrl::Reset { seq: u16::from_le_bytes([buf[2], buf[3]]), give_up: buf[1] == 1 })
            }
            TAG_STOP if buf[1..] == [0; 7] => Some(KeysCtrl::Stop),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_state_bits_roundtrip_all_combinations() {
        for b in 0..=u8::MAX {
            let s = KeysState::from_bits(b);
            assert_eq!(s.bits(), b);
            assert_eq!(s.any_wanted(), s.win || s.alt || s.win_e || s.search);
            let msg = KeysCtrl::State(s);
            assert_eq!(KeysCtrl::decode(msg.encode()), Some(msg));
        }
    }

    #[test]
    fn keys_ctrl_reset_and_stop_roundtrip() {
        for give_up in [false, true] {
            for seq in [0u16, 1, 255, 256, 40_000, u16::MAX] {
                let msg = KeysCtrl::Reset { seq, give_up };
                assert_eq!(KeysCtrl::decode(msg.encode()), Some(msg));
            }
        }
        assert_eq!(KeysCtrl::decode(KeysCtrl::Stop.encode()), Some(KeysCtrl::Stop));
    }

    #[test]
    fn keys_ctrl_rejects_bad_tags_reserved_bytes_and_invalid_give_up() {
        assert_eq!(KeysCtrl::decode([0; CTRL_FRAME_LEN]), None);
        assert_eq!(KeysCtrl::decode([4, 0, 0, 0, 0, 0, 0, 0]), None);
        assert_eq!(KeysCtrl::decode([TAG_STATE, 0, 1, 0, 0, 0, 0, 0]), None);
        assert_eq!(KeysCtrl::decode([TAG_STATE, 0, 0, 0, 0, 0, 0, 1]), None);
        assert_eq!(KeysCtrl::decode([TAG_RESET, 2, 0, 0, 0, 0, 0, 0]), None);
        assert_eq!(KeysCtrl::decode([TAG_RESET, 1, 5, 0, 1, 0, 0, 0]), None);
        assert_eq!(KeysCtrl::decode([TAG_STOP, 1, 0, 0, 0, 0, 0, 0]), None);
        assert_eq!(KeysCtrl::decode([TAG_STOP, 0, 0, 0, 0, 0, 0, 1]), None);
    }
}
