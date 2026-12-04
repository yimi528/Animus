use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

use iroh::SecretKey;
use uuid::Uuid;

/// Loads the persistent 32-byte Ed25519 Iroh secret key from `key_path`, or
/// generates and atomically writes one with `0600` permissions on Unix.
pub fn load_or_create_secret_key(key_path: &Path) -> Result<SecretKey, String> {
    if key_path.is_file() {
        let bytes = fs::read(key_path)
            .map_err(|e| format!("failed to read `{}`: {e}", key_path.display()))?;
        let raw: [u8; 32] = bytes.try_into().map_err(|_| {
            format!(
                "invalid device key length in `{}` (expected 32 bytes)",
                key_path.display()
            )
        })?;
        return Ok(SecretKey::from_bytes(&raw));
    }

    let mut rng = rand_bytes_32();
    let key = SecretKey::from_bytes(&rng);
    rng.fill(0);

    save_secret_key_atomic(key_path, &key)?;
    Ok(key)
}

fn save_secret_key_atomic(key_path: &Path, key: &SecretKey) -> Result<(), String> {
    if let Some(parent) = key_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|e| format!("failed to create key dir: {e}"))?;
    }

    let tmp_path = key_path.with_file_name(format!(".device.key.tmp-{}", Uuid::now_v7()));
    let res = (|| -> Result<(), String> {
        let mut file =
            File::create(&tmp_path).map_err(|e| format!("failed to create temp key: {e}"))?;
        restrict_permissions(&tmp_path)?;
        file.write_all(&key.to_bytes())
            .map_err(|e| format!("failed to write temp key: {e}"))?;
        file.sync_all()
            .map_err(|e| format!("failed to fsync temp key: {e}"))?;
        drop(file);
        fs::rename(&tmp_path, key_path).map_err(|e| format!("failed to rename temp key: {e}"))?;
        Ok(())
    })();

    if res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    res
}

#[cfg(unix)]
fn restrict_permissions(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
        .map_err(|e| format!("failed to chmod 0600 on device key: {e}"))
}

#[cfg(not(unix))]
fn restrict_permissions(_path: &Path) -> Result<(), String> {
    Ok(())
}

/// Derives 32 cryptographically strong random bytes using two OS-backed UUIDv4s.
fn rand_bytes_32() -> [u8; 32] {
    let a = *Uuid::new_v4().as_bytes();
    let b = *Uuid::new_v4().as_bytes();
    let mut out = [0u8; 32];
    out[..16].copy_from_slice(&a);
    out[16..].copy_from_slice(&b);
    out
}
