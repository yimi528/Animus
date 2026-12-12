use std::path::PathBuf;
use std::thread;

use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

use crate::core::{EventEnvelope, SyncChannel};

use super::sqlite::SqliteStore;
use super::types::{
    AppendOutcome, PendingExperienceSummary, StorageError, StoredEvent, SyncBatch,
};

const CHANNEL_CAPACITY: usize = 256;

enum DbCommand {
    AppendLocal {
        event: EventEnvelope,
        reply: oneshot::Sender<Result<AppendOutcome, StorageError>>,
    },
    CommitMemory {
        events: Vec<EventEnvelope>,
        reply: oneshot::Sender<Result<bool, StorageError>>,
    },
    AppendLocalBatch {
        events: Vec<EventEnvelope>,
        reply: oneshot::Sender<Result<Vec<AppendOutcome>, StorageError>>,
    },
    ListInbox {
        reply: oneshot::Sender<Result<Vec<super::sqlite::InboxItem>, StorageError>>,
    },
    AcceptChatInput {
        events: Vec<EventEnvelope>,
        reply: oneshot::Sender<Result<Option<Uuid>, StorageError>>,
    },
    ProjectJobs {
        character: String,
        reply: oneshot::Sender<Result<Vec<serde_json::Value>, StorageError>>,
    },
    ApplySyncBatch {
        batch: SyncBatch,
        reply: oneshot::Sender<Result<(), StorageError>>,
    },
    LoadForFold {
        character_id: String,
        reply: oneshot::Sender<Result<Vec<EventEnvelope>, StorageError>>,
    },
    AppendFile {
        chunk: super::sqlite::FileChunk,
        reply: oneshot::Sender<Result<i64, StorageError>>,
    },
    ReceiveFile {
        sender: String,
        name: String,
        content: Vec<u8>,
        reply: oneshot::Sender<Result<bool, StorageError>>,
    },
    Files {
        reply: oneshot::Sender<Result<Vec<super::sqlite::PeerFile>, StorageError>>,
    },
    FileContent {
        id: i64,
        offset: i64,
        recipient: Option<String>,
        reply: oneshot::Sender<Result<Option<Vec<u8>>, StorageError>>,
    },
    DeleteFile {
        id: i64,
        reply: oneshot::Sender<Result<bool, StorageError>>,
    },
    LoadExperienceStream {
        character_id: String,
        experience_id: Uuid,
        reply: oneshot::Sender<Result<Vec<EventEnvelope>, StorageError>>,
    },
    Search {
        character: String,
        query: super::sqlite::ExperienceQuery,
        reply: oneshot::Sender<Result<Vec<super::sqlite::SearchHit>, StorageError>>,
    },
    ListPending {
        channel: SyncChannel,
        limit: usize,
        reply: oneshot::Sender<Result<Vec<StoredEvent>, StorageError>>,
    },
    LogApproval {
        entry: serde_json::Value,
        reply: oneshot::Sender<Result<(), StorageError>>,
    },
    RecentApprovals {
        reply: oneshot::Sender<Result<Vec<serde_json::Value>, StorageError>>,
    },
    ListPendingExperiences {
        reply: oneshot::Sender<Result<Vec<PendingExperienceSummary>, StorageError>>,
    },
    Usage {
        entry: Option<crate::runtime::usage::Usage>,
        reply: oneshot::Sender<Result<Vec<crate::runtime::usage::Totals>, StorageError>>,
    },
    ListPendingStreamForExperiences {
        experience_ids: Vec<Uuid>,
        limit: usize,
        reply: oneshot::Sender<Result<Vec<StoredEvent>, StorageError>>,
    },
    Diagnostics { rates: String, reply: oneshot::Sender<Result<serde_json::Value, StorageError>> },
    GetCursor {
        channel: SyncChannel,
        reply: oneshot::Sender<Result<u64, StorageError>>,
    },
    Jobs {
        character: String,
        reply: oneshot::Sender<Result<Vec<super::sqlite::JobHead>, StorageError>>,
    },
    ChangeJob {
        event: EventEnvelope,
        reply: oneshot::Sender<Result<bool, StorageError>>,
    },
    TaskStart {
        id: String,
        character: Option<String>,
        command: String,
        reply: oneshot::Sender<Result<(), StorageError>>,
    },
    TaskFinish {
        id: String,
        status: &'static str,
        code: Option<i32>,
        reply: oneshot::Sender<Result<(), StorageError>>,
    },
    TaskList {
        reply: oneshot::Sender<Result<Vec<super::sqlite::TaskSummary>, StorageError>>,
    },
    BackupTo {
        dest_path: PathBuf,
        reply: oneshot::Sender<Result<(), StorageError>>,
    },
}

/// Async, cloneable handle to a single dedicated SQLite worker thread.
/// All operations flow FIFO through an `mpsc` queue with zero locks.
#[derive(Clone)]
pub struct StoreHandle {
    pub(crate) media_root: Option<PathBuf>,
    tx: mpsc::Sender<DbCommand>,
}

impl StoreHandle {
    pub fn spawn(mut store: SqliteStore) -> Self {
        let media_root = store.media_root();
        let (tx, mut rx) = mpsc::channel::<DbCommand>(CHANNEL_CAPACITY);

        thread::Builder::new()
            .name("animus-sqlite".to_string())
            .spawn(move || {
                while let Some(cmd) = rx.blocking_recv() {
                    match cmd {
                        DbCommand::AppendLocal { event, reply } => {
                            let _ = reply.send(store.append_local(&event));
                        }
                        DbCommand::CommitMemory { events, reply } => {
                            let _ = reply.send(store.commit_memory(&events));
                        }
                        DbCommand::AppendLocalBatch { events, reply } => {
                            let _ = reply.send(store.append_local_batch(&events));
                        }
                        DbCommand::ListInbox { reply } => {
                            let _ = reply.send(store.inbox());
                        }
                        DbCommand::AcceptChatInput { events, reply } => {
                            let _ = reply.send(store.accept_chat_input(&events));
                        }
                        DbCommand::ProjectJobs { character,reply } => {
                            let _ = reply.send(store.project_jobs(&character));
                        }
                        DbCommand::ApplySyncBatch { batch, reply } => {
                            let _ = reply.send(store.apply_sync_batch(&batch));
                        }
                        DbCommand::LoadForFold {
                            character_id,
                            reply,
                        } => {
                            let _ = reply.send(store.load_for_fold(&character_id));
                        }
                        DbCommand::AppendFile { chunk, reply } => {
                            let _ = reply.send(store.append_file(chunk));
                        }
                        DbCommand::ReceiveFile { sender, name, content, reply } => {
                            let _ = reply.send(store.receive_file(&sender, &name, &content));
                        }
                        DbCommand::Files { reply } => {
                            let _ = reply.send(store.files());
                        }
                        DbCommand::FileContent { id, offset, recipient, reply } => {
                            let _ = reply.send(store.file_content(id, offset, recipient));
                        }
                        DbCommand::DeleteFile { id, reply } => {
                            let _ = reply.send(store.delete_file(id));
                        }
                        DbCommand::LoadExperienceStream {
                            character_id,
                            experience_id,
                            reply,
                        } => {
                            let _ = reply
                                .send(store.load_experience_stream(&character_id, experience_id));
                        }
                        DbCommand::Search { character, query, reply } => {
                            let _ = reply.send(store.search_experiences(&character, query));
                        }
                        DbCommand::ListPending {
                            channel,
                            limit,
                            reply,
                        } => {
                            let _ = reply.send(store.list_pending(channel, limit));
                        }
                        DbCommand::LogApproval { entry, reply } => {
                            let _ = reply.send(store.log_approval(entry));
                        }
                        DbCommand::RecentApprovals { reply } => {
                            let _ = reply.send(store.recent_approvals());
                        }
                        DbCommand::ListPendingExperiences { reply } => {
                            let _ = reply.send(store.list_pending_experiences());
                        }
                        DbCommand::Usage { entry, reply } => {
                            let _ = reply.send(store.usage(entry));
                        }
                        DbCommand::ListPendingStreamForExperiences {
                            experience_ids,
                            limit,
                            reply,
                        } => {
                            let _ = reply.send(
                                store.list_pending_stream_for_experiences(&experience_ids, limit),
                            );
                        }
                        DbCommand::Diagnostics { rates, reply } => {
                            let _ = reply.send(store.diagnostics(&rates));
                        }
                        DbCommand::GetCursor { channel, reply } => {
                            let _ = reply.send(store.get_cursor(channel));
                        }
                        DbCommand::Jobs { character, reply } => {
                            let _ = reply.send(store.jobs(&character));
                        }
                        DbCommand::ChangeJob { event, reply } => {
                            let _ = reply.send(store.change_job(&event));
                        }
                        DbCommand::TaskStart { id, character, command, reply } => {
                            let _ = reply.send(store.task_start(id, character, command));
                        }
                        DbCommand::TaskFinish { id, status, code, reply } => {
                            let _ = reply.send(store.task_finish(id, status, code));
                        }
                        DbCommand::TaskList { reply } => {
                            let _ = reply.send(store.task_list());
                        }
                        DbCommand::BackupTo { dest_path, reply } => {
                            let _ = reply.send(store.backup_to(&dest_path));
                        }
                    }
                }
            })
            .expect("failed to spawn animus-sqlite worker thread");

        Self { tx, media_root }
    }

    pub async fn append_local(&self, event: EventEnvelope) -> Result<AppendOutcome, StorageError> {
        let (reply, rx) = oneshot::channel();
        self.send(DbCommand::AppendLocal { event, reply }, rx).await
    }

    pub async fn commit_memory(&self, events: Vec<EventEnvelope>) -> Result<bool, StorageError> {
        let (reply, rx) = oneshot::channel();
        self.send(DbCommand::CommitMemory { events, reply }, rx).await
    }

    pub async fn append_local_batch(
        &self,
        events: Vec<EventEnvelope>,
    ) -> Result<Vec<AppendOutcome>, StorageError> {
        let (reply, rx) = oneshot::channel();
        self.send(DbCommand::AppendLocalBatch { events, reply }, rx)
            .await
    }

    pub async fn inbox(&self) -> Result<Vec<super::sqlite::InboxItem>, StorageError> {
        let (reply, rx) = oneshot::channel();
        self.send(DbCommand::ListInbox { reply }, rx).await
    }

    pub async fn accept_chat_input(&self, events: Vec<EventEnvelope>) -> Result<Option<Uuid>, StorageError> {
        let (reply, rx) = oneshot::channel();
        self.send(DbCommand::AcceptChatInput { events, reply }, rx).await
    }

    pub async fn project_jobs(&self, character: String) -> Result<Vec<serde_json::Value>, StorageError> {
        let (reply, rx) = oneshot::channel();
        self.send(DbCommand::ProjectJobs { character, reply }, rx).await
    }

    pub async fn apply_sync_batch(&self, batch: SyncBatch) -> Result<(), StorageError> {
        let (reply, rx) = oneshot::channel();
        self.send(DbCommand::ApplySyncBatch { batch, reply }, rx)
            .await
    }

    pub async fn load_for_fold(
        &self,
        character_id: impl Into<String>,
    ) -> Result<Vec<EventEnvelope>, StorageError> {
        let (reply, rx) = oneshot::channel();
        self.send(
            DbCommand::LoadForFold {
                character_id: character_id.into(),
                reply,
            },
            rx,
        )
        .await
    }

    pub async fn append_file(&self, chunk: super::sqlite::FileChunk) -> Result<i64, StorageError> {
        let (reply, rx) = oneshot::channel();
        self.send(DbCommand::AppendFile { chunk, reply }, rx).await
    }

    pub(crate) async fn receive_file(&self, sender: String, name: String, content: Vec<u8>) -> Result<bool, StorageError> {
        let (reply, rx) = oneshot::channel();
        self.send(DbCommand::ReceiveFile { sender, name, content, reply }, rx).await
    }

    pub async fn files(&self) -> Result<Vec<super::sqlite::PeerFile>, StorageError> {
        let (reply, rx) = oneshot::channel();
        self.send(DbCommand::Files { reply }, rx).await
    }

    pub async fn file_content(&self, id: i64) -> Result<Option<Vec<u8>>, StorageError> {
        let (reply, rx) = oneshot::channel();
        self.send(DbCommand::FileContent { id, offset: 0, recipient: None, reply }, rx).await
    }

    pub async fn file_part(&self, id: i64, offset: i64, recipient: Option<String>)
        -> Result<Option<Vec<u8>>, StorageError>
    {
        let (reply, rx) = oneshot::channel();
        self.send(DbCommand::FileContent { id, offset, recipient, reply }, rx).await
    }

    pub async fn delete_file(&self, id: i64) -> Result<bool, StorageError> {
        let (reply, rx) = oneshot::channel();
        self.send(DbCommand::DeleteFile { id, reply }, rx).await
    }

    pub async fn load_experience_stream(
        &self,
        character_id: impl Into<String>,
        experience_id: Uuid,
    ) -> Result<Vec<EventEnvelope>, StorageError> {
        let (reply, rx) = oneshot::channel();
        self.send(
            DbCommand::LoadExperienceStream {
                character_id: character_id.into(),
                experience_id,
                reply,
            },
            rx,
        )
        .await
    }

    pub async fn search_experiences(
        &self,
        character: String,
        query: super::sqlite::ExperienceQuery,
    ) -> Result<Vec<super::sqlite::SearchHit>, StorageError> {
        let (reply, rx) = oneshot::channel();
        self.send(DbCommand::Search { character, query, reply }, rx).await
    }

    pub async fn list_pending(
        &self,
        channel: SyncChannel,
        limit: usize,
    ) -> Result<Vec<StoredEvent>, StorageError> {
        let (reply, rx) = oneshot::channel();
        self.send(
            DbCommand::ListPending {
                channel,
                limit,
                reply,
            },
            rx,
        )
        .await
    }

    pub(crate) async fn log_approval(&self, entry: serde_json::Value) -> Result<(), StorageError> {
        let (reply, rx) = oneshot::channel();
        self.send(DbCommand::LogApproval { entry, reply }, rx).await
    }

    pub async fn recent_approvals(&self) -> Result<Vec<serde_json::Value>, StorageError> {
        let (reply, rx) = oneshot::channel();
        self.send(DbCommand::RecentApprovals { reply }, rx).await
    }

    pub async fn list_pending_experiences(
        &self,
    ) -> Result<Vec<PendingExperienceSummary>, StorageError> {
        let (reply, rx) = oneshot::channel();
        self.send(DbCommand::ListPendingExperiences { reply }, rx)
            .await
    }

    pub async fn usage(&self, entry: Option<crate::runtime::usage::Usage>)
        -> Result<Vec<crate::runtime::usage::Totals>, StorageError>
    {
        let (reply, rx) = oneshot::channel();
        self.send(DbCommand::Usage { entry, reply }, rx).await
    }

    pub async fn list_pending_stream_for_experiences(
        &self,
        experience_ids: Vec<Uuid>,
        limit: usize,
    ) -> Result<Vec<StoredEvent>, StorageError> {
        let (reply, rx) = oneshot::channel();
        self.send(
            DbCommand::ListPendingStreamForExperiences {
                experience_ids,
                limit,
                reply,
            },
            rx,
        )
        .await
    }

    pub async fn diagnostics(&self, rates: String) -> Result<serde_json::Value, StorageError> {
        let (reply, rx) = oneshot::channel();
        self.send(DbCommand::Diagnostics { rates, reply }, rx).await
    }

    pub async fn get_cursor(&self, channel: SyncChannel) -> Result<u64, StorageError> {
        let (reply, rx) = oneshot::channel();
        self.send(DbCommand::GetCursor { channel, reply }, rx).await
    }

    pub async fn jobs(&self, character: String) -> Result<Vec<super::sqlite::JobHead>, StorageError> {
        let (reply, rx) = oneshot::channel();
        self.send(DbCommand::Jobs { character, reply }, rx).await
    }

    pub async fn change_job(&self, event: EventEnvelope) -> Result<bool, StorageError> {
        let (reply, rx) = oneshot::channel();
        self.send(DbCommand::ChangeJob { event, reply }, rx).await
    }

    pub(crate) async fn task_start(&self, id: String, character: Option<String>, command: String) -> Result<(), StorageError> {
        let (reply, rx) = oneshot::channel();
        self.send(DbCommand::TaskStart { id, character, command, reply }, rx).await
    }

    pub(crate) async fn task_finish(&self, id: String, status: &'static str, code: Option<i32>) -> Result<(), StorageError> {
        let (reply, rx) = oneshot::channel();
        self.send(DbCommand::TaskFinish { id, status, code, reply }, rx).await
    }

    pub async fn task_list(&self) -> Result<Vec<super::sqlite::TaskSummary>, StorageError> {
        let (reply, rx) = oneshot::channel();
        self.send(DbCommand::TaskList { reply }, rx).await
    }

    pub async fn backup_to(&self, dest_path: PathBuf) -> Result<(), StorageError> {
        let (reply, rx) = oneshot::channel();
        self.send(DbCommand::BackupTo { dest_path, reply }, rx)
            .await
    }

    async fn send<T>(
        &self,
        cmd: DbCommand,
        rx: oneshot::Receiver<Result<T, StorageError>>,
    ) -> Result<T, StorageError> {
        self.tx
            .send(cmd)
            .await
            .map_err(|_| StorageError::ChannelClosed)?;
        rx.await.map_err(|_| StorageError::ChannelClosed)?
    }
}
