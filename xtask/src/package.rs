//! `cargo xtask package`: builds the release `rtm.exe`, zips it with the documentation and
//! licences, writes the bare executable and a `.sha256` file and optionally fills the winget
//! manifest templates.
//!
//! Only the standard library is used. The zip is written by `tar.exe` (bsdtar, shipped with
//! Windows 10 1803 and later) with `-a`, which picks the zip format from the `.zip` extension.

use std::{
    ffi::OsString,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

pub const PACKAGE_HELP: &str = "\
  cargo xtask package [--target x86_64|aarch64] [--version X] [--skip-build] [--winget] [--base-url <url>]
  cargo xtask package --manifests-only [--version X] [--base-url <url>]

Builds the release rtm.exe for the target (default x86_64), then writes
target/package/RustTaskManager-<version>-<arch>.zip (rtm.exe, README.md, LICENSE-MIT,
LICENSE-APACHE), a .sha256 file and the bare RustTaskManager-<version>-<arch>.exe next to it.
<arch> is x64 or arm64.
  --target X        x86_64 (x64) or aarch64 (arm64). The ARM64 build only cross-compiles on x64
                    when the MSVC ARM64 tools and the Rust target are installed.
  --version X       Package version (default: the workspace version in Cargo.toml).
  --skip-build      Reuse the release rtm.exe already built for the target (to sign it first).
  --winget          Also fill packaging/winget/*.yaml into target/package/winget/<version>/.
                    Needs the x64 and arm64 zips of that version in target/package.
  --manifests-only  Skip build and zip, only fill the winget manifests.
  --base-url <url>  Folder that will host the zips (default: the GitHub release of the tag).";

/// Repository that hosts the release assets (the public source repository).
const RELEASES_REPO_URL: &str = "https://github.com/Franz-89/RustTaskManager";
const PACKAGE_FILES: [&str; 4] = ["rtm.exe", "README.md", "LICENSE-MIT", "LICENSE-APACHE"];
const WINGET_TEMPLATES: [&str; 3] = [
    "Franz-89.RustTaskManager.yaml",
    "Franz-89.RustTaskManager.installer.yaml",
    "Franz-89.RustTaskManager.locale.en-US.yaml",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arch {
    X64,
    Arm64,
}

impl Arch {
    pub const ALL: [Self; 2] = [Self::X64, Self::Arm64];

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "x86_64" | "x64" => Some(Self::X64),
            "aarch64" | "arm64" => Some(Self::Arm64),
            _ => None,
        }
    }

    /// The label used in file names and winget manifests.
    pub const fn label(self) -> &'static str {
        match self {
            Self::X64 => "x64",
            Self::Arm64 => "arm64",
        }
    }

    pub const fn triple(self) -> &'static str {
        match self {
            Self::X64 => "x86_64-pc-windows-msvc",
            Self::Arm64 => "aarch64-pc-windows-msvc",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct PackageOptions {
    pub arch: Arch,
    pub version: Option<String>,
    pub skip_build: bool,
    pub winget: bool,
    pub manifests_only: bool,
    pub base_url: Option<String>,
}

pub fn parse_package_args(
    args: impl IntoIterator<Item = OsString>,
) -> Result<Option<PackageOptions>, String> {
    let mut args = args.into_iter();
    let mut options = PackageOptions {
        arch: Arch::X64,
        version: None,
        skip_build: false,
        winget: false,
        manifests_only: false,
        base_url: None,
    };
    while let Some(flag) = args.next() {
        let flag = flag.to_string_lossy().into_owned();
        let mut value = |name: &str| {
            args.next()
                .and_then(|value| value.into_string().ok())
                .filter(|value| !value.is_empty() && !value.starts_with("--"))
                .ok_or_else(|| format!("{name} requires a value"))
        };
        match flag.as_str() {
            "-h" | "--help" => return Ok(None),
            "--target" => {
                let text = value("--target")?;
                options.arch = Arch::parse(&text)
                    .ok_or_else(|| format!("unknown target {text}; use x86_64 or aarch64"))?;
            }
            "--version" => options.version = Some(normalize_version(&value("--version")?)?),
            "--base-url" => {
                options.base_url = Some(value("--base-url")?.trim_end_matches('/').to_owned());
            }
            "--skip-build" => options.skip_build = true,
            "--winget" => options.winget = true,
            "--manifests-only" => options.manifests_only = true,
            _ => {
                return Err(format!(
                    "unknown option {flag}; see cargo xtask package --help"
                ));
            }
        }
    }
    if options.manifests_only {
        options.winget = true;
    }
    Ok(Some(options))
}

/// Strips a leading `v` and rejects anything that is not a plain version string.
pub fn normalize_version(text: &str) -> Result<String, String> {
    let version = text.strip_prefix('v').unwrap_or(text);
    let valid = !version.is_empty()
        && version.starts_with(|c: char| c.is_ascii_digit())
        && version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'));
    if valid {
        Ok(version.to_owned())
    } else {
        Err(format!("invalid version {text:?}"))
    }
}

pub fn zip_name(version: &str, arch: Arch) -> String {
    format!("RustTaskManager-{version}-{}.zip", arch.label())
}

pub fn exe_name(version: &str, arch: Arch) -> String {
    format!("RustTaskManager-{version}-{}.exe", arch.label())
}

/// The version of `[workspace.package]` in the root `Cargo.toml`.
pub fn workspace_version(cargo_toml: &str) -> Option<String> {
    let mut in_section = false;
    for line in cargo_toml.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_section = line == "[workspace.package]";
        } else if in_section && let Some(rest) = line.strip_prefix("version") {
            let text = rest.trim_start().strip_prefix('=')?.trim();
            return text
                .strip_prefix('"')
                .and_then(|text| text.split('"').next())
                .map(str::to_owned);
        }
    }
    None
}

/// Replaces every `(placeholder, value)` pair and fails if a `__PLACEHOLDER__` is left over.
pub fn fill_template(template: &str, values: &[(&str, &str)]) -> Result<String, String> {
    let mut text = template.to_owned();
    for (key, value) in values {
        text = text.replace(key, value);
    }
    let leftover = text.lines().find(|line| {
        !line.trim_start().starts_with('#')
            && line.split_whitespace().any(|word| {
                word.len() > 4
                    && word.starts_with("__")
                    && word.ends_with("__")
                    && word[2..word.len() - 2]
                        .chars()
                        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
            })
    });
    match leftover {
        Some(line) => Err(format!("unfilled placeholder in: {}", line.trim())),
        None => Ok(text),
    }
}

/// `YYYY-MM-DD` of a Unix time (proleptic Gregorian calendar, UTC).
pub fn civil_date(unix_seconds: u64) -> String {
    let days = i64::try_from(unix_seconds / 86_400).unwrap_or(0) + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// SHA-256 of `data` as lowercase hex.
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut padded = data.to_vec();
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    for block in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (index, word) in block.as_chunks::<4>().0.iter().enumerate() {
            w[index] = u32::from_be_bytes(*word);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let choose = (e & f) ^ (!e & g);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(choose)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let majority = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(majority);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (slot, value) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *slot = slot.wrapping_add(value);
        }
    }
    let mut text = String::with_capacity(64);
    for word in state {
        let _ = write!(text, "{word:08x}");
    }
    text
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
}

fn tar_program() -> PathBuf {
    // `tar` on PATH can be GNU tar (Git for Windows), which cannot write zip files: use
    // the bsdtar that ships with Windows.
    match std::env::var_os("SystemRoot") {
        Some(root) => Path::new(&root).join("System32").join("tar.exe"),
        None => PathBuf::from("tar"),
    }
}

pub fn run(options: &PackageOptions) -> Result<(), Box<dyn std::error::Error>> {
    let root = repo_root();
    let version = match &options.version {
        Some(version) => version.clone(),
        None => workspace_version(&fs::read_to_string(root.join("Cargo.toml"))?)
            .ok_or("could not read the workspace version from Cargo.toml")?,
    };
    let out_dir = root.join("target").join("package");
    fs::create_dir_all(&out_dir)?;
    if !options.manifests_only {
        let zip = build_package(&root, &out_dir, &version, options.arch, options.skip_build)?;
        println!("package: {}", zip.display());
    }
    if options.winget {
        let folder = write_winget(&root, &out_dir, &version, options.base_url.as_deref())?;
        println!("winget manifests: {}", folder.display());
    }
    Ok(())
}

fn build_package(
    root: &Path,
    out_dir: &Path,
    version: &str,
    arch: Arch,
    skip_build: bool,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    if !skip_build {
        let status = Command::new(cargo)
            .current_dir(root)
            .args(["build", "--release", "-p", "rtm", "--target", arch.triple()])
            .status()?;
        if !status.success() {
            return Err(format!("cargo build failed for {}", arch.triple()).into());
        }
    }
    let exe = root
        .join("target")
        .join(arch.triple())
        .join("release")
        .join("rtm.exe");

    let stage = out_dir.join(format!("stage-{}", arch.label()));
    if stage.exists() {
        fs::remove_dir_all(&stage)?;
    }
    fs::create_dir_all(&stage)?;
    fs::copy(&exe, stage.join("rtm.exe"))
        .map_err(|error| format!("could not copy {}: {error}", exe.display()))?;
    for name in &PACKAGE_FILES[1..] {
        fs::copy(root.join(name), stage.join(name))
            .map_err(|error| format!("could not copy {name}: {error}"))?;
    }

    let zip = out_dir.join(zip_name(version, arch));
    if zip.exists() {
        fs::remove_file(&zip)?;
    }
    let status = Command::new(tar_program())
        .args(["-a", "-c", "-f"])
        .arg(&zip)
        .arg("-C")
        .arg(&stage)
        .args(PACKAGE_FILES)
        .status()
        .map_err(|error| format!("could not run tar.exe (Windows 10 1803 or later): {error}"))?;
    if !status.success() {
        return Err("tar.exe failed to create the zip".into());
    }
    let bare_exe = out_dir.join(exe_name(version, arch));
    fs::copy(stage.join("rtm.exe"), &bare_exe)
        .map_err(|error| format!("could not copy {}: {error}", bare_exe.display()))?;
    fs::remove_dir_all(&stage)?;

    let hash = sha256_hex(&fs::read(&zip)?);
    let name = zip_name(version, arch);
    fs::write(
        out_dir.join(format!("{name}.sha256")),
        format!("{hash} *{name}\n"),
    )?;
    println!("exe: {}", bare_exe.display());
    println!("sha256: {hash}");
    Ok(zip)
}

fn read_hash(out_dir: &Path, version: &str, arch: Arch) -> Result<String, String> {
    let name = zip_name(version, arch);
    let path = out_dir.join(format!("{name}.sha256"));
    let text = fs::read_to_string(&path).map_err(|error| {
        format!(
            "missing {} ({error}); build the {} zip first",
            path.display(),
            arch.label()
        )
    })?;
    let hash = text.split_whitespace().next().unwrap_or_default();
    if hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()) {
        Ok(hash.to_ascii_uppercase())
    } else {
        Err(format!("{} does not contain a SHA-256", path.display()))
    }
}

fn write_winget(
    root: &Path,
    out_dir: &Path,
    version: &str,
    base_url: Option<&str>,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let base = base_url.map_or_else(
        || format!("{RELEASES_REPO_URL}/releases/download/v{version}"),
        str::to_owned,
    );
    let [x64, arm64] = Arch::ALL;
    let x64_url = format!("{base}/{}", zip_name(version, x64));
    let arm64_url = format!("{base}/{}", zip_name(version, arm64));
    let x64_hash = read_hash(out_dir, version, x64)?;
    let arm64_hash = read_hash(out_dir, version, arm64)?;
    let date = civil_date(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs());
    let values = [
        ("__VERSION__", version),
        ("__DATE__", date.as_str()),
        ("__X64_URL__", x64_url.as_str()),
        ("__X64_SHA256__", x64_hash.as_str()),
        ("__ARM64_URL__", arm64_url.as_str()),
        ("__ARM64_SHA256__", arm64_hash.as_str()),
    ];
    let folder = out_dir.join("winget").join(version);
    fs::create_dir_all(&folder)?;
    for name in WINGET_TEMPLATES {
        let template = fs::read_to_string(root.join("packaging").join("winget").join(name))?;
        fs::write(folder.join(name), fill_template(&template, &values)?)?;
    }
    Ok(folder)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Option<PackageOptions>, String> {
        parse_package_args(args.iter().map(OsString::from))
    }

    #[test]
    fn defaults_to_x64() {
        let options = parse(&[]).unwrap().unwrap();
        assert_eq!(options.arch, Arch::X64);
        assert_eq!(options.version, None);
        assert!(!options.winget && !options.manifests_only && !options.skip_build);
    }

    #[test]
    fn parses_target_version_and_winget() {
        let options = parse(&["--target", "aarch64", "--version", "v1.2.3", "--winget"])
            .unwrap()
            .unwrap();
        assert_eq!(options.arch, Arch::Arm64);
        assert_eq!(options.version.as_deref(), Some("1.2.3"));
        assert!(options.winget);
        let options = parse(&["--manifests-only", "--base-url", "https://x.org/a/"])
            .unwrap()
            .unwrap();
        assert!(options.winget && options.manifests_only);
        assert!(parse(&["--skip-build"]).unwrap().unwrap().skip_build);
        assert_eq!(options.base_url.as_deref(), Some("https://x.org/a"));
    }

    #[test]
    fn rejects_bad_arguments() {
        assert!(parse(&["--target", "riscv"]).is_err());
        assert!(parse(&["--target"]).is_err());
        assert!(parse(&["--version", "--winget"]).is_err());
        assert!(parse(&["--version", "../x"]).is_err());
        assert!(parse(&["--nope"]).is_err());
        assert!(parse(&["--help"]).unwrap().is_none());
    }

    #[test]
    fn names_follow_the_arch_label() {
        assert_eq!(
            zip_name("0.1.0", Arch::X64),
            "RustTaskManager-0.1.0-x64.zip"
        );
        assert_eq!(
            zip_name("0.1.0", Arch::Arm64),
            "RustTaskManager-0.1.0-arm64.zip"
        );
        assert_eq!(Arch::Arm64.triple(), "aarch64-pc-windows-msvc");
        assert_eq!(Arch::parse("x86_64"), Some(Arch::X64));
    }

    #[test]
    fn exe_name_matches_the_updater() {
        assert_eq!(
            exe_name("0.4.0", Arch::X64),
            "RustTaskManager-0.4.0-x64.exe"
        );
        assert_eq!(
            exe_name("0.4.0", Arch::Arm64),
            "RustTaskManager-0.4.0-arm64.exe"
        );
    }

    #[test]
    fn reads_the_workspace_version() {
        let toml = "[workspace]\nmembers = []\n\n[workspace.package]\nedition = \"2024\"\nversion = \"0.4.2\"\n\n[other]\nversion = \"9\"\n";
        assert_eq!(workspace_version(toml).as_deref(), Some("0.4.2"));
        assert_eq!(workspace_version("[package]\nversion = \"1\"\n"), None);
    }

    #[test]
    fn fills_templates_and_flags_leftovers() {
        let template = "# __COMMENT__\nV: __VERSION__\nU: __X64_URL__\n";
        let filled =
            fill_template(template, &[("__VERSION__", "1"), ("__X64_URL__", "u")]).unwrap();
        assert_eq!(filled, "# __COMMENT__\nV: 1\nU: u\n");
        assert!(fill_template(template, &[("__VERSION__", "1")]).is_err());
    }

    #[test]
    fn formats_dates() {
        assert_eq!(civil_date(0), "1970-01-01");
        assert_eq!(civil_date(1_781_568_000), "2026-06-16");
        assert_eq!(civil_date(951_782_400), "2000-02-29");
    }

    #[test]
    fn sha256_matches_known_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(&[b'a'; 1000]),
            "41edece42d63e8d9bf515a9ba6932e1c20cbc9f5a5d134645adb5db1b9737ea3"
        );
    }
}
