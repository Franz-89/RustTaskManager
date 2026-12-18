//! Dialogs of the phase 4 features. The application queues a [`Request`]; the message
//! loop runs it with no borrow of the application held (a modal dialog pumps messages)
//! and hands the [`Followup`] back.

use crate::{
    actions_ui::Ui,
    background::{self, ServiceAction},
    rules_ui,
    strings::Key,
};
use rtm_core::{
    model::ProcessKey,
    rules::{Rule, RuleSet},
    services::{ServiceError, StartType},
    sessions::SessionError,
};
use std::{path::PathBuf, sync::Arc};

pub(crate) enum Request {
    /// Confirm an action on a service that has running dependents or is part of Windows.
    ConfirmService {
        action: ServiceAction,
        name: Arc<str>,
        display: Arc<str>,
        /// Display names of the dependents that will stop, for the dialog.
        dependents: Vec<Arc<str>>,
        /// Their service names: the set the user confirms.
        confirmed: Vec<String>,
    },
    ServiceFailed(ServiceError),
    /// A restart brought the service back but not these dependents (display names).
    ServicePartial(Vec<String>),
    ConfirmSession {
        id: u32,
        user: String,
        logoff: bool,
        current: bool,
    },
    SessionFailed(SessionError),
    /// Create a rule from this running process.
    Remember {
        key: ProcessKey,
        name: Arc<str>,
        path: Option<PathBuf>,
    },
    EditRules(RuleSet),
    RuleSaveFailed(String),
    /// An action failed: the dialog's heading and the reason, already worded.
    Failed(Key, String),
}

pub(crate) enum Followup {
    None,
    Service(Arc<str>, ServiceAction, Vec<String>),
    Session { id: u32, logoff: bool },
    AddRule(Rule),
    SetRules(RuleSet),
}

/// Up to five names, one per line, then how many more.
fn name_list(ui: &Ui, names: &[Arc<str>]) -> String {
    let mut text = names
        .iter()
        .take(5)
        .map(|name| &**name)
        .collect::<Vec<_>>()
        .join("\n");
    if names.len() > 5 {
        text.push('\n');
        text.push_str(
            &ui.language
                .get(Key::AndOthers)
                .replace("{count}", &(names.len() - 5).to_string()),
        );
    }
    text
}

pub(crate) fn run(ui: &Ui, request: Request) -> Followup {
    let language = ui.language;
    match request {
        Request::ConfirmService {
            action,
            name,
            display,
            dependents,
            confirmed,
        } => {
            let (heading, body) = match action {
                ServiceAction::SetStart(StartType::Disabled) => (
                    language
                        .get(Key::SvcConfirmDisable)
                        .replace("{name}", &display),
                    language
                        .get(Key::SvcConfirmDisableBody)
                        .replace("{name}", &display),
                ),
                ServiceAction::Restart => (
                    language
                        .get(Key::SvcConfirmRestart)
                        .replace("{name}", &display),
                    name_list(ui, &dependents),
                ),
                _ => (
                    language
                        .get(Key::SvcConfirmStop)
                        .replace("{name}", &display),
                    name_list(ui, &dependents),
                ),
            };
            if ui
                .dialog(&heading, &body, Some(Key::ConfirmAction), None, true)
                .0
            {
                // Stopping with running dependents needs the dependents to stop first.
                let action = match action {
                    ServiceAction::Stop => ServiceAction::StopWithDependents,
                    other => other,
                };
                Followup::Service(name, action, confirmed)
            } else {
                Followup::None
            }
        }
        Request::ServicePartial(names) => {
            let names: Vec<Arc<str>> = names.into_iter().map(Arc::from).collect();
            let body = format!(
                "{}\n{}",
                language.get(Key::SvcNotRestarted),
                name_list(ui, &names)
            );
            ui.dialog(language.get(Key::SvcActionFailed), &body, None, None, true);
            Followup::None
        }
        Request::ServiceFailed(error) => {
            if error.is_access_denied() {
                ui.offer_elevation();
            } else {
                ui.dialog(
                    language.get(Key::SvcActionFailed),
                    &error.to_string(),
                    None,
                    None,
                    true,
                );
            }
            Followup::None
        }
        Request::ConfirmSession {
            id,
            user,
            logoff,
            current,
        } => {
            let (heading, mut body) = if logoff {
                (
                    language.get(Key::SessionConfirmLogoff),
                    language.get(Key::SessionConfirmLogoffBody).to_owned(),
                )
            } else {
                (
                    language.get(Key::SessionConfirmDisconnect),
                    language.get(Key::SessionConfirmDisconnectBody).to_owned(),
                )
            };
            if current {
                body = format!("{}\n\n{body}", language.get(Key::SessionLogoffCurrent));
            }
            if ui
                .dialog(
                    &heading.replace("{user}", &user),
                    &body,
                    Some(Key::ConfirmAction),
                    None,
                    true,
                )
                .0
            {
                Followup::Session { id, logoff }
            } else {
                Followup::None
            }
        }
        Request::SessionFailed(error) => {
            if error.is_access_denied() {
                ui.offer_elevation();
            } else {
                ui.dialog(
                    language.get(Key::SessionFailed),
                    &std::io::Error::from_raw_os_error(error.code as i32).to_string(),
                    None,
                    None,
                    true,
                );
            }
            Followup::None
        }
        Request::Remember { key, name, path } => {
            match background::rule_from_process(key, &name, path.clone()) {
                Ok(rule) => {
                    rules_ui::confirm_rule(ui, rule, path).map_or(Followup::None, Followup::AddRule)
                }
                Err(error) => {
                    if error.kind() == std::io::ErrorKind::PermissionDenied {
                        ui.offer_elevation();
                    } else {
                        ui.dialog(
                            language.get(Key::ActionFailed),
                            &error.to_string(),
                            None,
                            None,
                            true,
                        );
                    }
                    Followup::None
                }
            }
        }
        Request::EditRules(set) => match rules_ui::edit_rules(ui, &set) {
            Ok(Some(edited)) if edited != set => Followup::SetRules(edited),
            Ok(_) => Followup::None,
            Err(error) => {
                ui.dialog(
                    language.get(Key::ActionFailed),
                    &error.to_string(),
                    None,
                    None,
                    true,
                );
                Followup::None
            }
        },
        Request::RuleSaveFailed(error) => {
            ui.dialog(language.get(Key::RuleSaveFailed), &error, None, None, true);
            Followup::None
        }
        Request::Failed(title, message) => {
            ui.dialog(language.get(title), &message, None, None, true);
            Followup::None
        }
    }
}
