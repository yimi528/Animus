use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rquickjs::function::Async;
use rquickjs::{AsyncContext, AsyncRuntime, CatchResultExt, Function, Promise};
use serde_json::json;

use super::plugin::PluginRegistry;

#[derive(Debug, Clone)]
pub struct SandboxConfig {
    pub memory_limit_bytes: usize,
    pub timeout: Duration,
}

impl Default for SandboxConfig {
    fn default() -> Self {
        Self {
            memory_limit_bytes: 32 * 1024 * 1024, // 32 MiB
            timeout: Duration::from_secs(5),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxOutput {
    pub value_json: String,
    pub logs: Vec<String>,
}

/// Capability-restricted QuickJS sandbox executor for Code Mode.
/// No filesystem/network access by default; only explicitly registered
/// host capabilities are reachable via `await callTool(name, args)`.
#[derive(Debug, Clone)]
pub struct JsSandbox {
    config: SandboxConfig,
}

impl JsSandbox {
    pub fn new(config: SandboxConfig) -> Self {
        Self { config }
    }

    pub async fn execute(
        &self,
        code: &str,
        plugins: PluginRegistry,
    ) -> Result<SandboxOutput, String> {
        let runtime = AsyncRuntime::new().map_err(|e| format!("failed to init QuickJS: {e}"))?;
        runtime.set_memory_limit(self.config.memory_limit_bytes).await;

        let deadline = Instant::now() + self.config.timeout;
        runtime
            .set_interrupt_handler(Some(Box::new(move || Instant::now() >= deadline)))
            .await;

        let context = AsyncContext::full(&runtime)
            .await
            .map_err(|e| format!("failed to create QuickJS context: {e}"))?;

        let logs: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let logs_for_js = Arc::clone(&logs);
        let code_owned = code.to_string();

        let run_future = context.async_with(async |ctx| {
            let globals = ctx.globals();

            let log_fn = Function::new(ctx.clone(), move |msg: String| {
                if let Ok(mut guard) = logs_for_js.lock() {
                    guard.push(msg);
                }
            })
            .map_err(|e| format!("failed to bind __host_log: {e}"))?;
            globals
                .set("__host_log", log_fn)
                .map_err(|e| format!("failed to expose __host_log: {e}"))?;

            let plugins_for_js = plugins.clone();
            let call_fn = Function::new(
                ctx.clone(),
                Async(move |name: String, args_json: String| {
                    let reg = plugins_for_js.clone();
                    async move {
                        let outcome = match serde_json::from_str::<serde_json::Value>(&args_json) {
                            Ok(parsed) => match reg.invoke(&name, parsed).await {
                                Ok(val) => json!({ "ok": true, "value": val }),
                                Err(err) => json!({ "ok": false, "error": err }),
                            },
                            Err(e) => json!({
                                "ok": false,
                                "error": format!("invalid JSON args for `{name}`: {e}")
                            }),
                        };
                        outcome.to_string()
                    }
                }),
            )
            .map_err(|e| format!("failed to bind __host_call_tool: {e}"))?;
            globals
                .set("__host_call_tool", call_fn)
                .map_err(|e| format!("failed to expose __host_call_tool: {e}"))?;

            let prelude = r#"
                globalThis.console = {
                    log: (...args) => {
                        const text = args.map(a =>
                            typeof a === "string" ? a : JSON.stringify(a)
                        ).join(" ");
                        __host_log(text);
                    }
                };
                globalThis.callTool = async (name, args = {}) => {
                    const raw = await __host_call_tool(String(name), JSON.stringify(args));
                    const envelope = JSON.parse(raw);
                    if (!envelope.ok) {
                        throw new Error(envelope.error || "tool call failed");
                    }
                    return envelope.value;
                };
            "#;
            ctx.eval::<(), _>(prelude)
                .catch(&ctx)
                .map_err(|e| format!("sandbox prelude error: {e}"))?;

            let wrapped = format!(
                "(async () => {{\nconst __res = await (async () => {{\n{code_owned}\n}})();\nreturn JSON.stringify(__res === undefined ? null : __res);\n}})()"
            );

            let promise: Promise = ctx
                .eval(wrapped)
                .catch(&ctx)
                .map_err(|e| format!("JS syntax/eval error: {e}"))?;

            let value_json: String = promise
                .into_future()
                .await
                .catch(&ctx)
                .map_err(|e| format!("JS runtime error: {e}"))?;

            Ok::<String, String>(value_json)
        });

        let value_json = tokio::time::timeout(self.config.timeout, run_future)
            .await
            .map_err(|_| format!("JS execution timed out after {:?}", self.config.timeout))?
            .map_err(|e| format!("QuickJS job error: {e}"))??;

        let captured_logs = logs.lock().map(|g| g.clone()).unwrap_or_default();
        Ok(SandboxOutput {
            value_json,
            logs: captured_logs,
        })
    }
}
