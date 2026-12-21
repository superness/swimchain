# Signs ONE file with Azure Trusted Signing. Tauri calls this through `bundle.windows.signCommand` (see release-desktop.yml) for each file
# it packs, including swimchain-desktop.exe and the uninstaller.
#
# It has to happen inside `tauri bundle`: Tauri may patch swimchain-desktop.exe while packing, which would break a signature made earlier.
# Credentials come from the environment (AZURE_TENANT_ID, AZURE_CLIENT_ID, AZURE_CLIENT_SECRET) and are never printed.
param([Parameter(Mandatory = $true)][string]$Path)
$ErrorActionPreference = 'Stop'

if (-not (Test-Path -LiteralPath $Path)) { throw "nothing to sign at $Path" }
$Path = (Resolve-Path -LiteralPath $Path).ProviderPath
$name = Split-Path $Path -Leaf

# sw.exe and the launcher apps arrive already signed; leave them alone.
if ((Get-AuthenticodeSignature -LiteralPath $Path).Status -eq 'Valid') { Write-Host "already signed: $name"; exit 0 }

$needed = 'AZURE_TENANT_ID', 'AZURE_CLIENT_ID', 'AZURE_CLIENT_SECRET', 'TRUSTED_SIGNING_ENDPOINT', 'TRUSTED_SIGNING_ACCOUNT', 'TRUSTED_SIGNING_PROFILE'
$missing = @($needed | Where-Object { -not [Environment]::GetEnvironmentVariable($_) })
if ($missing.Count) { throw "cannot sign ${name}: not set: $($missing -join ', ')" }

# The same module and version that azure/trusted-signing-action installs earlier in the job.
$version = '0.5.8'
if (-not (Get-Module -ListAvailable -Name TrustedSigning | Where-Object { $_.Version -eq $version })) {
  Install-Module -Name TrustedSigning -RequiredVersion $version -Force -Repository PSGallery -Scope CurrentUser
}
Import-Module TrustedSigning -RequiredVersion $version

Invoke-TrustedSigning -Endpoint $env:TRUSTED_SIGNING_ENDPOINT -CodeSigningAccountName $env:TRUSTED_SIGNING_ACCOUNT `
  -CertificateProfileName $env:TRUSTED_SIGNING_PROFILE -Files $Path -FileDigest SHA256 `
  -TimestampRfc3161 'http://timestamp.acs.microsoft.com' -TimestampDigest SHA256

$status = (Get-AuthenticodeSignature -LiteralPath $Path).Status
if ($status -ne 'Valid') { throw "$name is still $status after signing" }
Write-Host "signed: $name"
