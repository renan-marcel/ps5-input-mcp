//! DualSense button bitmasks and PS5 `/dev/hid` `0xA8`-byte input block builder.
//!
//! Layout verified on PS5 firmwares 4.03, 10.20, 13.00, and 13.60 via the system's
//! native virtual controller `/dev/hid` interface (same bus Remote Play feeds).

pub const HID_BLOCK_SIZE: usize = 0xA8;
pub const TOUCH_MAX_X: u16 = 1919;
pub const TOUCH_MAX_Y: u16 = 1079;
pub const STICK_CENTER: u8 = 128;

/// Standard `ScePadButton` bitmask values.
pub mod buttons {
    pub const CREATE: u32 = 0x0000_0001;
    pub const L3: u32 = 0x0000_0002;
    pub const R3: u32 = 0x0000_0004;
    pub const OPTIONS: u32 = 0x0000_0008;
    pub const UP: u32 = 0x0000_0010;
    pub const RIGHT: u32 = 0x0000_0020;
    pub const DOWN: u32 = 0x0000_0040;
    pub const LEFT: u32 = 0x0000_0080;
    pub const L2: u32 = 0x0000_0100;
    pub const R2: u32 = 0x0000_0200;
    pub const L1: u32 = 0x0000_0400;
    pub const R1: u32 = 0x0000_0800;
    pub const TRIANGLE: u32 = 0x0000_1000;
    pub const CIRCLE: u32 = 0x0000_2000;
    pub const CROSS: u32 = 0x0000_4000;
    pub const SQUARE: u32 = 0x0000_8000;
    pub const PS: u32 = 0x0001_0000;
    pub const TOUCHPAD: u32 = 0x0010_0000;
}

/// Look up a single button name (ASCII case-insensitive) into its bitmask.
pub fn button_from_name(name: &str) -> Option<u32> {
    if name.eq_ignore_ascii_case("CREATE") || name.eq_ignore_ascii_case("SHARE") {
        Some(buttons::CREATE)
    } else if name.eq_ignore_ascii_case("L3") {
        Some(buttons::L3)
    } else if name.eq_ignore_ascii_case("R3") {
        Some(buttons::R3)
    } else if name.eq_ignore_ascii_case("OPTIONS") || name.eq_ignore_ascii_case("START") {
        Some(buttons::OPTIONS)
    } else if name.eq_ignore_ascii_case("UP") || name.eq_ignore_ascii_case("DPAD_UP") {
        Some(buttons::UP)
    } else if name.eq_ignore_ascii_case("RIGHT") || name.eq_ignore_ascii_case("DPAD_RIGHT") {
        Some(buttons::RIGHT)
    } else if name.eq_ignore_ascii_case("DOWN") || name.eq_ignore_ascii_case("DPAD_DOWN") {
        Some(buttons::DOWN)
    } else if name.eq_ignore_ascii_case("LEFT") || name.eq_ignore_ascii_case("DPAD_LEFT") {
        Some(buttons::LEFT)
    } else if name.eq_ignore_ascii_case("L2") {
        Some(buttons::L2)
    } else if name.eq_ignore_ascii_case("R2") {
        Some(buttons::R2)
    } else if name.eq_ignore_ascii_case("L1") {
        Some(buttons::L1)
    } else if name.eq_ignore_ascii_case("R1") {
        Some(buttons::R1)
    } else if name.eq_ignore_ascii_case("TRIANGLE") {
        Some(buttons::TRIANGLE)
    } else if name.eq_ignore_ascii_case("CIRCLE") {
        Some(buttons::CIRCLE)
    } else if name.eq_ignore_ascii_case("CROSS") || name.eq_ignore_ascii_case("X") {
        Some(buttons::CROSS)
    } else if name.eq_ignore_ascii_case("SQUARE") {
        Some(buttons::SQUARE)
    } else if name.eq_ignore_ascii_case("PS") || name.eq_ignore_ascii_case("HOME") {
        Some(buttons::PS)
    } else if name.eq_ignore_ascii_case("TOUCHPAD") || name.eq_ignore_ascii_case("TOUCH") {
        Some(buttons::TOUCHPAD)
    } else {
        None
    }
}

/// Parse a `+`-separated combo string like `"L1+R1+CROSS"` or `"cross"`.
pub fn parse_button_combo(spec: &str) -> Option<u32> {
    if spec.is_empty() {
        return None;
    }
    let mut mask: u32 = 0;
    for part in spec.split('+') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            return None;
        }
        mask |= button_from_name(trimmed)?;
    }
    if mask == 0 {
        None
    } else {
        Some(mask)
    }
}

/// Convert a milli-unit stick axis `[-1000, 1000]` into raw DualSense byte `[0, 255]`.
/// `0` maps strictly to `128` (center).
pub fn stick_milli_to_u8(milli: i16) -> u8 {
    let clamped = milli.clamp(-1000, 1000) as i32;
    if clamped == 0 {
        return STICK_CENTER;
    }
    if clamped > 0 {
        let v = 128 + ((clamped * 127 + 500) / 1000);
        v.clamp(128, 255) as u8
    } else {
        let v = 128 + ((clamped * 128 - 500) / 1000);
        v.clamp(0, 128) as u8
    }
}

/// One active touchpad contact point (`x`: `0..=1919`, `y`: `0..=1079`, `id`: 7-bit).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TouchPoint {
    pub id: u8,
    pub x: u16,
    pub y: u16,
}

/// DualSense IMU motion state.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MotionState {
    /// Unit quaternion `(x, y, z, w)`. At rest: `[0.0, 0.0, 0.0, 1.0]`.
    pub orientation: [f32; 4],
    /// Angular velocity in `rad/s` `(x, y, z)`.
    pub gyro: [f32; 3],
    /// Linear acceleration in `g` `(x, y, z)`. At rest: `[0.0, 1.0, 0.0]`.
    pub accel: [f32; 3],
}

impl Default for MotionState {
    fn default() -> Self {
        Self::rest()
    }
}

impl MotionState {
    pub const fn rest() -> Self {
        Self {
            orientation: [0.0, 0.0, 0.0, 1.0],
            gyro: [0.0, 0.0, 0.0],
            accel: [0.0, 1.0, 0.0],
        }
    }
}

/// Complete state of a virtual DualSense controller.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PadState {
    pub buttons: u32,
    pub lx: u8,
    pub ly: u8,
    pub rx: u8,
    pub ry: u8,
    pub l2: u8,
    pub r2: u8,
    pub touch_count: u8,
    pub touches: [TouchPoint; 2],
    pub motion: MotionState,
}

impl Default for PadState {
    fn default() -> Self {
        Self::neutral()
    }
}

impl PadState {
    pub const fn neutral() -> Self {
        Self {
            buttons: 0,
            lx: STICK_CENTER,
            ly: STICK_CENTER,
            rx: STICK_CENTER,
            ry: STICK_CENTER,
            l2: 0,
            r2: 0,
            touch_count: 0,
            touches: [
                TouchPoint { id: 0, x: 0, y: 0 },
                TouchPoint { id: 0, x: 0, y: 0 },
            ],
            motion: MotionState::rest(),
        }
    }

    pub fn is_neutral(&self) -> bool {
        self.buttons == 0
            && self.lx == STICK_CENTER
            && self.ly == STICK_CENTER
            && self.rx == STICK_CENTER
            && self.ry == STICK_CENTER
            && self.l2 == 0
            && self.r2 == 0
            && self.touch_count == 0
    }

    /// Encode this controller state into the `0xA8`-byte block expected by
    /// PS5 `/dev/hid` `IOCTL_INSERT` (`0x8018482C` / `0x8010482C`).
    pub fn to_hid_block(&self) -> [u8; HID_BLOCK_SIZE] {
        let mut block = [0u8; HID_BLOCK_SIZE];

        // 0x0C..0x10: digital buttons bitmask (LE)
        block[0x0C..0x10].copy_from_slice(&self.buttons.to_le_bytes());

        // 0x10..0x14: analog sticks (0..255, 128 center)
        block[0x10] = self.lx;
        block[0x11] = self.ly;
        block[0x12] = self.rx;
        block[0x13] = self.ry;

        // 0x14..0x16: analog triggers (0..255)
        block[0x14] = self.l2;
        block[0x15] = self.r2;

        // 0x17: touch-block valid count marker (always 1)
        block[0x17] = 1;

        // 0x1C: active finger count (0..2)
        let count = self.touch_count.min(2);
        block[0x1C] = count;

        // 0x20 & 0x28: up to 2 touch points (8 bytes each: id @ +0, x @ +4, y @ +6)
        let mut i = 0usize;
        while i < count as usize {
            let base = 0x20 + i * 8;
            let tp = self.touches[i];
            block[base] = tp.id & 0x7F;
            block[base + 4..base + 6].copy_from_slice(&tp.x.min(TOUCH_MAX_X).to_le_bytes());
            block[base + 6..base + 8].copy_from_slice(&tp.y.min(TOUCH_MAX_Y).to_le_bytes());
            i += 1;
        }

        // 0x78..0x88: orientation quaternion [f32; 4]
        for (idx, val) in self.motion.orientation.iter().enumerate() {
            let off = 0x78 + idx * 4;
            block[off..off + 4].copy_from_slice(&val.to_le_bytes());
        }

        // 0x88..0x94: angular velocity (rad/s) [f32; 3]
        for (idx, val) in self.motion.gyro.iter().enumerate() {
            let off = 0x88 + idx * 4;
            block[off..off + 4].copy_from_slice(&val.to_le_bytes());
        }

        // 0x94..0xA0: linear acceleration (g) [f32; 3]
        for (idx, val) in self.motion.accel.iter().enumerate() {
            let off = 0x94 + idx * 4;
            block[off..off + 4].copy_from_slice(&val.to_le_bytes());
        }

        block
    }

    /// Build the `0xA8`-byte virtual DualSense descriptor for `IOCTL_ADD` (`0xC018482A`).
    pub fn build_device_descriptor(user_id: u32) -> [u8; HID_BLOCK_SIZE] {
        let mut desc = [0u8; HID_BLOCK_SIZE];
        desc[0x00] = 3; // virtual pad device class
        desc[0x1C..0x20].copy_from_slice(&user_id.to_le_bytes());
        desc[0x20] = 1; // DualSense subtype
        desc
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn button_combo_parsing() {
        assert_eq!(
            parse_button_combo("cross+l1+OPTIONS"),
            Some(buttons::CROSS | buttons::L1 | buttons::OPTIONS)
        );
        assert_eq!(parse_button_combo("share"), Some(buttons::CREATE));
        assert_eq!(parse_button_combo("unknown"), None);
        assert_eq!(parse_button_combo(""), None);
    }

    #[test]
    fn stick_milli_mapping() {
        assert_eq!(stick_milli_to_u8(0), 128);
        assert_eq!(stick_milli_to_u8(-1000), 0);
        assert_eq!(stick_milli_to_u8(1000), 255);
        assert_eq!(stick_milli_to_u8(-2000), 0);
        assert_eq!(stick_milli_to_u8(2000), 255);
    }

    #[test]
    fn hid_block_offsets_match_ps5_abi() {
        let mut state = PadState::neutral();
        state.buttons = buttons::CROSS | buttons::R1;
        state.lx = 255;
        state.ly = 0;
        state.l2 = 64;
        state.r2 = 255;
        state.touch_count = 1;
        state.touches[0] = TouchPoint {
            id: 5,
            x: 960,
            y: 540,
        };
        let block = state.to_hid_block();
        assert_eq!(block.len(), 0xA8);
        assert_eq!(
            u32::from_le_bytes(block[0x0C..0x10].try_into().unwrap()),
            buttons::CROSS | buttons::R1
        );
        assert_eq!(&block[0x10..0x16], &[255, 0, 128, 128, 64, 255]);
        assert_eq!(block[0x17], 1);
        assert_eq!(block[0x1C], 1);
        assert_eq!(block[0x20], 5);
        assert_eq!(u16::from_le_bytes(block[0x24..0x26].try_into().unwrap()), 960);
        assert_eq!(u16::from_le_bytes(block[0x26..0x28].try_into().unwrap()), 540);
        // Orientation w = 1.0 at 0x84..0x88
        assert_eq!(f32::from_le_bytes(block[0x84..0x88].try_into().unwrap()), 1.0);
        // Accel y = 1.0 at 0x98..0x9C
        assert_eq!(f32::from_le_bytes(block[0x98..0x9C].try_into().unwrap()), 1.0);
    }

    #[test]
    fn device_descriptor_layout() {
        let desc = PadState::build_device_descriptor(0x1000_0000);
        assert_eq!(desc[0x00], 3);
        assert_eq!(
            u32::from_le_bytes(desc[0x1C..0x20].try_into().unwrap()),
            0x1000_0000
        );
        assert_eq!(desc[0x20], 1);
    }
}
