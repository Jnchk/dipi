use super::*;

pub(crate) const OUT_QUEUE_CAPACITY: usize = 256;

/// Serialize one server frame, never emitting more than the shared wire frame
/// limit. Oversized responses turn into an explicit structured error instead
/// of silently disconnecting WS clients or allocating unbounded UDS lines.
pub(crate) fn serialize_server_frame(frame: Value) -> Option<String> {
    let line = match serde_json::to_string(&frame) {
        Ok(line) => line,
        Err(_) => return None,
    };
    if line.len() <= MAX_WIRE_FRAME_BYTES {
        return Some(line);
    }
    let id = frame.get("id").cloned();
    let command = frame
        .get("command")
        .and_then(|v| v.as_str())
        .unwrap_or("response")
        .to_string();
    dipi_client::debug_log::log_event(
        "serve",
        "frame_too_large",
        json!({"bytes": line.len(), "limit": MAX_WIRE_FRAME_BYTES, "command": command}),
    );
    let error = response_error(
        id,
        &command,
        format!(
            "Frame too large after serialization ({} > {} bytes); reduce payload or paginate",
            line.len(),
            MAX_WIRE_FRAME_BYTES
        ),
    );
    serde_json::to_string(&error).ok()
}

fn serialize_bulk_frame(frame: Value) -> Option<String> {
    let line = serde_json::to_string(&frame).ok()?;
    if line.len() <= MAX_WIRE_FRAME_BYTES {
        return Some(line);
    }
    let frame_type = frame.get("type").and_then(|v| v.as_str()).unwrap_or("bulk");
    dipi_client::debug_log::log_event(
        "serve",
        "frame_too_large",
        json!({"bytes": line.len(), "limit": MAX_WIRE_FRAME_BYTES, "command": frame_type}),
    );
    None
}

pub(crate) const OUT_HIGH_BUDGET_BYTES: usize = MAX_WIRE_FRAME_BYTES + 4 * 1024 * 1024;
pub(crate) const OUT_BULK_BUDGET_BYTES: usize = MAX_WIRE_FRAME_BYTES + 4 * 1024 * 1024;
pub(crate) const OUT_SEND_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) struct OutFrame {
    pub(crate) line: String,
    _permit: OwnedSemaphorePermit,
}

/// Per-connection outbound queue with separate high-priority (RPC responses /
/// control) and bulk (view snapshot/patch) byte budgets. A slow client cannot
/// make memory grow without bound; bulk frames are dropped with degradation for
/// resync, while RPC responses wait up to a timeout and then close the
/// connection instead of being silently lost.
#[derive(Clone)]
pub(crate) struct OutQueue {
    pub(crate) high_tx: mpsc::Sender<OutFrame>,
    pub(crate) bulk_tx: mpsc::Sender<OutFrame>,
    pub(crate) high_budget: Arc<Semaphore>,
    pub(crate) bulk_budget: Arc<Semaphore>,
    pub(crate) closed: Arc<AtomicBool>,
    pub(crate) cancel: CancelToken,
    pub(crate) pending: Arc<AtomicUsize>,
    pub(crate) drained: Arc<tokio::sync::Notify>,
}

impl OutQueue {
    pub(crate) fn new(
        cancel: CancelToken,
    ) -> (Self, mpsc::Receiver<OutFrame>, mpsc::Receiver<OutFrame>) {
        Self::with_budgets(cancel, OUT_HIGH_BUDGET_BYTES, OUT_BULK_BUDGET_BYTES)
    }

    pub(crate) fn with_budgets(
        cancel: CancelToken,
        high_budget_bytes: usize,
        bulk_budget_bytes: usize,
    ) -> (Self, mpsc::Receiver<OutFrame>, mpsc::Receiver<OutFrame>) {
        let (high_tx, high_rx) = mpsc::channel(OUT_QUEUE_CAPACITY);
        let (bulk_tx, bulk_rx) = mpsc::channel(OUT_QUEUE_CAPACITY);
        (
            Self {
                high_tx,
                bulk_tx,
                high_budget: Arc::new(Semaphore::new(high_budget_bytes)),
                bulk_budget: Arc::new(Semaphore::new(bulk_budget_bytes)),
                closed: Arc::new(AtomicBool::new(false)),
                cancel,
                pending: Arc::new(AtomicUsize::new(0)),
                drained: Arc::new(tokio::sync::Notify::new()),
            },
            high_rx,
            bulk_rx,
        )
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    pub(crate) fn close(&self) {
        if !self.closed.swap(true, Ordering::SeqCst) {
            self.cancel.cancel();
        }
    }

    pub(crate) fn frame_done(&self) {
        let prev = self.pending.fetch_sub(1, Ordering::SeqCst);
        if prev <= 1 {
            self.drained.notify_waiters();
        }
    }

    pub(crate) async fn send_high(&self, frame: Value) -> bool {
        if self.is_closed() {
            return false;
        }
        let Some(line) = serialize_server_frame(frame) else {
            return false;
        };
        let bytes = line.len();
        if bytes > OUT_HIGH_BUDGET_BYTES {
            dipi_client::debug_log::log_event(
                "serve",
                "out_frame_too_large",
                json!({"bytes": bytes, "limit": OUT_HIGH_BUDGET_BYTES}),
            );
            self.close();
            return false;
        }
        let permit = match tokio::time::timeout(
            OUT_SEND_TIMEOUT,
            self.high_budget.clone().acquire_many_owned(bytes as u32),
        )
        .await
        {
            Ok(Ok(permit)) => permit,
            _ => {
                dipi_client::debug_log::log_event(
                    "serve",
                    "slow_client_disconnect",
                    json!({"bytes": bytes, "reason": "response queue full"}),
                );
                self.close();
                return false;
            }
        };
        self.pending.fetch_add(1, Ordering::SeqCst);
        let frame = OutFrame {
            line,
            _permit: permit,
        };
        match tokio::time::timeout(OUT_SEND_TIMEOUT, self.high_tx.send(frame)).await {
            Ok(Ok(())) => true,
            _ => {
                self.frame_done();
                dipi_client::debug_log::log_event(
                    "serve",
                    "slow_client_disconnect",
                    json!({"reason": "writer stuck"}),
                );
                self.close();
                false
            }
        }
    }

    pub(crate) fn try_send_bulk(&self, frame: Value) -> bool {
        if self.is_closed() {
            return false;
        }
        let Some(line) = serialize_bulk_frame(frame) else {
            return false;
        };
        let bytes = line.len();
        if bytes > OUT_BULK_BUDGET_BYTES {
            return false;
        }
        let Ok(permit) = self
            .bulk_budget
            .clone()
            .try_acquire_many_owned(bytes as u32)
        else {
            return false;
        };
        self.pending.fetch_add(1, Ordering::SeqCst);
        let frame = OutFrame {
            line,
            _permit: permit,
        };
        if self.bulk_tx.try_send(frame).is_ok() {
            true
        } else {
            self.frame_done();
            false
        }
    }

    pub(crate) async fn wait_drained(&self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        loop {
            if self.pending.load(Ordering::SeqCst) == 0 {
                return;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return;
            }
            let notified = self.drained.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.pending.load(Ordering::SeqCst) == 0 {
                return;
            }
            if tokio::time::timeout(remaining, notified).await.is_err() {
                return;
            }
        }
    }
}

impl ViewSink for OutQueue {
    fn try_send_bulk(&self, frame: Value) -> bool {
        OutQueue::try_send_bulk(self, frame)
    }
    fn is_closed(&self) -> bool {
        OutQueue::is_closed(self)
    }
}
