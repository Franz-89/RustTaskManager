use crate::{
    chrome::refresh_label,
    commands::{Command, Refresh, Tab},
    gfx::{Graphics, TextStyle},
    metrics::{self as m, Dpi, Point, Rect},
    strings::{Key, Language},
    table::PaintContext,
    view_model::{Column, Mode},
    window::SearchEdit,
};
use rtm_core::{
    model::{ProcessKey, ProcessStats, Snapshot},
    ports::port_owners,
};
use windows_core::Result;
use windows_sys::Win32::Foundation::HWND;

const WIDTH: f32 = 560.0;
const MAX_ROWS: usize = 8;

pub(crate) enum Action {
    Command(Command),
    Select(ProcessKey),
    SelectOwner(u32),
    EndMatches(Vec<ProcessKey>),
    PromptPort,
}

struct Row {
    label: String,
    detail: String,
    action: Action,
}

pub(crate) struct Palette {
    pub edit: SearchEdit,
    pub restore_search_focus: bool,
    input: Option<String>,
    rows: Vec<Row>,
    selected: usize,
    message: Key,
    input_rect: Rect,
    panel: Rect,
    row_limit: usize,
    pub opacity: f32,
}

impl Palette {
    pub fn new(parent: HWND, language: Language, restore_search_focus: bool) -> Result<Self> {
        Ok(Self {
            edit: SearchEdit::palette(parent, language)?,
            restore_search_focus,
            input: None,
            rows: Vec::new(),
            selected: 0,
            message: Key::PaletteNoResults,
            input_rect: Rect::default(),
            panel: Rect::default(),
            row_limit: MAX_ROWS,
            opacity: 1.0,
        })
    }

    pub fn layout(&mut self, width: f32, height: f32, dpi: Dpi) {
        let panel_width = WIDTH.min((width - 2.0 * m::TOP_PAD).max(0.0));
        let left = (width - panel_width) / 2.0;
        let fixed = 3.0 * m::CELL_PAD + m::SEARCH_HEIGHT;
        self.row_limit =
            (((height - fixed - 2.0 * m::TOP_PAD) / m::ROW) as usize).clamp(1, MAX_ROWS);
        let panel_height = fixed + self.row_count().max(1) as f32 * m::ROW;
        let top = (height - panel_height) / 2.0 + 4.0 * (1.0 - self.opacity);
        self.input_rect = Rect::new(
            left + m::CELL_PAD,
            top + m::CELL_PAD,
            left + panel_width - m::CELL_PAD,
            top + m::CELL_PAD + m::SEARCH_HEIGHT,
        );
        self.panel = Rect::new(left, top, left + panel_width, top);
        self.edit.place(self.input_rect.inset(8.0, 0.0), dpi);
    }

    pub fn refresh(&mut self, snapshot: Option<&Snapshot>, context: &PaintContext<'_>) -> bool {
        let text = self.edit.text();
        if self.input.as_ref() == Some(&text) {
            return false;
        }
        let language = context.language;
        (self.rows, self.message) = match parse(&text) {
            Query::Search(query) => (search(query, snapshot, context), Key::PaletteNoResults),
            Query::Kill("") => (Vec::new(), Key::PaletteKillPrompt),
            Query::Kill(query) => (
                kill_matches(query, snapshot, language),
                Key::PaletteNoResults,
            ),
            Query::Port(Some(port)) => owners(port, snapshot, language),
            Query::Port(None) => (Vec::new(), Key::PalettePortPrompt),
        };
        self.input = Some(text);
        self.selected = 0;
        true
    }

    pub fn move_selection(&mut self, delta: isize) {
        let count = self.rows.len();
        if count != 0 {
            self.selected = (self.selected as isize + delta).rem_euclid(count as isize) as usize;
        }
    }

    pub fn take_selection(&mut self) -> Option<Action> {
        self.take_row(self.selected)
    }

    pub fn take_clicked(&mut self, point: Point) -> Option<Action> {
        if !self.panel_bounds().contains(point) || point.y < self.rows_top() {
            return None;
        }
        let index = ((point.y - self.rows_top()) / m::ROW) as usize;
        if index < self.row_count() {
            return self.take_row(self.first_row() + index);
        }
        None
    }

    fn take_row(&mut self, index: usize) -> Option<Action> {
        (index < self.rows.len()).then(|| self.rows.remove(index).action)
    }

    fn row_count(&self) -> usize {
        self.rows.len().min(self.row_limit)
    }

    fn first_row(&self) -> usize {
        self.selected.saturating_sub(self.row_limit - 1)
    }

    fn rows_top(&self) -> f32 {
        self.input_rect.bottom + m::CELL_PAD
    }

    pub fn panel_bounds(&self) -> Rect {
        Rect {
            bottom: self.rows_top() + self.row_count().max(1) as f32 * m::ROW + m::CELL_PAD,
            ..self.panel
        }
    }

    fn row_rect(&self, index: usize) -> Rect {
        let top = self.rows_top() + index as f32 * m::ROW;
        Rect::new(
            self.input_rect.left,
            top,
            self.input_rect.right,
            top + m::ROW,
        )
    }

    pub fn paint(&self, gfx: &mut Graphics, context: &PaintContext<'_>) -> Result<()> {
        gfx.sheet(self.panel_bounds(), self.opacity, |gfx| {
            self.paint_results(gfx, context)
        })
    }

    fn paint_results(&self, gfx: &mut Graphics, context: &PaintContext<'_>) -> Result<()> {
        let theme = context.theme;
        gfx.round(self.input_rect, 8.0, theme.background, 1.0);
        gfx.focus_ring(self.input_rect, 8.0);

        if self.rows.is_empty() {
            let mut row = self.row_rect(0);
            row.left += m::CELL_PAD;
            return gfx.text(
                context.language.get(self.message),
                row,
                TextStyle::Body,
                theme.secondary,
            );
        }
        let first = self.first_row();
        for (index, row) in self
            .rows
            .iter()
            .skip(first)
            .take(self.row_count())
            .enumerate()
        {
            let bounds = self.row_rect(index);
            if first + index == self.selected {
                gfx.highlight(bounds, true, false);
            }
            let mut label = Rect::new(
                bounds.left + m::CELL_PAD,
                bounds.top,
                bounds.right - m::CELL_PAD,
                bounds.bottom,
            );
            if !row.detail.is_empty() {
                let detail_width = f32::from(Column::Pid.defaults().width) + m::CELL_PAD;
                let detail = Rect {
                    left: label.right - detail_width - m::CELL_PAD,
                    ..label
                };
                gfx.text(
                    &row.detail,
                    detail,
                    TextStyle::Numeric,
                    if first + index == self.selected {
                        theme.text
                    } else {
                        theme.secondary
                    },
                )?;
                label.right = detail.left;
            }
            gfx.text(&row.label, label, TextStyle::Body, theme.text)?;
        }
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Query<'a> {
    Search(&'a str),
    Kill(&'a str),
    Port(Option<u16>),
}

fn parse(input: &str) -> Query<'_> {
    let input = input.trim_start();
    if let Some((verb, value)) = input.split_once(char::is_whitespace) {
        let value = value.trim();
        match verb.to_ascii_lowercase().as_str() {
            "kill" | "termina" => return Query::Kill(value),
            "port" | "porta" => {
                return Query::Port(value.parse::<u16>().ok().filter(|&port| port != 0));
            }
            _ => {}
        }
    }
    Query::Search(input.trim_end())
}

const COMMANDS: &[(Command, Key)] = &[
    (Command::OpenSettings, Key::Settings),
    (Command::NewTask, Key::NewTask),
    (Command::SwitchTab(Tab::Processes), Key::Processes),
    (Command::SwitchTab(Tab::Performance), Key::Performance),
    (Command::SwitchTab(Tab::Diagnosis), Key::Diagnosis),
    (Command::ToggleRecordInBackground, Key::RecordInBackground),
    (Command::FocusSearch, Key::PaletteFocusSearch),
    (Command::SampleNow, Key::PaletteSampleNow),
    (Command::PickWindow, Key::PickWindow),
    (Command::ToggleAlwaysOnTop, Key::AlwaysOnTop),
    (Command::RestartExplorer, Key::RestartExplorer),
    (Command::RestartAsAdministrator, Key::RestartAsAdmin),
    (Command::ToggleCompactMode, Key::CompactMode),
    (Command::ToggleMinimizeToTray, Key::MinimizeToTray),
    (Command::ToggleReplaceTaskManager, Key::ReplaceTaskManager),
    (Command::About, Key::About),
    (Command::Pause, Key::Pause),
    (Command::FocusTable, Key::PaletteFocusTable),
    (Command::ClearSearch, Key::PaletteClearSearch),
    (Command::CloseWindow, Key::PaletteCloseWindow),
    (Command::EndTask, Key::EndTask),
    (Command::ForceEndTask, Key::PaletteForceEndTask),
    (Command::EndTree, Key::EndTree),
    (Command::EndAllInstances, Key::PaletteEndAllInstances),
    (Command::Suspend, Key::Suspend),
    (Command::Resume, Key::Resume),
    (Command::RestartProcess, Key::RestartProcess),
    (Command::SetAffinity, Key::Affinity),
    (Command::ToggleEfficiencyMode, Key::EfficiencyMode),
    (Command::OpenFileLocation, Key::OpenFileLocation),
    (Command::FileProperties, Key::FileProperties),
    (Command::CopyCommandLine, Key::CopyCommandLine),
    (Command::CreateMemoryDump, Key::CreateMemoryDump),
    (Command::TogglePerCoreCpu, Key::PalettePerCore),
    (Command::ToggleCpuPercentPerCore, Key::CpuPercentPerCore),
];

fn search(query: &str, snapshot: Option<&Snapshot>, context: &PaintContext<'_>) -> Vec<Row> {
    let query: Vec<_> = folded(query).collect();
    let language = context.language;
    let mut ranked = Vec::new();
    let mut add = |text: &str, action| {
        let (label, shortcut) = text.split_once('\t').unwrap_or((text, ""));
        if let Some(score) = fuzzy_score(&query, label).or_else(|| fuzzy_score(&query, shortcut)) {
            ranked.push((
                score,
                Row {
                    label: label.to_owned(),
                    detail: shortcut.to_owned(),
                    action,
                },
            ));
        }
    };
    for &(command, key) in COMMANDS.iter().take(if query.is_empty() {
        MAX_ROWS - 1
    } else {
        COMMANDS.len()
    }) {
        add(language.get(key), Action::Command(command));
    }
    add(language.get(Key::PaletteFindPort), Action::PromptPort);
    if !query.is_empty() {
        for mode in Mode::ALL {
            add(
                language.get(mode.label()),
                Action::Command(Command::SetMode(mode)),
            );
        }
        for refresh in Refresh::ALL
            .into_iter()
            .filter(|&refresh| refresh != Refresh::Paused)
        {
            let label = format!(
                "{} · {}",
                language.get(Key::Refresh),
                refresh_label(refresh, context)
            );
            add(
                &label,
                Action::Command(Command::SetRefreshInterval(refresh)),
            );
        }
        let numeric = query.iter().all(char::is_ascii_digit);
        for process in snapshot
            .into_iter()
            .flat_map(|snapshot| &snapshot.processes)
        {
            let score = if numeric {
                fuzzy_score(&query, &process.key.pid.to_string())
            } else {
                let title = process.window.as_ref().map_or("", |window| &window.title);
                fuzzy_score(&query, &process.name).max(fuzzy_score(&query, title))
            };
            if let Some(score) = score {
                ranked.push((score, process_row(process, language)));
            }
        }
    }
    ranked.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    ranked
        .into_iter()
        .take(MAX_ROWS)
        .map(|(_, row)| row)
        .collect()
}

fn process_row(process: &ProcessStats, language: Language) -> Row {
    let label = process
        .window
        .as_ref()
        .filter(|window| !window.title.is_empty())
        .map_or_else(
            || process.name.to_string(),
            |window| format!("{} · {}", process.name, window.title),
        );
    Row {
        label,
        detail: format!("{} {}", language.get(Key::Pid), process.key.pid),
        action: Action::Select(process.key),
    }
}

fn kill_matches(query: &str, snapshot: Option<&Snapshot>, language: Language) -> Vec<Row> {
    let numeric = query.bytes().all(|byte| byte.is_ascii_digit());
    let pid = query.parse::<u32>().ok();
    let name: String = folded(query).collect();
    let targets: Vec<_> = snapshot
        .into_iter()
        .flat_map(|snapshot| &snapshot.processes)
        .filter(|process| {
            if numeric {
                Some(process.key.pid) == pid
            } else {
                !name.is_empty() && folded(&process.name).collect::<String>().contains(&name)
            }
        })
        .map(|process| process.key)
        .collect();
    if targets.is_empty() {
        return Vec::new();
    }
    let label = language
        .get(Key::PaletteEndMatches)
        .replace("{count}", &targets.len().to_string());
    vec![Row {
        label,
        detail: String::new(),
        action: Action::EndMatches(targets),
    }]
}

fn owners(port: u16, snapshot: Option<&Snapshot>, language: Language) -> (Vec<Row>, Key) {
    let entries = match port_owners(port) {
        Ok(entries) => entries,
        Err(_) => return (Vec::new(), Key::PalettePortError),
    };
    let mut pids: Vec<_> = entries
        .into_iter()
        .map(|entry| entry.pid)
        .filter(|&pid| pid != 0)
        .collect();
    pids.sort_unstable();
    pids.dedup();
    let rows = pids
        .into_iter()
        .map(|pid| {
            if let Some(process) = snapshot.and_then(|snapshot| snapshot.process(pid)) {
                process_row(process, language)
            } else {
                Row {
                    label: format!("{} {pid}", language.get(Key::Pid)),
                    detail: String::new(),
                    action: Action::SelectOwner(pid),
                }
            }
        })
        .take(MAX_ROWS)
        .collect();
    (rows, Key::PaletteNoPortOwners)
}

fn folded(text: &str) -> impl Iterator<Item = char> + '_ {
    text.chars()
        .flat_map(char::to_lowercase)
        .filter(|ch| !matches!(ch, '\u{0300}'..='\u{036f}'))
        .map(|ch| match ch {
            'à' | 'á' | 'â' | 'ä' | 'ã' | 'å' => 'a',
            'è' | 'é' | 'ê' | 'ë' => 'e',
            'ì' | 'í' | 'î' | 'ï' => 'i',
            'ò' | 'ó' | 'ô' | 'ö' | 'õ' => 'o',
            'ù' | 'ú' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            _ => ch,
        })
}

fn fuzzy_score(query: &[char], candidate: &str) -> Option<i32> {
    if query.is_empty() {
        return Some(0);
    }
    let text: Vec<_> = folded(candidate).collect();
    let mut best = None;
    for (start, _) in text.iter().enumerate().filter(|(_, ch)| **ch == query[0]) {
        let mut score = if start == 0 {
            180
        } else if word_start(&text, start) {
            90
        } else {
            0
        };
        let mut next = 1;
        let mut last = start;
        for (index, ch) in text.iter().enumerate().skip(start + 1) {
            if next == query.len() {
                break;
            }
            if *ch == query[next] {
                score += if index == last + 1 { 12 } else { 0 };
                score += if word_start(&text, index) { 6 } else { 0 };
                last = index;
                next += 1;
            }
        }
        if next == query.len() {
            score -= (last - start + 1 - query.len()) as i32;
            score -= start.min(40) as i32;
            score += if text.len() == query.len() { 30 } else { 0 };
            best = best.max(Some(score));
        }
    }
    best
}

fn word_start(text: &[char], index: usize) -> bool {
    index == 0 || !text[index - 1].is_alphanumeric()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn score(query: &str, text: &str) -> Option<i32> {
        fuzzy_score(&folded(query).collect::<Vec<_>>(), text)
    }

    #[test]
    fn fuzzy_matching_prefers_prefix_and_word_start() {
        assert!(score("port", "Port lookup") > score("port", "Find port owner"));
        assert!(score("port", "Find port owner") > score("port", "Support"));
        assert!(score("rwe", "Restart Windows Explorer").is_some());
        assert_eq!(score("xyz", "Restart Windows Explorer"), None);
        assert!(score("42", "42") > score("42", "420"));
    }

    #[test]
    fn fuzzy_matching_ignores_case_and_accents() {
        assert_eq!(
            score("PRIORITA", "Priorità"),
            score("priorità", "Priorita\u{300}")
        );
        assert!(score("attivita", "Esegui nuova attività").is_some());
    }

    #[test]
    fn parses_both_spellings_of_each_verb() {
        assert_eq!(parse("  TERMINA  code "), Query::Kill("code"));
        assert_eq!(parse("kill 420"), Query::Kill("420"));
        assert_eq!(parse("porta 65535"), Query::Port(Some(65535)));
        assert_eq!(parse("port 65536"), Query::Port(None));
        assert_eq!(parse("port 0"), Query::Port(None));
        assert_eq!(parse("port "), Query::Port(None));
        assert_eq!(parse("port"), Query::Search("port"));
    }
}
