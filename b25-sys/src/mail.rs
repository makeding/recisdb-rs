use std::ffi::c_void;

use crate::bindings::arib_std_b25::ARIB_STD_B25;

/// Borrowed libaribb25 mailbox event; its payload is valid only during the callback.
#[repr(C)]
pub struct MailMessage {
    pub common: i32,
    pub ca_system_id: u16,
    pub card_id: [u8; 6],
    pub broadcaster_id: u8,
    pub message_id: u8,
    pub fixed_message_id: u16,
    pub version: u8,
    pub format_version: u8,
    pub error: i32,
    pub data: *const u8,
    pub size: u32,
}

pub type MailCallback = unsafe extern "C" fn(*mut c_void, *const MailMessage);

extern "C" {
    pub(crate) fn arib_std_b25_set_mail_callback(
        ctx: *mut ARIB_STD_B25,
        callback: Option<MailCallback>,
        opaque: *mut c_void,
    ) -> i32;
}
