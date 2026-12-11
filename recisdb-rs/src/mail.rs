use std::ffi::c_void;
use std::fmt::Write as FmtWrite;
use std::fs::File;
use std::io::{self, Write};
use std::mem::ManuallyDrop;
use std::os::unix::io::FromRawFd;
use std::sync::Mutex;

static OUTPUT_LOCK: Mutex<()> = Mutex::new(());

fn mail_host_name(value: &[u8]) -> bool {
    let base = value.rsplit(|byte| *byte == b'/').next().unwrap();
    value == b"Mirakurun: Server" || base == b"mirakc" || base.starts_with(b"mirakc-")
}

#[cfg(target_os = "macos")]
fn mail_host_process(pid: libc::pid_t) -> bool {
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    let mut size = 0usize;
    if unsafe { libc::sysctl(mib.as_mut_ptr(), 3, std::ptr::null_mut(), &mut size,
                              std::ptr::null_mut(), 0) } != 0 || size <= std::mem::size_of::<i32>() {
        return false;
    }
    let mut data = vec![0u8; size];
    if unsafe { libc::sysctl(mib.as_mut_ptr(), 3, data.as_mut_ptr() as *mut c_void, &mut size,
                              std::ptr::null_mut(), 0) } != 0 {
        return false;
    }
    let args = &data[std::mem::size_of::<i32>()..size];
    let Some(executable_end) = args.iter().position(|byte| *byte == 0) else { return false };
    let args = &args[executable_end..];
    let Some(start) = args.iter().position(|byte| *byte != 0) else { return false };
    args[start..].split(|byte| *byte == 0).next().map_or(false, mail_host_name)
}

fn mail_host_ancestor() -> bool {
    let mut pid = unsafe { libc::getppid() };
    while pid > 1 {
        #[cfg(target_os = "linux")]
        {
            let Ok(command) = std::fs::read(format!("/proc/{pid}/cmdline")) else { return false };
            if command.split(|byte| *byte == 0).next().map_or(false, mail_host_name) { return true; }
            let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else { return false };
            let Some((_, rest)) = stat.rsplit_once(')') else { return false };
            let Some(parent) = rest.split_whitespace().nth(1).and_then(|value| value.parse().ok()) else { return false };
            pid = parent;
        }
        #[cfg(target_os = "macos")]
        {
            let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
            let size = std::mem::size_of::<libc::proc_bsdinfo>();
            let result = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0,
                &mut info as *mut _ as *mut c_void, size as i32) };
            if result != size as i32 { return false; }
            if mail_host_process(pid) { return true; }
            pid = info.pbi_ppid as libc::pid_t;
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        { return false; }
    }
    false
}

fn mailbox_fd() -> Option<i32> {
    if mail_host_ancestor() && unsafe { libc::fcntl(4, libc::F_GETFD) } != -1 { Some(4) } else { None }
}

fn write_line(fd: i32, line: &str) -> io::Result<()> {
    let _guard = OUTPUT_LOCK.lock().unwrap();
    let mut output = ManuallyDrop::new(unsafe { File::from_raw_fd(fd) });
    output.write_all(line.as_bytes())
}

fn hex(bytes: &[u8]) -> String {
    let mut result = String::with_capacity(bytes.len() * 2);
    for byte in bytes { write!(&mut result, "{byte:02x}").unwrap(); }
    result
}

unsafe fn bytes<'a>(data: *const u8, size: u32) -> &'a [u8] {
    if size == 0 { &[] } else { std::slice::from_raw_parts(data, size as usize) }
}

unsafe extern "C" fn b25_event(opaque: *mut c_void, event: *const b25_sys::mail::MailMessage) {
    let event = &*event;
    let line = format!(
        "{{\"system\":\"B25\",\"caSystemId\":{},\"cardId\":\"{}\",\"error\":{},\"common\":{},\"broadcasterId\":{},\"messageId\":{},\"fixedMessageId\":{},\"version\":{},\"formatVersion\":{},\"data\":\"{}\"}}\n",
        event.ca_system_id, hex(&event.card_id), event.error, event.common != 0,
        event.broadcaster_id, event.message_id, event.fixed_message_id, event.version,
        event.format_version, hex(bytes(event.data, event.size))
    );
    let _ = write_line(opaque as isize as i32, &line);
}

#[cfg(feature = "b61")]
unsafe extern "C" fn b61_event(opaque: *mut c_void, event: *const b61_sys::MailMessage) {
    let event = &*event;
    let line = format!(
        "{{\"system\":\"B61\",\"stream\":{},\"caSystemId\":{},\"cardId\":\"{}\",\"error\":{},\"common\":{},\"broadcasterId\":{},\"messageId\":{},\"fixedMessageId\":{},\"version\":{},\"formatVersion\":{},\"data\":\"{}\"}}\n",
        event.stream_id, event.ca_system_id, hex(&event.card_id), event.error, event.common != 0,
        event.broadcaster_id, event.message_id, event.fixed_message_id, event.version,
        event.format_version, hex(bytes(event.data, event.size))
    );
    let _ = write_line(opaque as isize as i32, &line);
}

pub(crate) fn enable_b25(decoder: &mut b25_sys::StreamDecoder) -> io::Result<()> {
    if let Some(fd) = mailbox_fd() {
        if let Err(error) = unsafe { decoder.set_mail_callback(Some(b25_event), fd as isize as *mut c_void) } {
            if error.kind() == io::ErrorKind::Unsupported {
                write_line(fd, "{\"error\":-2,\"reason\":\"Mailbox is unavailable for the software CAS backend\"}\n")?;
                return Ok(());
            }
            return Err(error);
        }
        write_line(fd, "{\"ready\":true}\n")?;
    }
    Ok(())
}

#[cfg(feature = "b61")]
pub(crate) fn enable_b61(decoder: &mut b61_sys::StreamDecoder) -> io::Result<()> {
    if let Some(fd) = mailbox_fd() {
        unsafe { decoder.set_mail_callback(Some(b61_event), fd as isize as *mut c_void)?; }
        write_line(fd, "{\"ready\":true}\n")?;
    }
    Ok(())
}
