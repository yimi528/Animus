use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use uuid::Uuid;

use super::{ApiState, ServerPushEvent};
use crate::core::{ContextItem, ContextRole, EventEnvelope, EventPayload, ModelOutputItem};
use crate::core::jobs::{Job, Phase};
use crate::runtime::ModelRequest;
use crate::storage::{LeaseGuard, sqlite::JobHead};

#[derive(Deserialize)]
pub struct NewJob {
    pub title: String,
    pub steps: Vec<String>,
    pub depends_on: Option<Uuid>,
    #[serde(default)]
    pub allow_tools: bool,
}

#[derive(Deserialize)]
pub struct Command {
    pub revision: Uuid,
    pub action: String,
    pub destination: Option<String>,
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as i64
}

impl ApiState {
    async fn append_job(&self, character: &str, previous: Option<Uuid>, job: Job) -> Result<Uuid, String> {
        let revision = Uuid::now_v7();
        let event = EventEnvelope::new(revision, character, now(), self.config_snapshot().device_id,
            EventPayload::JobChanged { previous, job: Box::new(job) },
        ).map_err(|e| e.to_string())?;
        if !self.store.change_job(event).await.map_err(|e| e.to_string())? {
            return Err("Job changed. Refresh before retrying.".into());
        }
        self.coordinator.notify_priority_change();
        self.publish_event(ServerPushEvent::StateChanged { character_id: Some(character.to_owned()) });
        Ok(revision)
    }

    fn initial_job(&self, data: NewJob) -> Job {
        let owner = self.config_snapshot().device_id;
        let global = self.coordinator.cloud_client().is_some();
        Job {
            id: Uuid::now_v7(), title: data.title, steps: data.steps,
            depends_on: data.depends_on, allow_tools: data.allow_tools,
            target: (data.allow_tools || !global).then(|| owner.clone()),
            global, owner, from_timer: false, phase: Phase::Ready,
            results: vec![], attempts: 0, not_before: 0, error: None, run: None,
        }
    }

    pub async fn create_job(&self, character: &str, data: NewJob) -> Result<Uuid, String> {
        self.load_character(character)?;
        if let Some(dep) = data.depends_on && self.job_head(character, dep).await?.is_none() {
            return Err("Dependency does not belong to this character".into());
        }
        let job = self.initial_job(data);
        let id = job.id;
        self.append_job(character, None, job).await?;
        Ok(id)
    }

    pub(super) async fn enqueue_timer(&self, character: &str, id: Uuid, title: &str, prompt: String, late: bool) -> Result<bool, String> {
        if self.job_head(character, id).await?.is_some() { return Ok(false); }
        let mut job = self.initial_job(NewJob {
            title: title.chars().take(200).collect(), steps: vec![prompt], depends_on: None, allow_tools: true,
        });
        job.id = id;
        job.from_timer = true;
        if late {
            job.phase = Phase::Review;
            job.error = Some("Missed timer during downtime. Confirm before running.".into());
        }
        self.append_job(character, None, job).await?;
        Ok(true)
    }

    async fn job_head(&self, character: &str, id: Uuid) -> Result<Option<JobHead>, String> {
        Ok(self.store.jobs(character.into()).await.map_err(|e| e.to_string())?
            .into_iter().find(|head| head.job.id == id))
    }

    pub async fn control_job(&self, character: &str, id: Uuid, command: Command) -> Result<(), String> {
        let mut head = self.job_head(character, id).await?.ok_or("Unknown job")?;
        if command.revision != head.revision { return Err("Stale revision".into()); }
        let here = self.config_snapshot().device_id;
        head.job.command(&command.action, &here, command.destination)?;
        self.append_job(character, Some(head.revision), head.job).await?;
        Ok(())
    }

    pub(super) fn start_due_jobs(&self) {
        let Ok(chars) = self.list_characters() else { return };
        for ch in chars {
            let id = ch.character_id;
            if !self.active_jobs.lock().unwrap().insert(id.clone()) { continue; }
            let node = self.clone();
            tokio::spawn(async move {
                if let Err(e) = node.run_next_job(&id).await {
                    eprintln!("Job runner for {id}: {e}");
                }
                node.active_jobs.lock().unwrap().remove(&id);
            });
        }
    }

    // Only the claimant that actually acquired the lease and confirmed its
    // transition in D1 may start a shared step. No network means no shared run.
    pub async fn run_next_job(&self, character: &str) -> Result<bool, String> {
        let heads = self.store.jobs(character.into()).await.map_err(|e| e.to_string())?;
        let here = self.config_snapshot().device_id;
        let now_ms = now();
        for head in heads.iter().rev() {
            let job = &head.job;
            if !matches!(job.phase, Phase::Ready | Phase::Running | Phase::Pausing)
                || job.not_before > now_ms
                || (job.phase == Phase::Ready && job.target.as_ref().is_some_and(|d| *d != here))
                || (job.phase == Phase::Ready && job.allow_tools && !head.local_grant)
                || (!job.global && job.owner != here)
            { continue; }
            let dependency = match job.depends_on {
                Some(id) => match heads.iter().find(|h| h.job.id == id) {
                    Some(h) if h.job.phase == Phase::Done && (!job.global || h.synced) =>
                        h.job.results.last().cloned().unwrap_or_default(),
                    _ => continue,
                },
                None => String::new(),
            };
            let lease = if job.global {
                let Some(cloud) = self.coordinator.cloud_client() else { continue };
                if !head.synced {
                    self.coordinator.sync_priority_once().await?;
                    continue;
                }
                let key = format!("job:{character}:{}:{}", job.id, job.results.len());
                let holder = format!("{here}:{}", Uuid::new_v4());
                let Some(lease) = cloud.acquire_lease_with_watchdog(
                    key, holder, Duration::from_secs(30), Duration::from_secs(8),
                ).await? else { continue };
                Some(lease)
            } else { None };
            return self.run_claimed_job(character, head.clone(), lease, dependency).await;
        }
        Ok(false)
    }

    async fn run_claimed_job(
        &self, character: &str, head: JobHead, mut lease: Option<LeaseGuard>, dependency: String,
    ) -> Result<bool, String> {
        let mut job = head.job;
        let id = job.id;
        if matches!(job.phase, Phase::Running | Phase::Pausing) {
            // No in-process runner owns this character. A crashed/missing node
            // may have already executed a tool before committing its result.
            let ambiguous = job.allow_tools;
            job.finish(Err("Previous worker interrupted".into()), now(), ambiguous);
            self.append_job(character, Some(head.revision), job).await?;
            return Ok(true);
        }
        let run = Uuid::new_v4();
        job.start(&self.config_snapshot().device_id, run);
        let revision = self.append_job(character, Some(head.revision), job.clone()).await?;
        if job.global {
            self.coordinator.sync_priority_once().await?;
            let Some(current) = self.job_head(character, id).await? else { return Ok(false) };
            if !current.synced || current.revision != revision
                || lease.as_ref().is_none_or(LeaseGuard::is_cancelled)
            {
                return Ok(false);
            }
        }

        let effects = Arc::new(AtomicBool::new(false));
        let operation = self.execute_step(character, &job, &dependency, effects.clone());
        let result = if let Some(guard) = lease.as_mut() {
            tokio::select! {
                result = operation => result,
                _ = guard.cancelled() => return Err("Lease lost; leaving job for recovery".into()),
            }
        } else {
            operation.await
        };
        // Preserve a concurrent pause request and never resurrect a cancelled run.
        if job.global { let _ = self.coordinator.sync_priority_once().await; }
        if let Some(mut current) = self.job_head(character, id).await?
            && current.job.run == Some(run)
        {
            current.job.finish(result, now(), effects.load(Ordering::Acquire));
            self.append_job(character, Some(current.revision), current.job).await?;
        }
        Ok(true)
    }

    async fn execute_step(
        &self, character: &str, job: &Job, dependency: &str, effects: Arc<AtomicBool>,
    ) -> Result<String, String> {
        let step = &job.steps[job.results.len()];
        let prompt = if job.from_timer {
            step.clone()
        } else {
            format!("Task: {}\nDependency result:\n{}\nPrevious steps:\n{}\nCurrent instruction:\n{}",
                job.title, dependency, job.results.join("\n"), step)
        };
        if job.allow_tools {
            return self.run_job_turn(character, prompt, effects).await?
                .and_then(|out| out.final_message).ok_or_else(|| "No final answer".into());
        }
        let config = self.load_character(character)?;
        let input = [
            ContextItem::Message { role: ContextRole::System, content: config.base_instructions },
            ContextItem::Message { role: ContextRole::User, content: prompt },
        ];
        let outputs = self.current_llm().complete_with_tools(ModelRequest {
            model: &config.model, input: &input, prompt_cache_key: None,
        }, &[]).await?;
        outputs.into_iter().rev().find_map(|item| match item {
            ModelOutputItem::Message { text } if !text.trim().is_empty() => Some(text),
            _ => None,
        }).ok_or_else(|| "No analysis result".into())
    }
}
