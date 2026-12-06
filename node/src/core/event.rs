use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Immutable event envelope. Sync metadata such as `cloud_seq` lives in
/// `storage` wrappers so core logic and LLM prompts never observe it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventEnvelope {
    pub event_id: Uuid,
    pub character_id: String,
    pub occurred_at: i64,
    pub source_device_id: String,
    pub payload: EventPayload,
}

impl EventEnvelope {
    pub fn new(
        event_id: Uuid,
        character_id: impl Into<String>,
        occurred_at: i64,
        source_device_id: impl Into<String>,
        payload: EventPayload,
    ) -> Result<Self, CoreError> {
        let envelope = Self {
            event_id,
            character_id: character_id.into(),
            occurred_at,
            source_device_id: source_device_id.into(),
            payload,
        };
        envelope.validate()?;
        Ok(envelope)
    }

    pub fn validate(&self) -> Result<(), CoreError> {
        if self.character_id.trim().is_empty() {
            return Err(CoreError::EmptyField("character_id"));
        }
        if self.source_device_id.trim().is_empty() {
            return Err(CoreError::EmptyField("source_device_id"));
        }
        self.payload.validate()
    }
}

/// Three global memory layers ordered from slowest decay (most cache-stable)
/// to fastest decay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryLayer {
    SelfIdentity,
    UserLongTerm,
    UserRecent,
}

impl MemoryLayer {
    pub const ALL: [MemoryLayer; 3] = [
        MemoryLayer::SelfIdentity,
        MemoryLayer::UserLongTerm,
        MemoryLayer::UserRecent,
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryUpdateSource {
    Manual,
    AgentTool,
    Dreaming,
    ConflictFix,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExperienceStatus {
    Active,
    Completed,
}

/// Semantic origin of non-model inputs. Mapping to LLM API roles is handled
/// later by the rendering layer, never stored as raw roles here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputOrigin {
    UserClient,
    SystemPrompt,
    PostToolGuidance,
    ExternalTrigger,
    SyncDirectoryHint,
    PeerRelay,
    RuntimeNotice,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ModelOutputItem {
    Reasoning {
        item_id: Option<String>,
        summary: Vec<String>,
        encrypted_content: Option<String>,
    },
    ToolCall {
        call_id: String,
        tool_name: String,
        arguments_json: String,
    },
    Message {
        text: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    Image,
}

/// Lightweight multimodal attachment reference persisted in the event ledger.
/// Binary/base64 payloads live strictly in memory (`inline_data_url`) and are
/// never serialized into SQLite or Cloudflare D1.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaAttachment {
    pub kind: MediaKind,
    pub mime_type: String,
    pub bytes: u64,
    pub source_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_device_id: Option<String>,
    #[serde(skip)]
    pub inline_data_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallResult {
    pub call_id: String,
    pub output: String,
    pub is_error: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<MediaAttachment>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactTrigger {
    ContextLimit,
    Manual,
}

/// Pointer to external context (skill, file, prior experience, etc.) that was
/// loaded before compaction and may need re-reading when resuming work.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactReference {
    pub kind: String,
    pub target: String,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncChannel {
    Priority,
    Stream,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EventPayload {
    MemoryUpdated {
        layer: MemoryLayer,
        source: MemoryUpdateSource,
        content: String,
        base_revision: u64,
        digested_event_ids: Vec<Uuid>,
        resolves_conflict_id: Option<Uuid>,
    },
    ConflictRecorded {
        layer: MemoryLayer,
        rejected_event_id: Uuid,
        base_revision: u64,
        cloud_revision: u64,
        local_content: String,
    },
    ExperienceCreated {
        experience_id: Uuid,
        title: Option<String>,
    },
    ExperienceUpdated {
        experience_id: Uuid,
        title: Option<String>,
        status: Option<ExperienceStatus>,
    },
    InputRecorded {
        experience_id: Uuid,
        origin: InputOrigin,
        content: String,
    },
    AgentStepCompleted {
        experience_id: Uuid,
        model: String,
        outputs: Vec<ModelOutputItem>,
        tool_results: Vec<ToolCallResult>,
    },
    CompactCheckpoint {
        experience_id: Uuid,
        trigger: CompactTrigger,
        model: String,
        previous_checkpoint_id: Option<Uuid>,
        covered_event_ids: Vec<Uuid>,
        references: Vec<CompactReference>,
        summary: String,
    },
    /// Immutable tombstone revoking one or more prior stream events without
    /// mutating or deleting history. Rebuilt contexts omit revoked events.
    EventRevoked {
        experience_id: Uuid,
        target_event_ids: Vec<Uuid>,
        #[serde(default)]
        reason: Option<String>,
    },
}

impl EventPayload {
    pub fn agent_step_completed(
        experience_id: Uuid,
        model: impl Into<String>,
        outputs: Vec<ModelOutputItem>,
        tool_results: Vec<ToolCallResult>,
    ) -> Result<Self, CoreError> {
        let payload = Self::AgentStepCompleted {
            experience_id,
            model: model.into(),
            outputs,
            tool_results,
        };
        payload.validate()?;
        Ok(payload)
    }

    pub fn validate(&self) -> Result<(), CoreError> {
        match self {
            EventPayload::MemoryUpdated { layer, source, .. } => {
                // Layer 1 (SelfIdentity) can only be edited manually by the user
                // (or conflict-fixed after a manual edit conflict).
                if *layer == MemoryLayer::SelfIdentity
                    && !matches!(
                        source,
                        MemoryUpdateSource::Manual | MemoryUpdateSource::ConflictFix
                    )
                {
                    return Err(CoreError::ForbiddenMemoryWrite {
                        layer: *layer,
                        source: *source,
                    });
                }
                // Live agent tool calls may only update Layer 3 (UserRecent).
                if *source == MemoryUpdateSource::AgentTool && *layer != MemoryLayer::UserRecent {
                    return Err(CoreError::ForbiddenMemoryWrite {
                        layer: *layer,
                        source: *source,
                    });
                }
                Ok(())
            }
            EventPayload::AgentStepCompleted {
                model,
                outputs,
                tool_results,
                ..
            } => {
                if model.trim().is_empty() {
                    return Err(CoreError::EmptyField("model"));
                }
                validate_tool_call_pairing(outputs, tool_results)
            }
            EventPayload::CompactCheckpoint { model, .. } => {
                if model.trim().is_empty() {
                    return Err(CoreError::EmptyField("model"));
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    pub fn sync_channel(&self) -> SyncChannel {
        match self {
            EventPayload::MemoryUpdated { .. }
            | EventPayload::ConflictRecorded { .. }
            | EventPayload::ExperienceCreated { .. }
            | EventPayload::ExperienceUpdated { .. } => SyncChannel::Priority,
            EventPayload::InputRecorded { .. }
            | EventPayload::AgentStepCompleted { .. }
            | EventPayload::CompactCheckpoint { .. }
            | EventPayload::EventRevoked { .. } => SyncChannel::Stream,
        }
    }

    pub fn experience_id(&self) -> Option<Uuid> {
        match self {
            EventPayload::MemoryUpdated { .. } | EventPayload::ConflictRecorded { .. } => None,
            EventPayload::ExperienceCreated { experience_id, .. }
            | EventPayload::ExperienceUpdated { experience_id, .. }
            | EventPayload::InputRecorded { experience_id, .. }
            | EventPayload::AgentStepCompleted { experience_id, .. }
            | EventPayload::CompactCheckpoint { experience_id, .. }
            | EventPayload::EventRevoked { experience_id, .. } => Some(*experience_id),
        }
    }
}

fn validate_tool_call_pairing(
    outputs: &[ModelOutputItem],
    tool_results: &[ToolCallResult],
) -> Result<(), CoreError> {
    let mut called_ids = BTreeSet::new();
    for item in outputs {
        if let ModelOutputItem::ToolCall { call_id, .. } = item {
            if call_id.trim().is_empty() {
                return Err(CoreError::EmptyField("call_id"));
            }
            if !called_ids.insert(call_id.as_str()) {
                return Err(CoreError::DuplicateToolCallId(call_id.clone()));
            }
        }
    }

    let mut result_ids = BTreeSet::new();
    for result in tool_results {
        if result.call_id.trim().is_empty() {
            return Err(CoreError::EmptyField("call_id"));
        }
        if !result_ids.insert(result.call_id.as_str()) {
            return Err(CoreError::DuplicateToolResultId(result.call_id.clone()));
        }
        if !called_ids.contains(result.call_id.as_str()) {
            return Err(CoreError::UnexpectedToolResult(result.call_id.clone()));
        }
    }

    for call_id in called_ids {
        if !result_ids.contains(call_id) {
            return Err(CoreError::MissingToolResult(call_id.to_string()));
        }
    }

    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreError {
    EmptyField(&'static str),
    ForbiddenMemoryWrite {
        layer: MemoryLayer,
        source: MemoryUpdateSource,
    },
    DuplicateToolCallId(String),
    DuplicateToolResultId(String),
    MissingToolResult(String),
    UnexpectedToolResult(String),
}

impl fmt::Display for CoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CoreError::EmptyField(field) => write!(f, "required field `{field}` must not be empty"),
            CoreError::ForbiddenMemoryWrite { layer, source } => write!(
                f,
                "memory layer `{layer:?}` cannot be modified by `{source:?}`"
            ),
            CoreError::DuplicateToolCallId(id) => write!(f, "duplicate tool call_id `{id}` in step"),
            CoreError::DuplicateToolResultId(id) => {
                write!(f, "duplicate tool result call_id `{id}` in step")
            }
            CoreError::MissingToolResult(id) => {
                write!(f, "tool call `{id}` has no matching tool result")
            }
            CoreError::UnexpectedToolResult(id) => {
                write!(f, "tool result `{id}` does not match any tool call in step")
            }
        }
    }
}

impl std::error::Error for CoreError {}
