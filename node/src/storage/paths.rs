use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Resolved filesystem layout for a local Animus node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataPaths {
    pub root: PathBuf,
    pub ledger_db: PathBuf,
    pub blobs_dir: PathBuf,
    pub backups_dir: PathBuf,
    pub device_key: PathBuf,
}

impl DataPaths {
    pub fn from_root(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        Self {
            ledger_db: root.join("ledger.db"),
            blobs_dir: root.join("blobs"),
            backups_dir: root.join("backups"),
            device_key: root.join("device.key"),
            root,
        }
    }

    /// Resolves the default data directory:
    /// 1. `ANIMUS_DATA_DIR` if set and non-empty
    /// 2. `$XDG_DATA_HOME/animus` if set and non-empty
    /// 3. `~/.local/share/animus` on Unix, or `%LOCALAPPDATA%\animus` on Windows
    pub fn resolve_default() -> io::Result<Self> {
        let root = resolve_root_from_env(
            std::env::var_os("ANIMUS_DATA_DIR").map(PathBuf::from),
            std::env::var_os("XDG_DATA_HOME").map(PathBuf::from),
            std::env::var_os("HOME").map(PathBuf::from),
            std::env::var_os("LOCALAPPDATA").map(PathBuf::from),
            cfg!(windows),
        )?;
        Ok(Self::from_root(root))
    }

    pub fn ensure_dirs(&self) -> io::Result<()> {
        fs::create_dir_all(&self.root)?;
        fs::create_dir_all(&self.blobs_dir)?;
        fs::create_dir_all(&self.backups_dir)?;
        Ok(())
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
}

pub fn resolve_root_from_env(
    animus_data_dir: Option<PathBuf>,
    xdg_data_home: Option<PathBuf>,
    home: Option<PathBuf>,
    local_app_data: Option<PathBuf>,
    is_windows: bool,
) -> io::Result<PathBuf> {
    if let Some(dir) = animus_data_dir.filter(|p| !p.as_os_str().is_empty()) {
        return Ok(dir);
    }

    if let Some(xdg) = xdg_data_home.filter(|p| !p.as_os_str().is_empty()) {
        return Ok(xdg.join("animus"));
    }

    if is_windows {
        if let Some(local) = local_app_data.filter(|p| !p.as_os_str().is_empty()) {
            return Ok(local.join("animus"));
        }
    } else if let Some(home_dir) = home.filter(|p| !p.as_os_str().is_empty()) {
        return Ok(home_dir.join(".local").join("share").join("animus"));
    }

    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "could not determine Animus data directory; set ANIMUS_DATA_DIR",
    ))
}
