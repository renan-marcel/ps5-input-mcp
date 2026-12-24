//! FFI declarations for `c_shim/sys_shim.c`.
use core::ffi::{c_char, c_int, c_ulong, c_void};

extern "C" {
    pub fn ps5_shim_install_signals();
    pub fn ps5_shim_stop_requested() -> c_int;
    pub fn ps5_shim_open_ro(path: *const c_char) -> c_int;
    pub fn ps5_shim_ioctl(fd: c_int, req: c_ulong, arg: *mut c_void) -> c_int;
    pub fn ps5_shim_file_exists(path: *const c_char) -> c_int;
    pub fn ps5_shim_random_bytes(buf: *mut u8, len: usize);
    pub fn ps5_shim_tcp_listen(port: u16) -> c_int;
    pub fn ps5_shim_poll_read(fd: c_int, timeout_ms: c_int) -> c_int;
    pub fn ps5_shim_accept(listen_fd: c_int) -> c_int;
    pub fn ps5_shim_send_all(fd: c_int, buf: *const u8, len: usize) -> c_int;
    pub fn ps5_shim_recv_exact(fd: c_int, buf: *mut u8, len: usize, timeout_ms: c_int) -> c_int;
    pub fn ps5_shim_recv_byte(fd: c_int, out: *mut u8, timeout_ms: c_int) -> c_int;
    pub fn ps5_shim_default_user_id() -> u32;
    pub fn ps5_shim_fw_string(out_buf: *mut c_char, out_cap: usize) -> usize;
    pub fn ps5_shim_replace_previous();
}
