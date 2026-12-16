//! "Export snapshot…": the save dialog and the choice of the file format.

use crate::strings::{Key, Language, wide};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExportFormat {
    Json,
    Text,
}

impl ExportFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Text => "txt",
        }
    }
}

/// The format of the file: the extension the user typed wins, else the type chosen in the
/// dialog (1 = JSON, 2 = text).
pub(crate) fn format_for(path: &Path, file_type_index: u32) -> ExportFormat {
    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("json") => ExportFormat::Json,
        Some("txt") => ExportFormat::Text,
        _ if file_type_index == 2 => ExportFormat::Text,
        _ => ExportFormat::Json,
    }
}

/// The path to write: a file without a known extension gets the one of its format.
pub(crate) fn with_extension(path: PathBuf, format: ExportFormat) -> PathBuf {
    let known = path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            extension.eq_ignore_ascii_case("json") || extension.eq_ignore_ascii_case("txt")
        });
    if known {
        path
    } else {
        let mut name = path.into_os_string();
        name.push(".");
        name.push(format.extension());
        PathBuf::from(name)
    }
}

/// Shows the system save dialog. `None` when the user cancels.
pub(crate) fn pick_save(
    owner: windows_sys::Win32::Foundation::HWND,
    language: Language,
) -> Option<(PathBuf, ExportFormat)> {
    use windows::{
        Win32::{
            Foundation::HWND,
            System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree},
            UI::Shell::{
                Common::COMDLG_FILTERSPEC, FOS_FORCEFILESYSTEM, FOS_OVERWRITEPROMPT,
                FOS_PATHMUSTEXIST, FileSaveDialog, IFileSaveDialog, SIGDN_FILESYSPATH,
            },
        },
        core::PCWSTR,
    };
    let title = wide(language.get(Key::ExportTitle));
    let json_name = wide(&format!("{} (*.json)", language.get(Key::ExportJson)));
    let text_name = wide(&format!("{} (*.txt)", language.get(Key::ExportText)));
    let json_pattern = wide("*.json");
    let text_pattern = wide("*.txt");
    let suggestion = wide("rtm-snapshot");
    let types = [
        COMDLG_FILTERSPEC {
            pszName: PCWSTR(json_name.as_ptr()),
            pszSpec: PCWSTR(json_pattern.as_ptr()),
        },
        COMDLG_FILTERSPEC {
            pszName: PCWSTR(text_name.as_ptr()),
            pszSpec: PCWSTR(text_pattern.as_ptr()),
        },
    ];
    // SAFETY: COM is initialized on the UI thread. The strings and filter specs outlive the
    // synchronous dialog calls; the dialog and the item are owned COM objects; the display
    // name is allocated by the shell and freed once with CoTaskMemFree after it is copied.
    unsafe {
        let dialog: IFileSaveDialog =
            CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        dialog
            .SetOptions(FOS_FORCEFILESYSTEM | FOS_OVERWRITEPROMPT | FOS_PATHMUSTEXIST)
            .ok()?;
        dialog.SetTitle(PCWSTR(title.as_ptr())).ok()?;
        dialog.SetFileTypes(&types).ok()?;
        dialog.SetFileTypeIndex(1).ok()?;
        dialog.SetFileName(PCWSTR(suggestion.as_ptr())).ok()?;
        dialog.Show(Some(HWND(owner))).ok()?;
        let index = dialog.GetFileTypeIndex().unwrap_or(1);
        let item = dialog.GetResult().ok()?;
        let name = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = name.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(name.0.cast_const().cast()));
        let path = path?;
        let format = format_for(&path, index);
        Some((with_extension(path, format), format))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_typed_extension_wins_over_the_chosen_type() {
        assert_eq!(format_for(Path::new("a.TXT"), 1), ExportFormat::Text);
        assert_eq!(format_for(Path::new("a.json"), 2), ExportFormat::Json);
    }

    #[test]
    fn without_an_extension_the_chosen_type_decides() {
        assert_eq!(format_for(Path::new("a"), 1), ExportFormat::Json);
        assert_eq!(format_for(Path::new("a"), 2), ExportFormat::Text);
        assert_eq!(format_for(Path::new("a.log"), 2), ExportFormat::Text);
    }

    #[test]
    fn a_missing_extension_is_added() {
        assert_eq!(
            with_extension(PathBuf::from("snap"), ExportFormat::Text),
            PathBuf::from("snap.txt")
        );
        assert_eq!(
            with_extension(PathBuf::from("snap.json"), ExportFormat::Json),
            PathBuf::from("snap.json")
        );
        assert_eq!(
            with_extension(PathBuf::from("snap.log"), ExportFormat::Json),
            PathBuf::from("snap.log.json")
        );
    }
}
