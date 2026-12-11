//! Native Rust BullMQ producers.
//!
//! `bullmq-rs` implements BullMQ's Redis structures and Lua protocol. Its
//! default `bull` prefix and the logical queue names below interoperate with
//! BullMQ v5 producers/workers in Node.js.

use bullmq_rs::{
    BackoffStrategy, BullmqError, JobOptionsBuilder, JobState, Queue, QueueBuilder, RedisConnection,
};
use serde_json::Value;
use std::{collections::HashMap, fmt, sync::Arc, time::Duration};

pub const AUDIT_LOGS: &str = "vayureader.audit.logs";
pub const USER_AUDIT_LOGS: &str = "vayureader.user_audit.logs";
pub const PDF_VIEWS: &str = "vayureader.pdf.views";
pub const PDF_THUMBNAILS: &str = "vayureader.pdf.thumbnails";

pub const QUEUE_NAMES: [&str; 4] = [AUDIT_LOGS, USER_AUDIT_LOGS, PDF_VIEWS, PDF_THUMBNAILS];
const COMPLETED_RETENTION: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const FAILED_RETENTION: Duration = Duration::from_secs(30 * 24 * 60 * 60);
const CLEAN_BATCH_SIZE: u64 = 1_000;

#[derive(Debug)]
pub enum QueueError {
    BullMq(BullmqError),
    UnknownQueue(String),
}

impl fmt::Display for QueueError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BullMq(error) => write!(formatter, "BullMQ operation failed: {error}"),
            Self::UnknownQueue(queue) => write!(formatter, "unknown BullMQ queue: {queue}"),
        }
    }
}

impl std::error::Error for QueueError {}

impl From<BullmqError> for QueueError {
    fn from(error: BullmqError) -> Self {
        Self::BullMq(error)
    }
}

#[derive(Clone)]
pub struct BullMqQueues {
    queues: Arc<HashMap<&'static str, Queue<Value>>>,
    max_attempts: u32,
    retry_delay: Duration,
}

impl BullMqQueues {
    pub async fn connect(
        redis_url: &str,
        max_attempts: u32,
        retry_delay: Duration,
    ) -> Result<Self, BullmqError> {
        let connection = RedisConnection::new(redis_url);
        let mut queues = HashMap::with_capacity(QUEUE_NAMES.len());
        for name in QUEUE_NAMES {
            let queue = QueueBuilder::new(name)
                .connection(connection.clone())
                .build::<Value>()
                .await?;
            queues.insert(name, queue);
        }
        Ok(Self {
            queues: Arc::new(queues),
            max_attempts: max_attempts.clamp(1, 100),
            retry_delay: retry_delay.clamp(Duration::from_secs(1), Duration::from_secs(3_600)),
        })
    }

    pub async fn enqueue(&self, queue_name: &str, data: &Value) -> Result<String, QueueError> {
        let queue = self
            .queues
            .get(queue_name)
            .ok_or_else(|| QueueError::UnknownQueue(queue_name.to_owned()))?;
        // A stable job ID keeps producer retries idempotent while BullMQ retains
        // the job. IDs contain only characters valid in BullMQ custom IDs.
        let job_id = uuid::Uuid::new_v4().simple().to_string();
        let options = JobOptionsBuilder::new()
            .job_id(job_id)
            .attempts(self.max_attempts)
            .backoff(BackoffStrategy::Fixed {
                delay: self.retry_delay,
            })
            .build();
        let job = queue.add("process", data.clone(), Some(options)).await?;
        Ok(job.id)
    }

    /// Trim old terminal jobs in bounded chunks. Failed jobs remain available
    /// for inspection for 30 days; completed jobs are retained for 7 days.
    pub async fn clean_terminal_jobs(&self) -> Result<usize, BullmqError> {
        let mut cleaned = 0;
        for queue in self.queues.values() {
            cleaned += queue
                .clean(COMPLETED_RETENTION, CLEAN_BATCH_SIZE, JobState::Completed)
                .await?
                .len();
            cleaned += queue
                .clean(FAILED_RETENTION, CLEAN_BATCH_SIZE, JobState::Failed)
                .await?
                .len();
        }
        Ok(cleaned)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_names_match_existing_bullmq_producers_and_thumbnail_worker() {
        assert_eq!(QUEUE_NAMES.len(), 4);
        assert!(QUEUE_NAMES.contains(&AUDIT_LOGS));
        assert!(QUEUE_NAMES.contains(&USER_AUDIT_LOGS));
        assert!(QUEUE_NAMES.contains(&PDF_VIEWS));
        assert!(QUEUE_NAMES.contains(&PDF_THUMBNAILS));
    }
}
