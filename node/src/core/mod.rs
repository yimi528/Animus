//! Pure functional core: immutable event definitions, validation invariants,
//! and deterministic state folding across the five-layer memory model.
//! Must remain free of I/O and side effects.

pub mod context;
pub mod event;
pub mod state;

pub use context::{
    ContextItem, ContextRole, FunctionCallOutputContent, InputContentPart, LocalContext,
    ReasoningSummaryPart,
};
pub use event::{
    CompactReference, CompactTrigger, CoreError, EventEnvelope, EventPayload, ExperienceStatus,
    InputOrigin, MediaAttachment, MediaKind, MemoryLayer, MemoryUpdateSource, ModelOutputItem,
    SyncChannel, ToolCallResult,
};
pub use state::{CheckpointRecord, CoreState, ExperienceSummary, MemoryDoc, OpenConflict};
