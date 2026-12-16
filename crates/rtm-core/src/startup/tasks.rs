//! Scheduled tasks with a logon (or boot) trigger, through Task Scheduler 2.0 COM.
//!
//! The `\Microsoft\Windows` subtree (Windows' own maintenance tasks) is skipped; everything
//! else is included. A task is listed when it has an enabled `LOGON` or `BOOT` trigger and
//! an executable action; the state is the task's own `Enabled` flag.

use super::{
    Part, SourceFailure, StartupEntry, StartupError, StartupSource, StartupState, cmdline,
    com::ComGuard, make_id, meta::MetaCache,
};
use std::sync::Arc;
use windows::{
    Win32::{
        Foundation::{E_ACCESSDENIED, VARIANT_FALSE, VARIANT_TRUE},
        System::{
            Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
            TaskScheduler::{
                IExecAction, IRegisteredTask, ITaskDefinition, ITaskFolder, ITaskService,
                TASK_ACTION_EXEC, TASK_ACTION_TYPE, TASK_RUNLEVEL_HIGHEST, TASK_RUNLEVEL_TYPE,
                TASK_TRIGGER_BOOT, TASK_TRIGGER_LOGON, TASK_TRIGGER_TYPE2, TaskScheduler,
            },
            Variant::VARIANT,
        },
    },
    core::{BSTR, Error, Interface},
};

/// `TASK_ENUM_HIDDEN`: include hidden tasks.
const ENUM_HIDDEN: i32 = 1;

fn bs(b: &BSTR) -> String {
    b.display().to_string()
}

/// Calls a COM getter that returns its string through an out-pointer.
fn out_bstr(f: impl FnOnce(*mut BSTR) -> windows::core::Result<()>) -> Option<String> {
    let mut b = BSTR::new();
    f(&mut b).ok()?;
    Some(bs(&b))
}

fn connect() -> windows::core::Result<ITaskService> {
    // SAFETY: COM is initialised by the caller; the out-pointer is managed by the wrapper.
    unsafe {
        let svc: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        let empty = VARIANT::default();
        svc.Connect(&empty, &empty, &empty, &empty)?;
        Ok(svc)
    }
}

/// Lists the logon/boot scheduled tasks outside `\Microsoft\Windows`.
pub(super) fn list() -> Part {
    let mut part = Part::default();
    let _com = ComGuard::new();
    let svc = match connect() {
        Ok(s) => s,
        Err(e) => {
            part.failures.push(SourceFailure {
                source: "Scheduled task",
                message: format!("Task Scheduler unavailable: {e}"),
            });
            return part;
        }
    };
    // SAFETY: plain COM calls on a connected service.
    let root = match unsafe { svc.GetFolder(&BSTR::from("\\")) } {
        Ok(f) => f,
        Err(e) => {
            part.failures.push(SourceFailure {
                source: "Scheduled task",
                message: format!("root folder: {e}"),
            });
            return part;
        }
    };
    let user = std::env::var("USERNAME").unwrap_or_default();
    let mut cache = MetaCache::default();
    walk(&root, &user, &mut part, &mut cache);
    part
}

pub(super) fn is_skipped_folder(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    let skipped = r"\microsoft\windows";
    p == skipped || p.starts_with(&format!(r"{skipped}\"))
}

fn walk(folder: &ITaskFolder, user: &str, part: &mut Part, cache: &mut MetaCache) {
    // SAFETY: COM calls on valid interface pointers owned by the wrappers.
    unsafe {
        let path = folder.Path().map(|p| bs(&p)).unwrap_or_default();
        if is_skipped_folder(&path) {
            return;
        }
        if let Ok(tasks) = folder.GetTasks(ENUM_HIDDEN) {
            let count = tasks.Count().unwrap_or(0);
            for i in 1..=count {
                if let Ok(task) = tasks.get_Item(&VARIANT::from(i))
                    && let Some(entry) = read_task(&task, user, cache)
                {
                    part.entries.push(entry);
                }
            }
        }
        if let Ok(subs) = folder.GetFolders(0) {
            let count = subs.Count().unwrap_or(0);
            for i in 1..=count {
                if let Ok(sub) = subs.get_Item(&VARIANT::from(i)) {
                    walk(&sub, user, part, cache);
                }
            }
        }
    }
}

/// # Safety
/// COM must be initialised on the calling thread.
unsafe fn read_task(
    task: &IRegisteredTask,
    user: &str,
    cache: &mut MetaCache,
) -> Option<StartupEntry> {
    // SAFETY: the caller guarantees COM is initialised; all pointers come from the wrappers.
    unsafe {
        let path = bs(&task.Path().ok()?);
        let name = bs(&task.Name().ok()?);
        let enabled = task.Enabled().ok()? != VARIANT_FALSE;
        let def = task.Definition().ok()?;

        let triggers = def.Triggers().ok()?;
        let mut logon = false;
        let mut boot = false;
        let mut trigger_count = 0;
        triggers.Count(&mut trigger_count).ok()?;
        for i in 1..=trigger_count {
            let Ok(trigger) = triggers.get_Item(i) else {
                continue;
            };
            let mut on = VARIANT_TRUE;
            if trigger.Enabled(&mut on).is_ok() && on == VARIANT_FALSE {
                continue;
            }
            let mut kind = TASK_TRIGGER_TYPE2::default();
            if trigger.Type(&mut kind).is_err() {
                continue;
            }
            if kind == TASK_TRIGGER_LOGON {
                logon = true;
            } else if kind == TASK_TRIGGER_BOOT {
                boot = true;
            }
        }
        if !logon && !boot {
            return None;
        }

        let command = exec_command(&def)?;

        let needs_admin = def.Principal().ok().is_some_and(|p| {
            let mut level = TASK_RUNLEVEL_TYPE::default();
            let highest = p.RunLevel(&mut level).is_ok() && level == TASK_RUNLEVEL_HIGHEST;
            let owner = out_bstr(|u| p.UserId(u)).unwrap_or_default();
            highest || runs_as_other_user(&owner, user)
        });

        let image = cmdline::resolve_image(&command);
        let meta = image.as_deref().map(|p| cache.get(p)).unwrap_or_default();
        let publisher = meta.company.or_else(|| {
            def.RegistrationInfo()
                .ok()
                .and_then(|r| out_bstr(|a| r.Author(a)))
                .filter(|a| !a.is_empty() && !a.starts_with('$') && !a.starts_with('@'))
                .map(|a| Arc::from(a.as_str()))
        });
        let source = StartupSource::ScheduledTask {
            path: Arc::from(path.as_str()),
            boot: boot && !logon,
        };
        Some(StartupEntry {
            id: make_id(&source),
            name: Arc::from(name.as_str()),
            command: Arc::from(command.as_str()),
            image,
            publisher,
            source,
            state: if enabled {
                StartupState::Enabled
            } else {
                StartupState::Disabled { since: None }
            },
            needs_admin,
        })
    }
}

/// The command line of the first executable action of a task definition.
///
/// # Safety
/// COM must be initialised on the calling thread.
unsafe fn exec_command(def: &ITaskDefinition) -> Option<String> {
    // SAFETY: the caller guarantees COM is initialised; all pointers come from the wrappers.
    unsafe {
        let actions = def.Actions().ok()?;
        let mut action_count = 0;
        actions.Count(&mut action_count).ok()?;
        for i in 1..=action_count {
            let Ok(action) = actions.get_Item(i) else {
                continue;
            };
            let mut kind = TASK_ACTION_TYPE::default();
            if action.Type(&mut kind).is_ok()
                && kind == TASK_ACTION_EXEC
                && let Ok(exec) = action.cast::<IExecAction>()
            {
                let program = out_bstr(|p| exec.Path(p))?;
                let args = out_bstr(|p| exec.Arguments(p)).unwrap_or_default();
                return Some(join_command(&program, &args));
            }
        }
        None
    }
}

/// Builds a command line from an action's program and arguments, quoting the program when
/// it contains spaces.
pub(super) fn join_command(program: &str, args: &str) -> String {
    let program = program.trim();
    let quoted = if program.contains(' ') && !program.starts_with('"') {
        format!("\"{program}\"")
    } else {
        program.to_string()
    };
    if args.trim().is_empty() {
        quoted
    } else {
        format!("{quoted} {}", args.trim())
    }
}

/// Whether the principal `owner` (`DOMAIN\name`, `SYSTEM`, a SID or empty) is not `user`.
pub(super) fn runs_as_other_user(owner: &str, user: &str) -> bool {
    if owner.is_empty() {
        return false;
    }
    let account = owner.rsplit('\\').next().unwrap_or(owner);
    !account.eq_ignore_ascii_case(user)
}

/// Enables or disables the task at `path`, provided its action is still `expected_command`
/// (what the user saw in the list).
pub(super) fn set_enabled(
    path: &str,
    enabled: bool,
    expected_command: &str,
) -> Result<(), StartupError> {
    let _com = ComGuard::new();
    let map = |e: Error| {
        let code = e.code().0 as u32;
        if e.code() == E_ACCESSDENIED || code == 0x8007_0005 {
            StartupError::AccessDenied
        } else if code == 0x8007_0002 || code == 0x8007_0003 {
            StartupError::NotFound
        } else {
            StartupError::Os {
                code,
                context: "Task Scheduler",
            }
        }
    };
    let svc = connect().map_err(map)?;
    // SAFETY: COM calls on interfaces owned by the wrappers; COM initialised above.
    unsafe {
        let root = svc.GetFolder(&BSTR::from("\\")).map_err(map)?;
        let task = root.GetTask(&BSTR::from(path)).map_err(map)?;
        let current = task.Definition().ok().and_then(|def| exec_command(&def));
        if current.as_deref() != Some(expected_command) {
            return Err(StartupError::Changed);
        }
        task.SetEnabled(if enabled { VARIANT_TRUE } else { VARIANT_FALSE })
            .map_err(map)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_only_the_windows_subtree() {
        assert!(is_skipped_folder(r"\Microsoft\Windows"));
        assert!(is_skipped_folder(r"\MICROSOFT\Windows\Defrag"));
        assert!(!is_skipped_folder(r"\Microsoft\Office"));
        assert!(!is_skipped_folder(r"\Microsoft\WindowsX"));
        assert!(!is_skipped_folder(r"\"));
    }

    #[test]
    fn joins_program_and_arguments() {
        assert_eq!(
            join_command(r"C:\Program Files\A\a.exe", "-x"),
            r#""C:\Program Files\A\a.exe" -x"#
        );
        assert_eq!(join_command(r#""C:\a b\a.exe""#, ""), r#""C:\a b\a.exe""#);
        assert_eq!(join_command("cmd.exe", " /c x "), "cmd.exe /c x");
    }

    #[test]
    fn principal_ownership() {
        assert!(!runs_as_other_user(r"PC\frazz", "frazz"));
        assert!(!runs_as_other_user("FRAZZ", "frazz"));
        assert!(runs_as_other_user("SYSTEM", "frazz"));
        assert!(!runs_as_other_user("", "frazz"));
    }
}
