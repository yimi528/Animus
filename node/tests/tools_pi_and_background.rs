use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use animus_node::core::{ContextItem, ModelOutputItem};
use animus_node::runtime::{
    BoxFuture, CharacterConfig, CharacterRuntime, JsSandbox, LlmProvider, ModelRequest,
    PluginRegistry, SandboxConfig, TaskCompletionNotice, register_coding_tools,
};
use animus_node::storage::{DataPaths, SqliteStore, StoreHandle};
use serde_json::Value;
use tokio::sync::mpsc;
use uuid::Uuid;

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let path = std::env::temp_dir().join(format!("animus-{prefix}-{}", Uuid::now_v7()));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[tokio::test]
async fn pi_file_tools_work_via_quickjs_with_pagination_and_unique_edit() {
    let dir = TempDir::new("pi-fs");
    let workspace = dir.path.join("ws");
    let blobs = dir.path.join("blobs");
    fs::create_dir_all(&workspace).unwrap();

    let plugins = PluginRegistry::new();
    register_coding_tools(&plugins, workspace.clone(), blobs, None).unwrap();
    let sandbox = JsSandbox::new(SandboxConfig::default());

    let out = sandbox
        .execute(
            r#"
            await callTool("write", {
                path: "notes/demo.txt",
                content: "line1\nline2\nline3\nline4\nline5"
            });

            const page1 = await callTool("read", {
                path: "notes/demo.txt",
                offset: 1,
                limit: 2
            });

            await callTool("edit", {
                path: "notes/demo.txt",
                oldText: "line3",
                newText: "LINE_THREE"
            });

            const page2 = await callTool("read", {
                path: "notes/demo.txt",
                offset: 3,
                limit: 2
            });

            return { page1, page2 };
            "#,
            plugins.clone(),
            None,
        )
        .await
        .expect("file workflow in sandbox");

    let parsed: Value = serde_json::from_str(&out.value_json).unwrap();
    assert_eq!(parsed["page1"]["content"], "line1\nline2");
    assert_eq!(parsed["page1"]["truncated"], true);
    assert!(
        parsed["page1"]["notice"]
            .as_str()
            .unwrap()
            .contains("Use offset=3 to continue")
    );
    assert_eq!(parsed["page2"]["content"], "LINE_THREE\nline4");

    // Non-unique `oldText` must fail safely instead of corrupting the file.
    let dup_err = sandbox
        .execute(
            r#"
            await callTool("write", { path: "dup.txt", content: "foo\nfoo\n" });
            return await callTool("edit", { path: "dup.txt", oldText: "foo", newText: "bar" });
            "#,
            plugins,
            None,
        )
        .await
        .expect_err("duplicate oldText must be rejected");
    assert!(dup_err.contains("matched 2 times"), "got: {dup_err}");
}

struct EchoBackgroundLlm;

impl LlmProvider for EchoBackgroundLlm {
    fn complete<'a>(
        &'a self,
        request: ModelRequest<'a>,
    ) -> BoxFuture<'a, Result<Vec<ModelOutputItem>, String>> {
        let saw_bg = request.input.iter().any(|item| {
            matches!(
                item,
                ContextItem::Message { content, .. }
                    if content.contains("[background_task_finished]")
                        && content.contains("bg_done_payload")
            )
        });
        Box::pin(async move {
            assert!(
                saw_bg,
                "woken agent must observe injected background_task_finished event"
            );
            Ok(vec![
                ModelOutputItem::Reasoning {
                    item_id: Some("rs_bg".into()),
                    summary: vec!["Background job succeeded".into()],
                    encrypted_content: None,
                },
                ModelOutputItem::Message {
                    text: "Saw background task finish with bg_done_payload.".into(),
                },
            ])
        })
    }
}

#[tokio::test]
async fn slow_bash_transitions_to_background_and_injects_completion_event() {
    let dir = TempDir::new("pi-bash-bg");
    let paths = DataPaths::from_root(&dir.path);
    let workspace = dir.path.join("ws");
    fs::create_dir_all(&workspace).unwrap();

    let (tx, mut rx) = mpsc::channel::<TaskCompletionNotice>(16);
    let plugins = PluginRegistry::new();
    register_coding_tools(&plugins, workspace, paths.blobs_dir.clone(), Some(tx)).unwrap();
    let sandbox = JsSandbox::new(SandboxConfig::default());

    // Fast sync command returns immediately without emitting a duplicate background event.
    let fast_out = sandbox
        .execute(
            r#"return await callTool("bash", { command: "echo fast_ok", wait_ms: 3000 });"#,
            plugins.clone(),
            None,
        )
        .await
        .expect("fast bash");
    let fast_val: Value = serde_json::from_str(&fast_out.value_json).unwrap();
    assert_eq!(fast_val["status"], "exited");
    assert_eq!(fast_val["exit_code"], 0);
    assert_eq!(fast_val["output"], "fast_ok");

    // Slow command exceeds short wait_ms -> cleanly transitions to background (not killed).
    let slow_out = sandbox
        .execute(
            r#"return await callTool("bash", { command: "sleep 0.25 && echo bg_done_payload", wait_ms: 50 });"#,
            plugins.clone(),
            None,
        )
        .await
        .expect("slow bash");
    let slow_val: Value = serde_json::from_str(&slow_out.value_json).unwrap();
    assert_eq!(slow_val["status"], "running");
    let task_id = slow_val["task_id"].as_str().unwrap().to_string();

    // Wait for the background task to finish and emit its completion event.
    let notice = tokio::time::timeout(Duration::from_secs(3), rx.recv())
        .await
        .expect("completion event timeout")
        .expect("completion channel open");
    assert_eq!(notice.task_id, task_id);
    assert_eq!(notice.exit_code, Some(0));
    assert!(!notice.killed);
    assert!(notice.tail_output.contains("bg_done_payload"));

    // Inject the completion event into CharacterRuntime, waking the agent without mutating prefix.
    let store = StoreHandle::spawn(SqliteStore::open_in_data_dir(&paths).unwrap());
    let mut runtime = CharacterRuntime::load(
        CharacterConfig::new("cloudra", "Cloudra", "Be direct.", "gpt-5"),
        "mac",
        store,
        Arc::new(EchoBackgroundLlm),
        plugins.clone(),
        sandbox.clone(),
    )
    .await
    .unwrap();

    let prefix_before = runtime.context().items().to_vec();
    let outcome = runtime
        .handle_task_completion(&notice, true)
        .await
        .expect("handle background completion")
        .expect("woken turn outcome");
    assert_eq!(
        outcome.final_message.as_deref(),
        Some("Saw background task finish with bg_done_payload.")
    );
    assert_eq!(
        runtime.context().items()[..prefix_before.len()],
        prefix_before[..]
    );

    // Also verify `task.kill` can terminate a long-running background task cleanly.
    let long_out = sandbox
        .execute(
            r#"
            const started = await callTool("bash", { command: "sleep 30", background: true });
            const st = await callTool("task.status", { task_id: started.task_id });
            const killed = await callTool("task.kill", { task_id: started.task_id });
            return { started, st, killed };
            "#,
            plugins,
            None,
        )
        .await
        .expect("background kill flow");
    let long_val: Value = serde_json::from_str(&long_out.value_json).unwrap();
    assert_eq!(long_val["st"]["status"], "running");
    assert_eq!(long_val["killed"]["killing"], true);

    let kill_notice = tokio::time::timeout(Duration::from_secs(3), rx.recv())
        .await
        .expect("kill notice timeout")
        .expect("channel open");
    assert!(kill_notice.killed);
}
