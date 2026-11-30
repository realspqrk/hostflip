# Windows release: Velopack (vpk 1.2.0) per-user installer from the cross-built hostflip.exe.
# Runs in the Windows VM on a local copy of the folder scripts/windows-vm.sh stages:
#   hostflip.exe, VERSION, metadata.json, pack-windows.ps1, velopack-win\ (earlier releases, optional).
# Output in velopack-win\: Hostflip-win-Setup.exe, Hostflip-win-Portable.zip,
#   Hostflip-<version>-full.nupkg, releases.win.json (+ delta when an earlier release is present).
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File pack-windows.ps1            signed
#   powershell -NoProfile -ExecutionPolicy Bypass -File pack-windows.ps1 -Unsigned  dry run
#
# Signed needs the owner's `az login` in this Windows session (Azure Trusted Signing; vpk brings
# signtool and the signing dlib). ASCII only: PowerShell 5.1 reads BOM-less scripts as ANSI.
param(
  [switch]$Unsigned,
  [string]$Exe = (Join-Path $PSScriptRoot 'hostflip.exe'),
  [string]$Version = '',
  [string]$OutputDir = (Join-Path $PSScriptRoot 'velopack-win'),
  [string]$Metadata = (Join-Path $PSScriptRoot 'metadata.json'),
  [string]$Icon = (Join-Path $PSScriptRoot 'hostflip.ico')
)
$ErrorActionPreference = 'Stop'

function Fail($m) { [Console]::Error.WriteLine("ERROR: $m"); exit 1 }
# Windows PowerShell 5.1 turns redirected stderr of a native tool into errors, fatal under Stop.
function Native([scriptblock]$Block) {
  $old = $ErrorActionPreference
  $ErrorActionPreference = 'Continue'
  try { & $Block } finally { $ErrorActionPreference = $old }
}

if (-not $Version) {
  $vf = Join-Path $PSScriptRoot 'VERSION'
  if (-not (Test-Path $vf)) { Fail 'No -Version and no VERSION file.' }
  $Version = (Get-Content $vf -TotalCount 1).Trim()
}
if ($Version -notmatch '^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$') { Fail "Bad version '$Version'." }
if (-not (Test-Path $Exe)) { Fail "Missing $Exe." }
if (-not (Test-Path $Icon)) { Fail "Missing $Icon." }

$vpk = (Get-Command vpk -ErrorAction SilentlyContinue).Source
if (-not $vpk) { $vpk = Join-Path $env:USERPROFILE '.dotnet\tools\vpk.exe' }
if (-not (Test-Path $vpk)) { Fail 'vpk not found: dotnet tool install -g vpk --version 1.2.0' }
$help = Native { & $vpk -h 2>&1 | Out-String }
if ($help -notmatch 'Velopack CLI 1\.2\.0') { Fail 'Need vpk 1.2.0.' }

$sign = @()
if (-not $Unsigned) {
  if (-not (Test-Path $Metadata)) { Fail "Missing $Metadata (Azure Trusted Signing metadata)." }
  $expires = Native { az account get-access-token --resource https://codesigning.azure.net --query expiresOn -o tsv 2>$null }
  if ($LASTEXITCODE -ne 0 -or -not $expires) { Fail 'No Azure login: the owner runs az login in this session.' }
  Write-Output "Azure token valid until $expires"
  $sign = @('--azureTrustedSignFile', $Metadata)
}

$stage = Join-Path $env:TEMP ('hostflip-pack-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $stage | Out-Null
New-Item -ItemType Directory -Path $OutputDir -Force | Out-Null
try {
  Copy-Item $Exe (Join-Path $stage 'hostflip.exe')
  $vpkArgs = @('-x', 'pack', '--packId', 'Hostflip', '--packVersion', $Version, '--packTitle', 'Hostflip',
    '--packAuthors', 'SPQRK IT-Services', '--packDir', $stage, '--mainExe', 'hostflip.exe', '--icon', $Icon,
    '--shortcuts', 'StartMenuRoot', '--channel', 'win', '-o', $OutputDir) + $sign
  Native { & $vpk @vpkArgs }
  if ($LASTEXITCODE -ne 0) { Fail "vpk pack failed ($LASTEXITCODE)." }
} finally {
  Remove-Item $stage -Recurse -Force -ErrorAction SilentlyContinue
}

$setup = Join-Path $OutputDir 'Hostflip-win-Setup.exe'
$portable = Join-Path $OutputDir 'Hostflip-win-Portable.zip'
if (-not $Unsigned) {
  $check = Join-Path $env:TEMP ('hostflip-check-' + [guid]::NewGuid().ToString('N'))
  try {
    Expand-Archive $portable $check
    $files = @(Get-Item $setup) + @(Get-ChildItem $check -Recurse -Filter *.exe)
    foreach ($f in $files) {
      $sig = Get-AuthenticodeSignature $f.FullName
      Write-Output ("{0} {1} {2}" -f $sig.Status, $sig.SignerCertificate.Subject, $f.Name)
      if ("$($sig.Status)" -ne 'Valid') { Fail "Not signed: $($f.FullName)" }
    }
  } finally {
    Remove-Item $check -Recurse -Force -ErrorAction SilentlyContinue
  }
}

$mode = ''
if ($Unsigned) { $mode = ', unsigned' }
Write-Output "Packed Hostflip $Version (win$mode) in ${OutputDir}:"
foreach ($n in @('Hostflip-win-Setup.exe', 'Hostflip-win-Portable.zip', "Hostflip-$Version-full.nupkg")) {
  $p = Join-Path $OutputDir $n
  if (Test-Path $p) { Write-Output ("{0}  {1}" -f (Get-FileHash $p -Algorithm SHA256).Hash.ToLower(), $n) }
}
exit 0
