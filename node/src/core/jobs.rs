//! Checkpointed work belongs to a character. Only read-only inference may
//! automatically repeat after an ambiguous interruption.
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Ready,
    Running,
    Pausing,
    Paused,
    Review,
    Failed,
    Done,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub id: Uuid,
    pub title: String,
    pub steps: Vec<String>,
    pub depends_on: Option<Uuid>,
    pub results: Vec<String>,
    pub phase: Phase,
    pub attempts: u8,
    pub not_before: i64,
    pub error: Option<String>,
    pub owner: String,
    pub run: Option<Uuid>,
    pub target: Option<String>,
    pub global: bool,
    pub allow_tools: bool,
    pub from_timer: bool,
}

impl Job {
    pub fn validate(&self) -> Result<(), String> {
        if self.title.trim().is_empty() || self.title.chars().count() > 200
            || self.steps.is_empty() || self.steps.len() > 24
            || self.steps.iter().any(|s| s.trim().is_empty() || s.len() > 16384)
            || self.results.len() > self.steps.len()
            || self.depends_on == Some(self.id) || self.owner.is_empty()
            || (self.phase == Phase::Done) != (self.results.len() == self.steps.len())
            || self.run.is_some() != matches!(self.phase, Phase::Running | Phase::Pausing)
        {
            return Err("Invalid steps, owner or progress".into());
        }
        Ok(())
    }

    pub fn command(&mut self, action: &str, here: &str, destination: Option<String>) -> Result<(), String> {
        use Phase::*;
        match (action, self.phase) {
            ("pause", Ready) => self.phase = Paused,
            ("pause", Running) => self.phase = Pausing,
            ("resume", Paused) | ("retry", Failed | Review) => {
                if self.allow_tools && self.target.as_deref().is_some_and(|t| t != here) {
                    return Err("Resume tool-enabled jobs on the receiving device".into());
                }
                self.attempts = 0;
                self.not_before = 0;
                self.error = None;
                self.phase = Ready;
            }
            ("handoff", Ready | Paused | Failed | Review) if self.global => {
                let to = destination.filter(|v| !v.trim().is_empty() && v.len() < 128)
                    .ok_or("Specify a destination device ID")?;
                self.target = Some(to);
                if self.phase != Review { self.phase = Paused; }
            }
            ("cancel", Ready | Paused | Running | Pausing | Failed | Review) => {
                self.phase = Cancelled;
                self.run = None;
            }
            _ => return Err("This action is not available for the current job state".into()),
        }
        Ok(())
    }

    pub fn start(&mut self, device: &str, run: Uuid) {
        self.phase = Phase::Running;
        self.run = Some(run);
        self.attempts = self.attempts.saturating_add(1);
        self.owner = device.into();
        self.error = None;
    }

    pub fn finish(&mut self, result: Result<String, String>, now: i64, may_have_effects: bool) {
        let pause = self.phase == Phase::Pausing;
        self.run = None;
        match result {
            Ok(text) => {
                self.results.push(text.chars().take(8000).collect());
                self.phase = if self.results.len() == self.steps.len() { Phase::Done }
                    else if pause { Phase::Paused } else { Phase::Ready };
                self.attempts = 0;
                self.not_before = 0;
                self.error = None;
            }
            Err(error) => {
                self.error = Some(error.chars().take(512).collect());
                self.phase = if may_have_effects { Phase::Review }
                    else if self.attempts >= 3 { Phase::Failed }
                    else if pause { Phase::Paused } else { Phase::Ready };
                self.not_before = now.saturating_add(5000 * i64::from(self.attempts));
            }
        }
    }
}
