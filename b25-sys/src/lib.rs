use log::info;
use std::cell::Cell;
use std::io::{Error, Read, Write};
use std::sync::Mutex;

use crate::bindings::InnerDecoder;

#[cfg(feature = "block00cbc")]
mod access_control;
mod bindings;
pub mod mail;

static KEY0: Mutex<Vec<u64>> = Mutex::new(Vec::new());
static KEY1: Mutex<Vec<u64>> = Mutex::new(Vec::new());

/// Set keys so that ECM/EMM could be interpreted by StreamDecoder.
pub fn set_keys(key0: Vec<u64>, key1: Vec<u64>) {
    KEY0.lock().unwrap().clear();
    KEY0.lock().unwrap().extend(key0);
    KEY1.lock().unwrap().clear();
    KEY1.lock().unwrap().extend(key1);
}

#[cfg(feature = "prioritized_card_reader")]
pub fn set_card_reader_name(name: &str) -> bool {
    let Ok(name) = std::ffi::CString::new(name) else { return false };
    unsafe {
        let ok = crate::bindings::override_card_reader_name_pattern(name.as_ptr()) == 0;
        #[cfg(all(feature = "cas-proxy", target_os = "linux"))]
        let ok = ok && crate::bindings::override_proxy_card_reader_name_pattern(name.as_ptr()) == 0;
        ok
    }
}

/// Decode ARIB-STD-B25 stream with libaribb25. Both `Read` and `Write` are implemented.
pub struct StreamDecoder {
    received: Cell<usize>,
    sent: Cell<usize>,
    inner: Mutex<InnerDecoder>,
}
impl Drop for StreamDecoder {
    fn drop(&mut self) {
        info!(
            "Decoder: {}B received, and {}B converted.",
            self.received.get(),
            self.sent.get()
        );
    }
}

pub struct DecoderOptions {
    pub cas_proxy: Option<String>,
    pub enable_working_key: bool,
    pub round: i32,
    pub strip: bool,
    pub emm: bool,
    pub simd: bool,
}

impl Default for DecoderOptions {
    fn default() -> Self {
        Self {
            cas_proxy: None,
            enable_working_key: false,
            round: 4,
            strip: true,
            emm: false,
            simd: true,
        }
    }
}

impl StreamDecoder {
    /// The callback and opaque pointer must remain valid until the decoder is dropped.
    pub unsafe fn set_mail_callback(
        &mut self,
        callback: Option<mail::MailCallback>,
        opaque: *mut std::ffi::c_void,
    ) -> std::io::Result<()> {
        let inner = self.inner.lock().unwrap();
        if !inner.supports_mail() {
            return Err(Error::new(std::io::ErrorKind::Unsupported, "mail is unavailable for the software CAS backend"));
        }
        let result = mail::arib_std_b25_set_mail_callback(inner.dec.as_ptr(), callback, opaque);
        if result < 0 {
            return Err(Error::new(std::io::ErrorKind::Other, format!("libaribb25 mailbox callback failed ({result})")));
        }
        Ok(())
    }

    pub fn reset(&mut self) -> std::io::Result<()> {
        self.inner.lock().unwrap().reset()
    }

    pub fn new(opt: DecoderOptions) -> Result<Self, Error> {
        let inner = unsafe {
            let inner = InnerDecoder::new(opt.enable_working_key, opt.cas_proxy.as_deref())?;
            // Set options to the decoder
            inner.dec.as_ref().set_multi2_round(opt.round);
            inner.dec.as_ref().set_strip(if opt.strip { 1 } else { 0 });
            inner.dec.as_ref().set_emm_proc(if opt.emm { 1 } else { 0 });
            inner
                .dec
                .as_ref()
                .set_simd_mode(if opt.simd { 3 } else { 0 });
            inner
        };

        Ok(Self {
            received: Cell::new(0),
            sent: Cell::new(0),
            inner: Mutex::new(inner),
        })
    }
}

impl Read for StreamDecoder {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.inner.lock().unwrap().read(buf).map(|value| {
            self.sent.set(self.sent.get() + value);
            value
        })
    }
}

impl Write for StreamDecoder {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.inner.lock().unwrap().write(buf).map(|value| {
            self.received.set(self.received.get() + value);
            value
        })
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.lock().unwrap().flush()
    }
}
