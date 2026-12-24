//! Native PS5 `/dev/hid` virtual DualSense controller driver.
//!
//! Uses direct `/dev/hid` ioctls verified on FW 4.03, 10.20, 13.00, and 13.60:
//! - `IOCTL_ADD` (`0xC018482A`) binds a virtual DualSense directly to a logged-in
//!   user ID from `/user/home/<hex>` without triggering the user-picker modal.
//! - `IOCTL_INSERT` (`0x8018482C`, FW 5.xx-13.xx) with automatic fallback to
//!   `IOCTL_INSERT_SHORT` (`0x8010482C`, FW 4.xx).
//! - `IOCTL_DELETE` (`0x80104850`) guaranteed via `Drop` and explicit `disconnect()`.

use core::ffi::{c_int, c_ulong, c_void};
use ps5_input_protocol::pad::{PadState, HID_BLOCK_SIZE};

use crate::shim;

const IOCTL_ADD: c_ulong = 0xC018_482A;
const IOCTL_INSERT_LONG: c_ulong = 0x8018_482C;
const IOCTL_INSERT_SHORT: c_ulong = 0x8010_482C;
const IOCTL_DELETE: c_ulong = 0x8010_4850;

const DEV_HID_PATH: &[u8] = b"/dev/hid\0";

#[repr(C)]
struct HidAddReq {
    op: u32,
    pad: u32,
    desc_ptr: u64,
    handle_out_ptr: u64,
}

#[repr(C)]
struct HidInsertLongReq {
    handle: u32,
    pad: u32,
    state_ptr: u64,
    zero: u8,
    pad2: [u8; 7],
}

#[repr(C)]
struct HidInsertShortReq {
    handle: u32,
    pad: u32,
    state_ptr: u64,
}

#[repr(C)]
struct HidDeleteReq {
    op: u8,
    pad: [u8; 7],
    handle: u32,
    pad2: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InsertMode {
    Untested,
    Long,
    Short,
}

impl InsertMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Untested => "untested",
            Self::Long => "long",
            Self::Short => "short",
        }
    }
}

pub struct VirtualPad {
    fd: c_int,
    handle: i32,
    user_id: u32,
    insert_mode: InsertMode,
    state: PadState,
    dirty_since_ms: Option<u64>,
}

impl VirtualPad {
    pub const fn new() -> Self {
        Self {
            fd: -1,
            handle: -1,
            user_id: 0,
            insert_mode: InsertMode::Untested,
            state: PadState::neutral(),
            dirty_since_ms: None,
        }
    }

    pub fn is_connected(&self) -> bool {
        self.fd >= 0 && self.handle >= 0
    }

    pub fn handle(&self) -> u32 {
        if self.handle >= 0 {
            self.handle as u32
        } else {
            0
        }
    }

    pub fn user_id(&self) -> u32 {
        self.user_id
    }

    pub fn insert_mode(&self) -> InsertMode {
        self.insert_mode
    }

    pub fn state(&self) -> &PadState {
        &self.state
    }

    pub fn state_mut(&mut self) -> &mut PadState {
        &mut self.state
    }

    pub fn dirty_since_ms(&self) -> Option<u64> {
        self.dirty_since_ms
    }

    /// Test whether `/dev/hid` can be opened and discover the default signed-in user ID.
    pub fn probe(&self) -> (bool, u32) {
        let default_user = unsafe { shim::ps5_shim_default_user_id() };
        if self.fd >= 0 {
            return (true, default_user);
        }
        let test_fd = unsafe { shim::ps5_shim_open_ro(DEV_HID_PATH.as_ptr().cast()) };
        if test_fd >= 0 {
            unsafe { ps5_sys::close(test_fd) };
            (true, default_user)
        } else {
            (false, default_user)
        }
    }

    /// Connect a virtual DualSense controller bound to `requested_user_id`
    /// (or auto-discovered `/user/home/<hex>` when `None`).
    pub fn connect(&mut self, requested_user_id: Option<u32>) -> Result<(), i32> {
        if self.is_connected() {
            return Ok(());
        }

        let uid = match requested_user_id {
            Some(v) => v,
            None => unsafe { shim::ps5_shim_default_user_id() },
        };

        let fd = unsafe { shim::ps5_shim_open_ro(DEV_HID_PATH.as_ptr().cast()) };
        if fd < 0 {
            return Err(fd);
        }

        let mut desc = PadState::build_device_descriptor(uid);
        let mut handle: i32 = -1;
        let mut req = HidAddReq {
            op: 3,
            pad: 0,
            desc_ptr: desc.as_mut_ptr() as u64,
            handle_out_ptr: (&mut handle as *mut i32) as u64,
        };

        let rc = unsafe {
            shim::ps5_shim_ioctl(fd, IOCTL_ADD, (&mut req as *mut HidAddReq).cast::<c_void>())
        };
        if rc != 0 || handle < 0 {
            unsafe { ps5_sys::close(fd) };
            return Err(if rc != 0 { rc } else { -1 });
        }

        self.fd = fd;
        self.handle = handle;
        self.user_id = uid;
        self.state = PadState::neutral();
        self.dirty_since_ms = None;

        // Send an initial neutral frame and auto-detect FW 5.xx+ (long) vs FW 4.xx (short).
        if let Err(err) = self.flush_state(0) {
            self.disconnect();
            return Err(err);
        }
        Ok(())
    }

    /// Push the current `self.state` to `/dev/hid`.
    pub fn flush_state(&mut self, now_ms: u64) -> Result<(), i32> {
        if !self.is_connected() {
            return Err(-1);
        }
        let mut block: [u8; HID_BLOCK_SIZE] = self.state.to_hid_block();
        let rc = self.insert_block(&mut block);
        if rc == 0 {
            if self.state.is_neutral() {
                self.dirty_since_ms = None;
            } else {
                self.dirty_since_ms = Some(now_ms);
            }
            Ok(())
        } else {
            Err(rc)
        }
    }

    fn insert_block(&mut self, block: &mut [u8; HID_BLOCK_SIZE]) -> i32 {
        match self.insert_mode {
            InsertMode::Long => self.insert_long(block),
            InsertMode::Short => self.insert_short(block),
            InsertMode::Untested => {
                let rc_long = self.insert_long(block);
                if rc_long == 0 {
                    self.insert_mode = InsertMode::Long;
                    return 0;
                }
                let rc_short = self.insert_short(block);
                if rc_short == 0 {
                    self.insert_mode = InsertMode::Short;
                    return 0;
                }
                rc_long
            }
        }
    }

    fn insert_long(&self, block: &mut [u8; HID_BLOCK_SIZE]) -> i32 {
        let mut req = HidInsertLongReq {
            handle: self.handle as u32,
            pad: 0,
            state_ptr: block.as_mut_ptr() as u64,
            zero: 0,
            pad2: [0; 7],
        };
        unsafe {
            shim::ps5_shim_ioctl(
                self.fd,
                IOCTL_INSERT_LONG,
                (&mut req as *mut HidInsertLongReq).cast::<c_void>(),
            )
        }
    }

    fn insert_short(&self, block: &mut [u8; HID_BLOCK_SIZE]) -> i32 {
        let mut req = HidInsertShortReq {
            handle: self.handle as u32,
            pad: 0,
            state_ptr: block.as_mut_ptr() as u64,
        };
        unsafe {
            shim::ps5_shim_ioctl(
                self.fd,
                IOCTL_INSERT_SHORT,
                (&mut req as *mut HidInsertShortReq).cast::<c_void>(),
            )
        }
    }

    /// Reset the virtual pad to neutral without disconnecting it.
    pub fn reset_neutral(&mut self, now_ms: u64) -> Result<(), i32> {
        self.state = PadState::neutral();
        self.dirty_since_ms = None;
        if self.is_connected() {
            self.flush_state(now_ms)
        } else {
            Ok(())
        }
    }

    /// Always send a neutral state, delete the virtual device via `IOCTL_DELETE`,
    /// and close `/dev/hid`.
    pub fn disconnect(&mut self) {
        if self.fd >= 0 {
            if self.handle >= 0 {
                self.state = PadState::neutral();
                let mut block = self.state.to_hid_block();
                let _ = self.insert_block(&mut block);

                let mut del = HidDeleteReq {
                    op: 5,
                    pad: [0; 7],
                    handle: self.handle as u32,
                    pad2: 0,
                };
                let _ = unsafe {
                    shim::ps5_shim_ioctl(
                        self.fd,
                        IOCTL_DELETE,
                        (&mut del as *mut HidDeleteReq).cast::<c_void>(),
                    )
                };
            }
            unsafe { ps5_sys::close(self.fd) };
        }
        self.fd = -1;
        self.handle = -1;
        self.user_id = 0;
        self.dirty_since_ms = None;
        self.state = PadState::neutral();
    }
}

impl Drop for VirtualPad {
    fn drop(&mut self) {
        self.disconnect();
    }
}
