use std::sync::Arc;

use chrono::Utc;
use serde_json::{json, Value};
use tokio::sync::broadcast;

use crate::state::AppState;

pub const EVENT_CHANNEL: &str = "gymedia:events";
/// SSE 进程内广播缓冲；容量增大以降低扫描期间高频事件触发 lagged 丢事件的概率。
const EVENT_BUFFER: usize = 4096;

#[derive(Clone)]
pub struct EventBus {
    tx: broadcast::Sender<String>,
    /// 复用的 Redis 发布连接（懒建立，失败时重建），避免每次 publish 都新建连接。
    publisher: Arc<tokio::sync::Mutex<Option<redis::aio::MultiplexedConnection>>>,
}

impl EventBus {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(EVENT_BUFFER);
        Self {
            tx,
            publisher: Arc::new(tokio::sync::Mutex::new(None)),
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<String> {
        self.tx.subscribe()
    }

    pub fn send_local(&self, payload: &str) {
        let _ = self.tx.send(payload.to_string());
    }
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new()
    }
}

async fn publish_redis(state: &AppState, text: &str) -> Result<(), redis::RedisError> {
    let mut guard = state.bus.publisher.lock().await;
    if let Some(conn) = guard.as_mut() {
        let res: Result<i64, redis::RedisError> = redis::cmd("PUBLISH")
            .arg(EVENT_CHANNEL)
            .arg(text)
            .query_async(conn)
            .await;
        match res {
            Ok(_) => return Ok(()),
            Err(_) => *guard = None, // 连接失效则重建重试一次
        }
    }
    let mut conn = state.redis.get_multiplexed_async_connection().await?;
    let res: Result<i64, redis::RedisError> = redis::cmd("PUBLISH")
        .arg(EVENT_CHANNEL)
        .arg(text)
        .query_async(&mut conn)
        .await;
    if res.is_ok() {
        *guard = Some(conn);
    }
    res.map(|_| ())
}

/// Publish an event through Redis so every backend replica (and the SSE handler) receives it.
/// Falls back to the local broadcast channel when Redis is unavailable.
pub async fn publish(state: &AppState, event_type: &str, payload: Value) {
    let envelope = json!({
        "type": event_type,
        "payload": payload,
        "ts": Utc::now().timestamp_millis(),
    });
    let text = envelope.to_string();
    if let Err(e) = publish_redis(state, &text).await {
        tracing::warn!("redis publish failed: {e}");
        state.bus.send_local(&text);
    }
}

/// Background task: subscribe to Redis pub/sub and forward events into the in-process bus.
pub fn spawn_subscriber(redis: redis::Client, bus: EventBus) {
    tokio::spawn(async move {
        loop {
            match run_subscriber(redis.clone(), bus.clone()).await {
                Ok(()) => tracing::warn!("redis subscriber exited, reconnecting"),
                Err(e) => tracing::warn!("redis subscriber error: {e}, reconnecting"),
            }
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        }
    });
}

async fn run_subscriber(redis: redis::Client, bus: EventBus) -> Result<(), redis::RedisError> {
    use futures::StreamExt;
    let mut pubsub = redis.get_async_pubsub().await?;
    pubsub.subscribe(EVENT_CHANNEL).await?;
    let mut stream = pubsub.on_message();
    while let Some(msg) = stream.next().await {
        if let Ok(payload) = msg.get_payload::<String>() {
            bus.send_local(&payload);
        }
    }
    Ok(())
}

pub async fn log_activity(state: &AppState, level: &str, category: &str, message: &str, meta: Option<Value>) {
    let res = sqlx::query(
        "INSERT INTO activity_logs (level, category, message, meta) VALUES ($1, $2, $3, $4)",
    )
    .bind(level)
    .bind(category)
    .bind(message)
    .bind(meta.clone())
    .execute(&state.pool)
    .await;
    if let Err(e) = res {
        tracing::warn!("failed to write activity log: {e}");
    }
    publish(
        state,
        "log",
        json!({ "level": level, "category": category, "message": message, "meta": meta, "ts": Utc::now().timestamp_millis() }),
    )
    .await;
}


