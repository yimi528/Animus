use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use uuid::Uuid;

use crate::core::{
    CoreState, EventEnvelope, EventPayload, InputOrigin, LocalContext, ModelOutputItem,
    ToolCallResult,
};
use crate::storage::StoreHandle;

use super::character::CharacterConfig;
use super::llm::{LlmProvider, ModelRequest, RUN_JS_TOOL_NAME, RunJsArgs};
use super::plugin::PluginRegistry;
use super::sandbox::JsSandbox;
use super::tools::TaskCompletionNotice;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnOutcome {
    pub experience_id: Uuid,
    pub steps_executed: usize,
    pub final_message: Option<String>,
}

/// Event-centric single-character runtime.
/// Every state transition is persisted atomically to SQLite first, then
/// folded into memory (`CoreState` and append-only `LocalContext`).
pub struct CharacterRuntime {
    config: CharacterConfig,
    device_id: String,
    store: StoreHandle,
    llm: Arc<dyn LlmProvider>,
    plugins: PluginRegistry,
    sandbox: JsSandbox,
    state: CoreState,
    context: LocalContext,
}

impl CharacterRuntime {
    /// Restores a character strictly by replaying persisted events without
    /// re-executing historical side effects.
    pub async fn load(
        config: CharacterConfig,
        device_id: impl Into<String>,
        store: StoreHandle,
        llm: Arc<dyn LlmProvider>,
        plugins: PluginRegistry,
        sandbox: JsSandbox,
    ) -> Result<Self, String> {
        let events = store
            .load_for_fold(&config.character_id)
            .await
            .map_err(|e| format!("failed to load ledger for fold: {e}"))?;
        let state = CoreState::fold(&config.character_id, &events);

        let resume_exp = state.resolve_target_experience();
        let stream = match resume_exp {
            Some(exp_id) => store
                .load_experience_stream(&config.character_id, exp_id)
                .await
                .map_err(|e| format!("failed to load experience stream: {e}"))?,
            None => Vec::new(),
        };

        let instructions = format!(
            "{}\n\n{}",
            config.base_instructions.trim(),
            plugins.describe_for_context()
        );
        let context = LocalContext::build_initial(
            &state,
            &instructions,
            config.max_recent_experiences,
            resume_exp,
            &stream,
        );

        Ok(Self {
            config,
            device_id: device_id.into(),
            store,
            llm,
            plugins,
            sandbox,
            state,
            context,
        })
    }

    pub fn state(&self) -> &CoreState {
        &self.state
    }

    pub fn context(&self) -> &LocalContext {
        &self.context
    }

    pub fn plugins(&self) -> &PluginRegistry {
        &self.plugins
    }

    /// Appends a runtime notice about hot-plugged tools to the ledger and
    /// tail of `LocalContext`, preserving the existing Prefix Cache.
    pub async fn notify_plugin_change(&mut self, notice: impl Into<String>) -> Result<(), String> {
        let exp_id = self.ensure_active_experience_id().await?;
        let event = self.make_envelope(EventPayload::InputRecorded {
            experience_id: exp_id,
            origin: InputOrigin::RuntimeNotice,
            content: notice.into(),
        })?;
        self.commit_events(vec![event]).await
    }

    /// Injects a completed background task event into the ledger and tail of
    /// `LocalContext`, optionally waking the character's step loop to react.
    pub async fn handle_task_completion(
        &mut self,
        notice: &TaskCompletionNotice,
        wake_agent: bool,
    ) -> Result<Option<TurnOutcome>, String> {
        let exp_id = self.ensure_active_experience_id().await?;
        let event = self.make_envelope(EventPayload::InputRecorded {
            experience_id: exp_id,
            origin: InputOrigin::ExternalTrigger,
            content: notice.format_for_event(),
        })?;
        self.commit_events(vec![event]).await?;

        if wake_agent {
            let outcome = self.run_step_loop(exp_id).await?;
            Ok(Some(outcome))
        } else {
            Ok(None)
        }
    }

    /// Processes a user message through the event-centric step loop.
    pub async fn handle_user_input(
        &mut self,
        text: impl Into<String>,
    ) -> Result<TurnOutcome, String> {
        let mut initial_batch = Vec::new();
        let exp_id = match self.state.resolve_target_experience() {
            Some(existing) => existing,
            None => {
                let new_id = Uuid::now_v7();
                initial_batch.push(self.make_envelope(EventPayload::ExperienceCreated {
                    experience_id: new_id,
                    title: None,
                })?);
                new_id
            }
        };

        initial_batch.push(self.make_envelope(EventPayload::InputRecorded {
            experience_id: exp_id,
            origin: InputOrigin::UserClient,
            content: text.into(),
        })?);
        self.commit_events(initial_batch).await?;

        self.run_step_loop(exp_id).await
    }

    async fn run_step_loop(&mut self, exp_id: Uuid) -> Result<TurnOutcome, String> {
        let cache_key = format!("{}:{}", self.device_id, self.config.character_id);
        let mut steps_executed = 0;
        let mut final_message = None;

        for _ in 0..self.config.max_steps {
            let outputs = self
                .llm
                .complete(ModelRequest {
                    model: &self.config.model,
                    input: self.context.items(),
                    prompt_cache_key: Some(&cache_key),
                })
                .await?;

            let mut tool_results = Vec::new();
            for item in &outputs {
                if let ModelOutputItem::ToolCall {
                    call_id,
                    tool_name,
                    arguments_json,
                } = item
                {
                    let result = self
                        .execute_tool_call(call_id, tool_name, arguments_json)
                        .await;
                    tool_results.push(result);
                }
            }

            let step_payload = EventPayload::agent_step_completed(
                exp_id,
                self.config.model.clone(),
                outputs.clone(),
                tool_results,
            )
            .map_err(|e| format!("invalid agent step: {e}"))?;

            let step_event = self.make_envelope(step_payload)?;
            self.commit_events(vec![step_event]).await?;
            steps_executed += 1;

            let has_tool_calls = outputs
                .iter()
                .any(|item| matches!(item, ModelOutputItem::ToolCall { .. }));

            if !has_tool_calls {
                final_message = outputs.into_iter().rev().find_map(|item| match item {
                    ModelOutputItem::Message { text } => Some(text),
                    _ => None,
                });
                break;
            }
        }

        Ok(TurnOutcome {
            experience_id: exp_id,
            steps_executed,
            final_message,
        })
    }

    async fn execute_tool_call(
        &self,
        call_id: &str,
        tool_name: &str,
        arguments_json: &str,
    ) -> ToolCallResult {
        if tool_name != RUN_JS_TOOL_NAME {
            return ToolCallResult {
                call_id: call_id.to_string(),
                output: format!(
                    "unsupported direct tool `{tool_name}`; invoke host tools inside `{RUN_JS_TOOL_NAME}` via `await callTool(name, args)`"
                ),
                is_error: true,
            };
        }

        let args: RunJsArgs = match serde_json::from_str(arguments_json) {
            Ok(a) => a,
            Err(e) => {
                return ToolCallResult {
                    call_id: call_id.to_string(),
                    output: format!("invalid `run_js` arguments JSON: {e}"),
                    is_error: true,
                };
            }
        };

        let timeout_override = args.timeout_ms.map(Duration::from_millis);
        match self
            .sandbox
            .execute_with_timeout(&args.code, self.plugins.clone(), timeout_override)
            .await
        {
            Ok(out) => {
                let text = if out.logs.is_empty() {
                    out.value_json
                } else {
                    format!("logs:\n{}\nresult:\n{}", out.logs.join("\n"), out.value_json)
                };
                ToolCallResult {
                    call_id: call_id.to_string(),
                    output: text,
                    is_error: false,
                }
            }
            Err(err) => ToolCallResult {
                call_id: call_id.to_string(),
                output: err,
                is_error: true,
            },
        }
    }

    async fn ensure_active_experience_id(&mut self) -> Result<Uuid, String> {
        if let Some(exp_id) = self.state.resolve_target_experience() {
            return Ok(exp_id);
        }
        let new_id = Uuid::now_v7();
        let created = self.make_envelope(EventPayload::ExperienceCreated {
            experience_id: new_id,
            title: None,
        })?;
        self.commit_events(vec![created]).await?;
        Ok(new_id)
    }

    /// Single atomic gateway: persists to SQLite first, then advances in-memory
    /// `CoreState` and `LocalContext` only after commit succeeds.
    async fn commit_events(&mut self, events: Vec<EventEnvelope>) -> Result<(), String> {
        self.store
            .append_local_batch(events.clone())
            .await
            .map_err(|e| format!("failed to persist event batch: {e}"))?;

        for event in &events {
            self.state.apply_in_place(event);
            self.context.append_event(event);
        }
        Ok(())
    }

    fn make_envelope(&self, payload: EventPayload) -> Result<EventEnvelope, String> {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        EventEnvelope::new(
            Uuid::now_v7(),
            self.config.character_id.clone(),
            now_ms,
            self.device_id.clone(),
            payload,
        )
        .map_err(|e| format!("invalid event envelope: {e}"))
    }
}
