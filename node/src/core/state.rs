use std::collections::{BTreeMap, BTreeSet};

use uuid::Uuid;

use super::event::{
    CompactReference, EventEnvelope, EventPayload, ExperienceStatus, MemoryLayer,
};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemoryDoc {
    pub content: String,
    pub revision: u64,
    pub digested_event_ids: BTreeSet<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenConflict {
    pub conflict_event_id: Uuid,
    pub layer: MemoryLayer,
    pub rejected_event_id: Uuid,
    pub base_revision: u64,
    pub cloud_revision: u64,
    pub local_content: String,
    pub occurred_at: i64,
    pub source_device_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckpointSummary {
    pub checkpoint_event_id: Uuid,
    pub previous_checkpoint_id: Option<Uuid>,
    pub summary: String,
    pub references: Vec<CompactReference>,
    pub covered_event_ids: BTreeSet<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExperienceSummary {
    pub experience_id: Uuid,
    pub title: Option<String>,
    pub status: ExperienceStatus,
    pub source_device_id: String,
    pub created_at: i64,
    pub last_active_at: i64,
    pub latest_checkpoint: Option<CheckpointSummary>,
}

/// Deterministic state for a single character derived solely by folding
/// that character's immutable events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreState {
    pub character_id: String,
    pub memories: BTreeMap<MemoryLayer, MemoryDoc>,
    pub open_conflicts: BTreeMap<Uuid, OpenConflict>,
    pub experiences: BTreeMap<Uuid, ExperienceSummary>,
    pub seen_event_ids: BTreeSet<Uuid>,
}

impl CoreState {
    pub fn new(character_id: impl Into<String>) -> Self {
        let mut memories = BTreeMap::new();
        for layer in MemoryLayer::ALL {
            memories.insert(layer, MemoryDoc::default());
        }
        Self {
            character_id: character_id.into(),
            memories,
            open_conflicts: BTreeMap::new(),
            experiences: BTreeMap::new(),
            seen_event_ids: BTreeSet::new(),
        }
    }

    pub fn fold<'a>(
        character_id: impl Into<String>,
        events: impl IntoIterator<Item = &'a EventEnvelope>,
    ) -> Self {
        let mut state = Self::new(character_id);
        for event in events {
            state.apply_in_place(event);
        }
        state
    }

    pub fn apply(&self, event: &EventEnvelope) -> Self {
        let mut next = self.clone();
        next.apply_in_place(event);
        next
    }

    pub fn apply_in_place(&mut self, event: &EventEnvelope) {
        if event.character_id != self.character_id {
            return;
        }
        if !self.seen_event_ids.insert(event.event_id) {
            return;
        }

        match &event.payload {
            EventPayload::MemoryUpdated {
                layer,
                content,
                base_revision,
                digested_event_ids,
                resolves_conflict_id,
                ..
            } => {
                let doc = self.memories.entry(*layer).or_default();
                if doc.revision == *base_revision {
                    doc.content = content.clone();
                    doc.revision = base_revision + 1;
                    doc.digested_event_ids
                        .extend(digested_event_ids.iter().copied());
                    if let Some(conflict_id) = resolves_conflict_id {
                        self.open_conflicts.remove(conflict_id);
                    }
                }
            }

            EventPayload::ConflictRecorded {
                layer,
                rejected_event_id,
                base_revision,
                cloud_revision,
                local_content,
            } => {
                self.open_conflicts.insert(
                    event.event_id,
                    OpenConflict {
                        conflict_event_id: event.event_id,
                        layer: *layer,
                        rejected_event_id: *rejected_event_id,
                        base_revision: *base_revision,
                        cloud_revision: *cloud_revision,
                        local_content: local_content.clone(),
                        occurred_at: event.occurred_at,
                        source_device_id: event.source_device_id.clone(),
                    },
                );
            }

            EventPayload::ExperienceCreated {
                experience_id,
                title,
            } => {
                self.experiences
                    .entry(*experience_id)
                    .or_insert_with(|| ExperienceSummary {
                        experience_id: *experience_id,
                        title: title.clone(),
                        status: ExperienceStatus::Active,
                        source_device_id: event.source_device_id.clone(),
                        created_at: event.occurred_at,
                        last_active_at: event.occurred_at,
                        latest_checkpoint: None,
                    });
            }

            EventPayload::ExperienceUpdated {
                experience_id,
                title,
                status,
            } => {
                if let Some(exp) = self.experiences.get_mut(experience_id) {
                    if let Some(new_title) = title {
                        exp.title = Some(new_title.clone());
                    }
                    if let Some(new_status) = status {
                        exp.status = *new_status;
                    }
                    exp.last_active_at = exp.last_active_at.max(event.occurred_at);
                }
            }

            EventPayload::InputRecorded { experience_id, .. }
            | EventPayload::AgentStepCompleted { experience_id, .. } => {
                if let Some(exp) = self.experiences.get_mut(experience_id) {
                    exp.last_active_at = exp.last_active_at.max(event.occurred_at);
                }
            }

            EventPayload::CompactCheckpoint {
                experience_id,
                previous_checkpoint_id,
                covered_event_ids,
                references,
                summary,
                ..
            } => {
                if let Some(exp) = self.experiences.get_mut(experience_id) {
                    let mut cumulative_covered: BTreeSet<Uuid> =
                        covered_event_ids.iter().copied().collect();

                    if let Some(prev_id) = previous_checkpoint_id
                        && let Some(existing) = &exp.latest_checkpoint
                        && existing.checkpoint_event_id == *prev_id
                    {
                        cumulative_covered.extend(existing.covered_event_ids.iter().copied());
                    }

                    exp.latest_checkpoint = Some(CheckpointSummary {
                        checkpoint_event_id: event.event_id,
                        previous_checkpoint_id: *previous_checkpoint_id,
                        summary: summary.clone(),
                        references: references.clone(),
                        covered_event_ids: cumulative_covered,
                    });
                    exp.last_active_at = exp.last_active_at.max(event.occurred_at);
                }
            }
        }
    }

    pub fn memory(&self, layer: MemoryLayer) -> &MemoryDoc {
        self.memories
            .get(&layer)
            .expect("all MemoryLayer variants are initialized in CoreState::new")
    }

    /// Returns the most recently active `Active` experience. When `None`, the
    /// caller should create an untitled `ExperienceCreated` before recording
    /// a new input so no orphan stream events exist.
    pub fn resolve_target_experience(&self) -> Option<Uuid> {
        self.experiences
            .values()
            .filter(|exp| exp.status == ExperienceStatus::Active)
            .max_by_key(|exp| (exp.last_active_at, exp.experience_id))
            .map(|exp| exp.experience_id)
    }
}
