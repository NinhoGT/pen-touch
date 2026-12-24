//! The top (Bluetooth) button of the Dell PN557W.
//! The device appears briefly when the pen connects, so udev is used
//! to detect its arrival instead of repeatedly scanning /dev/input.

use crate::input::bit_set;
use evdev::{Device, EventType as InputEventType, KeyCode};
use std::fs;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};
use udev::{EventType, MonitorBuilder, MonitorSocket};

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

        let base = Path::new("/sys/class/input").join(&fname).join("device");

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
fn wait_readable(fd: i32, timeout: Duration) -> bool {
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

/// Identify a PN557W event device from a udev event.
fn button_path(socket: &MonitorSocket) -> Option<PathBuf> {
    for event in socket.iter() {
        if event.event_type() != EventType::Add {
            continue;
        }

        if event.subsystem().is_none_or(|s| s != "input") {
            continue;
        }

        let path = event.devnode()?;

        let filename = path.file_name()?.to_string_lossy();

        if !filename.starts_with("event") {
            continue;
        }

        let sysname = event.sysname().to_string_lossy();

        let base = Path::new("/sys/class/input")
            .join(sysname.as_ref())
            .join("device");

        let name = event
            .property_value("NAME")
            .and_then(|s| s.to_str())
            .map(str::to_string)
            .unwrap_or_else(|| {
                fs::read_to_string(base.join("name"))
                    .unwrap_or_default()
                    .trim()
                    .to_string()
            });

        let key = fs::read_to_string(base.join("capabilities/key"))
            .unwrap_or_default();

        if looks_like_button(&name, &key) {
            return Some(path.to_path_buf());
        }
    }

    None
}

/// Wait for the actual button key after the device appears.
fn wait_for_button(path: &Path) -> bool {
    let Ok(mut dev) = Device::open(path) else {
        return false;
    };

    if dev.grab().is_err() {
        return false;
    }

    if dev.set_nonblocking(true).is_err() {
        return false;
    }

    let deadline = Instant::now() + CONFIRMATION_WINDOW;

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
    monitor: Option<MonitorSocket>,
}

impl Default for Button {
    fn default() -> Self {
        let monitor = MonitorBuilder::new()
            .and_then(|m| m.match_subsystem("input"))
            .and_then(|m| m.listen())
            .ok();

        Self { monitor }
    }
}

impl Button {
    /// Never scans /dev/input repeatedly.
    /// Returns true only when an Add event is followed by the real button key.
    pub fn pressed(&mut self) -> bool {
        if self.monitor.is_none() {
            self.monitor = MonitorBuilder::new()
                .and_then(|m| m.match_subsystem("input"))
                .and_then(|m| m.listen())
                .ok();
        }
    
        let Some(socket) = self.monitor.as_ref() else {
            return false;
        };
    
        if !wait_readable(socket.as_raw_fd(), CONFIRMATION_WINDOW) {
            return false;
        }
    
        let Some(path) = button_path(socket) else {
            return false;
        };
    
        wait_for_button(&path)
    }

    /// Kept for compatibility with daemon.rs.
    pub fn close(&mut self) {
        self.monitor = None;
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
