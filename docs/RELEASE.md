# RELEASE — packaging, signing, installing

Jarvis ships as one signed MSIX (NFR-10): `jarvis.exe` (Silero VAD and ONNX Runtime are linked in), the README and
generated logos. No Python or Node runtime.

## Build a package

```
powershell -ExecutionPolicy Bypass -File scripts\package-msix.ps1 -TestCert
```

Needs the Windows 10/11 SDK (`makeappx.exe`, `signtool.exe`; the script picks the newest x64 copy). It builds
`target\release\jarvis.exe` (`-NoBuild` skips that), stages `target\msix\stage`, fills
`packaging\msix\AppxManifest.xml.in` (version = `[workspace.package] version` + `.0`), packs
`target\msix\Jarvis_<version>_x64.msix` and signs it:

| Option | Signature |
|---|---|
| `-PfxPath cert.pfx` or env `JARVIS_SIGN_PFX`, password in env `JARVIS_SIGN_PFX_PASSWORD` | Real code-signing certificate, SHA-256, RFC 3161 timestamp (`-TimestampUrl`, default DigiCert). |
| `-TestCert` | Throwaway self-signed certificate made in memory (never put in a certificate store); only its public `jarvis-test-cert.cer` is kept. |
| neither | Unsigned (Windows refuses to install it; useful to validate the manifest). |

`-Publisher` must equal the certificate subject exactly (default `CN=Jarvis Dev`).

## CI
`.github/workflows/release.yml` runs on `v*` tags and by hand: tests, package, sign, upload the artifact
`jarvis-msix`. Repository secrets `MSIX_PFX_BASE64` (base64 of the PFX) and `MSIX_PFX_PASSWORD` select real signing;
variable `MSIX_PUBLISHER` sets the subject. Without the secrets the build is test-signed and the `.cer` is uploaded too.

## Install
- Signed with a trusted certificate: double-click the `.msix` (App Installer) or `Add-AppxPackage Jarvis_….msix`.
- Test-signed: a tester first trusts the certificate on purpose, in an elevated PowerShell:
  `Import-Certificate -FilePath jarvis-test-cert.cer -CertStoreLocation Cert:\LocalMachine\TrustedPeople`, then
  installs. Remove it afterwards from `Cert:\LocalMachine\TrustedPeople`.
- Afterwards `jarvis` works in any terminal (execution alias). There is no Start menu tile until the desktop app
  (T3.4) exists.

## Packaged behaviour
- Full trust (`runFullTrust`): UI Automation, input injection, low-level hooks and capture work as unpackaged.
- `microphone` capability: Windows asks for microphone access on the first push-to-talk.
- MSIX redirects writes to `%APPDATA%`/`%LOCALAPPDATA%` into the package's private folder, so the packaged config,
  logs, runs and recipes live under `%LOCALAPPDATA%\Packages\Jarvis.Agent_<hash>\LocalCache\…` (`jarvis doctor`
  prints the usual paths; inside the package Windows maps them there). Keys in Credential Manager are shared with an
  unpackaged build.
- Elevated target windows still need the `uiAccess` build (T5.3); an MSIX cannot carry `uiAccess=true`.
