//! Every file the app reads or writes, gathered in one place so tests can point them at a temp dir.

use std::env;
use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct Paths {
    pub config_file: PathBuf,
    pub status_file: PathBuf,
    pub lock_file: PathBuf,
    pub autostart_file: PathBuf,
    pub menu_file: PathBuf,
    pub icon_file: PathBuf,
}

fn non_empty(var: &str) -> Option<PathBuf> {
    env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from)
}

impl Paths {
    pub fn from_env() -> Paths {
        let home = non_empty("HOME").unwrap_or_else(|| PathBuf::from("/tmp"));
        let config_home = non_empty("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
        let data_home = non_empty("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share"));
        let runtime = non_empty("XDG_RUNTIME_DIR")
            .map(|p| p.join("pen-touch"))
            .unwrap_or_else(|| {
                PathBuf::from(format!("/tmp/pen-touch-{}", unsafe {
                    libc::getuid()
                }))
            });

        Paths {
            config_file: config_home.join("pen-touch/config.toml"),
            status_file: runtime.join("status.json"),
            lock_file: runtime.join("daemon.lock"),
            autostart_file: config_home.join("autostart/pen-touch.desktop"),
            menu_file: data_home.join("applications/pen-touch.desktop"),
            icon_file: data_home.join("icons/hicolor/256x256/apps/pen-touch.png"),
        }
    }

    /// Creates and validates the private configuration directory.
    pub fn prepare_config_dir(&self) -> io::Result<()> {
        let dir = self.config_file.parent().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "Invalid config directory")
        })?;

        let parent = dir.parent().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "Invalid config parent directory")
        })?;

        // Create the XDG configuration directory if it does not exist.
        fs::create_dir_all(parent)?;

        let parent_meta = fs::metadata(parent)?;

        if !parent_meta.file_type().is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Config parent is not a directory",
            ));
        }

        // Create the application directory with private permissions.
        match DirBuilder::new().mode(0o700).create(dir) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }

        // Reject symbolic links, non-directories and directories owned by another user.
        let metadata = fs::symlink_metadata(dir)?;

        if !metadata.file_type().is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Config path is not a real directory",
            ));
        }

        if metadata.uid() != unsafe { libc::geteuid() } {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Config directory belongs to another user",
            ));
        }

        // Ensure private permissions.
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;

        Ok(())
    }

    /// Creates and validates the private runtime directory.
    pub fn prepare_runtime_dir(&self) -> io::Result<()> {
        let dir = self.status_file.parent().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "Invalid runtime directory")
        })?;

        let parent = dir.parent().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "Invalid runtime parent directory")
        })?;

        // The parent must already exist. This avoids creating arbitrary directory
        // hierarchies with permissions we cannot guarantee.
        let parent_meta = fs::symlink_metadata(parent)?;

        if !parent_meta.file_type().is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Runtime parent is not a directory",
            ));
        }

        // Create the runtime directory with private permissions.
        match DirBuilder::new().mode(0o700).create(dir) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }

        // Reject symbolic links, non-directories and directories owned by another user.
        let metadata = fs::symlink_metadata(dir)?;

        if !metadata.file_type().is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Runtime path is not a real directory",
            ));
        }

        if metadata.uid() != unsafe { libc::geteuid() } {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Runtime directory belongs to another user",
            ));
        }

        // Tighten permissions if the directory already existed.
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;

        Ok(())
    }

    /// Everything inside one directory (used by tests).
    #[cfg(test)]
    pub fn in_dir(dir: &std::path::Path) -> Paths {
        Paths {
            config_file: dir.join("config/pen-touch/config.toml"),
            status_file: dir.join("run/status.json"),
            lock_file: dir.join("run/daemon.lock"),
            autostart_file: dir.join("config/autostart/pen-touch.desktop"),
            menu_file: dir.join("data/applications/pen-touch.desktop"),
            icon_file: dir.join("data/icons/hicolor/256x256/apps/pen-touch.png"),
        }
    }
}
