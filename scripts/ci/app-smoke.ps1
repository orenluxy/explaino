<#
 App smoke test on the INSTALLED build (Windows CI only). Proves facts that were only read in code:
   1. the app starts from the NSIS install and the hidden pages (settings, popup, menu) each call `ui_ready`
      (the per-window ACL lets them; WebView2 loads hidden windows);
   2. the health rule becomes true (a page rendered AND the ~60 s rule says due; the mark is written);
   3. the tray icon is created and the global hotkeys register (or the log says why not); no crash;
   4. a quit through the tray Quit path sets user_exit, reaches RunEvent::Exit, and the process is gone;
   5. closing the preview window the way Alt+F4 does hides it and the app keeps running.
 How: the app has a test probe (src-tauri/src/probe.rs). It is OFF unless the environment variable
 APPSMOKE_PROBE_FILE is set at launch; then it appends one JSON line per lifecycle fact to that file, and it runs
 a request written to "<file>.req" ("preview_close", "quit"). This script sets the variable, polls the file, asserts,
 requests, uninstalls. The probe file holds booleans, numbers and short tokens only (no screen text, no secrets).
 Usage: pwsh scripts/ci/app-smoke.ps1 -Installer <setup .exe> [-OutDir <dir>] [-ProbeWaitSeconds 110]
 Exit 0 = every hard assertion passed. Hotkey registration that fails is reported as WARN with the reason (a
 runner may refuse global hotkeys); everything else is a hard FAIL. OutDir keeps probe.jsonl + summary.txt (+ crash
 events, data-folder listing on failure) for the artifact upload.
 UNVERIFIED until the first CI run: /S and /D=<dir> (same as install-smoke.ps1, which runs first and checks them).
#>
param(
  [Parameter(Mandatory = $true)][string]$Installer,
  [string]$OutDir = (Join-Path $(if ($env:RUNNER_TEMP) { $env:RUNNER_TEMP } else { [IO.Path]::GetTempPath() }) 'app-smoke'),
  [int]$InstallTimeoutSeconds = 120,
  [int]$ProbeWaitSeconds = 110,
  [int]$QuitWaitSeconds = 20,
  [string]$Config = (Join-Path $PSScriptRoot '..\..\src-tauri\tauri.conf.json')
)
$ErrorActionPreference = 'Stop'
$script:failures = New-Object System.Collections.Generic.List[string]
$script:warnings = New-Object System.Collections.Generic.List[string]
$script:summary  = New-Object System.Collections.Generic.List[string]
function Say([string]$m) { Write-Host $m; $script:summary.Add($m) | Out-Null }
function Step([string]$m) { Say "== $m" }
function Pass([string]$m) { Say "PASS: $m" }
function Fail([string]$m) { Say "FAIL: $m"; $script:failures.Add($m) | Out-Null }
function Warn([string]$m) { Say "WARN: $m"; $script:warnings.Add($m) | Out-Null }

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$probeFile = Join-Path $OutDir 'probe.jsonl'
$reqFile = "$probeFile.req"
Remove-Item -LiteralPath $probeFile, $reqFile -Force -ErrorAction SilentlyContinue

$identifier = (Get-Content -LiteralPath $Config -Raw | ConvertFrom-Json).identifier
if (-not $identifier) { Write-Host "FAIL: no identifier in $Config"; exit 1 }
$dataDirs = @((Join-Path $env:LOCALAPPDATA $identifier), (Join-Path $env:APPDATA $identifier))
# SAFETY (same rule as install-smoke.ps1): this script deletes these folders at the end. Refuse if they exist.
$existing = @($dataDirs | Where-Object { Test-Path -LiteralPath $_ })
if ($existing.Count -gt 0) {
  Write-Host "FAIL: refusing to run, these folders already exist and could hold real user data: $($existing -join '; ')"
  exit 1
}
if (-not (Test-Path -LiteralPath $Installer)) { Write-Host "FAIL: installer not found: $Installer"; exit 1 }
$Installer = (Resolve-Path -LiteralPath $Installer).Path

# All probe lines so far. A read can collide with the app's write for a moment: keep the last good answer.
$script:lastEvents = @()
function Read-Probe {
  if (-not (Test-Path -LiteralPath $probeFile)) { return $script:lastEvents }
  try {
    $lines = @(Get-Content -LiteralPath $probeFile -ErrorAction Stop)
    $ev = @()
    foreach ($l in $lines) { if ($l.Trim()) { try { $ev += ($l | ConvertFrom-Json) } catch { } } }
    $script:lastEvents = $ev
  } catch { }
  return $script:lastEvents
}
function Find-Ev($events, [string]$name) { @($events | Where-Object { $_.ev -eq $name }) }
function Labels($events) { @(Find-Ev $events 'ui_ready' | ForEach-Object { $_.label } | Sort-Object -Unique) }
$requiredPages = @('settings', 'popup', 'menu')

function Wait-Until([scriptblock]$cond, [int]$seconds, [scriptblock]$abort) {
  $deadline = (Get-Date).AddSeconds($seconds)
  while ((Get-Date) -lt $deadline) {
    if (& $cond) { return $true }
    if ($abort -and (& $abort)) { return $false }
    Start-Sleep -Milliseconds 500
  }
  return [bool](& $cond)
}
function Request([string]$word) {
  Say "request '$word' -> $reqFile"
  Set-Content -LiteralPath $reqFile -Value $word -Encoding ascii
}

$dir = Join-Path ([IO.Path]::GetTempPath()) ("appsmoke-" + [guid]::NewGuid().ToString('N').Substring(0, 8))
$proc = $null
$exe = $null
try {
  Step "install silently into $dir"
  $p = Start-Process -FilePath $Installer -ArgumentList @('/S', "/D=$dir") -PassThru
  $null = $p.Handle
  if (-not $p.WaitForExit($InstallTimeoutSeconds * 1000)) { $p.Kill(); throw "installer did not finish in $InstallTimeoutSeconds s" }
  if ($p.ExitCode -ne 0) { throw "installer exit code $($p.ExitCode)" }
  $mainExe = @(Get-ChildItem -LiteralPath $dir -Filter *.exe -File | Where-Object { $_.Name -ne 'uninstall.exe' })
  if ($mainExe.Count -ne 1) { throw "expected exactly 1 app exe in $dir, found $($mainExe.Count)" }
  $exe = $mainExe[0]
  Say "installed: $($exe.Name) ($($exe.Length) bytes)"

  Step "launch with the probe on ($probeFile)"
  $env:APPSMOKE_PROBE_FILE = $probeFile
  try { $proc = Start-Process -FilePath $exe.FullName -PassThru } finally { Remove-Item Env:\APPSMOKE_PROBE_FILE -ErrorAction SilentlyContinue }
  $null = $proc.Handle
  $started = Get-Date
  Say "pid $($proc.Id)"
  $alive = { -not $proc.HasExited }
  $dead = { $proc.HasExited }

  # 1. Launch and pages. Wait for the three required pages (they are hidden windows).
  Step "wait for launch + ui_ready of: $($requiredPages -join ', ')"
  $pagesOk = Wait-Until { $e = Read-Probe; (@($requiredPages | Where-Object { (Labels $e) -notcontains $_ }).Count -eq 0) } 60 $dead
  $ev = Read-Probe
  Say "events so far: $($ev.Count); pages that called ui_ready: $((Labels $ev) -join ', ')"
  if ($proc.HasExited) { Fail "app exited early with code $($proc.ExitCode) before all pages were ready" }
  if ((Find-Ev $ev 'launch').Count -ge 1) { Pass "launch event written (probe works, env var reached the app)" }
  else { Fail "no 'launch' event: the probe file stayed empty (env var not reaching the app, or the app crashed before run)" }
  $inst = @(Find-Ev $ev 'instance')
  if ($inst.Count -ge 1 -and $inst[0].primary -eq $true) { Pass "single-instance name taken (primary instance)" } else { Fail "no primary-instance event" }
  if ((Find-Ev $ev 'app_built').Count -ge 1) { Pass "Tauri app built (windows + webviews created)" } else { Fail "no app_built event" }
  if ((Find-Ev $ev 'setup_done').Count -ge 1) { Pass "setup finished (host, tray, timers)" } else { Fail "no setup_done event" }
  foreach ($page in $requiredPages) {
    if ((Labels $ev) -contains $page) { Pass "page '$page' called ui_ready while hidden" } else { Fail "page '$page' never called ui_ready within 60 s" }
  }
  $others = @(Labels $ev | Where-Object { $requiredPages -notcontains $_ })
  if ($others.Count -gt 0) { Say "INFO other pages that called ui_ready: $($others -join ', ')" }

  # 3. Tray and hotkeys.
  $tray = @(Find-Ev $ev 'tray')
  if ($tray.Count -ge 1 -and $tray[0].ok -eq $true) { Pass "tray icon created" }
  elseif ($tray.Count -ge 1) { Fail "tray icon NOT created (build_tray returned an error)" }
  else { Fail "no 'tray' event" }
  $hk = @(Find-Ev $ev 'hotkeys')
  if ($hk.Count -eq 0) { Fail "no 'hotkeys' event (restart_hotkeys never reported)" }
  else {
    $last = $hk[$hk.Count - 1]
    if ($last.result -eq 'registered') { Pass "global hotkeys registered (main=$($last.main), region=$($last.region))" }
    else { Warn "global hotkeys NOT registered: result=$($last.result) errors=$($last.errors) (runner may refuse global hotkeys; app kept running)" }
  }

  # 5. Preview window close (Alt+F4 path) while the app is up; early, so it does not wait for the health timer.
  if (-not $proc.HasExited -and (Find-Ev $ev 'setup_done').Count -ge 1) {
    Step "close the preview window the way Alt+F4 does"
    Request 'preview_close'
    $got = Wait-Until { (Find-Ev (Read-Probe) 'preview_close').Count -ge 1 } 15 $dead
    $pc = @(Find-Ev (Read-Probe) 'preview_close')
    if (-not $got) { Fail "preview_close: no answer within 15 s (the UI thread may be stuck)" }
    elseif ($pc[0].found -ne $true) { Fail "preview_close: the preview window does not exist" }
    else {
      Say "preview shown=$($pc[0].shown) close_ok=$($pc[0].close_ok) hidden_after=$($pc[0].hidden_after)"
      if ((Find-Ev (Read-Probe) 'close_requested' | Where-Object { $_.label -eq 'preview' }).Count -ge 1) { Pass "preview got CloseRequested (the handler ran)" }
      else { Fail "preview: no close_requested event for label 'preview'" }
      if ($pc[0].hidden_after -eq $true) { Pass "preview window is hidden after close (not destroyed)" } else { Fail "preview window is NOT hidden after close" }
    }
    if ($proc.HasExited) { Fail "app died while closing the preview window (exit code $($proc.ExitCode))" } else { Pass "app still running after the preview close" }
  }

  # 2. Health rule: needs ~60 s of run time. Wait out the rest of the budget.
  Step "wait for the health rule (up to $ProbeWaitSeconds s after launch)"
  $left = [int]($ProbeWaitSeconds - ((Get-Date) - $started).TotalSeconds)
  if ($left -lt 5) { $left = 5 }
  $healthy = Wait-Until { (Find-Ev (Read-Probe) 'healthy_marked').Count -ge 1 } $left $dead
  $ev = Read-Probe
  $due = @(Find-Ev $ev 'healthy_due')
  $allowed = @(Find-Ev $ev 'healthy_allowed')
  $marked = @(Find-Ev $ev 'healthy_marked')
  if ($due.Count -ge 1) { Pass "healthy_due reached after $([math]::Round($due[0].t_ms / 1000)) s (ui_ready at that moment: $($due[0].ui_ready))" }
  else { Fail "healthy_due never reached within $ProbeWaitSeconds s (health timer not running, or too slow)" }
  if ($allowed.Count -ge 1) { Pass "mark_healthy condition true (ui_ready AND healthy_due)" }
  else { Fail "mark_healthy condition never became true" }
  if ($marked.Count -ge 1 -and $marked[0].ok -eq $true) { Pass "mark_healthy call returned ok" }
  elseif ($marked.Count -ge 1) { Fail "mark_healthy call returned an error" }
  else { Fail "mark_healthy was never called" }
  if ($proc.HasExited) { Fail "app exited before the quit request (exit code $($proc.ExitCode))" }

  # 4. Clean quit through the tray Quit path.
  if (-not $proc.HasExited) {
    Step "quit through the tray Quit path"
    Request 'quit'
    $gone = $proc.WaitForExit($QuitWaitSeconds * 1000)
    $ev = Read-Probe
    if ($gone) { Pass "process exited within $QuitWaitSeconds s (exit code $($proc.ExitCode))" }
    else { Fail "process still running $QuitWaitSeconds s after the quit request" }
    if ((Find-Ev $ev 'user_exit').Count -ge 1) { Pass "user_exit was set (Host::quit ran)" } else { Fail "no user_exit event: Host::quit did not run" }
    $xr = Find-Ev $ev 'exit_requested' | Where-Object { $_.quit -eq $true }
    if (@($xr).Count -ge 1) { Pass "RunEvent::ExitRequested with an exit code (a real quit, not the tray keep-alive)" } else { Fail "no ExitRequested with quit=true" }
    $x = @(Find-Ev $ev 'exit')
    if ($x.Count -ge 1) {
      Pass "RunEvent::Exit reached"
      if ($x[0].clean_allowed -eq $true) { Pass "clean exit allowed (ui_ready AND user_exit)" } else { Fail "clean exit NOT allowed at Exit (clean_allowed=$($x[0].clean_allowed))" }
    } else { Fail "RunEvent::Exit never reached" }
    $cm = @(Find-Ev $ev 'clean_exit_marked')
    if ($cm.Count -ge 1 -and $cm[0].ok -eq $true) { Pass "mark_clean_exit call returned ok (did=$($cm[0].did))" }
    elseif ($cm.Count -ge 1) { Fail "mark_clean_exit call returned an error" }
    else { Fail "mark_clean_exit was never called" }
    if ($gone -and $proc.ExitCode -ne 0) { Warn "exit code was $($proc.ExitCode), not 0" }
  }
}
catch { Fail $_.Exception.Message }
finally {
  if ($proc -and -not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
  Remove-Item Env:\APPSMOKE_PROBE_FILE -ErrorAction SilentlyContinue

  # Evidence for the artifact (crash events, data-folder listing: names and sizes only).
  if ($script:failures.Count -gt 0) {
    try {
      $since = (Get-Date).AddMinutes(-15)
      $name = if ($exe) { $exe.Name } else { '*' }
      Get-WinEvent -FilterHashtable @{ LogName = 'Application'; StartTime = $since; Level = 1, 2 } -ErrorAction SilentlyContinue |
        Where-Object { $_.Message -like "*$name*" -or $_.ProviderName -in 'Application Error', 'Windows Error Reporting', '.NET Runtime' } |
        Select-Object -First 20 TimeCreated, ProviderName, Id, Message | Format-List | Out-String -Width 200 |
        Set-Content -LiteralPath (Join-Path $OutDir 'crash-events.txt') -Encoding utf8
    } catch { "events unavailable: $($_.Exception.Message)" | Set-Content -LiteralPath (Join-Path $OutDir 'crash-events.txt') }
    try {
      $dataDirs | Where-Object { Test-Path -LiteralPath $_ } | ForEach-Object { Get-ChildItem -LiteralPath $_ -Recurse -File -ErrorAction SilentlyContinue | Select-Object FullName, Length } |
        Format-Table -AutoSize | Out-String -Width 250 | Set-Content -LiteralPath (Join-Path $OutDir 'data-folder.txt') -Encoding utf8
    } catch { }
  }

  # Uninstall and remove what this run created (the folders did not exist before: checked at the start).
  try {
    $un = Join-Path $dir 'uninstall.exe'
    if (Test-Path -LiteralPath $un) {
      $u = Start-Process -FilePath $un -ArgumentList @('/S', '/DELETEAPPDATA') -PassThru
      $null = $u.Handle
      if (-not $u.WaitForExit(60000)) { $u.Kill() }
      $deadline = (Get-Date).AddSeconds(60)
      while ((Test-Path -LiteralPath $dir) -and (Get-Date) -lt $deadline) { Start-Sleep -Seconds 1 }
    }
  } catch { Say "INFO uninstall error: $($_.Exception.Message)" }
  Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" -ErrorAction SilentlyContinue |
    Where-Object { $cl = $_.CommandLine; $cl -and ($dataDirs | Where-Object { $cl -like "*$_*" }) } |
    ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
  Start-Sleep -Seconds 1
  if (Test-Path -LiteralPath $dir) { Remove-Item -LiteralPath $dir -Recurse -Force -ErrorAction SilentlyContinue }
  foreach ($d in $dataDirs) { if (Test-Path -LiteralPath $d) { Remove-Item -LiteralPath $d -Recurse -Force -ErrorAction SilentlyContinue } }
}

# Summary: console, step summary, and a file in the artifact folder.
$ev = Read-Probe
Write-Host ""
Write-Host "---- probe file ($($ev.Count) lines) ----"
if (Test-Path -LiteralPath $probeFile) { Get-Content -LiteralPath $probeFile | ForEach-Object { Write-Host $_ } }
$verdict = if ($script:failures.Count -gt 0) { "APP SMOKE FAILED: $($script:failures.Count) problem(s)" } else { "APP SMOKE PASSED ($($script:warnings.Count) warning(s))" }
Write-Host $verdict
$script:summary.Add($verdict) | Out-Null
$script:summary | Set-Content -LiteralPath (Join-Path $OutDir 'summary.txt') -Encoding utf8
if ($env:GITHUB_STEP_SUMMARY) {
  $md = @('### App smoke (installed build, probe on)', '```') + @($script:summary | Where-Object { $_ -match '^(PASS|FAIL|WARN|APP SMOKE|INFO)' }) + '```'
  Add-Content -Path $env:GITHUB_STEP_SUMMARY -Value $md
}
if ($script:failures.Count -gt 0) { exit 1 }
exit 0
