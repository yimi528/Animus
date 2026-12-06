use std::fs::{self, File};
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use serde_json::{Value, json};
use uuid::Uuid;

use crate::runtime::plugin::{BoxFuture, CapabilitySpec, HostCapability};

use super::truncate::{DEFAULT_MAX_BYTES, slice_head};

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(c) => out.push(c),
        }
    }
    out
}

/// Resolves `raw` relative to `workspace_root` (or validates an absolute path)
/// and guarantees the canonicalized target stays inside `workspace_root`.
pub(crate) fn resolve_contained_path(workspace_root: &Path, raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("path must not be empty".to_string());
    }

    let ws_canon = fs::canonicalize(workspace_root)
        .unwrap_or_else(|_| normalize_lexical(workspace_root));

    let p = Path::new(trimmed);
    let candidate = if p.is_absolute() {
        normalize_lexical(p)
    } else {
        normalize_lexical(&ws_canon.join(p))
    };

    // Walk up to the deepest existing ancestor so symlinks cannot escape `workspace_root`.
    let mut probe = candidate.clone();
    let mut tail_parts: Vec<std::ffi::OsString> = Vec::new();
    while !probe.exists() {
        let Some(name) = probe.file_name() else {
            break;
        };
        tail_parts.push(name.to_os_string());
        if !probe.pop() {
            break;
        }
    }

    let mut resolved = fs::canonicalize(&probe).unwrap_or(probe);
    for part in tail_parts.into_iter().rev() {
        resolved.push(part);
    }

    if !resolved.starts_with(&ws_canon) {
        return Err(format!(
            "path `{raw}` escapes workspace root `{}`",
            ws_canon.display()
        ));
    }

    Ok(resolved)
}

/// Atomic file write: write temp file in same directory -> fsync -> atomic rename.
fn atomic_write(path: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|e| format!("failed to create parent dir: {e}"))?;
    }

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let tmp_path = path.with_file_name(format!(".{file_name}.tmp-{}", Uuid::now_v7()));

    let write_res = (|| -> Result<(), String> {
        let mut f =
            File::create(&tmp_path).map_err(|e| format!("failed to create temp file: {e}"))?;
        f.write_all(content.as_bytes())
            .map_err(|e| format!("failed to write temp file: {e}"))?;
        f.sync_all()
            .map_err(|e| format!("failed to fsync temp file: {e}"))?;
        drop(f);
        fs::rename(&tmp_path, path).map_err(|e| format!("failed to rename temp file: {e}"))?;
        Ok(())
    })();

    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_res
}

pub struct ReadTool {
    workspace_root: PathBuf,
}

impl ReadTool {
    pub fn new(workspace_root: PathBuf) -> Self {
        Self { workspace_root }
    }
}

impl HostCapability for ReadTool {
    fn spec(&self) -> CapabilitySpec {
        CapabilitySpec {
            name: "read".into(),
            signature: "{ path: string, offset?: number, limit?: number, device?: string } -> { content, start_line, end_line, total_lines, truncated, notice? }".into(),
            description: "Read text file with 1-based line offset/limit and Pi-style head truncation (optional `device` targets a paired peer).".into(),
        }
    }

    fn invoke(&self, args: Value) -> BoxFuture<'_, Result<Value, String>> {
        let root = self.workspace_root.clone();
        Box::pin(async move {
            let raw_path = args
                .get("path")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing string `path`".to_string())?;
            let offset = args
                .get("offset")
                .and_then(Value::as_u64)
                .map(|v| v as usize);
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .map(|v| v as usize);

            let path = resolve_contained_path(&root, raw_path)?;
            let content = fs::read_to_string(&path)
                .map_err(|e| format!("failed to read `{}`: {e}", path.display()))?;
            let slice = slice_head(&content, offset, limit, DEFAULT_MAX_BYTES);

            Ok(json!({
                "path": path.display().to_string(),
                "content": slice.content,
                "start_line": slice.start_line,
                "end_line": slice.end_line,
                "total_lines": slice.total_lines,
                "truncated": slice.truncated,
                "notice": slice.notice,
            }))
        })
    }
}

pub struct WriteTool {
    workspace_root: PathBuf,
}

impl WriteTool {
    pub fn new(workspace_root: PathBuf) -> Self {
        Self { workspace_root }
    }
}

impl HostCapability for WriteTool {
    fn spec(&self) -> CapabilitySpec {
        CapabilitySpec {
            name: "write".into(),
            signature: "{ path: string, content: string, device?: string } -> { path, bytes, lines }".into(),
            description: "Atomically create or overwrite a text file (optional `device` targets a paired peer).".into(),
        }
    }

    fn invoke(&self, args: Value) -> BoxFuture<'_, Result<Value, String>> {
        let root = self.workspace_root.clone();
        Box::pin(async move {
            let raw_path = args
                .get("path")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing string `path`".to_string())?;
            let content = args
                .get("content")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing string `content`".to_string())?;

            let path = resolve_contained_path(&root, raw_path)?;
            atomic_write(&path, content)?;

            Ok(json!({
                "path": path.display().to_string(),
                "bytes": content.len(),
                "lines": content.lines().count(),
            }))
        })
    }
}

pub struct EditTool {
    workspace_root: PathBuf,
}

impl EditTool {
    pub fn new(workspace_root: PathBuf) -> Self {
        Self { workspace_root }
    }
}

impl HostCapability for EditTool {
    fn spec(&self) -> CapabilitySpec {
        CapabilitySpec {
            name: "edit".into(),
            signature: "{ path: string, oldText: string, newText: string, device?: string } -> { path, replaced: true }".into(),
            description: "Replace a single exact, unique occurrence of `oldText` with `newText` atomically (optional `device` targets a paired peer).".into(),
        }
    }

    fn invoke(&self, args: Value) -> BoxFuture<'_, Result<Value, String>> {
        let root = self.workspace_root.clone();
        Box::pin(async move {
            let raw_path = args
                .get("path")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing string `path`".to_string())?;
            let old_text = args
                .get("oldText")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing string `oldText`".to_string())?;
            let new_text = args
                .get("newText")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing string `newText`".to_string())?;

            if old_text.is_empty() {
                return Err("`oldText` must not be empty".to_string());
            }

            let path = resolve_contained_path(&root, raw_path)?;
            let existing = fs::read_to_string(&path)
                .map_err(|e| format!("failed to read `{}`: {e}", path.display()))?;

            let matches = existing.matches(old_text).count();
            if matches == 0 {
                return Err(format!(
                    "`oldText` not found in `{}`; make sure whitespace and indentation match exactly",
                    path.display()
                ));
            }
            if matches > 1 {
                return Err(format!(
                    "`oldText` matched {matches} times in `{}`; provide more surrounding context so the match is unique",
                    path.display()
                ));
            }

            let updated = existing.replacen(old_text, new_text, 1);
            atomic_write(&path, &updated)?;

            Ok(json!({
                "path": path.display().to_string(),
                "replaced": true,
            }))
        })
    }
}
