use super::*;

impl AgentSession {
    pub fn set_max_pending_prompts(&self, limit: usize) {
        self.max_pending_prompts
            .store(limit.max(1), Ordering::SeqCst);
    }

    pub fn max_pending_prompts(&self) -> usize {
        self.max_pending_prompts.load(Ordering::SeqCst)
    }

    pub(crate) fn queue_full_error(&self) -> String {
        format!(
            "queue_full: pending limit reached (max {})",
            self.max_pending_prompts()
        )
    }

    pub async fn try_push_steering(&self, prompt: QueuedPrompt) -> Result<(), String> {
        let _dispatch = self.dispatch_lock.lock().await;
        if !self.is_streaming() {
            return Err("not_streaming".into());
        }
        self.try_push_steering_locked(prompt).await
    }

    pub(crate) async fn try_push_steering_locked(
        &self,
        prompt: QueuedPrompt,
    ) -> Result<(), String> {
        let mut steering = self.steering.lock().await;
        let follow_up = self.follow_up.lock().await;
        if steering.len() + follow_up.len() >= self.max_pending_prompts() {
            return Err("queue_full".into());
        }
        steering.push_back(prompt);
        drop(follow_up);
        drop(steering);
        self.emit_queue_update().await;
        Ok(())
    }

    pub async fn try_push_follow_up(&self, prompt: QueuedPrompt) -> Result<(), String> {
        let _dispatch = self.dispatch_lock.lock().await;
        if !self.is_streaming() {
            return Err("not_streaming".into());
        }
        self.try_push_follow_up_locked(prompt).await
    }

    pub(crate) async fn try_push_follow_up_locked(
        &self,
        prompt: QueuedPrompt,
    ) -> Result<(), String> {
        let steering = self.steering.lock().await;
        let mut follow_up = self.follow_up.lock().await;
        if steering.len() + follow_up.len() >= self.max_pending_prompts() {
            return Err("queue_full".into());
        }
        follow_up.push_back(prompt);
        drop(follow_up);
        drop(steering);
        self.emit_queue_update().await;
        Ok(())
    }

    pub async fn push_steering(&self, prompt: QueuedPrompt) {
        self.steering.lock().await.push_back(prompt);
        self.emit_queue_update().await;
    }

    pub async fn push_follow_up(&self, prompt: QueuedPrompt) {
        self.follow_up.lock().await.push_back(prompt);
        self.emit_queue_update().await;
    }

    pub(crate) async fn emit_queue_update(&self) {
        let steering_items = self
            .steering
            .lock()
            .await
            .iter()
            .map(|p| p.info())
            .collect();
        let follow_up_items = self
            .follow_up
            .lock()
            .await
            .iter()
            .map(|p| p.info())
            .collect();
        self.emit(SessionEvent::QueueUpdate {
            steering_items,
            follow_up_items,
        });
    }

    pub async fn clear_queue(&self) -> (Vec<String>, Vec<String>) {
        let steering: Vec<String> = self
            .steering
            .lock()
            .await
            .drain(..)
            .map(|p| p.text)
            .collect();
        let follow_up: Vec<String> = self
            .follow_up
            .lock()
            .await
            .drain(..)
            .map(|p| p.text)
            .collect();
        self.emit_queue_update().await;
        (steering, follow_up)
    }

    pub async fn clear_queue_items(&self, kind: &str) -> Vec<(String, PendingPromptInfo)> {
        let mut out = Vec::new();
        if kind == "all" || kind == "steer" {
            out.extend(
                self.steering
                    .lock()
                    .await
                    .drain(..)
                    .map(|p| ("steer".to_string(), p.info())),
            );
        }
        if kind == "all" || kind == "follow_up" || kind == "queue" || kind == "followUp" {
            out.extend(
                self.follow_up
                    .lock()
                    .await
                    .drain(..)
                    .map(|p| ("follow_up".to_string(), p.info())),
            );
        }
        if !out.is_empty() {
            self.emit_queue_update().await;
        }
        out
    }

    pub async fn cancel_queued_by_id(&self, steering: bool, id: &str) -> Option<PendingPromptInfo> {
        let queue = if steering {
            &self.steering
        } else {
            &self.follow_up
        };
        let removed = {
            let mut lock = queue.lock().await;
            let pos = lock.iter().position(|prompt| prompt.id == id)?;
            lock.remove(pos).map(|prompt| prompt.info())
        };
        if removed.is_some() {
            self.emit_queue_update().await;
        }
        removed
    }

    pub async fn pending_count(&self) -> usize {
        self.steering.lock().await.len() + self.follow_up.lock().await.len()
    }

    pub async fn queue_counts(&self) -> (usize, usize) {
        let steering = self.steering.lock().await.len();
        let follow_up = self.follow_up.lock().await.len();
        (steering, follow_up)
    }

    /// Remove the first queued prompt matching `text` from the steering or
    /// follow-up queue, emitting a fresh QueueUpdate when something changed.
    pub async fn cancel_queued(&self, steering: bool, text: &str) -> Option<String> {
        let queue = if steering {
            &self.steering
        } else {
            &self.follow_up
        };
        let removed = {
            let mut lock = queue.lock().await;
            let pos = lock.iter().position(|prompt| prompt.text == text)?;
            lock.remove(pos).map(|prompt| prompt.text)
        };
        if removed.is_some() {
            self.emit_queue_update().await;
        }
        removed
    }

    pub(crate) async fn requeue_prompts(&self, prompts: Vec<QueuedPrompt>) {
        if prompts.is_empty() {
            return;
        }
        let mut follow_up = self.follow_up.lock().await;
        for prompt in prompts.into_iter().rev() {
            follow_up.push_front(prompt);
        }
        drop(follow_up);
        self.emit_queue_update().await;
    }

    pub(crate) async fn drain_continuation_queue(&self) -> Vec<QueuedPrompt> {
        let steering = self.drain_queue(true).await;
        if !steering.is_empty() {
            return steering;
        }
        self.drain_queue(false).await
    }

    pub(crate) async fn drain_queue(&self, steering: bool) -> Vec<QueuedPrompt> {
        let mode = if steering {
            self.steering_mode.lock().unwrap().clone()
        } else {
            self.follow_up_mode.lock().unwrap().clone()
        };
        let queue = if steering {
            &self.steering
        } else {
            &self.follow_up
        };
        let mut lock = queue.lock().await;
        let mut out = Vec::new();
        if mode == "all" {
            while let Some(p) = lock.pop_front() {
                out.push(p);
            }
        } else if let Some(p) = lock.pop_front() {
            out.push(p);
        }
        drop(lock);
        if !out.is_empty() {
            self.emit_queue_update().await;
        }
        out
    }

    pub async fn has_inbox_marker(&self, inbox_id: &str) -> bool {
        let marker = format!("[dipi inbox {inbox_id}]");
        let session = self.session.lock().await;
        session
            .build_session_context(None)
            .messages
            .iter()
            .rev()
            .take(200)
            .any(|m| match m {
                AgentMessage::User(u) => u.content.text().contains(&marker),
                _ => false,
            })
    }
}
