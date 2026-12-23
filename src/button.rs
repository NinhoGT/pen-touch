//! The top (Bluetooth) button of the Dell PN557W. It is a separate input device from the pen
//! tip, which connects and disconnects as the pen sleeps, so it is looked for again and again.

use crate::input::bit_set;
use evdev::{Device, EventType, KeyCode};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Is this the button device (and not input-remapper's copy of it)?
pub fn looks_like_button(name: &str, key: &str) -> bool {
    name.contains("PN557W")
        && !name.contains("input-remapper")
        && (bit_set(key, KeyCode::KEY_PROG1.0 as usize) || bit_set(key, KeyCode::KEY_F20.0 as usize))
}

/// Every input device that looks like the button. There can be more than one.
fn find_all() -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir("/dev/input") else { return out };
    for entry in rd.flatten() {
        let fname = entry.file_name().to_string_lossy().to_string();
        if !fname.starts_with("event") {
            continue;
        }
        let base = Path::new("/sys/class/input").join(&fname).join("device");
        let read = |rel: &str| fs::read_to_string(base.join(rel)).unwrap_or_default().trim().to_string();
        let name = read("name");
        if looks_like_button(&name, &read("capabilities/key")) {
            out.push((name, entry.path()));
        }
    }
    out.sort_by(|a, b| a.1.cmp(&b.1));
    out
}

/// The button is there but this user may not read it (the one-time setup must be run again).
pub fn denied() -> bool {
    find_all().into_iter().any(|(_, p)| {
        Device::open(p).is_err_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied)
    })
}

/// One line per button device, for `pen-touch status`.
pub fn report() -> Vec<String> {
    let lines: Vec<String> = find_all()
        .into_iter()
        .map(|(name, path)| {
            // Dropping the device right away releases the test grab.
            let state = match Device::open(&path) {
                Err(e) => format!("cannot open: {e}"),
                Ok(mut dev) => match dev.grab() {
                    Ok(()) => "free (the service is NOT listening to it)".to_string(),
                    Err(e) if e.raw_os_error() == Some(libc::EBUSY) => {
                        "in use (by Pen Touch, caneta_toque.py or another program)".to_string()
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

#[derive(Default)]
pub struct Button {
    dev: Option<Device>,
    last_search: Option<Instant>,
}

impl Button {
    fn open() -> Option<Device> {
        // Like caneta_toque.py: try every match, skip those that fail or are taken.
        find_all().into_iter().find_map(|(_, path)| {
            let mut dev = Device::open(path).ok()?;
            dev.grab().ok()?; // keep the desktop from also acting on the key
            dev.set_nonblocking(true).ok()?;
            Some(dev)
        })
    }

    /// Give the device back.
    pub fn close(&mut self) {
        self.dev = None; // closing the file releases the grab
        self.last_search = None;
    }

    /// Never blocks. True if the button was pressed since the last call.
    pub fn pressed(&mut self) -> bool {
        if self.dev.is_none() {
            if self.last_search.is_some_and(|t| t.elapsed() < Duration::from_millis(50)) {
                return false;
            }
            self.last_search = Some(Instant::now());
            self.dev = Button::open();
        }
        let Some(dev) = self.dev.as_mut() else { return false };
        let mut pressed = false;
        let mut gone = false;
        match dev.fetch_events() {
            Ok(events) => {
                for ev in events {
                    let ours = ev.code() == KeyCode::KEY_PROG1.0 || ev.code() == KeyCode::KEY_F20.0;
                    pressed |= ev.event_type() == EventType::KEY && ev.value() == 1 && ours;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(_) => gone = true, // switched off to save battery
        }
        if gone {
            self.dev = None;
        }
        pressed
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
        assert!(!looks_like_button("input-remapper PN557W forwarded", key));
        assert!(!looks_like_button("Some Keyboard", key));
        assert!(!looks_like_button("PN557W Mouse", "0"));
    }
}
