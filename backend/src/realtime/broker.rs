//! Delivers exam events to subscribed monitor sessions.
//! `APP_REALTIME_MODE=local`: in this process only. `redis`: published on the
//! `elearning:exam-events` channel and relayed by every instance to its own sessions.

use std::sync::Arc;

use futures::StreamExt;
use redis::aio::ConnectionManager;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::broadcast;

pub const REDIS_CHANNEL: &str = "elearning:exam-events";

/// The message relayed between instances through Redis.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Envelope {
    pub destination: String,
    pub message: Value,
}

#[derive(Clone)]
pub struct Broker {
    local: broadcast::Sender<Arc<Envelope>>,
    redis: Option<ConnectionManager>,
}

impl Broker {
    pub fn new(redis_fanout: Option<ConnectionManager>) -> Self {
        let (local, _) = broadcast::channel(1024);
        Broker {
            local,
            redis: redis_fanout,
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Arc<Envelope>> {
        self.local.subscribe()
    }

    /// Call after the surrounding transaction committed, so the monitor never shows rolled-back data.
    pub async fn broadcast_exam_event(&self, exam_id: i64, event_type: &str, payload: Value) {
        let envelope = Envelope {
            destination: format!("/topic/exams/{exam_id}/monitor"),
            message: json!({
                "eventType": event_type,
                "timestamp": chrono::Utc::now().timestamp_millis(),
                "data": payload,
            }),
        };
        self.dispatch(envelope).await;
    }

    async fn dispatch(&self, envelope: Envelope) {
        let Some(redis) = &self.redis else {
            self.send_locally(envelope);
            return;
        };
        let mut conn = redis.clone();
        let json = serde_json::to_string(&envelope).unwrap_or_default();
        let result: redis::RedisResult<i64> = redis::cmd("PUBLISH")
            .arg(REDIS_CHANNEL)
            .arg(json)
            .query_async(&mut conn)
            .await;
        if let Err(e) = result {
            // Live monitoring is best effort: fall back to this instance rather than lose the event.
            tracing::warn!("Failed to publish exam event to Redis, delivering locally: {e}");
            self.send_locally(envelope);
        }
    }

    pub fn deliver_from_redis(&self, json: &str) {
        match serde_json::from_str::<Envelope>(json) {
            Ok(envelope) => self.send_locally(envelope),
            Err(e) => tracing::warn!("Ignoring malformed exam event from Redis: {e}"),
        }
    }

    fn send_locally(&self, envelope: Envelope) {
        // No receivers is not an error: nobody is watching the monitor.
        let _ = self.local.send(Arc::new(envelope));
    }

    /// Relays the Redis channel to this instance's sessions; reconnects when Redis drops.
    pub fn spawn_redis_listener(&self, client: redis::Client) {
        let broker = self.clone();
        tokio::spawn(async move {
            loop {
                match client.get_async_pubsub().await {
                    Ok(mut pubsub) => {
                        if let Err(e) = pubsub.subscribe(REDIS_CHANNEL).await {
                            tracing::warn!("Could not subscribe to {REDIS_CHANNEL}: {e}");
                        } else {
                            let mut stream = pubsub.on_message();
                            while let Some(msg) = stream.next().await {
                                if let Ok(payload) = msg.get_payload::<String>() {
                                    broker.deliver_from_redis(&payload);
                                }
                            }
                        }
                    }
                    Err(e) => tracing::warn!("Redis pub/sub connection failed: {e}"),
                }
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn local_events_reach_subscribers() {
        let broker = Broker::new(None);
        let mut rx = broker.subscribe();
        broker
            .broadcast_exam_event(5, "ANSWER_SAVED", json!({"attemptId": 1}))
            .await;
        let envelope = rx.recv().await.unwrap();
        assert_eq!(envelope.destination, "/topic/exams/5/monitor");
        assert_eq!(envelope.message["eventType"], "ANSWER_SAVED");
        assert_eq!(envelope.message["data"]["attemptId"], 1);
        broker.deliver_from_redis("not json");
    }
}
