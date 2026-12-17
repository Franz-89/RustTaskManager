//! Plain-language copy for the findings of the Diagnosis view.
//!
//! Pure text logic: every finding kind has a title that says what is happening, and one
//! help line that says why it matters and what to do about it.

use crate::{
    format::NumberFormat,
    strings::{Key, Language},
};
use rtm_core::{
    diagnostics::{Finding, FindingKind, Severity},
    model::ProcessKey,
};
use std::time::{Duration, SystemTime};

/// The two lines shown for a finding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FindingCopy {
    pub title: String,
    pub help: String,
}

/// Replaces each `{name}` of `template` with its value.
pub(crate) fn fill(template: &str, values: &[(&str, &str)]) -> String {
    let mut text = template.to_owned();
    for (name, value) in values {
        text = text.replace(&format!("{{{name}}}"), value);
    }
    text
}

/// `45 s`, `4 min`, `1 h 05 min`.
pub(crate) fn duration_text(duration: Duration, language: Language) -> String {
    let seconds = duration.as_secs();
    if seconds < 60 {
        format!("{seconds} {}", language.get(Key::Seconds))
    } else if seconds < 3600 {
        format!("{} {}", seconds / 60, language.get(Key::Minutes))
    } else {
        format!(
            "{} {} {:02} {}",
            seconds / 3600,
            language.get(Key::Hours),
            seconds % 3600 / 60,
            language.get(Key::Minutes)
        )
    }
}

/// The heading and the explanation behind the info badge of a finding's title, for the kinds
/// whose wording needs one.
pub(crate) fn finding_title_help(kind: &FindingKind) -> Option<(Key, Key)> {
    Some(match kind {
        FindingKind::MemoryGrowth { .. } => (Key::Memory, Key::HelpFindingMemoryGrowthTitle),
        FindingKind::HandleGrowth { .. } => (Key::Handles, Key::HelpFindingHandleGrowthTitle),
        FindingKind::CommitHigh { .. } => (Key::Committed, Key::HelpFindingCommitTitle),
        FindingKind::HeavyPaging { .. } => (Key::PagingFile, Key::HelpFindingPagingTitle),
        FindingKind::PagefilePressure { .. } => (Key::PagingFile, Key::HelpFindingPagefileTitle),
        _ => return None,
    })
}

/// The process a finding is about, when it is about one.
pub(crate) fn finding_process(kind: &FindingKind) -> Option<ProcessKey> {
    match kind {
        FindingKind::CpuHog { key, .. }
        | FindingKind::MemoryGrowth { key, .. }
        | FindingKind::HandleGrowth { key, .. }
        | FindingKind::NotResponding { key, .. } => Some(*key),
        _ => None,
    }
}

/// Findings that make the badge on the tab: active ones of warning or high severity.
pub(crate) fn badge_count(findings: &[Finding]) -> usize {
    findings
        .iter()
        .filter(|finding| finding.ended.is_none() && finding.severity >= Severity::Warning)
        .count()
}

/// Title and help line of `finding`, with durations measured up to `now`.
pub(crate) fn finding_copy(
    finding: &Finding,
    now: SystemTime,
    language: Language,
    numbers: &NumberFormat,
) -> FindingCopy {
    let end = finding.ended.unwrap_or(now);
    let lasted = end
        .duration_since(finding.started)
        .unwrap_or(Duration::ZERO);
    let get = |key| language.get(key);
    match &finding.kind {
        FindingKind::CpuHog {
            name,
            percent_of_core,
            ..
        } => {
            let cores = f64::from(*percent_of_core) / 100.0;
            let amount = if cores < 1.5 {
                get(Key::CpuAmountFull).to_owned()
            } else {
                fill(
                    get(Key::CpuAmountCores),
                    &[("count", &format!("{cores:.1}"))],
                )
            };
            FindingCopy {
                title: fill(
                    get(Key::FindingCpuHogTitle),
                    &[
                        ("name", name),
                        ("amount", &amount),
                        ("duration", &duration_text(lasted, language)),
                    ],
                ),
                help: get(Key::FindingCpuHogHelp).to_owned(),
            }
        }
        FindingKind::MemoryGrowth {
            name,
            bytes_per_min,
            ..
        } => FindingCopy {
            title: fill(get(Key::FindingMemoryGrowthTitle), &[("name", name)]),
            help: fill(
                get(Key::FindingMemoryGrowthHelp),
                &[("rate", &numbers.memory(bytes_per_min.max(0.0) as u64))],
            ),
        },
        FindingKind::HandleGrowth {
            name,
            handles_per_min,
            ..
        } => FindingCopy {
            title: fill(get(Key::FindingHandleGrowthTitle), &[("name", name)]),
            help: fill(
                get(Key::FindingHandleGrowthHelp),
                &[("count", &numbers.integer(handles_per_min.max(0.0) as u64))],
            ),
        },
        FindingKind::NotResponding { name, .. } => FindingCopy {
            title: fill(get(Key::FindingNotRespondingTitle), &[("name", name)]),
            help: get(Key::FindingNotRespondingHelp).to_owned(),
        },
        FindingKind::CommitHigh { percent } => FindingCopy {
            title: fill(
                get(Key::FindingCommitTitle),
                &[("percent", &numbers.total_percent(f64::from(*percent)))],
            ),
            help: get(Key::FindingCommitHelp).to_owned(),
        },
        FindingKind::MemoryLow { available_percent } => FindingCopy {
            title: fill(
                get(Key::FindingMemoryLowTitle),
                &[(
                    "percent",
                    &numbers.total_percent(f64::from(*available_percent)),
                )],
            ),
            help: get(Key::FindingMemoryLowHelp).to_owned(),
        },
        FindingKind::HeavyPaging { faults_per_sec } => FindingCopy {
            title: get(Key::FindingPagingTitle).to_owned(),
            help: fill(
                get(Key::FindingPagingHelp),
                &[("count", &numbers.integer(faults_per_sec.max(0.0) as u64))],
            ),
        },
        FindingKind::PagefilePressure {
            used_percent,
            used,
            total,
            faults_per_sec,
        } => FindingCopy {
            title: get(Key::FindingPagefileTitle).to_owned(),
            help: fill(
                get(Key::FindingPagefileHelp),
                &[
                    ("percent", &numbers.total_percent(f64::from(*used_percent))),
                    ("usage", &numbers.memory_total(*used, *total)),
                    ("count", &numbers.integer(faults_per_sec.max(0.0) as u64)),
                ],
            ),
        },
        FindingKind::DiskBusy {
            disk,
            active_percent,
        } => FindingCopy {
            title: fill(
                get(Key::FindingDiskTitle),
                &[
                    ("name", disk),
                    (
                        "percent",
                        &numbers.total_percent(f64::from(*active_percent)),
                    ),
                ],
            ),
            help: get(Key::FindingDiskHelp).to_owned(),
        },
        FindingKind::GpuBusy { gpu, percent } => FindingCopy {
            title: fill(
                get(Key::FindingGpuTitle),
                &[
                    ("name", gpu),
                    ("percent", &numbers.total_percent(f64::from(*percent))),
                ],
            ),
            help: get(Key::FindingGpuHelp).to_owned(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn key(pid: u32) -> ProcessKey {
        ProcessKey {
            pid,
            create_time: 77,
        }
    }

    fn finding(kind: FindingKind, severity: Severity, ended: bool) -> Finding {
        let started = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
        Finding {
            id: 1,
            kind,
            severity,
            started,
            ended: ended.then(|| started + Duration::from_secs(90)),
        }
    }

    fn all_kinds() -> Vec<FindingKind> {
        let name: Arc<str> = Arc::from("chrome.exe");
        vec![
            FindingKind::CpuHog {
                key: key(1),
                name: Arc::clone(&name),
                percent_of_core: 99.0,
            },
            FindingKind::MemoryGrowth {
                key: key(2),
                name: Arc::clone(&name),
                bytes_per_min: 30.0 * 1_048_576.0,
            },
            FindingKind::HandleGrowth {
                key: key(3),
                name: Arc::clone(&name),
                handles_per_min: 450.0,
            },
            FindingKind::NotResponding { key: key(4), name },
            FindingKind::CommitHigh { percent: 93.0 },
            FindingKind::MemoryLow {
                available_percent: 7.0,
            },
            FindingKind::HeavyPaging {
                faults_per_sec: 1200.0,
            },
            FindingKind::DiskBusy {
                disk: Arc::from("0 C:"),
                active_percent: 99.0,
            },
            FindingKind::GpuBusy {
                gpu: Arc::from("GPU 0 - Example"),
                percent: 98.0,
            },
            FindingKind::PagefilePressure {
                used_percent: 91.0,
                used: 9 * 1_073_741_824,
                total: 10 * 1_073_741_824,
                faults_per_sec: 1200.0,
            },
        ]
    }

    #[test]
    fn every_kind_has_a_filled_title_and_a_help_line() {
        let numbers = NumberFormat::current(Language::English);
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000 + 4 * 60);
        for kind in all_kinds() {
            let copy = finding_copy(
                &finding(kind.clone(), Severity::Warning, false),
                now,
                Language::English,
                &numbers,
            );
            assert!(!copy.title.is_empty(), "{kind:?}");
            assert!(copy.help.ends_with('.'), "{kind:?}: {}", copy.help);
            for text in [&copy.title, &copy.help] {
                assert!(!text.contains('{') && !text.contains('}'), "{text}");
            }
        }
    }

    #[test]
    fn cpu_hog_copy_names_the_process_and_the_time() {
        let numbers = NumberFormat::current(Language::English);
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000 + 4 * 60);
        let hog = finding(all_kinds().remove(0), Severity::High, false);
        let copy = finding_copy(&hog, now, Language::English, &numbers);
        assert_eq!(
            copy.title,
            "chrome.exe has been using a full CPU core for 4 min"
        );
        assert_eq!(
            copy.help,
            "It may be stuck in a loop. If it does not respond, end it."
        );
        // A resolved finding measures up to the moment it ended, not up to now.
        let resolved = finding(all_kinds().remove(0), Severity::High, true);
        let later = now + Duration::from_secs(3_600);
        assert_eq!(
            finding_copy(&resolved, later, Language::English, &numbers).title,
            "chrome.exe has been using a full CPU core for 1 min"
        );
        // More than a core and a half reads as a number of cores.
        let busy = finding(
            FindingKind::CpuHog {
                key: key(1),
                name: Arc::from("x.exe"),
                percent_of_core: 250.0,
            },
            Severity::Warning,
            false,
        );
        assert!(
            finding_copy(&busy, now, Language::English, &numbers)
                .title
                .contains("2.5 CPU cores")
        );
    }

    #[test]
    fn system_findings_quote_their_figures() {
        let numbers = NumberFormat::current(Language::English);
        let kinds = all_kinds();
        let copy = |index: usize| {
            finding_copy(
                &finding(kinds[index].clone(), Severity::Warning, false),
                SystemTime::UNIX_EPOCH,
                Language::English,
                &numbers,
            )
        };
        assert_eq!(
            copy(4).title,
            "Memory commitment is at 93% of the limit".to_owned()
        );
        assert_eq!(copy(5).title, "Only 7% of memory is free");
        assert_eq!(copy(7).title, "Disk 0 C: is busy 99% of the time");
        assert_eq!(copy(8).title, "GPU 0 - Example is working at 98%");
        assert_eq!(
            copy(9).title,
            "The paging file is almost full and Windows keeps reading from disk"
        );
        assert!(copy(9).help.contains("91%"), "{}", copy(9).help);
        assert!(copy(9).help.contains("(9/10 GB)"), "{}", copy(9).help);
        assert!(copy(1).help.contains("30 MB"), "{}", copy(1).help);
        assert!(copy(2).help.contains("450"), "{}", copy(2).help);
    }

    #[test]
    fn process_kinds_expose_their_process_and_system_kinds_do_not() {
        let kinds = all_kinds();
        let keys: Vec<_> = kinds.iter().map(finding_process).collect();
        assert_eq!(
            keys,
            vec![
                Some(key(1)),
                Some(key(2)),
                Some(key(3)),
                Some(key(4)),
                None,
                None,
                None,
                None,
                None,
                None
            ]
        );
    }

    #[test]
    fn badge_counts_active_warning_and_high_findings_only() {
        let kind = FindingKind::CommitHigh { percent: 91.0 };
        let findings = [
            finding(kind.clone(), Severity::High, false),
            finding(kind.clone(), Severity::Warning, false),
            finding(kind.clone(), Severity::Info, false),
            finding(kind, Severity::High, true),
        ];
        assert_eq!(badge_count(&findings), 2);
        assert_eq!(badge_count(&[]), 0);
    }

    #[test]
    fn durations_read_naturally() {
        let text = |seconds| duration_text(Duration::from_secs(seconds), Language::English);
        assert_eq!(text(0), "0 s");
        assert_eq!(text(59), "59 s");
        assert_eq!(text(60), "1 min");
        assert_eq!(text(3_599), "59 min");
        assert_eq!(text(3_900), "1 h 05 min");
    }

    #[test]
    fn titles_with_technical_terms_have_an_explanation() {
        let kinds = all_kinds();
        let explained = kinds
            .iter()
            .filter(|kind| finding_title_help(kind).is_some())
            .count();
        assert_eq!(explained, 5);
        assert_eq!(
            finding_title_help(&FindingKind::CommitHigh { percent: 91.0 }),
            Some((Key::Committed, Key::HelpFindingCommitTitle))
        );
    }
}
