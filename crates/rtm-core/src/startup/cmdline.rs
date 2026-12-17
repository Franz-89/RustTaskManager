//! Turning a stored command line into the executable it starts.

use std::path::{Path, PathBuf};

/// Expands `%NAME%` references using `lookup`. Unknown names are left as written.
pub(super) fn expand_env(s: &str, lookup: impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) if end > 0 => match lookup(&after[..end]) {
                Some(value) => {
                    out.push_str(&value);
                    rest = &after[end + 1..];
                }
                None => {
                    out.push('%');
                    rest = after;
                }
            },
            _ => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn first_token_and_rest(s: &str) -> (&str, &str) {
    let s = s.trim_start();
    if let Some(stripped) = s.strip_prefix('"') {
        return match stripped.find('"') {
            Some(end) => (&stripped[..end], &stripped[end + 1..]),
            None => (stripped, ""),
        };
    }
    match s.find(char::is_whitespace) {
        Some(i) => (&s[..i], &s[i..]),
        None => (s, ""),
    }
}

/// Finds the executable of an already expanded command line.
///
/// - A quoted first token is the path.
/// - Otherwise the longest-prefix rule used by `CreateProcess`: the shortest run of
///   whitespace-separated tokens that names an existing file (with or without `.exe`)
///   wins, so `C:\Program Files\X\x.exe /s` works unquoted. When nothing exists, the first
///   token is returned.
/// - `rundll32.exe <dll>,<entry>` resolves to the DLL, since that is the code that runs.
///
/// `exists` reports whether a path is an existing file.
pub(super) fn image_of(command: &str, exists: &impl Fn(&Path) -> bool) -> Option<PathBuf> {
    let command = command.trim();
    if command.is_empty() {
        return None;
    }
    let exe = if command.starts_with('"') {
        PathBuf::from(first_token_and_rest(command).0)
    } else {
        unquoted_image(command, exists)
    };
    let is_rundll = exe.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
        n.eq_ignore_ascii_case("rundll32.exe") || n.eq_ignore_ascii_case("rundll32")
    });
    if is_rundll {
        let (arg, _) = first_token_and_rest(first_token_and_rest(command).1);
        let dll = arg.split(',').next().unwrap_or(arg).trim_matches('"');
        if !dll.is_empty() && !dll.starts_with('/') {
            return Some(PathBuf::from(dll));
        }
    }
    Some(exe)
}

fn unquoted_image(command: &str, exists: &impl Fn(&Path) -> bool) -> PathBuf {
    let mut ends: Vec<usize> = command
        .char_indices()
        .filter(|(_, c)| c.is_whitespace())
        .map(|(i, _)| i)
        .collect();
    ends.push(command.len());
    for end in ends {
        let candidate = &command[..end];
        let p = Path::new(candidate);
        if exists(p) {
            return p.to_path_buf();
        }
        let with_exe = PathBuf::from(format!("{candidate}.exe"));
        if exists(&with_exe) {
            return with_exe;
        }
    }
    // Nothing exists (uninstalled, other user's profile): prefer the first token that ends
    // like an executable so `C:\Program Files\X\x.exe /s` is not cut at the first space.
    let lower = command.to_ascii_lowercase();
    for ext in [".exe", ".com", ".bat", ".cmd", ".dll"] {
        if let Some(i) = lower.find(ext) {
            let end = i + ext.len();
            if command[end..]
                .chars()
                .next()
                .is_none_or(char::is_whitespace)
            {
                return PathBuf::from(&command[..end]);
            }
        }
    }
    PathBuf::from(first_token_and_rest(command).0)
}

/// Resolves a bare file name (`rundll32.exe`) through the Windows directories and `PATH`.
pub(super) fn resolve_relative(path: &Path, exists: &impl Fn(&Path) -> bool) -> PathBuf {
    if path.components().count() != 1 {
        return path.to_path_buf();
    }
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let mut dirs = vec![PathBuf::from(&root).join("System32"), PathBuf::from(&root)];
    if let Some(p) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&p));
    }
    for dir in dirs {
        let c = dir.join(path);
        if exists(&c) {
            return c;
        }
        if c.extension().is_none() {
            let c = c.with_extension("exe");
            if exists(&c) {
                return c;
            }
        }
    }
    path.to_path_buf()
}

/// Expands, parses and resolves `command` against the real file system.
pub(super) fn resolve_image(command: &str) -> Option<PathBuf> {
    let expanded = expand_env(command, |n| std::env::var(n).ok());
    let exists = |p: &Path| p.is_file();
    let image = image_of(&expanded, &exists)?;
    Some(resolve_relative(&image, &exists))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fs(files: &'static [&'static str]) -> impl Fn(&Path) -> bool {
        move |p: &Path| files.iter().any(|f| Path::new(f) == p)
    }

    #[test]
    fn expands_environment_variables() {
        let lookup = |n: &str| (n == "APPDATA").then(|| r"C:\Users\x\AppData\Roaming".to_string());
        assert_eq!(
            expand_env(r"%APPDATA%\a.exe --x", lookup),
            r"C:\Users\x\AppData\Roaming\a.exe --x"
        );
        assert_eq!(expand_env("100%", lookup), "100%");
        assert_eq!(expand_env("%NOPE%\\a", lookup), "%NOPE%\\a");
        assert_eq!(expand_env("%%x", lookup), "%%x");
    }

    #[test]
    fn quoted_path_with_arguments() {
        let none = fs(&[]);
        assert_eq!(
            image_of(r#""C:\Program Files\A B\a.exe" --minimized"#, &none),
            Some(PathBuf::from(r"C:\Program Files\A B\a.exe"))
        );
    }

    #[test]
    fn unquoted_path_with_spaces_uses_existing_file() {
        let files = fs(&[r"C:\Program Files\A B\a.exe"]);
        assert_eq!(
            image_of(r"C:\Program Files\A B\a.exe /silent", &files),
            Some(PathBuf::from(r"C:\Program Files\A B\a.exe"))
        );
        // Extension omitted.
        assert_eq!(
            image_of(r"C:\Program Files\A B\a /silent", &files),
            Some(PathBuf::from(r"C:\Program Files\A B\a.exe"))
        );
    }

    #[test]
    fn unquoted_missing_file_falls_back_to_first_token() {
        let none = fs(&[]);
        assert_eq!(
            image_of(r"C:\x\app.exe -a b", &none),
            Some(PathBuf::from(r"C:\x\app.exe"))
        );
        assert_eq!(image_of("   ", &none), None);
        assert_eq!(
            image_of(r"C:\Program Files\Gone App\x.exe --a", &none),
            Some(PathBuf::from(r"C:\Program Files\Gone App\x.exe"))
        );
    }

    #[test]
    fn rundll32_resolves_to_the_dll() {
        let none = fs(&[]);
        assert_eq!(
            image_of(r"rundll32.exe C:\x\y.dll,Entry arg", &none),
            Some(PathBuf::from(r"C:\x\y.dll"))
        );
        assert_eq!(
            image_of(
                r#""C:\Windows\System32\rundll32.exe" "C:\x y\z.dll",Run"#,
                &none
            ),
            Some(PathBuf::from(r"C:\x y\z.dll"))
        );
        assert_eq!(
            image_of("rundll32.exe /?", &none),
            Some(PathBuf::from("rundll32.exe"))
        );
    }

    #[test]
    fn relative_names_resolve_in_windows_directories() {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        let expected = PathBuf::from(&root).join("System32").join("cmd.exe");
        let found = {
            let e = expected.clone();
            move |p: &Path| p == e
        };
        assert_eq!(resolve_relative(Path::new("cmd.exe"), &found), expected);
        assert_eq!(
            resolve_relative(Path::new(r"C:\a\b.exe"), &found),
            PathBuf::from(r"C:\a\b.exe")
        );
    }
}
