use super::*;

pub async fn run_json_mode(session: Arc<AgentSession>, plan: PromptPlan) -> i32 {
    let header = {
        let session_guard = session.session.lock().await;
        session_guard.header.to_value()
    };
    if let Err(e) = write_json_line(&header) {
        eprintln!("Failed to write session header: {e}");
        return 1;
    }
    let write_failed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let write_failed_events = write_failed.clone();
    session.set_events(EventBus::callback(Arc::new(move |event: SessionEvent| {
        if write_json_line(&event.to_json()).is_err() {
            write_failed_events.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    })));
    let mut last_result: Option<dipi_core::agent::PromptRunResult> = None;
    if let Some(initial) = plan.initial_message {
        last_result = Some(session.prompt(initial, plan.initial_images).await);
    }
    for message in plan.additional_messages {
        last_result = Some(session.prompt(message, Vec::new()).await);
    }
    if write_failed.load(std::sync::atomic::Ordering::SeqCst) {
        eprintln!("Failed to write JSON event output");
        return 1;
    }
    json_mode_exit_code(last_result.as_ref())
}

fn json_mode_exit_code(result: Option<&dipi_core::agent::PromptRunResult>) -> i32 {
    let Some(result) = result else {
        return 0;
    };
    if result.aborted
        || result.error.is_some()
        || result.last_assistant.as_ref().is_some_and(|assistant| {
            matches!(
                assistant.stop_reason,
                StopReason::Error | StopReason::Aborted
            )
        })
    {
        1
    } else {
        0
    }
}
