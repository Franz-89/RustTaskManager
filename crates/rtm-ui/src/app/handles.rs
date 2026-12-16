//! App side of the handle search of the Diagnosis tab: the text field next to *Browse…*,
//! the worker with its progress and cancel flag, and closing a found handle.
//!
//! A search runs through the same slot and window message as the "Who uses…" queries
//! ([`crate::who`]); while it runs the same message arrives with an empty slot to redraw the
//! progress. Closing a handle asks first (the dialog runs outside the application borrow),
//! then closes on a worker and reports a failure the same way as a process action.

use super::App;
use crate::{
    actions_ui::Ui,
    strings::{Key, Language},
    who::{self, WhoState},
    window::{self, SearchEdit},
};
use rtm_core::{
    actions,
    handles::{HandleProgress, HandleTarget},
    model::ProcessKey,
};
use std::{
    io,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};
use windows_core::Result;
use windows_sys::Win32::Foundation::HWND;

/// The answer of a close worker: which handle, and whether it worked.
type CloseSlot = Arc<Mutex<Option<(ProcessKey, u64, io::Result<()>)>>>;

pub(super) struct HandleHost {
    /// The text field in the "Who uses…" bar: a file path, or text to find in handle names.
    pub(super) edit: SearchEdit,
    progress: Arc<HandleProgress>,
    cancel: Arc<AtomicBool>,
    closed: CloseSlot,
}

impl HandleHost {
    pub(super) fn new(hwnd: HWND, language: Language) -> Result<Self> {
        Ok(Self {
            edit: SearchEdit::free_text(hwnd, language.get(Key::HandlesFieldCue))?,
            progress: Arc::default(),
            cancel: Arc::default(),
            closed: Arc::default(),
        })
    }

    /// Stops the running search, if any; its late answer is dropped by the id check.
    pub(super) fn cancel_running(&self) {
        self.cancel.store(true, Ordering::Release);
    }
}

/// What the text field holds: a file or folder that exists, or text to look for.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FieldInput {
    Empty,
    Path(PathBuf),
    Text(String),
}

/// The text of the field without surrounding blanks and quotes; `None` when it is empty.
pub(crate) fn field_text(raw: &str) -> Option<String> {
    let text = raw.trim();
    let unquoted = text
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap_or(text)
        .trim();
    (!unquoted.is_empty()).then(|| unquoted.to_owned())
}

/// Reads the field: quotes around a pasted path are dropped, and a text that names an
/// existing file or folder is a path. `exists` may block (a network path), so this runs on
/// a worker thread, never on the UI thread.
pub(crate) fn classify_field(raw: &str, exists: impl Fn(&std::path::Path) -> bool) -> FieldInput {
    let Some(unquoted) = field_text(raw) else {
        return FieldInput::Empty;
    };
    let path = PathBuf::from(&unquoted);
    if path.is_absolute() && exists(&path) {
        FieldInput::Path(path)
    } else {
        FieldInput::Text(unquoted)
    }
}

impl App {
    pub fn who_field_has_focus(&self) -> bool {
        !self.compact_mode
            && self.tab == crate::commands::Tab::Diagnosis
            && self.handles.edit.has_focus()
    }

    /// *Find handles*, or Enter in the field.
    pub(super) fn find_handles_field(&mut self) {
        let raw = self.handles.edit.text();
        let Some(text) = field_text(&raw) else {
            self.stop_handle_search();
            self.who_id += 1;
            self.diagnosis.set_who(Some(WhoState::Message {
                target: String::new(),
                message: Key::HandlesFieldCue,
            }));
            self.request_paint();
            self.sync_uia(false);
            return;
        };
        self.start_field_search(raw, &text);
    }

    /// Starts the worker that classifies the field text and runs the matching query.
    fn start_field_search(&mut self, raw: String, text: &str) {
        self.stop_handle_search();
        self.who_id += 1;
        self.who_target = format!("\"{text}\"");
        self.handles.progress = Arc::default();
        self.handles.cancel = Arc::default();
        self.diagnosis.set_who(Some(WhoState::Scanning {
            target: self.who_target.clone(),
            scanned: 0,
            total: 0,
        }));
        who::spawn_field(
            raw,
            self.who_id,
            self.hwnd as isize,
            Arc::clone(&self.who_slot),
            Arc::clone(&self.handles.progress),
            Arc::clone(&self.handles.cancel),
        );
        self.request_paint();
        self.sync_uia(false);
    }

    /// Stops a running handle search (a new query, *Cancel*, or leaving the results).
    pub(super) fn stop_handle_search(&mut self) {
        self.handles.cancel_running();
    }

    /// A progress tick of the running search: redraw with the current counts.
    pub(super) fn on_handle_progress(&mut self) {
        if !self.diagnosis.is_scanning() {
            return;
        }
        self.diagnosis.set_who(Some(WhoState::Scanning {
            target: self.who_target.clone(),
            scanned: self.handles.progress.scanned(),
            total: self.handles.progress.total(),
        }));
        self.request_paint();
    }

    /// Shows a file the user dropped or browsed in the text field.
    pub(super) fn show_path_in_field(&self, paths: &[PathBuf]) {
        if let [only] = paths {
            self.handles.edit.set_text(&only.to_string_lossy());
        }
    }

    /// Starts closing a handle the user confirmed.
    pub fn start_close_handle(&mut self, key: ProcessKey, target: HandleTarget) {
        let handle = target.handle;
        let slot = Arc::clone(&self.handles.closed);
        let hwnd = self.hwnd as isize;
        let spawned = thread::Builder::new()
            .name("rtm-close-handle".into())
            .spawn(move || {
                let result = rtm_core::handles::close_remote_handle(key, target);
                if let Ok(mut guard) = slot.lock() {
                    *guard = Some((key, handle, result));
                }
                window::post_handle_closed(hwnd);
            });
        if spawned.is_err() {
            eprintln!("could not start the close-handle thread");
        }
    }

    /// A close worker finished. On success the row goes away; a failure is returned so the
    /// window procedure can report it once the application is no longer borrowed.
    pub fn on_handle_closed(&mut self) -> Option<(Language, io::Error)> {
        let (key, handle, result) = self.handles.closed.lock().ok()?.take()?;
        match result {
            Ok(()) => {
                self.diagnosis.remove_handle_row(key, handle);
                self.request_paint();
                self.sync_uia(false);
                None
            }
            Err(error) => Some((self.language, error)),
        }
    }
}

/// The confirmation before a handle is closed.
pub(crate) fn confirm_close(ui: &Ui) -> bool {
    let language = ui.language;
    ui.dialog(
        language.get(Key::HandlesCloseHeading),
        language.get(Key::HandlesCloseBody),
        Some(Key::HandlesCloseAction),
        None,
        true,
    )
    .0
}

/// Tells the user why a handle could not be closed; access denied offers to restart as
/// administrator, protected processes say so.
pub(crate) fn report_close_failure(hwnd: HWND, language: Language, error: &io::Error) {
    let ui = Ui { hwnd, language };
    let inner = error.get_ref();
    let body = if inner.is_some_and(|inner| inner.is::<actions::OwnProcess>()) {
        language.get(Key::OwnProcess).to_owned()
    } else if inner.is_some_and(|inner| inner.is::<actions::CriticalProcess>()) {
        language.get(Key::ProtectedProcess).to_owned()
    } else if error.kind() == io::ErrorKind::PermissionDenied {
        ui.offer_elevation();
        return;
    } else {
        error.to_string()
    };
    ui.dialog(language.get(Key::ActionFailed), &body, None, None, true);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn the_field_text_drops_quotes_and_blanks() {
        assert_eq!(field_text("  \"a b\"  ").as_deref(), Some("a b"));
        assert_eq!(field_text("x").as_deref(), Some("x"));
        assert_eq!(field_text(" \"\" "), None);
        assert_eq!(field_text(""), None);
    }

    #[test]
    fn the_field_distinguishes_paths_from_text() {
        let exists = |path: &Path| path.ends_with("real.txt");
        assert_eq!(classify_field("   ", exists), FieldInput::Empty);
        assert_eq!(classify_field("\"\"", exists), FieldInput::Empty);
        assert_eq!(
            classify_field(r#" "C:\data\real.txt" "#, exists),
            FieldInput::Path(PathBuf::from(r"C:\data\real.txt"))
        );
        assert_eq!(
            classify_field(r"C:\data\missing.txt", exists),
            FieldInput::Text(r"C:\data\missing.txt".into())
        );
        assert_eq!(
            classify_field("report.xlsx", exists),
            FieldInput::Text("report.xlsx".into())
        );
        assert_eq!(
            classify_field("real.txt", exists),
            FieldInput::Text("real.txt".into()),
            "a relative name is text, not a path"
        );
    }
}
