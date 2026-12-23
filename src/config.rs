//! Persistent settings. The `enabled` flag is what makes the switch survive restarts:
//! it lives in a file, and the background service obeys it every time it starts.

use crate::paths::Paths;
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);
use std::time::SystemTime;

/// How a drag scrolls.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScrollMethod {
    /// Mouse wheel under the pen. Works in every app, Dolphin and other Qt Widgets apps included.
    /// The cursor stays where you started while you scroll and glides back when you lift.
    Wheel,
    /// A native touch contact: the app's own smooth scrolling, and the cursor follows the pen.
    /// Apps without native touch scrolling (Dolphin) treat a touch drag as a selection instead.
    Touch,
}

/// What the pen does while the switch is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Gestures: the pen behaves like a finger (tap, scroll, hold to select).
    Touch,
    /// Like touch (tap, drag to scroll), plus hold-then-drag as a real pen drag to select and move.
    Hybrid,
    /// The device is left alone, so drawing programs get the real pen, with pressure.
    Pen,
}

impl Mode {
    /// The mode the top button goes to next.
    pub fn next(self) -> Mode {
        match self {
            Mode::Touch => Mode::Hybrid,
            Mode::Hybrid => Mode::Pen,
            Mode::Pen => Mode::Touch,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// The big switch. Stays as you left it across logouts and reboots.
    pub enabled: bool,
    /// Touch, hybrid or plain pen.
    pub mode: Mode,
    /// The PN557W top (Bluetooth) button cycles through the modes.
    pub button_switches_mode: bool,
    /// Start the background service automatically when you log in.
    pub start_at_login: bool,
    /// The mouse cursor follows the pen while hovering (and while touch-scrolling).
    pub show_cursor: bool,
    /// Hybrid mode. Touch (native, default) or Wheel (for apps that ignore touch scrolling).
    #[serde(rename = "hybrid_scroll")]
    pub scroll_method: ScrollMethod,
    /// Wheel method only: wheel notches for a drag across the full tablet height.
    pub scroll_speed: f64,
    /// How far (mm) the pen may wobble during a tap / long-press before it counts as a drag.
    pub tap_tolerance_mm: f64,
    /// 0, 90, 180 or 270: how the tablet is turned relative to the screen.
    pub rotation: u16,
    /// Part of the whole desktop the cursor covers: [x0, y0, x1, y1] as 0..1 fractions.
    pub cursor_area: [f64; 4],
}

impl Default for Config {
    fn default() -> Self {
        Config {
            enabled: false,
            mode: Mode::Touch,
            button_switches_mode: true,
            start_at_login: true,
            show_cursor: true,
            scroll_method: ScrollMethod::Touch,
            scroll_speed: 20.0,
            tap_tolerance_mm: 2.0,
            rotation: 0,
            cursor_area: [0.0, 0.0, 1.0, 1.0],
        }
    }
}

/// Cheap fingerprint of the config file, to notice edits made by someone else (CLI, text editor, other window).
pub fn stamp(paths: &Paths) -> Option<(SystemTime, u64)> {
    let m = fs::symlink_metadata(&paths.config_file).ok()?;

    if !m.file_type().is_file() {
        return None;
    }

    Some((m.modified().ok()?, m.len()))
}

fn backup_corrupt_config(path: &std::path::Path) -> io::Result<()> {
    let base = path.with_extension("toml.bad");

    for i in 0u64.. {
        let backup = if i == 0 {
            base.clone()
        } else {
            base.with_extension(format!("bad.{i}"))
        };

        match fs::hard_link(path, &backup) {
            Ok(()) => {
                fs::remove_file(path)?;
                return Ok(());
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }

    unreachable!()
}

impl Config {
    /// Read the config; a missing or unreadable file gives the defaults.
    /// A corrupt file is moved aside rather than silently overwritten.
    pub fn load(paths: &Paths) -> Config {
        let mut file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
            .open(&paths.config_file)
        {
            Ok(file) => file,
            Err(_) => return Config::default(),
        };

        // Only accept regular files.
        match file.metadata() {
            Ok(metadata) if metadata.file_type().is_file() => {}
            _ => return Config::default(),
        }

        let mut text = String::new();

        if file.read_to_string(&mut text).is_err() {
            return Config::default();
        }

        match toml::from_str::<Config>(&text) {
            Ok(mut c) => {
                c.sanitize();
                c
            }
            Err(_) => {
                let _ = backup_corrupt_config(&paths.config_file);
                Config::default()
            }
        }
    }

       /// Atomic save with private permissions and a unique temporary file.
    pub fn save(&self, paths: &Paths) -> io::Result<()> {
        let mut c = self.clone();
        c.sanitize();

        let text = toml::to_string_pretty(&c)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;


        paths.prepare_config_dir()?;

        let tmp = loop {
            let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = paths.config_file.with_extension(format!(
                "toml.{}.{}.tmp",
                std::process::id(),
                id
            ));

            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
                .open(&path)
            {
                Ok(file) => break (path, file),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        };

        let (tmp_path, mut file) = tmp;

        let result = (|| {
            file.write_all(text.as_bytes())?;
            file.sync_all()?;

            fs::rename(&tmp_path, &paths.config_file)?;

            // Ensure the final file also has private permissions.
            fs::set_permissions(
                &paths.config_file,
                fs::Permissions::from_mode(0o600),
            )?;

            Ok(())
        })();

        if result.is_err() {
            let _ = fs::remove_file(&tmp_path);
        }

        result
    }

    /// Clamp everything to sane values (also protects against hand-edited files).
    pub fn sanitize(&mut self) {
        if !matches!(self.rotation, 0 | 90 | 180 | 270) {
            self.rotation = 0;
        }
        if !self.tap_tolerance_mm.is_finite() {
            self.tap_tolerance_mm = 2.0;
        }
        self.tap_tolerance_mm = self.tap_tolerance_mm.clamp(0.5, 6.0);
        if !self.scroll_speed.is_finite() {
            self.scroll_speed = 20.0;
        }
        self.scroll_speed = self.scroll_speed.clamp(3.0, 80.0);
        let [x0, y0, x1, y1] = self.cursor_area;
        let ok = [x0, y0, x1, y1].iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)) && x0 < x1 && y0 < y1;
        if !ok {
            self.cursor_area = [0.0, 0.0, 1.0, 1.0];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> Paths {
        let d = std::env::temp_dir().join(format!("pen-touch-test-{}-{}", name, std::process::id()));
        let _ = fs::remove_dir_all(&d);
        Paths::in_dir(&d)
    }

    #[test]
    fn default_is_off_with_sane_values() {
        let c = Config::default();
        assert!(!c.enabled && c.start_at_login && c.show_cursor);
        assert_eq!(c.rotation, 0);
    }

    #[test]
    fn save_and_load_roundtrip_keeps_the_switch() {
        let p = tmp("roundtrip");
        let mut c = Config::default();
        c.enabled = true;
        c.mode = Mode::Pen;
        c.button_switches_mode = false;
        c.rotation = 180;
        c.tap_tolerance_mm = 3.5;
        c.show_cursor = false;
        c.scroll_method = ScrollMethod::Wheel;
        c.scroll_speed = 35.0;
        c.save(&p).unwrap();
        // "restart": a brand-new load sees exactly what was saved
        assert_eq!(Config::load(&p), c);
        c.enabled = false;
        c.save(&p).unwrap();
        assert!(!Config::load(&p).enabled);
    }

    #[test]
    fn missing_file_gives_defaults_and_partial_file_fills_in_the_rest() {
        let p = tmp("partial");
        assert_eq!(Config::load(&p), Config::default());
        fs::create_dir_all(p.config_file.parent().unwrap()).unwrap();
        fs::write(&p.config_file, "enabled = true\n").unwrap();
        let c = Config::load(&p);
        assert!(c.enabled && c.show_cursor && c.tap_tolerance_mm == 2.0);
        assert_eq!(c.scroll_method, ScrollMethod::Touch, "hybrid scrolls like touch by default");
    }

    #[test]
    fn hand_edited_nonsense_is_clamped() {
        let p = tmp("nonsense");
        fs::create_dir_all(p.config_file.parent().unwrap()).unwrap();
        fs::write(
            &p.config_file,
            "rotation = 45\ntap_tolerance_mm = 99.0\nscroll_speed = 1000.0\ncursor_area = [0.9, 0.0, 0.1, 1.0]\n",
        )
        .unwrap();
        let c = Config::load(&p);
        assert_eq!(c.rotation, 0);
        assert_eq!(c.tap_tolerance_mm, 6.0);
        assert_eq!(c.scroll_speed, 80.0);
        assert_eq!(c.cursor_area, [0.0, 0.0, 1.0, 1.0]);
    }

    #[test]
    fn corrupt_file_is_moved_aside_not_destroyed() {
        let p = tmp("corrupt");
        fs::create_dir_all(p.config_file.parent().unwrap()).unwrap();
        fs::write(&p.config_file, "this is [not toml").unwrap();
        assert_eq!(Config::load(&p), Config::default());
        assert!(p.config_file.with_extension("toml.bad").exists());
    }

    #[test]
    fn the_button_cycles_through_all_three_modes() {
        assert_eq!(Mode::Touch.next(), Mode::Hybrid);
        assert_eq!(Mode::Hybrid.next(), Mode::Pen);
        assert_eq!(Mode::Pen.next(), Mode::Touch);
    }
}
