use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::event::{
    CompactReference, EventEnvelope, EventPayload, ExperienceStatus, InputOrigin, MemoryLayer,
    ModelOutputItem,
};
use super::state::{CheckpointRecord, CoreState, ExperienceSummary};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextRole {
    System,
    User,
    Assistant,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReasoningSummaryPart {
    #[serde(rename = "type")]
    pub kind: String,
    pub text: String,
}

impl ReasoningSummaryPart {
    pub fn summary_text(text: impl Into<String>) -> Self {
        Self {
            kind: "summary_text".to_string(),
            text: text.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InputContentPart {
    InputText { text: String },
    InputImage { image_url: String },
}

/// Wire-ready `output` payload for OpenAI Responses API `function_call_output`.
/// Serializes as a plain JSON string when no multimodal attachments exist
/// (preserving existing Prefix Cache wire format) or as an array of content parts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FunctionCallOutputContent {
    Text(String),
    Parts(Vec<InputContentPart>),
}

impl FunctionCallOutputContent {
    pub fn contains(&self, pat: &str) -> bool {
        match self {
            Self::Text(s) => s.contains(pat),
            Self::Parts(parts) => parts.iter().any(|p| match p {
                InputContentPart::InputText { text } => text.contains(pat),
                InputContentPart::InputImage { .. } => false,
            }),
        }
    }

    pub fn text_content(&self) -> Option<&str> {
        match self {
            Self::Text(s) => Some(s.as_str()),
            Self::Parts(parts) => parts.iter().find_map(|p| match p {
                InputContentPart::InputText { text } => Some(text.as_str()),
                InputContentPart::InputImage { .. } => None,
            }),
        }
    }
}

/// Wire-ready item for stateless OpenAI Responses API (`store: false`) `input`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContextItem {
    Message {
        role: ContextRole,
        content: String,
    },
    Reasoning {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        summary: Vec<ReasoningSummaryPart>,
        #[serde(skip_serializing_if = "Option::is_none")]
        encrypted_content: Option<String>,
    },
    FunctionCall {
        call_id: String,
        name: String,
        arguments: String,
    },
    FunctionCallOutput {
        call_id: String,
        output: FunctionCallOutputContent,
    },
}

/// Append-only local working context for a single device.
/// Prefix order strictly follows the five-layer memory decay gradient:
/// base instructions -> SelfIdentity -> UserLongTerm -> UserRecent
/// -> Experience directory -> (optional Compact + uncovered stream) -> append-only tail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalContext {
    character_id: String,
    active_experience_id: Option<Uuid>,
    items: Vec<ContextItem>,
    prefix_len: usize,
    applied_event_ids: BTreeSet<Uuid>,
}

impl LocalContext {
    pub fn build_initial<'a>(
        state: &CoreState,
        base_instructions: &str,
        max_experiences: usize,
        resume_experience_id: Option<Uuid>,
        experience_stream: impl IntoIterator<Item = &'a EventEnvelope>,
    ) -> Self {
        let mut items = Vec::new();
        let mut applied_event_ids = BTreeSet::new();

        // Stable prefix: system instructions + three memory layers (slowest decay first).
        let mut system_sections = Vec::new();
        if !base_instructions.trim().is_empty() {
            system_sections.push(base_instructions.trim().to_string());
        }

        for (layer, heading) in [
            (MemoryLayer::SelfIdentity, "# Self Identity"),
            (MemoryLayer::UserLongTerm, "# User Long-Term Memory"),
            (MemoryLayer::UserRecent, "# User Recent Preferences"),
        ] {
            let content = state.memory(layer).content.trim();
            if !content.is_empty() {
                system_sections.push(format!("{heading}\n{content}"));
            }
        }

        if !system_sections.is_empty() {
            items.push(ContextItem::Message {
                role: ContextRole::System,
                content: system_sections.join("\n\n"),
            });
        }

        // Layer 4 directory: recent experiences (titles & metadata only, no sync revisions).
        let directory = format_experience_directory(state, max_experiences);
        if let Some(dir_text) = directory {
            items.push(ContextItem::Message {
                role: ContextRole::User,
                content: dir_text,
            });
        }

        // Optional Layer 5 resume: CompactCheckpoint (with explicit index & references) + uncovered stream.
        if let Some(exp_id) = resume_experience_id {
            let mut covered_ids = BTreeSet::new();
            if let Some(checkpoint) = state.latest_checkpoint(exp_id) {
                covered_ids = state.cumulative_covered_event_ids(checkpoint.checkpoint_event_id);
                items.push(ContextItem::Message {
                    role: ContextRole::User,
                    content: format_checkpoint(checkpoint, covered_ids.len()),
                });
                applied_event_ids.insert(checkpoint.checkpoint_event_id);
                applied_event_ids.extend(covered_ids.iter().copied());
            }

            for event in experience_stream {
                if event.character_id != state.character_id {
                    continue;
                }
                if event.payload.experience_id() != Some(exp_id) {
                    continue;
                }
                if covered_ids.contains(&event.event_id)
                    || state.revoked_event_ids.contains(&event.event_id)
                    || !applied_event_ids.insert(event.event_id)
                {
                    continue;
                }
                append_payload_items(&mut items, &event.payload);
            }
        }

        let prefix_len = items.len();
        Self {
            character_id: state.character_id.clone(),
            active_experience_id: resume_experience_id,
            items,
            prefix_len,
            applied_event_ids,
        }
    }

    pub fn set_active_experience_id(&mut self, experience_id: Uuid) {
        self.active_experience_id = Some(experience_id);
    }

    pub fn character_id(&self) -> &str {
        &self.character_id
    }

    pub fn items(&self) -> &[ContextItem] {
        &self.items
    }

    pub fn prefix_len(&self) -> usize {
        self.prefix_len
    }

    /// Appends a new stream event to the tail without mutating any prior item.
    pub fn append_event(&mut self, event: &EventEnvelope) {
        if event.character_id != self.character_id {
            return;
        }
        if let Some(ev_exp_id) = event.payload.experience_id() {
            match self.active_experience_id {
                Some(active_id) if active_id != ev_exp_id => return,
                None => self.active_experience_id = Some(ev_exp_id),
                Some(_) => {}
            }
        }
        if !self.applied_event_ids.insert(event.event_id) {
            return;
        }
        append_payload_items(&mut self.items, &event.payload);
    }

    /// Appends a lightweight cross-device directory update hint at the tail,
    /// preserving the existing prefix for Prefix Cache hits.
    pub fn append_directory_hint(&mut self, summary: &ExperienceSummary) {
        let title = summary.title.as_deref().unwrap_or("(untitled)");
        let status = format_status(summary.status);
        self.items.push(ContextItem::Message {
            role: ContextRole::User,
            content: format!(
                "[sync_directory_hint] Experience {} ({title}, {status}) was updated on device {}. Call experience.open if you need its latest stream.",
                summary.experience_id, summary.last_active_device_id
            ),
        });
    }
}

fn append_payload_items(items: &mut Vec<ContextItem>, payload: &EventPayload) {
    match payload {
        EventPayload::InputRecorded {
            origin, content, ..
        } => {
            items.push(ContextItem::Message {
                role: ContextRole::User,
                content: format_input(*origin, content),
            });
        }
        EventPayload::AgentStepCompleted {
            outputs,
            tool_results,
            ..
        } => {
            for output in outputs {
                match output {
                    ModelOutputItem::Reasoning {
                        item_id,
                        summary,
                        encrypted_content,
                    } => {
                        items.push(ContextItem::Reasoning {
                            id: item_id.clone(),
                            summary: summary
                                .iter()
                                .map(|s| ReasoningSummaryPart::summary_text(s.clone()))
                                .collect(),
                            encrypted_content: encrypted_content.clone(),
                        });
                    }
                    ModelOutputItem::ToolCall {
                        call_id,
                        tool_name,
                        arguments_json,
                    } => {
                        items.push(ContextItem::FunctionCall {
                            call_id: call_id.clone(),
                            name: tool_name.clone(),
                            arguments: arguments_json.clone(),
                        });
                    }
                    ModelOutputItem::Message { text } => {
                        items.push(ContextItem::Message {
                            role: ContextRole::Assistant,
                            content: text.clone(),
                        });
                    }
                }
            }

            for result in tool_results {
                let mut text = if result.is_error {
                    format!("[tool_error] {}", result.output)
                } else {
                    result.output.clone()
                };
                let output = if result.attachments.is_empty() {
                    FunctionCallOutputContent::Text(text)
                } else {
                    let mut image_parts = Vec::new();
                    for att in &result.attachments {
                        if let Some(url) = &att.inline_data_url {
                            image_parts.push(InputContentPart::InputImage {
                                image_url: url.clone(),
                            });
                        } else {
                            let dev = att.source_device_id.as_deref().unwrap_or("unknown");
                            if !text.is_empty() {
                                text.push('\n');
                            }
                            text.push_str(&format!(
                                "[image_unavailable: {} (device={}, mime={}); call read again if needed]",
                                att.source_path, dev, att.mime_type
                            ));
                        }
                    }
                    let mut parts = Vec::with_capacity(1 + image_parts.len());
                    parts.push(InputContentPart::InputText { text });
                    parts.extend(image_parts);
                    FunctionCallOutputContent::Parts(parts)
                };
                items.push(ContextItem::FunctionCallOutput {
                    call_id: result.call_id.clone(),
                    output,
                });
            }
        }
        // Directory/Memory/Conflict/Compact events do not inject raw stream messages directly.
        EventPayload::MemoryUpdated { .. }
        | EventPayload::ConflictRecorded { .. }
        | EventPayload::ExperienceCreated { .. }
        | EventPayload::ExperienceUpdated { .. }
        | EventPayload::CompactCheckpoint { .. }
        | EventPayload::EventRevoked { .. } => {}
    }
}

fn format_input(origin: InputOrigin, content: &str) -> String {
    match origin {
        InputOrigin::UserClient => content.to_string(),
        InputOrigin::SystemPrompt => format!("[system_prompt]\n{content}"),
        InputOrigin::PostToolGuidance => format!("[post_tool_guidance]\n{content}"),
        InputOrigin::ExternalTrigger => format!("[external_trigger]\n{content}"),
        InputOrigin::SyncDirectoryHint => format!("[sync_directory_hint]\n{content}"),
        InputOrigin::PeerRelay => format!("[peer_relay]\n{content}"),
        InputOrigin::RuntimeNotice => format!("[runtime_notice]\n{content}"),
    }
}

fn format_experience_directory(state: &CoreState, max_experiences: usize) -> Option<String> {
    if state.experiences.is_empty() || max_experiences == 0 {
        return None;
    }

    let mut recent: Vec<&ExperienceSummary> = state.experiences.values().collect();
    recent.sort_by(|a, b| {
        b.last_active_at
            .cmp(&a.last_active_at)
            .then_with(|| b.experience_id.cmp(&a.experience_id))
    });
    recent.truncate(max_experiences);

    let mut lines = vec!["[experience_directory] Recent experiences (use experience.open to inspect details):".to_string()];
    for exp in recent {
        let title = exp.title.as_deref().unwrap_or("(untitled)");
        lines.push(format!(
            "- {} | {} | {} | device={}",
            exp.experience_id,
            title,
            format_status(exp.status),
            exp.last_active_device_id
        ));
    }
    Some(lines.join("\n"))
}

fn format_checkpoint(checkpoint: &CheckpointRecord, cumulative_covered_count: usize) -> String {
    let prev = checkpoint
        .previous_checkpoint_id
        .map(|id| id.to_string())
        .unwrap_or_else(|| "none".to_string());
    let header = format!(
        "[compact_checkpoint id={} experience_id={} previous_checkpoint_id={} direct_covered={} total_covered={}]\n{}\n\n[lossless_expand] This is a compacted summary. To inspect or filter the exact original events behind it inside `run_js`, call: await callTool(\"experience.expand_compact\", {{ checkpoint_id: \"{}\", include_previous: false }})",
        checkpoint.checkpoint_event_id,
        checkpoint.experience_id,
        prev,
        checkpoint.direct_covered_event_ids.len(),
        cumulative_covered_count,
        checkpoint.summary,
        checkpoint.checkpoint_event_id,
    );

    let mut sections = vec![header];
    if !checkpoint.references.is_empty() {
        let mut ref_lines = vec![
            "[prior_references] The following references were loaded before compaction. If any of them is relevant to your current action, re-read it:".to_string(),
        ];
        for r in &checkpoint.references {
            ref_lines.push(format_reference(r));
        }
        sections.push(ref_lines.join("\n"));
    }
    sections.join("\n\n")
}

fn format_reference(reference: &CompactReference) -> String {
    match &reference.note {
        Some(note) if !note.trim().is_empty() => {
            format!("- [{}] {} ({})", reference.kind, reference.target, note.trim())
        }
        _ => format!("- [{}] {}", reference.kind, reference.target),
    }
}

fn format_status(status: ExperienceStatus) -> &'static str {
    match status {
        ExperienceStatus::Active => "active",
        ExperienceStatus::Completed => "completed",
    }
}
