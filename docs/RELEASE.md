# RELEASE — packaging, signing, installing

The public Windows x64 alpha uses a portable ZIP. The separate MSIX packaging workflow is for installer testing
and signed distribution. Both use the CLI with embedded Silero VAD and ONNX Runtime.

## Portable prerelease

From a Windows x64 checkout, build and package both executables.

```powershell
cargo build --release --locked -p skynet-cli -p fixture-app
.\scripts\package-portable.ps1 -Version 0.1.0-alpha.1
```

Publish the ZIP and the adjacent `.zip.sha256` file from `target\portable` together. Use a matching
`v0.1.0-alpha.1` tag. The archive contains both executables, a Turkish quick start, two README files and the
project and Silero VAD license notices. It excludes profiles, models outside the executable and signing material.
The portable build is unsigned. Some machines require the Visual C++ x64 runtime.

## Build a package

```
powershell -ExecutionPolicy Bypass -File scripts\package-msix.ps1 -TestCert
```

Needs the Windows 10/11 SDK (`makeappx.exe`, `signtool.exe`; the script picks the newest x64 copy). It builds
`target\release\skynet.exe` (`-NoBuild` skips that), stages `target\msix\stage`, fills
`packaging\msix\AppxManifest.xml.in` (version = `[workspace.package] version` + `.0`), packs
`target\msix\Skynet_<version>_x64.msix` and signs it:

| Option | Signature |
|---|---|
| `-PfxPath cert.pfx` or env `SKYNET_SIGN_PFX`, password in env `SKYNET_SIGN_PFX_PASSWORD` | Real code-signing certificate, SHA-256, RFC 3161 timestamp (`-TimestampUrl`, default DigiCert). |
| `-TestCert` | Throwaway self-signed certificate made in memory (never put in a certificate store); only its public `skynet-test-cert.cer` is kept. |
| neither | Unsigned (Windows refuses to install it; useful to validate the manifest). |

`-Publisher` must equal the certificate subject exactly (default `CN=Skynet Dev`).

## CI
The [workflow templates](workflows/) are inactive. Maintainers with workflow permissions can review
and copy the desired templates to `.github/workflows/`. The release workflow then runs on `v*` tags or by hand to test, package, sign and upload the artifact
`skynet-msix`. Repository secrets `MSIX_PFX_BASE64` (base64 of the PFX) and `MSIX_PFX_PASSWORD` select real signing;
variable `MSIX_PUBLISHER` sets the subject. Without the secrets the build is test-signed and the `.cer` is uploaded too.

## Install
- Signed with a trusted certificate: double-click the `.msix` (App Installer) or `Add-AppxPackage Skynet_….msix`.
- Test-signed: a tester first trusts the certificate on purpose, in an elevated PowerShell:
  `Import-Certificate -FilePath skynet-test-cert.cer -CertStoreLocation Cert:\LocalMachine\TrustedPeople`, then
  installs. Remove it afterwards from `Cert:\LocalMachine\TrustedPeople`.
- Afterwards `skynet` works in any terminal (execution alias). There is no Start menu tile until the desktop app
  (T3.4) exists.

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
