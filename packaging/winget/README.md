# winget manifests

Template manifests (schema 1.10.0; the JSON schemas of 1.10.0, 1.12.0 and 1.28.0 exist in `microsoft/winget-cli`, and the fields used here are the same in all of them) for a portable zip package: `InstallerType: zip` with a nested `portable` installer, exposing the command alias `rtm`. There are x64 and arm64 installers.

The files contain the placeholders `__VERSION__`, `__DATE__`, `__X64_URL__`, `__X64_SHA256__`, `__ARM64_URL__` and `__ARM64_SHA256__`.

## Filling the placeholders

```powershell
cargo xtask package --winget                    # package x64, then write the manifests
cargo xtask package --manifests-only            # only write them, from the zips already in target/package
cargo xtask package --manifests-only --version 0.1.0 --base-url https://example.org/releases/v0.1.0
```

The command reads `target/package/RustTaskManager-<version>-x64.zip.sha256` and the arm64 one (both zips must exist: the ARM64 one comes from CI, download the release assets into `target/package`), and writes the filled manifests to `target/package/winget/<version>/`. The default URL is `https://github.com/Franz-89/RustTaskManager/releases/download/v<version>/<zip name>`; use `--base-url` to change the folder.

## Validate and test locally

```powershell
winget validate --manifest target\package\winget\<version>
winget settings --enable LocalManifestFiles
winget install --manifest target\package\winget\<version>
```

## Submission to the community repository

Submitting to `microsoft/winget-pkgs` requires that `InstallerUrl` is publicly downloadable without authentication. The GitHub repository is private today, so the release assets cannot be used as they are. The owner decides whether to make the repository (or the releases) public, host the zips elsewhere, or keep the manifests for a private winget source.

An unsigned executable may also trigger SmartScreen warnings; see the disabled signing steps in `.github/workflows/release.yml`.
