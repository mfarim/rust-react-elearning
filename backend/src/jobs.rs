//! Background jobs:
//! - expired exam attempts are submitted when the student's time ran out while away;
//! - the transactional outbox relay publishes "exam result ready" events (log or Pub/Sub).

use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::json;
use tokio::sync::Mutex;

use crate::common::time::now;
use crate::config::OutboxPublisherKind;
use crate::modules::exams::runner::finalize_if_expired;
use crate::state::AppState;

pub fn spawn_all(state: &AppState) {
    if state.config.exam_finalizer_enabled {
        let s = state.clone();
        tokio::spawn(async move {
            tokio::time::sleep(s.config.exam_finalizer_initial_delay).await;
            loop {
                finalize_expired_attempts(&s).await;
                tokio::time::sleep(s.config.exam_finalizer_interval).await;
            }
        });
    }
    if state.config.notify_exam_results {
        let s = state.clone();
        tokio::spawn(async move {
            let publisher = match Publisher::from_state(&s) {
                Ok(p) => p,
                Err(e) => {
                    tracing::error!("Outbox relay disabled: {e}");
                    return;
                }
            };
            tokio::time::sleep(Duration::from_secs(10)).await;
            loop {
                relay(&s, &publisher).await;
                tokio::time::sleep(s.config.outbox_relay_interval).await;
            }
        });
    }
}

pub async fn finalize_expired_attempts(state: &AppState) -> usize {
    let ids: Vec<i64> = match sqlx::query_scalar(
        "SELECT a.id FROM exam_attempts a JOIN examinations e ON e.id = a.examination_id \
         WHERE a.status = 'in_progress' AND LEAST(a.started_at + make_interval(mins => e.duration_minutes), e.end_at) <= $1 \
         ORDER BY a.id",
    )
    .bind(now())
    .fetch_all(&state.db)
    .await
    {
        Ok(ids) => ids,
        Err(e) => {
            tracing::warn!("Could not look up expired attempts: {e}");
            return 0;
        }
    };
    if ids.is_empty() {
        return 0;
    }
    let mut finalized = 0;
    for id in &ids {
        // One broken attempt must not stop the others from being finalized.
        match finalize_if_expired(state, *id).await {
            Ok(true) => finalized += 1,
            Ok(false) => {}
            Err(e) => tracing::warn!("Could not finalize expired attempt {id}: {e}"),
        }
    }
    tracing::info!(
        "Finalized {finalized} of {} expired exam attempts",
        ids.len()
    );
    finalized
}

// ---------------------------------------------------------------------------------------------
// Outbox relay
// ---------------------------------------------------------------------------------------------

pub enum Publisher {
    Log,
    PubSub {
        client: reqwest::Client,
        publish_url: String,
        token_url: String,
        token: Mutex<Option<(String, Instant)>>,
    },
}

/// `projects/<project>/topics/<topic>`, with non-empty names that contain no slash.
fn is_pubsub_topic(topic: &str) -> bool {
    let parts: Vec<&str> = topic.split('/').collect();
    matches!(parts.as_slice(), ["projects", project, "topics", name] if !project.is_empty() && !name.is_empty())
}

impl Publisher {
    pub fn from_state(state: &AppState) -> anyhow::Result<Self> {
        match state.config.outbox_publisher {
            OutboxPublisherKind::Log => Ok(Publisher::Log),
            OutboxPublisherKind::PubSub => {
                let topic = &state.config.outbox_pubsub_topic;
                let valid = is_pubsub_topic(topic);
                if !valid {
                    anyhow::bail!(
                        "app.outbox.pubsub.topic must look like projects/<project>/topics/<topic>, got: {topic}"
                    );
                }
                let endpoint = state.config.outbox_pubsub_endpoint.trim_end_matches('/');
                Ok(Publisher::PubSub {
                    client: reqwest::Client::builder()
                        .connect_timeout(Duration::from_secs(5))
                        .build()?,
                    publish_url: format!("{endpoint}/v1/{topic}:publish"),
                    token_url: state.config.outbox_pubsub_token_url.clone(),
                    token: Mutex::new(None),
                })
            }
        }
    }

    /// Access token from the metadata server (Cloud Run / GCE), cached until a minute before expiry.
    async fn access_token(
        client: &reqwest::Client,
        token_url: &str,
        cache: &Mutex<Option<(String, Instant)>>,
    ) -> anyhow::Result<String> {
        let mut guard = cache.lock().await;
        if let Some((token, refresh_at)) = guard.as_ref()
            && Instant::now() < *refresh_at
        {
            return Ok(token.clone());
        }
        let response = client
            .get(token_url)
            .header("Metadata-Flavor", "Google")
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .map_err(|e| {
                anyhow::anyhow!("Could not read an access token from the metadata server: {e}")
            })?;
        if response.status().as_u16() != 200 {
            anyhow::bail!(
                "Metadata server returned HTTP {}",
                response.status().as_u16()
            );
        }
        let body: serde_json::Value = response.json().await?;
        let token = body["access_token"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let expires_in = body["expires_in"].as_i64().unwrap_or(0);
        *guard = Some((
            token.clone(),
            Instant::now() + Duration::from_secs((expires_in - 60).max(0) as u64),
        ));
        Ok(token)
    }

    pub async fn publish(
        &self,
        event_type: &str,
        aggregate_id: i64,
        payload: &str,
    ) -> anyhow::Result<()> {
        let event_id = format!("{event_type}:{aggregate_id}");
        match self {
            Publisher::Log => {
                tracing::info!(
                    "Outbox event {event_id} ({} bytes) would be published",
                    payload.len()
                );
                Ok(())
            }
            Publisher::PubSub {
                client,
                publish_url,
                token_url,
                token,
            } => {
                let access = Self::access_token(client, token_url, token).await?;
                let body = json!({ "messages": [{
                    "data": base64::engine::general_purpose::STANDARD.encode(payload.as_bytes()),
                    "attributes": { "eventType": event_type, "eventId": event_id },
                }]});
                let response = client
                    .post(publish_url)
                    .bearer_auth(access)
                    .timeout(Duration::from_secs(10))
                    .json(&body)
                    .send()
                    .await?;
                let status = response.status().as_u16();
                if status / 100 != 2 {
                    let detail = response.text().await.unwrap_or_default();
                    let detail: String = detail.chars().take(200).collect();
                    anyhow::bail!("Pub/Sub publish failed: HTTP {status} {detail}");
                }
                Ok(())
            }
        }
    }
}

/// Publishes pending events in batches; keeps going while full batches publish cleanly.
pub async fn relay(state: &AppState, publisher: &Publisher) {
    loop {
        match publish_batch(state, publisher).await {
            Ok(published) if published as i64 == state.config.outbox_batch_size => continue,
            Ok(_) => break,
            Err(e) => {
                tracing::warn!("Outbox relay failed: {e}");
                break;
            }
        }
    }
}

pub async fn publish_batch(state: &AppState, publisher: &Publisher) -> anyhow::Result<usize> {
    let mut tx = state.db.begin().await?;
    let events: Vec<(i64, String, i64, String, i32)> = sqlx::query_as(
        "SELECT id, event_type, aggregate_id, payload, attempts FROM outbox_events \
         WHERE published_at IS NULL AND attempts < $1 ORDER BY id LIMIT $2 FOR UPDATE SKIP LOCKED",
    )
    .bind(state.config.outbox_max_attempts)
    .bind(state.config.outbox_batch_size)
    .fetch_all(&mut *tx)
    .await?;
    let mut published = 0;
    for (id, event_type, aggregate_id, payload, attempts) in events {
        match publisher.publish(&event_type, aggregate_id, &payload).await {
            Ok(()) => {
                sqlx::query(
                    "UPDATE outbox_events SET published_at = $1, last_error = NULL WHERE id = $2",
                )
                .bind(now())
                .bind(id)
                .execute(&mut *tx)
                .await?;
                published += 1;
            }
            Err(e) => {
                let attempts = attempts + 1;
                let message: String = e.to_string().chars().take(500).collect();
                if attempts >= state.config.outbox_max_attempts {
                    tracing::error!(
                        "Outbox event {event_type}:{aggregate_id} failed {attempts} times and will not be retried: {message}"
                    );
                } else {
                    tracing::warn!(
                        "Outbox event {event_type}:{aggregate_id} not published (attempt {attempts}): {message}"
                    );
                }
                sqlx::query(
                    "UPDATE outbox_events SET attempts = $1, last_error = $2 WHERE id = $3",
                )
                .bind(attempts)
                .bind(&message)
                .bind(id)
                .execute(&mut *tx)
                .await?;
            }
        }
    }
    tx.commit().await?;
    Ok(published)
}

#[cfg(test)]
mod tests {
    use super::is_pubsub_topic;

    #[test]
    fn validates_pubsub_topic_names() {
        assert!(is_pubsub_topic("projects/sekolah-123/topics/exam-results"));
        assert!(!is_pubsub_topic("projects//topics/x"));
        assert!(!is_pubsub_topic("projects/p/topics/"));
        assert!(!is_pubsub_topic("projects/p/topics/a/b"));
        assert!(!is_pubsub_topic("topics/x"));
        assert!(!is_pubsub_topic(""));
    }
}
