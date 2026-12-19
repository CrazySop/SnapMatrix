param(
    [ValidateSet("Auto", "Confirm")]
    [string]$Mode = "Auto",
    [int]$PollIntervalMs = 1500,
    [switch]$Once
)

$ErrorActionPreference = "Continue"
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$OutputEncoding = [System.Text.Encoding]::UTF8
$Utf8NoBom = New-Object System.Text.UTF8Encoding($false)

# Prevent Windows 11 Modern Standby & display idle disconnect while orchestrator daemon runs
try {
    Add-Type -Namespace Win32 -Name AwakeGuard -MemberDefinition '[DllImport("kernel32.dll")] public static extern uint SetThreadExecutionState(uint esFlags);' -ErrorAction SilentlyContinue
    [void][Win32.AwakeGuard]::SetThreadExecutionState([uint32]2147483651) # ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED
    & powercfg.exe /change monitor-timeout-ac 0 2>$null | Out-Null
    & powercfg.exe /change standby-timeout-ac 0 2>$null | Out-Null
    & powercfg.exe /change hibernate-timeout-ac 0 2>$null | Out-Null
} catch {}

$OrchDir    = Split-Path -Parent $MyInvocation.MyCommand.Path
$RepoRoot   = [System.IO.Path]::GetFullPath((Join-Path $OrchDir ".."))
$InboxDir   = Join-Path $OrchDir "inbox"
$RunningDir = Join-Path $OrchDir "running"
$OutboxDir  = Join-Path $OrchDir "outbox"
$ArchiveDir = Join-Path $OrchDir "archive"

foreach ($d in @($InboxDir, $RunningDir, $OutboxDir, $ArchiveDir)) {
    if (-not (Test-Path -LiteralPath $d)) {
        New-Item -ItemType Directory -Path $d -Force | Out-Null
    }
}

function Write-Utf8File([string]$Path, [string]$Text) {
    [System.IO.File]::WriteAllText($Path, $Text, $Utf8NoBom)
}

function Read-Utf8File([string]$Path) {
    return [System.IO.File]::ReadAllText($Path, [System.Text.Encoding]::UTF8)
}

function Resolve-SafeWorkdir([string]$RelOrAbs) {
    if ([string]::IsNullOrWhiteSpace($RelOrAbs) -or $RelOrAbs -eq ".") {
        return $RepoRoot
    }
    $cand = if ([System.IO.Path]::IsPathRooted($RelOrAbs)) {
        [System.IO.Path]::GetFullPath($RelOrAbs)
    } else {
        [System.IO.Path]::GetFullPath((Join-Path $RepoRoot $RelOrAbs))
    }
    if (-not $cand.StartsWith($RepoRoot, [System.StringComparison]::OrdinalIgnoreCase)) {
        throw "SECURITY BLOCK: Workdir '$cand' escapes workspace root '$RepoRoot'."
    }
    if (-not (Test-Path -LiteralPath $cand)) {
        throw "Workdir '$cand' does not exist."
    }
    return $cand
}

function Capture-GitSnapshot([string]$Workdir, [string]$DiffPath) {
    try {
        $statusOut = & git -C $Workdir status --short 2>&1 | Out-String
        $diffOut = & git -C $Workdir diff 2>&1 | Out-String
        $combined = "=== GIT STATUS ($Workdir) ===`r`n" + $statusOut + "`r`n=== GIT DIFF ===`r`n" + $diffOut
        Write-Utf8File -Path $DiffPath -Text $combined
        $head = (& git -C $Workdir rev-parse --short HEAD 2>$null | Out-String).Trim()
        return $head
    } catch {
        Write-Utf8File -Path $DiffPath -Text ("Git snapshot error: " + $_.Exception.Message)
        return "unknown"
    }
}

function Find-AgyExecutable {
    $cmd = Get-Command "agy" -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    $fallbacks = @(
        (Join-Path $env:LOCALAPPDATA "agy\bin\agy.exe"),
        (Join-Path $env:LOCALAPPDATA "agy\bin\agy.cmd")
    )
    foreach ($fb in $fallbacks) {
        if ($fb -and (Test-Path -LiteralPath $fb)) { return $fb }
    }
    return "agy"
}

function Find-DevinExecutable {
    $cmd = Get-Command "devin" -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    $fallbacks = @(
        (Join-Path $env:LOCALAPPDATA "devin\bin\devin.exe"),
        (Join-Path $env:USERPROFILE ".devin\bin\devin.exe"),
        (Join-Path $env:LOCALAPPDATA "Programs\Devin\bin\devin.exe"),
        (Join-Path $env:LOCALAPPDATA "Programs\devin-cli\devin.exe"),
        (Join-Path $env:APPDATA "npm\devin.cmd")
    )
    foreach ($fb in $fallbacks) {
        if ($fb -and (Test-Path -LiteralPath $fb)) { return $fb }
    }
    return $null
}

function Invoke-HostProbe([string]$LogPath) {
    $lines = New-Object System.Collections.Generic.List[string]
    $lines.Add("=== SNAPMATRIX v3 HOST ENVIRONMENT PROBE (AGY / CODEX / DEVIN SWE-2.1 MAX / FIGMA MCP) ===")
    $lines.Add("Timestamp (UTC+8): " + [DateTimeOffset]::UtcNow.ToOffset([TimeSpan]::FromHours(8)).ToString("yyyy-MM-dd HH:mm:ss zzz"))
    $lines.Add("User: " + $env:USERNAME + " | PSVersion: " + $PSVersionTable.PSVersion.ToString())
    $lines.Add("")
    $lines.Add("--- 1. CORE CLI & TOOLCHAIN DISCOVERY ---")

    $clis = @("agy", "codex", "devin", "cargo", "rustc", "git", "node", "python")
    foreach ($c in $clis) {
        $found = Get-Command $c -ErrorAction SilentlyContinue
        if ($found) {
            $ver = ""
            try {
                $verRaw = if ($c -eq "devin") { & $found.Source version 2>&1 } else { & $found.Source --version 2>&1 }
                $ver = " | " + (($verRaw | Select-Object -First 2 | Out-String) -replace "[\r\n]+", " ").Trim()
            } catch {}
            $lines.Add("[OK] " + $c + " -> " + $found.Source + $ver)
        } else {
            $lines.Add("[--] " + $c + " (not in current PATH)")
        }
    }

    $lines.Add("")
    $lines.Add("--- 2. AGY MODELS & MCP SERVERS ---")
    $agyExe = Find-AgyExecutable
    if ($agyExe) {
        try {
            $mcpOut = & $agyExe mcp list 2>&1 | Out-String
            $lines.Add("agy mcp list:`r`n" + $mcpOut.Trim())
        } catch {
            $lines.Add("agy mcp list error: " + $_.Exception.Message)
        }
    }

    $lines.Add("")
    $lines.Add("--- 3. DEVIN CLI & SWE-2.1 MAX MODEL RESOLUTION ---")
    $devinExe = Find-DevinExecutable
    if ($devinExe) {
        $lines.Add("[OK] Resolved Devin binary: " + $devinExe)
        try {
            $authOut = & $devinExe auth status 2>&1 | Out-String
            $lines.Add("devin auth status: " + ($authOut -replace "[\r\n]+", " ").Trim())
            $modelsJson = & $devinExe models list --format json 2>&1 | Out-String
            $modelsFile = Join-Path $OrchDir "devin-models.json"
            Write-Utf8File -Path $modelsFile -Text $modelsJson
            $lines.Add("[OK] Saved devin models list to .orchestrator/devin-models.json (" + $modelsJson.Length + " chars)")
        } catch {
            $lines.Add("[WARN] devin probe error: " + $_.Exception.Message)
        }
    } else {
        # Check WSL fallback just in case user installed devin inside WSL2
        $wslDevin = ""
        try {
            if (Get-Command "wsl.exe" -ErrorAction SilentlyContinue) {
                $wslDevin = (& wsl.exe -e sh -c "command -v devin || true" 2>$null | Out-String).Trim()
            }
        } catch {}
        if ($wslDevin) {
            $lines.Add("[OK-WSL] Found devin inside WSL2: " + $wslDevin)
        } else {
            $lines.Add("[ACTION_OPTIONAL] Devin CLI not yet installed on Windows/WSL. Official 1-line PowerShell install:")
            $lines.Add("  irm https://static.devin.ai/cli/setup.ps1 | iex ; devin auth login")
        }
    }

    $lines.Add("")
    $lines.Add("--- 4. FIGMA DEV MODE LOCAL MCP PORT (127.0.0.1:3845) ---")
    $tcp = New-Object System.Net.Sockets.TcpClient
    try {
        $ar = $tcp.BeginConnect("127.0.0.1", 3845, $null, $null)
        if ($ar.AsyncWaitHandle.WaitOne(500) -and $tcp.Connected) {
            $lines.Add("[OK] Figma Dev Mode MCP port 127.0.0.1:3845 is LISTENING.")
        } else {
            $lines.Add("[INFO] Port 127.0.0.1:3845 is currently closed (enable Dev Mode MCP Server inside Figma Desktop when ready).")
        }
    } catch {
        $lines.Add("[INFO] Port 127.0.0.1:3845 is currently closed.")
    } finally {
        $tcp.Close()
    }

    $lines.Add("")
    $lines.Add("--- 5. SNAPMATRIX RUST WORKSPACE & FROZEN CONTRACT UNIT TESTS ---")
    if (Get-Command "cargo" -ErrorAction SilentlyContinue) {
        Push-Location $RepoRoot
        try {
            $testOut = & cargo test --workspace 2>&1 | Out-String
            $code = $LASTEXITCODE
            $lines.Add("cargo test --workspace (exit=$code):`r`n" + $testOut.Trim())
            if ($code -ne 0) {
                Write-Utf8File -Path $LogPath -Text ($lines -join "`r`n")
                return $code
            }
        } finally {
            Pop-Location
        }
    }

    Write-Utf8File -Path $LogPath -Text ($lines -join "`r`n")
    return 0
}

function Process-NextInboxTask {
    $nextFile = Get-ChildItem -LiteralPath $InboxDir -Filter "*.json" -ErrorAction SilentlyContinue |
                Sort-Object Name | Select-Object -First 1
    if (-not $nextFile) { return $false }

    $runJsonPath = Join-Path $RunningDir $nextFile.Name
    Move-Item -LiteralPath $nextFile.FullName -Destination $runJsonPath -Force

    $startedAt = Get-Date
    $task = $null
    try {
        $task = Read-Utf8File $runJsonPath | ConvertFrom-Json
    } catch {
        $errRes = Join-Path $OutboxDir ($nextFile.BaseName + ".result.json")
        Write-Utf8File -Path $errRes -Text (@{ task_id = $nextFile.BaseName; status = "invalid_json"; error = $_.Exception.Message } | ConvertTo-Json)
        Move-Item -LiteralPath $runJsonPath -Destination (Join-Path $ArchiveDir $nextFile.Name) -Force
        return $true
    }

    $taskId  = if ($task.task_id) { [string]$task.task_id } else { $nextFile.BaseName }
    $agent   = if ($task.driver) { ([string]$task.driver).ToLowerInvariant() } else { ([string]$task.agent).ToLowerInvariant() }
    $title   = [string]$task.title
    $workdir = Resolve-SafeWorkdir ([string]$task.workdir)

    Write-Host ""
    Write-Host "============================================================" -ForegroundColor Cyan
    Write-Host "[DISPATCH] ID=$taskId | Engine=$agent | Dir=$workdir" -ForegroundColor Cyan
    Write-Host "Title: $title"
    Write-Host "============================================================" -ForegroundColor Cyan

    $logPath  = Join-Path $OutboxDir ($taskId + ".log")
    $diffPath = Join-Path $OutboxDir ($taskId + ".diff")
    $resPath  = Join-Path $OutboxDir ($taskId + ".result.json")

    $exitCode = 0
    $status   = "completed"
    $usedModel = if ($task.model) { [string]$task.model } else { "" }

    try {
        switch ($agent) {
            "probe" {
                $exitCode = Invoke-HostProbe -LogPath $logPath
            }
            "agy" {
                $agyExe = Find-AgyExecutable
                $localTaskPath = Join-Path $workdir ".agent_task.md"
                Write-Utf8File -Path $localTaskPath -Text ([string]$task.prompt)
                $agyModel = if ($task.model) { [string]$task.model } else { "claude-opus-5-5-high" }
                $fallbackModel = if ($task.fallback_model) { [string]$task.fallback_model } else { "gemini-4-neon-high" }
                $usedModel = $agyModel
                Push-Location $workdir
                try {
                    $out = $null | & $agyExe --model $agyModel --dangerously-skip-permissions "--print=Read .agent_task.md and AGENTS.md in the current working directory and execute every instruction. Run cargo test and cargo clippy before finishing." 2>&1 | Out-String
                    $exitCode = $LASTEXITCODE
                    if (($exitCode -ne 0 -or $out -match "RESOURCE_EXHAUSTED|429|rate_limit|quota") -and ($agyModel -ne $fallbackModel)) {
                        Write-Host "[QUOTA-FAILOVER] $agyModel hit limit/error; seamlessly switching to $fallbackModel..." -ForegroundColor Yellow
                        $usedModel = "$agyModel -> $fallbackModel"
                        $out2 = $null | & $agyExe --model $fallbackModel --dangerously-skip-permissions "--print=Read .agent_task.md and AGENTS.md in the current working directory, inspect any partial progress already written, and complete all remaining instructions including cargo test and cargo clippy." 2>&1 | Out-String
                        $exitCode = $LASTEXITCODE
                        $out = $out + "`r`n`r`n=== [AUTO-FAILOVER TO $fallbackModel] ===`r`n" + $out2
                    }
                    Write-Utf8File -Path $logPath -Text $out
                } finally {
                    Pop-Location
                    Remove-Item -LiteralPath $localTaskPath -Force -ErrorAction SilentlyContinue
                }
            }
            "codex" {
                $localTaskPath = Join-Path $workdir ".agent_task.md"
                Write-Utf8File -Path $localTaskPath -Text ([string]$task.prompt)
                $codexModel = if ($task.model) { [string]$task.model } else { "gpt-6.3-astra" }
                $codexEffort = if ($task.reasoning_effort) { [string]$task.reasoning_effort } else { "max" }
                $usedModel = "$codexModel ($codexEffort)"
                $out = Get-Content -LiteralPath $localTaskPath -Raw -Encoding UTF8 | & codex exec --model $codexModel -c "model_reasoning_effort=`"$codexEffort`"" --approve-for-me --trust -C $workdir - 2>&1 | Out-String
                $exitCode = $LASTEXITCODE
                Write-Utf8File -Path $logPath -Text $out
                Remove-Item -LiteralPath $localTaskPath -Force -ErrorAction SilentlyContinue
            }
            "devin" {
                $devinExe = Find-DevinExecutable
                if (-not $devinExe) {
                    throw "Devin CLI binary not found on host. Run: irm https://static.devin.ai/cli/setup.ps1 | iex ; devin auth login"
                }
                $localTaskPath = Join-Path $workdir ".agent_task.md"
                Write-Utf8File -Path $localTaskPath -Text ([string]$task.prompt)
                $slugPath = Join-Path $OrchDir "devin-swe21max-slug.txt"
                $sweModel = if ($task.model) {
                    [string]$task.model
                } elseif (Test-Path -LiteralPath $slugPath) {
                    (Read-Utf8File $slugPath).Trim()
                } else {
                    "swe-2.1-max"
                }
                $usedModel = $sweModel
                Push-Location $workdir
                try {
                    $out = & $devinExe --model $sweModel --permission-mode bypass --respect-workspace-trust false --prompt-file $localTaskPath -p 2>&1 | Out-String
                    $exitCode = $LASTEXITCODE
                    Write-Utf8File -Path $logPath -Text $out
                } finally {
                    Pop-Location
                    Remove-Item -LiteralPath $localTaskPath -Force -ErrorAction SilentlyContinue
                }
            }
            "verify" {
                $cmdList = @()
                if ($task.commands) {
                    foreach ($c in $task.commands) { $cmdList += [string]$c }
                } else {
                    $cmdList += "cargo test --workspace"
                }
                $logBuf = New-Object System.Collections.Generic.List[string]
                Push-Location $workdir
                try {
                    foreach ($lineCmd in $cmdList) {
                        $logBuf.Add(">>> EXEC: " + $lineCmd)
                        $cmdOut = & powershell.exe -NoProfile -Command $lineCmd 2>&1 | Out-String
                        $code = $LASTEXITCODE
                        $logBuf.Add($cmdOut)
                        $logBuf.Add("<<< EXIT_CODE: " + $code)
                        if ($code -ne 0) {
                            $exitCode = $code
                            break
                        }
                    }
                } finally {
                    Pop-Location
                }
                Write-Utf8File -Path $logPath -Text ($logBuf -join "`r`n")
            }
            default {
                throw "Unsupported engine '$agent'. Supported: probe, agy, codex, devin, verify."
            }
        }
    } catch {
        $exitCode = 1
        $status = "failed"
        Write-Utf8File -Path $logPath -Text ("EXCEPTION: " + $_.Exception.ToString())
    }

    if ($exitCode -ne 0 -and $status -eq "completed") {
        $status = "failed"
    }

    $head = Capture-GitSnapshot -Workdir $workdir -DiffPath $diffPath
    $finishedAt = Get-Date
    $elapsedSec = [Math]::Round(($finishedAt - $startedAt).TotalSeconds, 2)

    $resPayload = [ordered]@{
        task_id      = $taskId
        title        = $title
        agent        = $agent
        model_used   = $usedModel
        workdir      = $workdir
        status       = $status
        exit_code    = $exitCode
        elapsed_sec  = $elapsedSec
        started_at   = $startedAt.ToString("o")
        finished_at  = $finishedAt.ToString("o")
        git_head     = $head
        log_file     = ($taskId + ".log")
        diff_file    = ($taskId + ".diff")
    }
    Write-Utf8File -Path $resPath -Text ($resPayload | ConvertTo-Json -Depth 6)
    Move-Item -LiteralPath $runJsonPath -Destination (Join-Path $ArchiveDir $nextFile.Name) -Force

    $color = if ($exitCode -eq 0) { "Green" } else { "Red" }
    Write-Host ("[FINISHED] ID=$taskId | Status=$status | Exit=$exitCode | Elapsed=${elapsedSec}s") -ForegroundColor $color
    return $true
}

Write-Host "================================================================" -ForegroundColor Green
Write-Host " SnapMatrix Multi-Agent Dispatch Daemon v3 ONLINE" -ForegroundColor Green
Write-Host " Engines  : Agy (Opus/Sonnet + Neon Failover) | Codex | Devin (SWE-2.1 Max)" -ForegroundColor Gray
Write-Host " Workspace: $RepoRoot" -ForegroundColor Gray
Write-Host " Watching : $InboxDir" -ForegroundColor Gray
Write-Host "================================================================" -ForegroundColor Green

do {
    $didWork = Process-NextInboxTask
    if ($Once) { break }
    if (-not $didWork) {
        Start-Sleep -Milliseconds $PollIntervalMs
    }
} while ($true)
