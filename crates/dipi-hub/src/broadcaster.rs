use dipi_client::view_model::{
    SessionPatch, SessionSnapshot, SessionViewModel, VIEW_PROTOCOL_VERSION, ViewEffect, ViewOp,
};
use dipi_core::events::SessionEvent;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

pub trait ViewSink: Send + Sync {
    fn try_send_bulk(&self, frame: Value) -> bool;
    fn is_closed(&self) -> bool;
}

const PUBLISHER_INPUT_CAPACITY: usize = 128;
const PUBLISH_INTERVAL: Duration = Duration::from_millis(16);
const SNAPSHOT_BATCH_BYTES: usize = 1024 * 1024;
const SNAPSHOT_BATCH_ITEMS: usize = 256;

struct PublisherInput {
    revision: u64,
    ops: Vec<ViewOp>,
    effects: Vec<ViewEffect>,
}

struct Subscriber {
    id: u64,
    out_tx: Arc<dyn ViewSink>,
    input_tx: mpsc::Sender<PublisherInput>,
    degraded: Arc<AtomicBool>,
}

struct BroadcasterState {
    model: SessionViewModel,
    subscribers: Vec<Subscriber>,
}

pub struct EventBroadcaster {
    session_id: String,
    next_sub_id: AtomicU64,
    state: Arc<Mutex<BroadcasterState>>,
    last_active: Arc<Mutex<Instant>>,
}

impl Default for EventBroadcaster {
    fn default() -> Self {
        Self::new(SessionViewModel::new(""))
    }
}

pub fn snapshot_frames(snapshot: SessionSnapshot) -> Vec<Value> {
    let session_id = snapshot.session_id.clone();
    let revision = snapshot.revision;
    let mut frames = Vec::new();
    frames.push(json!({
        "type": "snapshot_begin",
        "sessionId": session_id,
        "revision": revision,
        "meta": snapshot.meta,
    }));
    let mut batch = Vec::new();
    let mut batch_bytes = 0usize;
    for item in snapshot.items {
        let item_bytes = serde_json::to_string(&item).map(|v| v.len()).unwrap_or(0);
        if !batch.is_empty()
            && (batch.len() >= SNAPSHOT_BATCH_ITEMS
                || batch_bytes.saturating_add(item_bytes) > SNAPSHOT_BATCH_BYTES)
        {
            frames.push(json!({
                "type": "snapshot_items",
                "sessionId": session_id,
                "revision": revision,
                "items": std::mem::take(&mut batch),
            }));
            batch_bytes = 0;
        }
        batch_bytes = batch_bytes.saturating_add(item_bytes);
        batch.push(item);
    }
    if !batch.is_empty() {
        frames.push(json!({
            "type": "snapshot_items",
            "sessionId": session_id,
            "revision": revision,
            "items": batch,
        }));
    }
    frames.push(json!({
        "type": "snapshot_end",
        "sessionId": session_id,
        "revision": revision,
    }));
    frames
}

pub fn patch_frame(patch: SessionPatch) -> Value {
    let session_id = patch.session_id.clone();
    let revision = patch.revision;
    json!({
        "type": "patch",
        "sessionId": session_id,
        "revision": revision,
        "patch": patch
    })
}

fn is_streaming_op(op: &ViewOp) -> bool {
    matches!(
        op,
        ViewOp::AppendText { .. }
            | ViewOp::AppendThinking { .. }
            | ViewOp::AppendToolArgs { .. }
            | ViewOp::AppendToolOutput { .. }
            | ViewOp::SetToolOutput { .. }
            | ViewOp::AssistantTokens { .. }
    )
}

fn merge_publisher_ops(pending: &mut Vec<ViewOp>, ops: Vec<ViewOp>) {
    for op in ops {
        let merged = match &op {
            ViewOp::AppendText {
                item_id,
                content_index,
                text,
            } => pending.iter_mut().rev().find_map(|last| match last {
                ViewOp::AppendText {
                    item_id: last_id,
                    content_index: last_idx,
                    text: last_text,
                } if last_id == item_id && last_idx == content_index => {
                    last_text.push_str(text);
                    Some(())
                }
                _ => None,
            }),
            ViewOp::AppendThinking {
                item_id,
                content_index,
                text,
            } => pending.iter_mut().rev().find_map(|last| match last {
                ViewOp::AppendThinking {
                    item_id: last_id,
                    content_index: last_idx,
                    text: last_text,
                } if last_id == item_id && last_idx == content_index => {
                    last_text.push_str(text);
                    Some(())
                }
                _ => None,
            }),
            ViewOp::AppendToolArgs {
                item_id,
                content_index,
                delta,
            } => pending.iter_mut().rev().find_map(|last| match last {
                ViewOp::AppendToolArgs {
                    item_id: last_id,
                    content_index: last_idx,
                    delta: last_delta,
                } if last_id == item_id && last_idx == content_index => {
                    last_delta.push_str(delta);
                    Some(())
                }
                _ => None,
            }),
            ViewOp::AssistantTokens { item_id, .. } => {
                pending.iter_mut().rev().find_map(|last| match last {
                    ViewOp::AssistantTokens {
                        item_id: last_id, ..
                    } if last_id == item_id => {
                        *last = op.clone();
                        Some(())
                    }
                    _ => None,
                })
            }
            ViewOp::SetToolOutput { item_id, .. } => {
                pending.iter_mut().rev().find_map(|last| match last {
                    ViewOp::SetToolOutput {
                        item_id: last_id, ..
                    } if last_id == item_id => {
                        *last = op.clone();
                        Some(())
                    }
                    _ => None,
                })
            }
            ViewOp::AppendToolOutput { item_id, delta } => {
                pending.iter_mut().rev().find_map(|last| match last {
                    ViewOp::AppendToolOutput {
                        item_id: last_id,
                        delta: last_delta,
                    } if last_id == item_id => {
                        last_delta.push_str(delta);
                        Some(())
                    }
                    ViewOp::SetToolOutput {
                        item_id: last_id,
                        output,
                    } if last_id == item_id => {
                        output.push_str(delta);
                        Some(())
                    }
                    _ => None,
                })
            }
            _ => None,
        };
        if merged.is_none() {
            pending.push(op);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn flush_patch(
    out_tx: &Arc<dyn ViewSink>,
    last_sent: &mut u64,
    degraded: &Arc<AtomicBool>,
    revision: u64,
    ops: Vec<ViewOp>,
    effects: Vec<ViewEffect>,
    session_id: &str,
) {
    if revision <= *last_sent || (ops.is_empty() && effects.is_empty()) {
        return;
    }
    let patch = SessionPatch {
        protocol_version: VIEW_PROTOCOL_VERSION,
        session_id: session_id.to_string(),
        base_revision: *last_sent,
        revision,
        ops,
        effects,
    };
    if out_tx.try_send_bulk(patch_frame(patch)) {
        *last_sent = revision;
    } else if !degraded.swap(true, Ordering::SeqCst) {
        crate::debug_log_event(
            "subscriber_degraded",
            json!({"sessionId": session_id, "reason": "bulk queue full or closed"}),
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn publisher_tick(
    session_id: &str,
    out_tx: &Arc<dyn ViewSink>,
    state: &Arc<Mutex<BroadcasterState>>,
    degraded: &Arc<AtomicBool>,
    last_sent: &mut u64,
    pending_ops: &mut Vec<ViewOp>,
    pending_rev: u64,
    deadline: &mut Option<Instant>,
) {
    if degraded.load(Ordering::SeqCst) {
        pending_ops.clear();
        *deadline = None;
        let snapshot = {
            let state = state.lock().unwrap();
            state.model.snapshot()
        };
        let revision = snapshot.revision;
        let frames = snapshot_frames(snapshot);
        let frame_count = frames.len();
        let mut all_sent = true;
        for frame in frames {
            if !out_tx.try_send_bulk(frame) {
                all_sent = false;
                break;
            }
        }
        if all_sent {
            *last_sent = revision;
            degraded.store(false, Ordering::SeqCst);
            crate::debug_log_event(
                "subscriber_resynced",
                json!({"sessionId": session_id, "revision": revision, "frames": frame_count}),
            );
        }
        return;
    }
    if deadline.is_some_and(|d| Instant::now() >= d) && !pending_ops.is_empty() {
        flush_patch(
            out_tx,
            last_sent,
            degraded,
            pending_rev,
            std::mem::take(pending_ops),
            Vec::new(),
            session_id,
        );
        *deadline = None;
    }
}

async fn publisher_task(
    session_id: String,
    mut input_rx: mpsc::Receiver<PublisherInput>,
    out_tx: Arc<dyn ViewSink>,
    state: Arc<Mutex<BroadcasterState>>,
    degraded: Arc<AtomicBool>,
    mut last_sent: u64,
) {
    let mut pending_ops: Vec<ViewOp> = Vec::new();
    let mut pending_rev: u64 = 0;
    let mut deadline: Option<Instant> = None;
    loop {
        if out_tx.is_closed() {
            break;
        }
        let wait = if degraded.load(Ordering::SeqCst) {
            PUBLISH_INTERVAL
        } else if let Some(d) = deadline {
            d.saturating_duration_since(Instant::now())
                .max(Duration::from_millis(1))
        } else {
            PUBLISH_INTERVAL
        };
        match tokio::time::timeout(wait, input_rx.recv()).await {
            Ok(Some(input)) => {
                if degraded.load(Ordering::SeqCst) {
                    // Drop incoming deltas while degraded, but still fall
                    // through to publisher_tick below so resync is attempted
                    // even under continuous traffic.
                } else if input.revision <= last_sent {
                    continue;
                } else {
                    let streaming_only =
                        input.effects.is_empty() && input.ops.iter().all(is_streaming_op);
                    if streaming_only {
                        merge_publisher_ops(&mut pending_ops, input.ops);
                        pending_rev = input.revision;
                        if deadline.is_none() {
                            deadline = Some(Instant::now() + PUBLISH_INTERVAL);
                        }
                    } else {
                        if !pending_ops.is_empty() {
                            flush_patch(
                                &out_tx,
                                &mut last_sent,
                                &degraded,
                                pending_rev,
                                std::mem::take(&mut pending_ops),
                                Vec::new(),
                                &session_id,
                            );
                            deadline = None;
                        }
                        flush_patch(
                            &out_tx,
                            &mut last_sent,
                            &degraded,
                            input.revision,
                            input.ops,
                            input.effects,
                            &session_id,
                        );
                    }
                }
            }
            Ok(None) => break,
            Err(_) => {}
        }
        if deadline.is_some_and(|d| Instant::now() >= d) || degraded.load(Ordering::SeqCst) {
            publisher_tick(
                &session_id,
                &out_tx,
                &state,
                &degraded,
                &mut last_sent,
                &mut pending_ops,
                pending_rev,
                &mut deadline,
            );
        }
    }
}

impl EventBroadcaster {
    pub fn new(model: SessionViewModel) -> Self {
        Self {
            session_id: model.session_id.clone(),
            next_sub_id: AtomicU64::new(1),
            state: Arc::new(Mutex::new(BroadcasterState {
                model,
                subscribers: Vec::new(),
            })),
            last_active: Arc::new(Mutex::new(Instant::now())),
        }
    }

    pub fn touch(&self) {
        if let Ok(mut last) = self.last_active.lock() {
            *last = Instant::now();
        }
    }

    pub fn current_revision(&self) -> u64 {
        self.state.lock().unwrap().model.revision
    }

    pub fn subscribe(&self, out_tx: Arc<dyn ViewSink>) -> u64 {
        let mut state = self.state.lock().unwrap();
        let snapshot = state.model.snapshot();
        let initial_revision = snapshot.revision;
        let frames = snapshot_frames(snapshot);
        let frame_count = frames.len();
        let mut all_sent = true;
        for frame in frames {
            if !out_tx.try_send_bulk(frame) {
                all_sent = false;
                break;
            }
        }
        crate::debug_log_event(
            "snapshot_subscribe",
            json!({"sessionId": self.session_id, "revision": initial_revision, "frames": frame_count}),
        );
        let id = self.next_sub_id.fetch_add(1, Ordering::SeqCst);
        let (input_tx, input_rx) = mpsc::channel(PUBLISHER_INPUT_CAPACITY);
        let degraded = Arc::new(AtomicBool::new(!all_sent));
        state.subscribers.push(Subscriber {
            id,
            out_tx: out_tx.clone(),
            input_tx,
            degraded: degraded.clone(),
        });
        drop(state);
        let state_arc = self.state.clone();
        let session_id = self.session_id.clone();
        tokio::spawn(publisher_task(
            session_id,
            input_rx,
            out_tx,
            state_arc,
            degraded,
            initial_revision,
        ));
        self.touch();
        id
    }

    pub fn unsubscribe(&self, id: u64) {
        let mut state = self.state.lock().unwrap();
        state.subscribers.retain(|sub| sub.id != id);
        drop(state);
        self.touch();
    }

    pub fn request_resync(&self, id: u64) {
        let state = self.state.lock().unwrap();
        if let Some(sub) = state.subscribers.iter().find(|sub| sub.id == id) {
            sub.degraded.store(true, Ordering::SeqCst);
        }
    }

    pub fn active_subscriber_count(&self) -> usize {
        let mut state = self.state.lock().unwrap();
        state.subscribers.retain(|sub| !sub.out_tx.is_closed());
        state.subscribers.len()
    }

    #[cfg(test)]
    pub fn subscriber_count(&self) -> usize {
        self.state.lock().unwrap().subscribers.len()
    }

    pub fn is_idle_for(&self, ttl: Duration) -> bool {
        if self.active_subscriber_count() > 0 {
            return false;
        }
        self.last_active
            .lock()
            .map(|last| last.elapsed() >= ttl)
            .unwrap_or(false)
    }

    pub fn emit(&self, event: SessionEvent) -> u64 {
        let trim_after = matches!(
            event,
            SessionEvent::AgentSettled { .. } | SessionEvent::CompactionEnd { .. }
        );
        let revision = {
            let mut state = self.state.lock().unwrap();
            let (ops, effects) = state.model.record_event(&event);
            if !ops.is_empty() || !effects.is_empty() {
                state.model.revision += 1;
            }
            let revision = state.model.revision;
            if ops.is_empty() && effects.is_empty() {
                return revision;
            }
            let ops = Arc::new(ops);
            let effects = Arc::new(effects);
            state.subscribers.retain(|sub| {
                if sub.out_tx.is_closed() {
                    return false;
                }
                let input = PublisherInput {
                    revision,
                    ops: (*ops).clone(),
                    effects: (*effects).clone(),
                };
                if sub.input_tx.try_send(input).is_err()
                    && !sub.degraded.swap(true, Ordering::SeqCst)
                {
                    crate::debug_log_event(
                        "subscriber_degraded",
                        json!({"reason": "publisher input queue full"}),
                    );
                }
                true
            });
            revision
        };
        self.touch();
        if trim_after {
            release_free_memory();
        }
        revision
    }
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub fn release_free_memory() {
    unsafe {
        libc::malloc_trim(0);
    }
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
pub fn release_free_memory() {}

#[cfg(test)]
mod eleventh_resync_tests {
    use super::*;

    struct TestSink {
        frames: Mutex<Vec<Value>>,
        reject_first: AtomicBool,
    }

    impl ViewSink for TestSink {
        fn try_send_bulk(&self, frame: Value) -> bool {
            if self.reject_first.swap(false, Ordering::SeqCst) {
                return false;
            }
            self.frames.lock().unwrap().push(frame);
            true
        }
        fn is_closed(&self) -> bool {
            false
        }
    }

    #[tokio::test]
    async fn degraded_subscriber_resyncs_under_continuous_traffic() {
        let broadcaster = Arc::new(EventBroadcaster::new(SessionViewModel::new("s1")));
        let sink = Arc::new(TestSink {
            frames: Mutex::new(Vec::new()),
            reject_first: AtomicBool::new(true),
        });
        broadcaster.subscribe(sink.clone());
        let stop = Arc::new(AtomicBool::new(false));
        let stop_emit = stop.clone();
        let b = broadcaster.clone();
        let emitter = tokio::spawn(async move {
            while !stop_emit.load(Ordering::SeqCst) {
                b.emit(SessionEvent::TurnStart);
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        });
        let mut resynced = false;
        for _ in 0..80 {
            tokio::time::sleep(Duration::from_millis(2)).await;
            let frames = sink.frames.lock().unwrap();
            if frames.iter().any(|f| f["type"] == "snapshot_end") {
                resynced = true;
                break;
            }
        }
        stop.store(true, Ordering::SeqCst);
        let _ = emitter.await;
        assert!(
            resynced,
            "degraded subscriber never resynced while events streamed"
        );
    }
}
