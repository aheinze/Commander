//! Which finished jobs Undo can still reverse, and what it did to them.
use super::*;

/// What Undo means for one finished job right now.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum UndoMark {
    #[default]
    None,
    /// The job is the next thing Undo reverses.
    Offered,
    Undoing,
    Undone,
    Redoing,
}

impl AppModel {
    /// Records a finished job's undo entry and remembers where it is.
    ///
    /// Undoing moves entries to the redo stack and back in order, so an entry
    /// keeps its position while both stacks are read as one timeline.
    pub(super) fn record_job_history(&mut self, id: JobId, entry: HistoryEntry) {
        self.record_history(entry);
        let position = self.undo_stack.len().checked_sub(1);
        if let Some(operation) = self.operations.get_mut(&id) {
            operation.recovery.history = position;
        }
    }

    /// Call before clearing the redo stack: what was undone stays undone.
    pub(super) fn settle_undone_jobs(&mut self) {
        let kept = self.undo_stack.len();
        for operation in self.operations.values_mut() {
            let state = &mut operation.recovery;
            if state.history.is_some_and(|position| position >= kept) {
                state.history = None;
                state.undo = UndoMark::Undone;
            }
        }
    }

    /// Call after the oldest entries left the undo stack.
    pub(super) fn forget_job_history(&mut self, removed: usize) {
        for operation in self.operations.values_mut() {
            let state = &mut operation.recovery;
            if let Some(position) = state.history {
                state.history = position.checked_sub(removed);
                if state.history.is_none() {
                    state.undo = UndoMark::None;
                }
            }
        }
    }

    pub(super) fn sync_undo_marks(&mut self) {
        let kept = self.undo_stack.len();
        let busy = self.history_busy;
        let idle = !busy && self.active_operations == 0;
        for operation in self.operations.values_mut() {
            let state = &mut operation.recovery;
            let Some(position) = state.history else {
                continue;
            };
            state.undo = if position < kept {
                if idle && position + 1 == kept {
                    UndoMark::Offered
                } else {
                    UndoMark::None
                }
            } else if busy && position == kept {
                // The entry is in neither stack while it is being replayed.
                match state.undo {
                    UndoMark::Undone | UndoMark::Redoing => UndoMark::Redoing,
                    _ => UndoMark::Undoing,
                }
            } else {
                UndoMark::Undone
            };
        }
    }

    pub(super) fn undo_operation(&mut self, id: JobId, sender: &ComponentSender<Self>) {
        // The button can be clicked just before a newer action replaces it.
        if self
            .operations
            .get(&id)
            .is_some_and(|operation| operation.recovery.undo == UndoMark::Offered)
        {
            self.start_history(HistoryDirection::Undo, Access::User, sender);
        }
    }

    /// Confirms an action that has no job card, with a button to take it back.
    pub(super) fn offer_undo(&mut self, message: &str, sender: &ComponentSender<Self>) {
        let input = sender.input_sender().clone();
        self.undo_notice = notifications::action(
            notifications::Kind::Success,
            message,
            tr("Undo"),
            move || {
                let _ = input.send(AppMsg::ExecuteCommand(CommandId::Undo));
            },
        );
    }

    /// The offer reverses the latest action only, so it goes with the next one.
    pub(super) fn withdraw_undo_offer(&mut self) {
        if let Some(notice) = self.undo_notice.take() {
            notice.dismiss();
        }
    }
}
