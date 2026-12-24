//! The top (Bluetooth) button of the Dell PN557W.
//! Uses Linux inotify to detect the temporary appearance of its input device.

use crate::input::bit_set;
use evdev::{Device, EventType as InputEventType, KeyCode};
use std::ffi::OsStr;
use std::fs;
use std::mem;
use std::os::fd::RawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

const CONFIRMATION_WINDOW: Duration = Duration::from_millis(150);
const POLL_INTERVAL: Duration = Duration::from_millis(2);

/// Is this the button device (and not input-remapper's copy of it)?
pub fn looks_like_button(name: &str, key: &str) -> bool {
    name.contains("PN557W")
        && !name.contains("input-remapper")
        && (bit_set(key, KeyCode::KEY_PROG1.0 as usize)
            || bit_set(key, KeyCode::KEY_F20.0 as usize))
}

/// Every input device that looks like the button.
/// Used by the status and permission checks.
fn find_all() -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();

    let Ok(rd) = fs::read_dir("/dev/input") else {
        return out;
    };

    for entry in rd.flatten() {
        let fname = entry.file_name().to_string_lossy().to_string();

        if !fname.starts_with("event") {
            continue;
        }

        let base = Path::new("/sys/class/input")
            .join(&fname)
            .join("device");

        let read = |rel: &str| {
            fs::read_to_string(base.join(rel))
                .unwrap_or_default()
                .trim()
                .to_string()
        };

        let name = read("name");

        if looks_like_button(&name, &read("capabilities/key")) {
            out.push((name, entry.path()));
        }
    }

    out.sort_by(|a, b| a.1.cmp(&b.1));
    out
}

/// The button is present but this user may not read it.
pub fn denied() -> bool {
    find_all().into_iter().any(|(_, path)| {
        Device::open(path)
            .is_err_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied)
    })
}

/// One line per button device, for `pen-touch status`.
pub fn report() -> Vec<String> {
    let lines: Vec<String> = find_all()
        .into_iter()
        .map(|(name, path)| {
            let state = match Device::open(&path) {
                Err(e) => format!("cannot open: {e}"),

                Ok(mut dev) => match dev.grab() {
                    Ok(()) => "free (the service is NOT listening to it)".to_string(),

                    Err(e) if e.raw_os_error() == Some(libc::EBUSY) => {
                        "in use (by Pen Touch, caneta_toque.py or another program)"
                            .to_string()
                    }

                    Err(e) => format!("cannot grab: {e}"),
                },
            };

            format!("{} \"{name}\": {state}", path.display())
        })
        .collect();

    if lines.is_empty() {
        vec!["not found (asleep or not paired; press it and try again)".to_string()]
    } else {
        lines
    }
}

/// Wait for readability on a file descriptor.
fn wait_readable(fd: RawFd, timeout: Duration) -> bool {
    let mut pfd = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };

    let millis = timeout.as_millis().min(i32::MAX as u128) as i32;

    unsafe {
        libc::poll(&mut pfd, 1, millis) > 0
            && (pfd.revents & libc::POLLIN) != 0
    }
}

/// Create an inotify monitor for /dev/input.
fn create_monitor() -> Option<RawFd> {
    let fd = unsafe {
        libc::inotify_init1(libc::IN_CLOEXEC | libc::IN_NONBLOCK)
    };

    if fd < 0 {
        return None;
    }

    let directory = b"/dev/input\0";

    let watch = unsafe {
        libc::inotify_add_watch(
            fd,
            directory.as_ptr() as *const libc::c_char,
            libc::IN_CREATE | libc::IN_MOVED_TO,
        )
    };

    if watch < 0 {
        unsafe {
            libc::close(fd);
        }
        return None;
    }

    Some(fd)
}

/// Check whether an event node belongs to the PN557W button.
fn is_button_device(path: &Path) -> bool {
    let Some(filename) = path.file_name() else {
        return false;
    };

    let filename = filename.to_string_lossy();

    if !filename.starts_with("event") {
        return false;
    }

    let base = Path::new("/sys/class/input")
        .join(filename.as_ref())
        .join("device");

    let name = fs::read_to_string(base.join("name"))
        .unwrap_or_default();

    let key = fs::read_to_string(base.join("capabilities/key"))
        .unwrap_or_default();

    looks_like_button(name.trim(), &key)
}

/// Aligned buffer for reading inotify events.
#[repr(align(8))]
struct AlignedBuffer([u8; 4096]);

/// Read newly created event devices from inotify.
fn read_new_devices(fd: RawFd) -> Vec<PathBuf> {
    let mut buffer = AlignedBuffer([0u8; 4096]);
    let mut paths = Vec::new();

    loop {
        let count = unsafe {
            libc::read(
                fd,
                buffer.0.as_mut_ptr() as *mut libc::c_void,
                buffer.0.len(),
            )
        };

        if count <= 0 {
            break;
        }

        let count = count as usize;
        let mut offset = 0;

        while offset + mem::size_of::<libc::inotify_event>() <= count {
            let event = unsafe {
                std::ptr::read_unaligned(
                    buffer.0.as_ptr().add(offset)
                        as *const libc::inotify_event,
                )
            };

            let header_size = mem::size_of::<libc::inotify_event>();
            let name_start = offset + header_size;
            let name_end = name_start + event.len as usize;

            if name_end > count {
                break;
            }

            let relevant = event.mask
                & (libc::IN_CREATE | libc::IN_MOVED_TO)
                != 0;

            if relevant && event.mask & libc::IN_ISDIR == 0 {
                let name_data = &buffer.0[name_start..name_end];

                if let Some(end) = name_data.iter().position(|&b| b == 0) {
                    let name = OsStr::from_bytes(&name_data[..end]);

                    let path = Path::new("/dev/input").join(name);

                    if is_button_device(&path) {
                        paths.push(path);
                    }
                }
            }

            offset = name_end;
        }
    }

    paths
}

/// Wait for the actual button key after the device appears.
fn wait_for_button(path: &Path, deadline: Instant) -> bool {
    let Ok(mut dev) = Device::open(path) else {
        return false;
    };

    if dev.grab().is_err() {
        return false;
    }

    if dev.set_nonblocking(true).is_err() {
        return false;
    }

    while Instant::now() < deadline {
        match dev.fetch_events() {
            Ok(events) => {
                for ev in events {
                    let ours = ev.code() == KeyCode::KEY_PROG1.0
                        || ev.code() == KeyCode::KEY_F20.0;

                    if ev.event_type() == InputEventType::KEY
                        && ev.value() == 1
                        && ours
                    {
                        return true;
                    }
                }
            }

            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}

            Err(_) => return false,
        }

        thread::sleep(POLL_INTERVAL);
    }

    false
}

pub struct Button {
    monitor: Option<RawFd>,
}

impl Default for Button {
    fn default() -> Self {
        Self {
            monitor: create_monitor(),
        }
    }
}

impl Button {
    /// Detects device creation and confirms the actual button key.
    pub fn pressed(&mut self) -> bool {
        if self.monitor.is_none() {
            self.monitor = create_monitor();
        }

        let Some(fd) = self.monitor else {
            return false;
        };

        let deadline = Instant::now() + CONFIRMATION_WINDOW;

        loop {
            let now = Instant::now();

            if now >= deadline {
                return false;
            }

            if !wait_readable(fd, deadline - now) {
                return false;
            }

            let paths = read_new_devices(fd);

            for path in paths {
                if wait_for_button(&path, deadline) {
                    return true;
                }
            }
        }
    }

    /// Close the monitor. It will be recreated when needed.
    pub fn close(&mut self) {
        if let Some(fd) = self.monitor.take() {
            unsafe {
                libc::close(fd);
            }
        }
    }
}

impl Drop for Button {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_only_the_real_button_device() {
        // bit 148 = KEY_PROG1
        let key = "100000 0 0";

        assert!(looks_like_button("PN557W Keyboard", key));

        assert!(!looks_like_button(
            "input-remapper PN557W forwarded",
            key
        ));

        assert!(!looks_like_button("Some Keyboard", key));

        assert!(!looks_like_button("PN557W Mouse", "0"));
    }
}
