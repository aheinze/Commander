//! Review saved transfer roots before claiming their journal and starting a new job.
use super::*;
use dualpane_engine::recovery::{RecoveryClaim, RecoveryPlan};
use std::path::PathBuf;

#[derive(Default)]
pub(in crate::app) struct State {
    serial: u64,
    pending: Option<(u64, PaneId, PathBuf)>,
    prepared: Option<Arc<RecoveryPlan>>,
}

impl AppModel {
    pub(in crate::app) fn prepare_recovery_retry(
        &mut self,
        path: PathBuf,
        sender: &ComponentSender<Self>,
    ) {
        if self.recovery_retry.pending.is_some() {
            return;
        }
        if !self
            .recovery_records
            .iter()
            .any(|record| record.path == path)
        {
            return;
        }
        if self.history_busy {
            notifications::error(tr("Wait for undo or redo to finish before retrying files"));
            return;
        }
        self.recovery_retry.serial += 1;
        let id = self.recovery_retry.serial;
        self.recovery_retry.pending = Some((id, self.active_pane, path.clone()));
        let input = sender.input_sender().clone();
        match thread::Builder::new()
            .name("commander-review-retry".into())
            .spawn(move || {
                let result = RecoveryPlan::load(&path)
                    .map(Arc::new)
                    .map_err(|e| e.to_string());
                let _ = input.send(AppMsg::RecoveryRetryPrepared { id, result });
            }) {
            Ok(worker) => self.aux_workers.push(worker),
            Err(error) => {
                self.recovery_retry.pending = None;
                notifications::error(&tr!("Could not prepare retry: {error}", error));
            }
        }
    }

    pub(in crate::app) fn on_recovery_retry_prepared(
        &mut self,
        id: u64,
        result: Result<Arc<RecoveryPlan>, String>,
        sender: &ComponentSender<Self>,
    ) {
        if !self
            .recovery_retry
            .pending
            .as_ref()
            .is_some_and(|pending| pending.0 == id)
        {
            return;
        }
        let plan = match result {
            Ok(plan) => plan,
            Err(error) => {
                self.recovery_retry.pending = None;
                notifications::error(&tr!("Could not prepare retry: {error}", error));
                return;
            }
        };
        let record = plan.record();
        let summary = format!(
            "{} {} {}",
            tr_n!(
                count = record.sources.len(),
                "{action} {count} source.",
                "{action} {count} sources.",
                action = job_kind_label(record.kind)
            ),
            tr_n!(
                count = record.transfers.len(),
                "{count} verified completed item will be reused.",
                "{count} verified completed items will be reused."
            ),
            tr("Connect any required remote locations before continuing.")
        );
        let dialog = AlertSheet::new(Some(tr("Retry remaining items?")), Some(&summary));
        let extra = gtk::Box::new(gtk::Orientation::Vertical, 8);
        let dest_card = gtk::Box::new(gtk::Orientation::Vertical, 4);
        dest_card.add_css_class("dialog-card");
        let dest_eyebrow = gtk::Label::new(Some(tr("Destination")));
        dest_eyebrow.set_xalign(0.0);
        dest_eyebrow.add_css_class("dialog-eyebrow");
        dest_eyebrow.set_margin_top(0);
        let dest_str = record.destination.as_ref().unwrap().to_string();
        let dest_label = gtk::Label::new(Some(&dest_str));
        dest_label.set_xalign(0.0);
        dest_label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        dest_label.set_tooltip_text(Some(&dest_str));
        dest_label.add_css_class("compare-endpoint-path");
        dest_card.append(&dest_eyebrow);
        dest_card.append(&dest_label);
        extra.append(&dest_card);

        let sources: Vec<String> = record.sources.iter().map(ToString::to_string).collect();
        extra.append(&dialogs::build_item_list_card(&sources, 8));

        let note = gtk::Label::new(Some(tr(
            "Existing destinations use the usual conflict choices. Retained originals remain in Recovery.",
        )));
        note.set_xalign(0.0);
        note.set_wrap(true);
        note.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        note.add_css_class("dialog-hint");
        extra.append(&note);
        dialog.set_extra_child(Some(&extra));
        dialog.add_response("cancel", tr("Cancel"));
        dialog.add_response("retry", tr("Retry remaining items"));
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        dialog.set_response_appearance("retry", adw::ResponseAppearance::Suggested);
        let input = sender.input_sender().clone();
        dialog.connect_response(None, move |_, response| {
            let _ = input.send(AppMsg::RecoveryRetryDecision {
                id,
                confirmed: response == "retry",
            });
        });
        self.recovery_retry.prepared = Some(plan);
        dialog.present(relm4::main_application().active_window().as_ref());
    }

    pub(in crate::app) fn recovery_retry_decision(
        &mut self,
        id: u64,
        confirmed: bool,
        sender: &ComponentSender<Self>,
    ) {
        if !self
            .recovery_retry
            .pending
            .as_ref()
            .is_some_and(|pending| pending.0 == id)
        {
            return;
        }
        let Some(plan) = self.recovery_retry.prepared.take() else {
            return;
        };
        if !confirmed {
            self.recovery_retry.pending = None;
            return;
        }
        let input = sender.input_sender().clone();
        match thread::Builder::new()
            .name("commander-claim-retry".into())
            .spawn(move || {
                let result = plan.claim().map(Box::new).map_err(|e| e.to_string());
                let _ = input.send(AppMsg::RecoveryRetryClaimed { id, result });
            }) {
            Ok(worker) => self.aux_workers.push(worker),
            Err(error) => {
                self.recovery_retry.pending = None;
                notifications::error(&tr!("Could not start retry: {error}", error));
            }
        }
    }

    pub(in crate::app) fn on_recovery_retry_claimed(
        &mut self,
        id: u64,
        result: Result<Box<RecoveryClaim>, String>,
        sender: &ComponentSender<Self>,
    ) {
        if !self
            .recovery_retry
            .pending
            .as_ref()
            .is_some_and(|pending| pending.0 == id)
        {
            return;
        }
        let (_, pane, _) = self.recovery_retry.pending.take().unwrap();
        let claim = match result {
            Ok(claim) => claim,
            Err(error) => {
                notifications::error(&tr!("Could not start retry: {error}", error));
                return;
            }
        };
        if self.history_busy {
            notifications::error(tr("Wait for undo or redo to finish before retrying files"));
            return;
        }
        let record = claim.record();
        let kind = record.kind;
        let sources = record.sources.clone();
        let destination = record.destination.clone().unwrap();
        let retry = match kind {
            JobKind::Copy => OperationRetry::Copy {
                pane,
                sources,
                destination,
            },
            JobKind::Move => OperationRetry::Move {
                pane,
                sources,
                destination,
            },
            _ => return,
        };
        let options = TransferOptions {
            conflict_policy: ConflictPolicy::Ask,
            verify: true,
            durable: true,
            parallel: self.parallel_transfers,
        };
        match self.operation_engine.spawn_recovered(*claim, options) {
            Ok(handle) => {
                self.monitor_operation(pane, kind, handle, None, retry, sender);
            }
            Err(error) => notifications::error(&error),
        }
    }
}

#[cfg(test)]
mod tests;
