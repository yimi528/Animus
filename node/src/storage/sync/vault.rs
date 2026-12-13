//! Owner-isolated R2 backup transfer over the PQC-authenticated sync origin.
//!
//! Only encrypted `.animus` portable archives (`ANIMUSB2` header) are permitted
//! to leave the node; plaintext workspace files, local `.auto` snapshots, and
//! key files are strictly rejected.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use reqwest::{Method, RequestBuilder};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::CloudSyncClient;
use crate::storage::DataPaths;

const PART: u64 = 4 * 1024 * 1024;
const MAX: u64 = 4 * 1024 * 1024 * 1024;
const ARCHIVE_MAGIC: &[u8; 8] = b"ANIMUSB2";

#[derive(Serialize, Deserialize, Debug)]
pub struct Entry {
    pub id: Uuid,
    pub name: String,
    pub kind: String,
    pub size: u64,
    pub digest: String,
    pub received: u64,
    pub created: i64,
}

fn valid_archive_name(name: &str) -> bool {
    !name.trim().is_empty()
        && name.len() <= 255
        && name.ends_with(".animus")
        && !name.contains(['/', '\\', ':'])
        && !matches!(name, "." | "..")
        && !name.chars().any(char::is_control)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn hash_file(f: &mut File, size: u64) -> Result<String, String> {
    f.rewind().map_err(|e| e.to_string())?;
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; 65_536];
    let mut left = size;
    while left > 0 {
        let n = left.min(buf.len() as u64) as usize;
        f.read_exact(&mut buf[..n]).map_err(|e| e.to_string())?;
        hash.update(&buf[..n]);
        left -= n as u64;
    }
    Ok(hex(&hash.finalize()))
}

impl CloudSyncClient {
    fn vault_request(
        &self,
        method: Method,
        route: &str,
        body_bytes: &[u8],
    ) -> Result<RequestBuilder, String> {
        let path_and_query = format!("/api/v1/vault{route}");
        let url = format!("{}{path_and_query}", self.base_url);
        let parsed = reqwest::Url::parse(&url).map_err(|e| format!("Invalid sync URL: {e}"))?;
        let loopback = matches!(parsed.host_str(), Some("localhost" | "127.0.0.1" | "::1"));
        if parsed.scheme() != "https" && !(parsed.scheme() == "http" && loopback) {
            return Err("Refusing insecure non-loopback transfer URL".into());
        }
        let req = self.http.request(method.clone(), url);
        self.apply_auth_headers(req, method.as_str(), &path_and_query, None, body_bytes)
    }

    pub async fn vault_list(&self, page: u32) -> Result<Vec<Entry>, String> {
        let req = self.vault_request(Method::GET, &format!("?page={page}"), &[])?;
        send(req).await?.json().await.map_err(|e| e.to_string())
    }

    pub async fn vault_upload_archive(&self, path: PathBuf) -> Result<Entry, String> {
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or("Invalid archive filename")?
            .to_owned();
        if !valid_archive_name(&name) {
            return Err("Only encrypted .animus backup archives can be uploaded".into());
        }
        let (mut file, size, digest) = tokio::task::spawn_blocking(move || {
            let mut file = File::open(&path).map_err(|e| e.to_string())?;
            let meta = file.metadata().map_err(|e| e.to_string())?;
            let size = meta.len();
            if size < ARCHIVE_MAGIC.len() as u64 || size > MAX {
                return Err("Archive size out of allowed range".into());
            }
            let mut magic = [0u8; 8];
            file.read_exact(&mut magic).map_err(|e| e.to_string())?;
            if &magic != ARCHIVE_MAGIC {
                return Err(
                    "Refusing upload: file is not an encrypted ANIMUSB2 archive".into(),
                );
            }
            let digest = hash_file(&mut file, size)?;
            Ok::<_, String>((file, size, digest))
        })
        .await
        .map_err(|e| e.to_string())??;

        let begin_body = serde_json::to_vec(&serde_json::json!({
            "kind": "backup",
            "name": name,
            "size": size,
            "digest": digest,
        }))
        .map_err(|e| e.to_string())?;

        let begin_req = self
            .vault_request(Method::POST, "", &begin_body)?
            .header("Content-Type", "application/json")
            .body(begin_body);
        let mut entry: Entry = send(begin_req)
            .await?
            .json()
            .await
            .map_err(|e| e.to_string())?;
        if entry.size != size || entry.digest != digest || entry.received > size {
            return Err("Mismatched upload receipt".into());
        }

        #[derive(Deserialize)]
        struct Ack {
            next: u64,
        }

        while entry.received < size {
            let offset = entry.received;
            let len = PART.min(size - offset) as usize;
            let mut data = vec![0u8; len];
            file.seek(SeekFrom::Start(offset))
                .and_then(|_| file.read_exact(&mut data))
                .map_err(|e| e.to_string())?;
            let route = format!("/{}/{}", entry.id, offset / PART);
            let part_digest = hex(&Sha256::digest(&data));
            let req = self
                .vault_request(Method::PUT, &route, &data)?
                .header("X-Content-SHA256", part_digest)
                .body(data);
            let ack: Ack = send(req).await?.json().await.map_err(|e| e.to_string())?;
            if ack.next < offset + len as u64
                || ack.next > size
                || (ack.next != size && ack.next % PART != 0)
            {
                return Err("Invalid offset confirmation".into());
            }
            entry.received = ack.next;
        }
        Ok(entry)
    }

    pub async fn vault_download(&self, paths: &DataPaths, id: Uuid) -> Result<PathBuf, String> {
        let entry: Entry = send(self.vault_request(Method::GET, &format!("/{id}"), &[])?)
            .await?
            .json()
            .await
            .map_err(|e| e.to_string())?;
        if entry.id != id
            || entry.size != entry.received
            || entry.size > MAX
            || entry.kind != "backup"
            || !valid_archive_name(&entry.name)
        {
            return Err("Invalid or incomplete backup archive".into());
        }
        let dir = paths.root.join("vault");
        secure_dir(&dir)?;
        let part = dir.join(format!(".{id}.part"));
        if part.symlink_metadata().is_ok_and(|m| !m.is_file()) {
            return Err("Invalid staging file".into());
        }
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&part)
            .map_err(|e| e.to_string())?;
        let mut offset = file.metadata().map_err(|e| e.to_string())?.len();
        if offset > entry.size || (offset != entry.size && offset % PART != 0) {
            offset = 0;
            file.set_len(0).map_err(|e| e.to_string())?;
        }
        file.seek(SeekFrom::Start(offset))
            .map_err(|e| e.to_string())?;
        while offset < entry.size {
            let route = format!("/{id}/{}", offset / PART);
            let mut resp = send(self.vault_request(Method::GET, &route, &[])?).await?;
            let expected = resp
                .headers()
                .get("X-Content-SHA256")
                .and_then(|x| x.to_str().ok())
                .ok_or("Missing part digest")?
                .to_owned();
            let limit = PART.min(entry.size - offset) as usize;
            let mut data = Vec::with_capacity(limit);
            while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
                if data.len() + chunk.len() > limit {
                    return Err("Oversized part".into());
                }
                data.extend_from_slice(&chunk);
            }
            if data.len() != limit || hex(&Sha256::digest(&data)) != expected {
                return Err("Damaged part".into());
            }
            file.write_all(&data)
                .and_then(|_| file.sync_data())
                .map_err(|e| e.to_string())?;
            offset += data.len() as u64;
        }
        let verified = tokio::task::spawn_blocking(move || hash_file(&mut file, offset))
            .await
            .map_err(|e| e.to_string())??;
        if verified != entry.digest {
            let _ = fs::remove_file(&part);
            return Err("File checksum mismatch".into());
        }
        secure_dir(&paths.backups_dir)?;
        let target = paths.backups_dir.join(format!("r2-{id}.animus"));
        // Never overwrite an existing local archive on repeated download.
        fs::hard_link(&part, &target).map_err(|e| format!("Cannot publish download: {e}"))?;
        fs::remove_file(part).map_err(|e| e.to_string())?;
        Ok(target)
    }
}

fn secure_dir(path: &Path) -> Result<(), String> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    if !path.try_exists().map_err(|e| e.to_string())? {
        builder.create(path).map_err(|e| e.to_string())?;
    }
    if !path.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return Err("Directory link rejected".into());
    }
    Ok(())
}

async fn send(req: RequestBuilder) -> Result<reqwest::Response, String> {
    let response = req.send().await.map_err(|e| e.to_string())?;
    if !response.status().is_success() {
        let status = response.status();
        let detail = response.text().await.unwrap_or_default();
        return Err(format!("Vault HTTP {status}: {detail}"));
    }
    Ok(response)
}
