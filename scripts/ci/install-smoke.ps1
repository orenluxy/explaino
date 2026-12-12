<#
 Silent install smoke test for the NSIS installer (PLAN section 13, check 1).
 Usage: pwsh scripts/ci/install-smoke.ps1 -Installer <path to setup .exe> [-AliveSeconds 5] [-StrictData]
 Steps: snapshot -> silent install to a temp per-user dir -> assert files/uninstall key -> launch, stay alive
        -> stop -> silent uninstall -> assert nothing left behind. Exit 0 = pass, 1 = fail.
 UNVERIFIED (never run against a real Tauri NSIS installer): the flags `/S` (silent) and `/D=<dir>` (install dir,
 must be the LAST argument, unquoted), that the uninstaller is `<dir>\uninstall.exe`, that it accepts `/S`, that
 it may re-launch itself from %TEMP% and return early (so we poll), and that Tauri's currentUser mode writes its
 uninstall key under HKCU. Each assumption fails loudly with its own message.
 Also checked after uninstall: desktop shortcuts (user + public), new HKCU\Software\<publisher> keys, HKLM uninstall keys.
 Two passes (task I1): pass "keep" uninstalls with plain `/S` and ASSERTS the app-data folders
 (%LOCALAPPDATA%\<identifier>, %APPDATA%\<identifier>) survive (a sentinel file is planted there before the uninstall);
 pass "delete" uninstalls with `/S /DELETEAPPDATA` (Tauri NSIS switch, same code path as the checkbox) and ASSERTS both
 folders are gone. Data created by the app itself is still reported as INFO. -StrictData additionally fails on any
 new app-data folder other than the identifier folders after the keep pass.
 Before the passes the script reads the rendered installer.nsi (-NsisDir) and the Tauri NSIS language files and asserts
 the configured install mode, WebView2 mode and Hebrew+English languages (+ RTL flag of Hebrew). These are config/script
 evidence, NOT proof that a machine without WebView2 gets the runtime, and NOT a rendering test of the RTL UI.
#>
param(
  [Parameter(Mandatory = $true)][string]$Installer,
  [int]$AliveSeconds = 5,
  [int]$TimeoutSeconds = 120,
  [switch]$StrictData,
  [string]$Config = (Join-Path $PSScriptRoot '..\..\src-tauri\tauri.conf.json'),
  [string]$NsisDir = (Join-Path $PSScriptRoot '..\..\target\release\bundle\nsis')
)
$ErrorActionPreference = 'Stop'
$script:failures = New-Object System.Collections.Generic.List[string]
function Fail([string]$m) { Write-Host "FAIL: $m"; $script:failures.Add($m) | Out-Null }
function Step([string]$m) { Write-Host "== $m" }

$uninstRoot = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall'
$runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$startMenu = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs'
$hklmUninst = @('HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall', 'HKLM:\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall')
$desktops = @([Environment]::GetFolderPath('Desktop'), [Environment]::GetFolderPath('CommonDesktopDirectory')) | Where-Object { $_ }
function Snap {
  [pscustomobject]@{
    Desktop      = @($desktops | ForEach-Object { Get-ChildItem $_ -Force -ErrorAction SilentlyContinue } | ForEach-Object { $_.FullName } | Sort-Object)
    HkcuSoftware = @(Get-ChildItem 'HKCU:\Software' -ErrorAction SilentlyContinue | ForEach-Object { $_.PSChildName } | Sort-Object)
    HklmUninstall = @($hklmUninst | ForEach-Object { Get-ChildItem $_ -ErrorAction SilentlyContinue } | ForEach-Object { $_.Name } | Sort-Object)
    Uninstall = @(Get-ChildItem $uninstRoot -ErrorAction SilentlyContinue | ForEach-Object { $_.PSChildName } | Sort-Object)
    Run       = @((Get-ItemProperty $runKey -ErrorAction SilentlyContinue).PSObject.Properties |
                  Where-Object { $_.Name -notmatch '^PS' } | ForEach-Object { $_.Name } | Sort-Object)
    StartMenu = @(Get-ChildItem $startMenu -Recurse -ErrorAction SilentlyContinue | ForEach-Object { $_.FullName } | Sort-Object)
  }
}
function Added($before, $after) { @($after | Where-Object { $before -notcontains $_ }) }

$identifier = (Get-Content -LiteralPath $Config -Raw | ConvertFrom-Json).identifier
if (-not $identifier) { Write-Host "FAIL: no identifier in $Config"; exit 1 }
$dataDirs = @((Join-Path $env:LOCALAPPDATA $identifier), (Join-Path $env:APPDATA $identifier))
$decoy = Join-Path $env:LOCALAPPDATA ($identifier + '.decoy')
# SAFETY: this script plants and deletes files in these folders. Refuse to start if any exists (real user data on a
# dev PC). Nothing destructive runs before this check.
$existing = @(($dataDirs + $decoy) | Where-Object { Test-Path -LiteralPath $_ })
if ($existing.Count -gt 0) {
  Write-Host "FAIL: refusing to run, these folders already exist and could hold real user data: $($existing -join '; '). Remove them yourself and re-run."
  exit 1
}

function Check-InstallerConfig {
  Step "installer config evidence (rendered installer.nsi)"
  $nsi = @(Get-ChildItem -Path (Join-Path $PSScriptRoot '..\..\target') -Filter installer.nsi -Recurse -File -ErrorAction SilentlyContinue |
    Where-Object { $_.FullName -match '[\\/]x64[\\/]' } | Sort-Object LastWriteTime -Descending)
  if ($nsi.Count -lt 1) { Fail "rendered installer.nsi not found under target/ (cannot show install mode / WebView2 / languages)"; return }
  $text = Get-Content -LiteralPath $nsi[0].FullName -Raw
  Write-Host "installer.nsi: $($nsi[0].FullName)"
  foreach ($d in 'INSTALLMODE','INSTALLWEBVIEW2MODE','DISPLAYLANGUAGESELECTOR') {
    $m = [regex]::Match($text, "(?m)^!define $d `"([^`"]*)`"")
    Write-Host "  $d = $($m.Groups[1].Value)"
  }
  if ($text -notmatch '(?m)^!define INSTALLMODE "currentUser"') { Fail "INSTALLMODE is not currentUser" }
  if ($text -notmatch '(?m)^!define INSTALLWEBVIEW2MODE "embedBootstrapper"') { Fail "INSTALLWEBVIEW2MODE is not embedBootstrapper" }
  $langs = @([regex]::Matches($text, '(?m)^!insertmacro MUI_LANGUAGE "([^"]+)"') | ForEach-Object { $_.Groups[1].Value })
  Write-Host "  MUI_LANGUAGE: $($langs -join ', ')"
  foreach ($l in 'English','Hebrew') { if ($langs -notcontains $l) { Fail "installer language missing: $l" } }
  # Hebrew RTL flag lives in the NSIS language file (.nlf header "# RTL"). Look in the Tauri NSIS cache.
  $nlf = @(Get-ChildItem -Path (Join-Path $env:LOCALAPPDATA 'tauri') -Filter 'Hebrew.nlf' -Recurse -File -ErrorAction SilentlyContinue)
  if ($nlf.Count -lt 1) {
    if ($env:CI) { Fail "Hebrew.nlf not found in the Tauri NSIS cache: RTL flag cannot be checked" }
    else { Write-Host "INFO Hebrew.nlf not found in the Tauri NSIS cache: RTL flag NOT checked" }
  }
  else {
    $head = (Get-Content -LiteralPath $nlf[0].FullName -TotalCount 12) -join ' | '
    Write-Host "  Hebrew.nlf header: $head"
    if ($head -notmatch 'RTL') { Fail "Hebrew.nlf header has no RTL marker" }
  }
}
Check-InstallerConfig

if (-not (Test-Path -LiteralPath $Installer)) { Write-Host "FAIL: installer not found: $Installer"; exit 1 }
$Installer = (Resolve-Path -LiteralPath $Installer).Path
function Stop-DataHolders {
  # WebView2 children keep a handle on <data dir>\EBWebView; stop those whose command line points into our data dirs, bounded wait.
  $deadline = (Get-Date).AddSeconds(20)
  do {
    $holders = @(Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" -ErrorAction SilentlyContinue |
      Where-Object { $cl = $_.CommandLine; $cl -and ($dataDirs | Where-Object { $cl -like "*$_*" }) })
    $holders | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
    if ($holders.Count -gt 0) { Start-Sleep -Milliseconds 500 }
  } while ($holders.Count -gt 0 -and (Get-Date) -lt $deadline)
  if ($holders.Count -gt 0) { Write-Host "INFO webview2 processes still alive holding app data: $($holders.ProcessId -join ', ')" }
}
function Invoke-Pass([bool]$DeleteData) {
$planted = $false
$dir = Join-Path ([IO.Path]::GetTempPath()) ("smoke-" + [guid]::NewGuid().ToString('N').Substring(0, 8))
$before = Snap
$appDataBefore = @(Get-ChildItem $env:APPDATA, $env:LOCALAPPDATA -Directory -ErrorAction SilentlyContinue | ForEach-Object { $_.FullName })
$proc = $null

try {
  Step "install silently into $dir"
  $p = Start-Process -FilePath $Installer -ArgumentList @('/S', "/D=$dir") -PassThru
  $null = $p.Handle   # keep the handle so ExitCode is not null on Windows PowerShell 5.1
  if (-not $p.WaitForExit($TimeoutSeconds * 1000)) { $p.Kill(); throw "installer did not finish in $TimeoutSeconds s" }
  Write-Host "installer exit code: $($p.ExitCode)"
  if ($p.ExitCode -ne 0) { Fail "installer exit code $($p.ExitCode)" }

  Step "assert install result"
  if (-not (Test-Path -LiteralPath $dir)) { throw "install dir missing: $dir (is /D=<dir> honored?)" }
  $uninstaller = Join-Path $dir 'uninstall.exe'
  if (-not (Test-Path -LiteralPath $uninstaller)) { Fail "uninstall.exe missing in $dir" }
  $mainExe = @(Get-ChildItem -LiteralPath $dir -Filter *.exe -File | Where-Object { $_.Name -ne 'uninstall.exe' })
  if ($mainExe.Count -ne 1) { Fail "expected exactly 1 app exe in $dir, found $($mainExe.Count): $($mainExe.Name -join ', ')" }
  $afterInstall = Snap
  $newKeys = Added $before.Uninstall $afterInstall.Uninstall
  Write-Host "new uninstall keys: $($newKeys -join ', ')"
  if ($newKeys.Count -lt 1) { Fail "no new HKCU uninstall key (per-user install not registered?)" }
  Write-Host "new Start-menu entries: $((Added $before.StartMenu $afterInstall.StartMenu) -join '; ')"
  Write-Host "new Run-key values: $((Added $before.Run $afterInstall.Run) -join ', ')"

  if ($mainExe.Count -ge 1) {
    Step "launch $($mainExe[0].Name) and keep it alive $AliveSeconds s"
    $proc = Start-Process -FilePath $mainExe[0].FullName -PassThru
    $null = $proc.Handle
    $end = (Get-Date).AddSeconds($AliveSeconds)
    while ((Get-Date) -lt $end) {
      if ($proc.HasExited) { Fail "app exited early with code $($proc.ExitCode) after less than $AliveSeconds s"; break }
      Start-Sleep -Milliseconds 250
    }
    if (-not $proc.HasExited) { Write-Host "app still running after $AliveSeconds s (pid $($proc.Id))" }
    # stop the process we started (and any WebView2 children are owned by it)
    Get-Process -Name $mainExe[0].BaseName -ErrorAction SilentlyContinue |
      Where-Object { $_.Path -like "$dir*" } | Stop-Process -Force -ErrorAction SilentlyContinue
    Start-Sleep -Seconds 2
  }

  Step "plant sentinel files in the app-data folders (pass $(if ($DeleteData) {'delete'} else {'keep'}))"
  Stop-DataHolders
  $planted = $true
  foreach ($d in ($dataDirs + $decoy)) { New-Item -ItemType Directory -Force -Path $d | Out-Null; Set-Content -LiteralPath (Join-Path $d 'smoke-sentinel.txt') -Value 'user data' }

  Step "uninstall silently"
  if (Test-Path -LiteralPath $uninstaller) {
    $uargs = @('/S'); if ($DeleteData) { $uargs += '/DELETEAPPDATA' }
    Write-Host "uninstall args: $($uargs -join ' ')"
    $u = Start-Process -FilePath $uninstaller -ArgumentList $uargs -PassThru
    $null = $u.Handle
    if (-not $u.WaitForExit($TimeoutSeconds * 1000)) { $u.Kill(); Fail "uninstaller did not finish in $TimeoutSeconds s" }
    Write-Host "uninstaller exit code: $($u.ExitCode)"
    # NSIS may copy itself to %TEMP% and return at once: poll until the install dir is gone.
    $deadline = (Get-Date).AddSeconds(60)
    while ((Test-Path -LiteralPath $dir) -and (Get-Date) -lt $deadline) { Start-Sleep -Seconds 1 }
    # The copied uninstaller removes app data AFTER the install dir disappears. The hook deletes the HKCU\Software\<publisher>
    # keys as its LAST step, so wait for the keys this install created to vanish (bounded), then assert data.
    $regKeys = @($afterInstall.HkcuSoftware | Where-Object { $before.HkcuSoftware -notcontains $_ })
    if ($regKeys.Count -lt 1) { Fail "no new HKCU\Software key after install: cannot wait for the uninstaller to finish" }
    else {
      $regDeadline = (Get-Date).AddSeconds(60)
      while (($regKeys | Where-Object { Test-Path -LiteralPath "HKCU:\Software\$_" }) -and (Get-Date) -lt $regDeadline) { Start-Sleep -Milliseconds 250 }
      $still = @($regKeys | Where-Object { Test-Path -LiteralPath "HKCU:\Software\$_" })
      if ($still.Count -gt 0) { Fail "uninstaller did not finish within 60 s: HKCU\Software key(s) still present: $($still -join ', ')" }
      else { Write-Host "uninstaller finished: HKCU\Software\$($regKeys -join ', ') removed" }
    }
  }

  Step "assert no leftovers"
  if (Test-Path -LiteralPath $dir) {
    Fail "install dir still exists: $((Get-ChildItem -LiteralPath $dir -Recurse -Force | ForEach-Object { $_.FullName }) -join '; ')"
  }
  $afterUninstall = Snap
  foreach ($k in @('Uninstall', 'Run', 'StartMenu', 'Desktop', 'HkcuSoftware', 'HklmUninstall')) {
    $left = Added $before.$k $afterUninstall.$k
    if ($left.Count -gt 0) {
      Fail "$k leftovers: $($left -join '; ')"
      if ($k -eq 'HkcuSoftware') { foreach ($n in $left) { Write-Host "-- reg dump HKCU\Software\$n"; & reg.exe query "HKCU\Software\$n" /s } }
    }
  }
  # Data assertions (task I1): /S alone must KEEP user data; /S /DELETEAPPDATA must remove it.
  # Tauri's uninstaller deletes its registry key BEFORE it removes the data folders, so wait (bounded) for them.
  if ($DeleteData) {
    $dl = (Get-Date).AddSeconds(15)
    while ((Get-Date) -lt $dl -and @($dataDirs | Where-Object { Test-Path -LiteralPath $_ }).Count -gt 0) { Start-Sleep -Milliseconds 250 }
  }
  foreach ($d in $dataDirs) {
    $sent = Join-Path $d 'smoke-sentinel.txt'
    if ($DeleteData) {
      if (Test-Path -LiteralPath $d) { Fail "delete pass: data folder still exists: $d" } else { Write-Host "OK delete pass: removed $d" }
    } else {
      if (Test-Path -LiteralPath $sent) { Write-Host "OK keep pass: data kept in $d" } else { Fail "keep pass: plain /S uninstall deleted user data: $sent" }
    }
  }
  if (Test-Path -LiteralPath (Join-Path $decoy 'smoke-sentinel.txt')) { Write-Host "OK decoy sibling survived: $decoy" } else { Fail "decoy sibling folder was deleted (uninstaller deletes more than its own data folders): $decoy" }
  $appDataAfter = @(Get-ChildItem $env:APPDATA, $env:LOCALAPPDATA -Directory -ErrorAction SilentlyContinue | ForEach-Object { $_.FullName })
  $dataLeft = @(Added $appDataBefore $appDataAfter | Where-Object { ($dataDirs + $decoy) -notcontains $_ })
  if ($dataLeft.Count -gt 0) {
    Write-Host "INFO app-data folders created by the app and kept: $($dataLeft -join '; ')"
    if ($env:GITHUB_STEP_SUMMARY) { Add-Content -Path $env:GITHUB_STEP_SUMMARY -Value @('### Install smoke: other app data kept after uninstall (INFO)', ($dataLeft | ForEach-Object { "- $_" })) }
    if ($StrictData) { Fail "app data left behind (-StrictData): $($dataLeft -join '; ')" }
  }
}
catch { Fail $_.Exception.Message }
finally {
  if ($proc -and -not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
  if (Test-Path -LiteralPath $dir) { Remove-Item -LiteralPath $dir -Recurse -Force -ErrorAction SilentlyContinue }
  # Only delete what this script created: the pre-check proved these folders did not exist before the run.
  if ($planted) { foreach ($d in ($dataDirs + $decoy)) { if (Test-Path -LiteralPath $d) { Remove-Item -LiteralPath $d -Recurse -Force -ErrorAction SilentlyContinue } } }
}
}
Invoke-Pass $false
Invoke-Pass $true

if ($script:failures.Count -gt 0) {
  Write-Host "INSTALL SMOKE FAILED: $($script:failures.Count) problem(s)"
  exit 1
}
Write-Host "INSTALL SMOKE PASSED"
exit 0
