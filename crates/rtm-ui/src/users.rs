//! The owner of every process (the User column and the search by user), and the text of
//! the session entries in the ⋯ menu.
//!
//! Windows reports the owner by PID only. A PID can be reused, so the answer is joined
//! to the snapshot it was requested against (which gives the full [`ProcessKey`]) and
//! checked again against the newest snapshot before it is shown: a process that is not
//! the same one (different creation time) gets no user.

use crate::strings::{Key, Language};
use rtm_core::{
    model::{ProcessKey, Snapshot},
    sessions::{SessionInfo, SessionState},
};
use std::{collections::HashMap, sync::Arc};

/// The user of every process whose owner is known.
pub type UserMap = HashMap<ProcessKey, Arc<str>>;

/// Joins the raw WTS answer (pid → (session, user)) to the processes of `snapshot`.
pub(crate) fn join(snapshot: &Snapshot, raw: &HashMap<u32, (u32, Arc<str>)>) -> UserMap {
    snapshot
        .processes
        .iter()
        .filter_map(|process| {
            raw.get(&process.key.pid)
                .map(|(_, user)| (process.key, Arc::clone(user)))
        })
        .collect()
}

/// Drops the entries whose process is not alive in `snapshot` with the same identity.
pub(crate) fn retain_live(users: &mut UserMap, snapshot: &Snapshot) {
    users.retain(|key, _| {
        snapshot
            .process(key.pid)
            .is_some_and(|process| process.key == *key)
    });
}

/// `Session` words for the menu.
fn state_key(state: SessionState) -> Key {
    match state {
        SessionState::Active => Key::SessionActive,
        SessionState::Disconnected => Key::SessionDisconnected,
        _ => Key::SessionOtherState,
    }
}

/// Whether the entry belongs in the menu: sessions nobody is logged on to (the services
/// session, the listener) have nothing to disconnect or log off.
pub(crate) fn listed(session: &SessionInfo) -> bool {
    session.user.is_some()
}

/// `DOMAIN\user · Console · active (this session)`.
pub(crate) fn session_label(session: &SessionInfo, language: Language) -> String {
    let mut text = format!(
        "{} · {} · {}",
        session.user.as_deref().unwrap_or(""),
        session.station,
        language.get(state_key(session.state)),
    );
    if session.is_current {
        text.push_str(&format!(" ({})", language.get(Key::SessionThis)));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view_model::tests as fixtures;

    fn snapshot(processes: &[(u32, u64)]) -> Snapshot {
        fixtures::snapshot(
            processes
                .iter()
                .map(|&(pid, create_time)| {
                    let mut process = fixtures::process(pid, "p.exe");
                    process.key = ProcessKey { pid, create_time };
                    process
                })
                .collect(),
        )
    }

    fn raw(entries: &[(u32, &str)]) -> HashMap<u32, (u32, Arc<str>)> {
        entries
            .iter()
            .map(|&(pid, user)| (pid, (1, Arc::from(user))))
            .collect()
    }

    #[test]
    fn join_keeps_only_processes_of_the_snapshot() {
        let snapshot = snapshot(&[(10, 100), (20, 200)]);
        let users = join(&snapshot, &raw(&[(10, "PC\\ann"), (30, "PC\\bob")]));
        assert_eq!(users.len(), 1);
        assert_eq!(
            users
                .get(&ProcessKey {
                    pid: 10,
                    create_time: 100
                })
                .map(|u| &**u),
            Some("PC\\ann")
        );
    }

    #[test]
    fn a_reused_pid_loses_the_old_owner() {
        let before = snapshot(&[(10, 100), (20, 200)]);
        let mut users = join(&before, &raw(&[(10, "PC\\ann"), (20, "PC\\bob")]));
        // PID 10 exited and a new process took the number.
        let after = snapshot(&[(10, 999), (20, 200)]);
        retain_live(&mut users, &after);
        assert_eq!(users.len(), 1);
        assert!(users.contains_key(&ProcessKey {
            pid: 20,
            create_time: 200
        }));
        assert!(!users.contains_key(&ProcessKey {
            pid: 10,
            create_time: 999
        }));
    }

    #[test]
    fn session_labels_mark_the_current_one() {
        let session = SessionInfo {
            id: 1,
            user: Some("PC\\ann".into()),
            station: "Console".into(),
            state: SessionState::Active,
            is_current: true,
            logon_time: None,
        };
        assert_eq!(
            session_label(&session, Language::English),
            "PC\\ann · Console · active (this session)"
        );
        let other = SessionInfo {
            state: SessionState::Disconnected,
            is_current: false,
            ..session.clone()
        };
        assert_eq!(
            session_label(&other, Language::English),
            "PC\\ann · Console · disconnected"
        );
        assert!(listed(&session));
        assert!(!listed(&SessionInfo {
            user: None,
            ..session
        }));
    }
}
