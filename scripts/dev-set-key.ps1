# Prompts for an API key with a hidden field and stores it as a user environment variable.
# Development helper until `skynet keys set <vendor>` (Credential Manager) exists (T1.13).
# The key is never printed. Usage:
#   powershell -ExecutionPolicy Bypass -File .\scripts\dev-set-key.ps1 DEEPSEEK_API_KEY
param(
    [Parameter(Mandatory = $true)]
    [ValidatePattern('^[A-Z][A-Z0-9_]*_API_KEY$')]
    [string]$Name
)

$secure = Read-Host "Paste your $Name (hidden), then press Enter" -AsSecureString
$bstr = [Runtime.InteropServices.Marshal]::SecureStringToBSTR($secure)
try {
    $plain = [Runtime.InteropServices.Marshal]::PtrToStringBSTR($bstr).Trim()
} finally {
    [Runtime.InteropServices.Marshal]::ZeroFreeBSTR($bstr)
}
if ([string]::IsNullOrEmpty($plain)) {
    Write-Host "Nothing entered; $Name was not changed."
    exit 1
}
[Environment]::SetEnvironmentVariable($Name, $plain, 'User')
$length = $plain.Length
$plain = $null
Write-Host "Saved $Name ($length characters). Open a NEW terminal for programs to see it."
