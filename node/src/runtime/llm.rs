use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::core::{ContextItem, ModelOutputItem};

use super::plugin::BoxFuture;

pub const RUN_JS_TOOL_NAME: &str = "run_js";

#[derive(Debug, Clone)]
pub struct ModelRequest<'a> {
    pub model: &'a str,
    pub input: &'a [ContextItem],
    pub prompt_cache_key: Option<&'a str>,
}

/// Provider abstraction for stateless Responses-style model turns.
pub trait LlmProvider: Send + Sync {
    fn complete<'a>(
        &'a self,
        request: ModelRequest<'a>,
    ) -> BoxFuture<'a, Result<Vec<ModelOutputItem>, String>>;
}

#[derive(Debug, Clone)]
pub struct ResponsesClient {
    http: reqwest::Client,
    base_url: String,
    api_key: String,
}

impl ResponsesClient {
    pub fn new(base_url: impl Into<String>, api_key: impl Into<String>) -> Self {
        Self::with_http_client(reqwest::Client::new(), base_url, api_key)
    }

    pub fn with_http_client(
        http: reqwest::Client,
        base_url: impl Into<String>,
        api_key: impl Into<String>,
    ) -> Self {
        Self {
            http,
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key: api_key.into(),
        }
    }

    pub fn build_request_body(request: &ModelRequest<'_>) -> Value {
        let mut body = json!({
            "model": request.model,
            "store": false,
            "input": request.input,
            "include": ["reasoning.encrypted_content"],
            "tools": [run_js_tool_definition()],
        });

        if let Some(key) = request.prompt_cache_key
            && let Some(obj) = body.as_object_mut()
        {
            obj.insert("prompt_cache_key".to_string(), Value::String(key.to_string()));
        }
        body
    }
}

impl LlmProvider for ResponsesClient {
    fn complete<'a>(
        &'a self,
        request: ModelRequest<'a>,
    ) -> BoxFuture<'a, Result<Vec<ModelOutputItem>, String>> {
        let url = format!("{}/responses", self.base_url);
        let body = Self::build_request_body(&request);
        let api_key = self.api_key.clone();
        let http = self.http.clone();

        Box::pin(async move {
            let resp = http
                .post(&url)
                .bearer_auth(&api_key)
                .json(&body)
                .send()
                .await
                .map_err(|e| format!("responses API transport error: {e}"))?;

            let status = resp.status();
            let raw_text = resp
                .text()
                .await
                .map_err(|e| format!("failed to read responses API body: {e}"))?;

            if !status.is_success() {
                return Err(format!("responses API returned {status}: {raw_text}"));
            }

            let parsed: WireResponsesOutput = serde_json::from_str(&raw_text)
                .map_err(|e| format!("failed to parse responses API JSON: {e}"))?;

            Ok(parse_wire_output(parsed.output))
        })
    }
}

/// Stable, cache-friendly single tool definition for Code Mode.
/// Adding or removing hot-pluggable tools never changes this schema.
pub fn run_js_tool_definition() -> Value {
    json!({
        "type": "function",
        "name": RUN_JS_TOOL_NAME,
        "description": "Execute a restricted async JavaScript snippet in QuickJS. Use `await callTool(name, args)` to invoke registered host tools and `return` the result.",
        "parameters": {
            "type": "object",
            "properties": {
                "code": {
                    "type": "string",
                    "description": "Async JavaScript body to run inside the QuickJS sandbox."
                },
                "timeout_ms": {
                    "type": "integer",
                    "description": "Optional timeout override in milliseconds for longer scripts."
                }
            },
            "required": ["code"],
            "additionalProperties": false
        }
    })
}

#[derive(Debug, Deserialize)]
struct WireResponsesOutput {
    #[serde(default)]
    output: Vec<Value>,
}

fn parse_wire_output(items: Vec<Value>) -> Vec<ModelOutputItem> {
    let mut out = Vec::new();
    for item in items {
        let Some(kind) = item.get("type").and_then(Value::as_str) else {
            continue;
        };
        match kind {
            "reasoning" => {
                let item_id = item.get("id").and_then(Value::as_str).map(str::to_string);
                let encrypted_content = item
                    .get("encrypted_content")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let summary = item
                    .get("summary")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|part| {
                                part.get("text")
                                    .and_then(Value::as_str)
                                    .map(str::to_string)
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                out.push(ModelOutputItem::Reasoning {
                    item_id,
                    summary,
                    encrypted_content,
                });
            }
            "function_call" => {
                let call_id = item
                    .get("call_id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let tool_name = item
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let arguments_json = item
                    .get("arguments")
                    .and_then(Value::as_str)
                    .unwrap_or("{}")
                    .to_string();
                out.push(ModelOutputItem::ToolCall {
                    call_id,
                    tool_name,
                    arguments_json,
                });
            }
            "message" => {
                let text = extract_message_text(&item);
                if !text.is_empty() {
                    out.push(ModelOutputItem::Message { text });
                }
            }
            _ => {}
        }
    }
    out
}

fn extract_message_text(item: &Value) -> String {
    if let Some(s) = item.get("content").and_then(Value::as_str) {
        return s.to_string();
    }
    item.get("content")
        .and_then(Value::as_array)
        .map(|parts| {
            parts
                .iter()
                .filter_map(|p| p.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("")
        })
        .unwrap_or_default()
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct RunJsArgs {
    pub code: String,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}
