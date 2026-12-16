//! The thread that owns the VirusTotal client and the stored API key.
//!
//! Lookups hold the client through a whole HTTPS request, and saving or removing the key
//! touches DPAPI and the profile folder, so none of it may happen on the UI thread. The UI
//! sends [`Command`]s; the worker runs them in order and answers with [`Reply`]s, each
//! tagged with the key revision it was asked under. The UI raises its revision whenever the
//! key changes and drops answers of older revisions, so a lookup that was in flight with the
//! old key never shows up under the new one.

use crate::{
    details_model::vt_error_text,
    strings::{Key, Language},
};
use rtm_core::{
    model::ProcessKey,
    security::{VtClient, VtReport, load_api_key, save_api_key},
};
use std::{
    io,
    path::PathBuf,
    sync::mpsc::{self, Receiver, Sender},
    thread,
};

pub(crate) enum Command {
    Lookup {
        key: ProcessKey,
        digest: [u8; 32],
        language: Language,
        revision: u64,
    },
    Save {
        key: String,
        revision: u64,
    },
    Remove {
        revision: u64,
    },
}

pub(crate) enum Reply {
    Lookup {
        key: ProcessKey,
        revision: u64,
        result: Result<VtReport, String>,
    },
    Saved {
        revision: u64,
        result: io::Result<()>,
    },
    Removed {
        revision: u64,
        result: io::Result<()>,
    },
}

/// Whether an answer tagged `answered` still belongs to the key in use.
pub(crate) fn is_current(answered: u64, current: u64) -> bool {
    answered == current
}

/// Removing a key that is not there is fine; any other error means it may still be stored.
fn removal_outcome(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// One lookup on the client that keeps the rate limit and the cache. The client is created
/// from the stored key on first use.
pub(crate) fn lookup(
    client: &mut Option<VtClient>,
    load_key: impl FnOnce() -> io::Result<String>,
    digest: &[u8; 32],
    language: Language,
) -> Result<VtReport, String> {
    if client.is_none() {
        let key = load_key().map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                language.get(Key::VtNeedsKey).to_owned()
            } else {
                language
                    .get(Key::VtFailed)
                    .replace("{error}", &error.to_string())
            }
        })?;
        *client = Some(VtClient::new(&key));
    }
    let Some(client) = client.as_mut() else {
        return Err(language.get(Key::VtNeedsKey).to_owned());
    };
    client
        .lookup(digest)
        .map_err(|error| vt_error_text(&error, language))
}

fn run(path: Option<PathBuf>, commands: &Receiver<Command>, reply: &impl Fn(Reply)) {
    let missing = || io::Error::new(io::ErrorKind::NotFound, "APPDATA is missing");
    let mut client: Option<VtClient> = None;
    while let Ok(command) = commands.recv() {
        match command {
            Command::Lookup {
                key,
                digest,
                language,
                revision,
            } => {
                let result = lookup(
                    &mut client,
                    || load_api_key(path.as_deref().ok_or_else(missing)?),
                    &digest,
                    language,
                );
                reply(Reply::Lookup {
                    key,
                    revision,
                    result,
                });
            }
            Command::Save { key, revision } => {
                let result = path
                    .as_deref()
                    .ok_or_else(missing)
                    .and_then(|path| save_api_key(&key, path));
                if result.is_ok() {
                    client = None;
                }
                reply(Reply::Saved { revision, result });
            }
            Command::Remove { revision } => {
                let result = match path.as_deref() {
                    Some(path) => removal_outcome(std::fs::remove_file(path)),
                    None => Ok(()),
                };
                // Only a removed key invalidates the client: after a failed removal the
                // file may still be read by the next lookup.
                if result.is_ok() {
                    client = None;
                }
                reply(Reply::Removed { revision, result });
            }
        }
    }
}

/// Starts the worker. `reply` runs on the worker thread (it should post to the window).
pub(crate) fn spawn(
    path: Option<PathBuf>,
    reply: impl Fn(Reply) + Send + 'static,
) -> Option<Sender<Command>> {
    let (sender, commands) = mpsc::channel();
    thread::Builder::new()
        .name("rtm-virustotal".into())
        .spawn(move || run(path, &commands, &reply))
        .ok()
        .map(|_| sender)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtm_core::security::virustotal::Transport;

    struct Canned;

    impl Transport for Canned {
        fn get(&self, _host: &str, _path: &str, _api_key: &str) -> io::Result<(u16, Vec<u8>)> {
            Ok((404, b"{}".to_vec()))
        }
    }

    #[test]
    fn answers_of_an_older_key_revision_are_dropped() {
        assert!(is_current(3, 3));
        assert!(!is_current(2, 3));
    }

    #[test]
    fn removing_a_missing_key_succeeds_and_other_errors_are_reported() {
        assert!(removal_outcome(Ok(())).is_ok());
        assert!(removal_outcome(Err(io::ErrorKind::NotFound.into())).is_ok());
        let denied = removal_outcome(Err(io::ErrorKind::PermissionDenied.into()));
        assert_eq!(denied.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn a_lookup_without_a_stored_key_asks_for_one_and_does_not_keep_a_client() {
        let mut client = None;
        let error = lookup(
            &mut client,
            || Err(io::ErrorKind::NotFound.into()),
            &[1; 32],
            Language::English,
        )
        .unwrap_err();
        assert!(error.contains("API key"), "{error}");
        assert!(client.is_none());
    }

    #[test]
    fn the_key_is_loaded_once_and_the_client_reused() {
        let mut client = Some(VtClient::with_transport("k", Box::new(Canned)));
        let report = lookup(
            &mut client,
            || panic!("the key must not be read again"),
            &[2; 32],
            Language::English,
        );
        assert!(report.is_ok());
    }
}
