# Checks that every .exe and .dll under a folder is signed. Point it at an INSTALLED or unpacked copy of the app: that is what reaches a
# user's disk. Checking the build folder instead is how 0.1.17 shipped an unsigned swimchain-desktop.exe behind an "all signed" message.
param([Parameter(Mandatory = $true)][string]$Folder)
$ErrorActionPreference = 'Stop'

$files = @(Get-ChildItem -LiteralPath $Folder -Recurse -File | Where-Object { $_.Extension -in '.exe', '.dll' })
if (-not ($files | Where-Object { $_.Name -eq 'swimchain-desktop.exe' })) { throw "no swimchain-desktop.exe under $Folder - nothing was unpacked" }

$bad = @()
foreach ($f in $files) {
  $s = Get-AuthenticodeSignature -LiteralPath $f.FullName
  '{0,-12} {1}' -f $s.Status, $f.Name
  if ($s.Status -ne 'Valid') { $bad += $f.Name }
}
if ($bad.Count) { throw "$($bad.Count) of $($files.Count) programs are NOT signed: $($bad -join ', ')" }
Write-Host "all $($files.Count) programs signed"
