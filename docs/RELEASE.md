# RELEASE — packaging, signing, installing

The public Windows x64 alpha uses a portable ZIP. The separate MSIX packaging workflow is for installer testing
and signed distribution. Both use the CLI with embedded Silero VAD and ONNX Runtime.

## Portable prerelease

From a Windows x64 checkout, build and package the panel, CLI and fixture.

```powershell
cargo build --release --locked -p skynet-cli -p fixture-app
.\scripts\package-portable.ps1 -Version 0.1.0-alpha.6
.\scripts\test-portable.ps1 -Version 0.1.0-alpha.6
```

Publish the ZIP and the adjacent `.zip.sha256` file from `target\portable` together. Use a matching
`v0.1.0-alpha.6` tag. The archive contains three executables, a Turkish quick start, two README files, the Windows
evaluation plan, 26 allowlisted task definitions under `eval/tasks` and the
project and Silero VAD license notices. It excludes profiles, models outside the executable and signing material.
The portable build is unsigned. Some machines require the Visual C++ x64 runtime.
The [alpha.6 prerelease](https://github.com/ixayldz/skynet/releases/tag/v0.1.0-alpha.6) includes the native panel and CLI.
Check for all three binaries (`skynet-desktop.exe`, `skynet.exe`, `skynet-fixture.exe`) and both licenses.
Portable installs update manually. App Installer applies only to users who installed from the signed feed.

## Website

<https://ixayldz.github.io/skynet/> serves the `gh-pages` branch, which holds only the content of `site/`. The page links to one release ZIP and
shows copies of `docs/images/*-tr.png`; update both with every release. After a change to `site/` on `main`:

```powershell
git push origin "$(git subtree split --prefix site HEAD):refs/heads/gh-pages"
```

## Build a package

```
powershell -ExecutionPolicy Bypass -File scripts\package-msix.ps1 -TestCert
```

Needs the Windows 10/11 SDK (`makeappx.exe`, `signtool.exe`; the script picks the newest x64 copy). It builds
`target\release\skynet.exe` and `target\release\skynet-desktop.exe` (`-NoBuild` requires both), stages `target\msix\stage`, fills
`packaging\msix\AppxManifest.xml.in` (version = `[workspace.package] version` + `.0`), packs
`target\msix\Skynet_<version>_x64.msix` and signs it:

| Option | Signature |
|---|---|
| `-PfxPath cert.pfx` or env `SKYNET_SIGN_PFX`, password in env `SKYNET_SIGN_PFX_PASSWORD` | Real code-signing certificate, SHA-256, RFC 3161 timestamp (`-TimestampUrl`, default DigiCert). |
| `-TestCert` | Throwaway self-signed certificate made in memory (never put in a certificate store); only its public `skynet-test-cert.cer` is kept. |
| neither | Unsigned (Windows refuses to install it; useful to validate the manifest). |

`-Publisher` must equal the certificate subject exactly (default `CN=Skynet Dev`).

## CI

Build and test before making any signing secrets available. The release template uses a temporary
PFX unique to the signing step and removes it on success or failure. Use a dedicated, trusted Windows
runner for release signing. The portable ZIP contains no certificate or private signing material.
The [workflow templates](workflows/) are inactive. Maintainers with workflow permissions can review
and copy the desired templates to `.github/workflows/`. The release workflow then runs on `v*` tags or by hand to test, package, sign and upload the artifact
`skynet-msix`. Repository secrets `MSIX_PFX_BASE64` (base64 of the PFX) and `MSIX_PFX_PASSWORD` select real signing;
variable `MSIX_PUBLISHER` sets the subject. Without the secrets the build is test-signed and the `.cer` is uploaded too.

## Install
- Signed with a trusted certificate: double-click the `.msix` (App Installer) or `Add-AppxPackage Skynet_….msix`.
- Test-signed: a tester first trusts the certificate on purpose, in an elevated PowerShell:
  `Import-Certificate -FilePath skynet-test-cert.cer -CertStoreLocation Cert:\LocalMachine\TrustedPeople`, then
  installs. Remove it afterwards from `Cert:\LocalMachine\TrustedPeople`.
- Launch **Skynet** from Start or run `skynet` in a terminal. Both share the package identity.

## HTTPS installation and automatic updates

Run `.\scripts\test-appinstaller.ps1` offline to check package identity, URL generation, update triggers
and rejection of test-signed or invalid deployment URLs. This exercise uses a synthetic manifest.

For distribution, set the PFX environment variables above on a release host. Use the certificate's exact
subject, a fresh output directory per build and a stable HTTPS directory ending in a slash.

```powershell
.\scripts\package-msix.ps1 -Publisher 'CN=Example Publisher' -Version 1.0.0.0 -OutDir target\release-1.0.0.0 -DeploymentUri https://example.org/windows/
```

The script generates `Skynet.appinstaller` only after Windows validates the CA-issued package signature.
It rejects unsigned and test builds. The signing certificate must also be trusted on client machines.
Publish only the versioned MSIX first and then the installer file at the specified location.
Serve them as `application/msix` and `application/appinstaller` respectively. Keep the installer URL
stable and allow revalidation so clients see new releases. The script does not upload files.

Users open the downloaded **Skynet.appinstaller** with Windows App Installer and confirm Install.
Opening the MSIX directly skips feed registration. Windows checks for updates on launch and periodically
in the background, subject to device policy. Keep the package name, publisher and architecture unchanged
and increase the four-part version for every release.

For acceptance, install the first release on a clean Windows x64 test machine, open Skynet from Start
and run `skynet doctor`. Close both, publish a higher signed version and relaunch. Check
`(Get-AppxPackage Skynet.Agent).Version` after the update and verify the profile remains available.
Repeat with another release while Skynet stays closed to check background delivery.

## Packaged behaviour
- Full trust (`runFullTrust`): UI Automation, input injection, low-level hooks and capture work as unpackaged.
- `microphone` capability: Windows asks for microphone access on the first push-to-talk.
- MSIX redirects writes to `%APPDATA%`/`%LOCALAPPDATA%` into the package's private folder, so the packaged config,
  logs, runs and recipes live under `%LOCALAPPDATA%\Packages\Skynet.Agent_<hash>\LocalCache\…` (`skynet doctor`
  prints the usual paths; inside the package Windows maps them there). Keys in Credential Manager are shared with an
  unpackaged build.
- Elevated target windows still need the `uiAccess` build (T5.3); an MSIX cannot carry `uiAccess=true`.

## Optional UIAccess executable (T5.3)

This separate Windows x64 build requests UIAccess with `asInvoker`. The normal CLI and MSIX
remain unchanged. **Skynet still denies actions against elevated targets** under the context
checks in 06-SAFETY. This package cannot approve UAC prompts or change safety policy.

From a regular PowerShell session with the x64 Windows SDK and cached Rust dependencies,
check the manifest on a temporary copy of an existing release build, then sign a fresh build
with an existing code-signing identity in CurrentUser\My trusted by the destination machine.

```powershell
.\scripts\package-uiaccess.ps1 -CheckManifest
.\scripts\package-uiaccess.ps1 -Thumbprint '<40 hex digits>'
```

The signing command prints the verified executable path under `target\uiaccess` and its SHA-256.
It uses no exported key or password and omits timestamping for offline builds. Re-sign before
certificate expiry. Windows trust verification may require access to revocation services.
Do not provision a test root or relax Windows UIAccess policy.

### Manual installation and verification

1. Obtain the expected signer thumbprint and SHA-256 independently from the release operator.
   In regular PowerShell, set `$file` to the absolute executable path and run the checks below.
   Stop unless the status is Valid and both values match exactly.

   ```powershell
   $sig = Get-AuthenticodeSignature -LiteralPath $file
   $sig.Status
   $sig.SignerCertificate.Thumbprint
   (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash
   ```

2. Have an administrator create a **new** folder `C:\Program Files\Skynet UIAccess` on a
   standard installation and copy only `Skynet-UIAccess-signed.exe` there using Explorer.
   Reject existing folders, junctions and symbolic links. Verify in Properties > Security
   that ordinary users have read and execute access only. Keep the default inherited ACLs.
3. Repeat step 1 on the installed file before running anything. If any check fails, have
   the administrator remove the copy. From a regular terminal, run
   `& 'C:\Program Files\Skynet UIAccess\Skynet-UIAccess-signed.exe' doctor`.
   Check for normal startup without elevation. Confirm a request targeting an elevated
   test window is still refused and that the kill switch works in live mode.
4. To uninstall, close Skynet and have an administrator remove only the installed executable
   and its empty directory. No alias, service or certificate is installed.
