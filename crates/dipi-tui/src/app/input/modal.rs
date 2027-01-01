use super::*;

impl TuiApp {
    pub(crate) fn handle_delete_confirm_key(&mut self, key: Key) {
        let mut cancel = false;
        let mut confirm = false;
        if let Some(modal) = self.delete_confirm_modal.as_mut() {
            match key {
                Key::Left | Key::Right | Key::Up | Key::Down | Key::Tab | Key::ShiftTab => {
                    modal.selected = usize::from(modal.selected == 0);
                }
                Key::Enter => {
                    if modal.selected == 1 {
                        confirm = true;
                    } else {
                        cancel = true;
                    }
                }
                Key::Esc | Key::CtrlC => cancel = true,
                Key::Char('y' | 'Y') => confirm = true,
                Key::Char('n' | 'N') => cancel = true,
                _ => {}
            }
        }
        if confirm {
            self.confirm_delete_confirmation();
        } else if cancel {
            self.cancel_delete_confirmation();
        }
    }

    pub(crate) fn handle_question_key(&mut self, key: Key) {
        if self.pending_question_answer.is_some() {
            return;
        }
        let mut submit: Option<(Option<String>, bool)> = None;
        if let Some(modal) = self.question_modal.as_mut() {
            let custom_index = modal.options.len();
            match key {
                Key::Up => {
                    modal.selected = modal.selected.saturating_sub(1);
                    if modal.selected < custom_index {
                        modal.input_mode = false;
                    }
                }
                Key::Down => {
                    modal.selected = (modal.selected + 1).min(custom_index);
                    if modal.selected < custom_index {
                        modal.input_mode = false;
                    }
                }
                Key::Enter => {
                    if modal.input_mode {
                        let answer = modal.input.trim();
                        if !answer.is_empty() {
                            submit = Some((Some(answer.to_string()), false));
                        }
                    } else if modal.selected < modal.options.len() {
                        submit = Some((Some(modal.options[modal.selected].clone()), false));
                    } else {
                        modal.input_mode = true;
                    }
                }
                Key::Esc => {
                    if modal.input_mode {
                        modal.input_mode = false;
                        modal.input.clear();
                    } else {
                        submit = Some((None, true));
                    }
                }
                Key::CtrlC => {
                    submit = Some((None, true));
                }
                Key::Backspace => {
                    if modal.input_mode {
                        modal.input.pop();
                    }
                }
                Key::Char(c) => {
                    modal.selected = custom_index;
                    modal.input_mode = true;
                    modal.input.push(c);
                }
                Key::Paste(text) if !text.is_empty() => {
                    modal.selected = custom_index;
                    modal.input_mode = true;
                    modal.input.push_str(&text);
                }
                _ => {}
            }
        }
        if let Some((answer, cancelled)) = submit {
            self.queue_question_answer(answer, cancelled);
        }
    }

    pub(crate) fn cancel_pending_prompt(&mut self, index: usize) {
        let Some(prompt) = self.pending_prompts.get(index).cloned() else {
            return;
        };
        let backend = self.backend.clone();
        let session_id = self.current_session_id.clone();
        let args = json!({
            "sessionId": session_id,
            "action": "cancel",
            "kind": if prompt.kind.rpc_kind() == "steer" { "steer" } else { "follow_up" },
            "queueId": prompt.id,
        });
        tokio::spawn(async move {
            let _ = backend.request("session_queue", args).await;
        });
    }
}
