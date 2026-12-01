param(
    [string]$Workspace,
    [double]$Tolerance = 1.0,
    [switch]$TrustWorkspace,
    [switch]$SkipBuild,
    [switch]$SkipRss,
    [switch]$SkipTuiLatency,
    [string]$OutputPath = "target/perf-report.json",
    [string]$MarkdownPath = "target/perf-report.md"
)

$ErrorActionPreference = "Stop"
$repo = Split-Path -Parent $PSScriptRoot
if ([System.Environment]::OSVersion.Platform -ne [System.PlatformID]::Win32NT) {
    throw "perf-report.ps1 enforces Windows-only release budgets; Unix lanes are not implemented (V2-44)"
}
$arch = $env:PROCESSOR_ARCHITECTURE
if ($env:PROCESSOR_ARCHITEW6432) { $arch = $env:PROCESSOR_ARCHITEW6432 }
if ($arch -ne "AMD64") {
    throw "perf-report.ps1 enforces Windows x86_64 release budgets; detected $arch"
}
if ($Tolerance -lt 1.0 -or $Tolerance -gt 3.0) {
    throw "Tolerance must be between 1.0 and 3.0; published budgets are never tightened"
}
if (-not $Workspace) {
    $Workspace = Join-Path $repo "target\debug"
}
if (-not [System.IO.Path]::IsPathRooted($Workspace)) {
    $Workspace = Join-Path $repo $Workspace
}
$Workspace = [System.IO.Path]::GetFullPath($Workspace)
if (-not (Test-Path -LiteralPath $Workspace)) {
    New-Item -ItemType Directory -Force -Path $Workspace | Out-Null
}
if (-not $env:CARGO_HOME) {
    $env:CARGO_HOME = Join-Path $repo "target\tmp\cargo-home"
}
Push-Location -LiteralPath $repo
$target = Join-Path $repo "target"
New-Item -ItemType Directory -Force -Path $target | Out-Null

function Resolve-OutputPath {
    param([string]$Path)
    if ([System.IO.Path]::IsPathRooted($Path)) { return $Path }
    return Join-Path $repo $Path
}

$outputFull = Resolve-OutputPath $OutputPath
$markdownFull = Resolve-OutputPath $MarkdownPath
New-Item -ItemType Directory -Force -Path (Split-Path -Parent $outputFull) | Out-Null
New-Item -ItemType Directory -Force -Path (Split-Path -Parent $markdownFull) | Out-Null

$checks = New-Object System.Collections.Generic.List[object]

function Add-Check {
    param(
        [string]$Id,
        [string]$Metric,
        [string]$Unit,
        [object]$Measured,
        [object]$Budget,
        [double]$CheckTolerance = 1.0,
        [string]$Status = "",
        [string]$Source = "",
        [string]$Detail = "",
        [object]$P50 = $null,
        [object]$P95 = $null,
        [object]$P99 = $null
    )
    $limit = $null
    if ($null -ne $Measured -and $null -ne $Budget) {
        $limit = [double]$Budget * $CheckTolerance
    }
    if ([string]::IsNullOrEmpty($Status)) {
        if ($null -eq $Measured -or $null -eq $Budget) {
            $Status = "FAIL"
        } elseif ([double]$Measured -le $limit) {
            $Status = "PASS"
        } else {
            $Status = "FAIL"
        }
    }
    $script:checks.Add([ordered]@{
        id = $Id
        metric = $Metric
        unit = $Unit
        measured = $Measured
        budget = $Budget
        tolerance = $CheckTolerance
        limit = $limit
        p50 = $P50
        p95 = $P95
        p99 = $P99
        status = $Status
        source = $Source
        detail = $Detail
    })
}

function Get-JsonValue {
    param([object]$Object, [string]$Name)
    if ($null -eq $Object) { return $null }
    $property = $Object.PSObject.Properties[$Name]
    if ($null -eq $property) { return $null }
    return $property.Value
}

function Read-JsonFile {
    param([string]$Path)
    if (-not (Test-Path -LiteralPath $Path)) { return $null }
    try {
        return Get-Content -LiteralPath $Path -Raw -Encoding UTF8 | ConvertFrom-Json
    } catch {
        return $null
    }
}

function ConvertTo-Milliseconds {
    param([string]$Text)
    $Text = $Text.Trim()
    # Rust prints microseconds with the U+00B5 micro sign; normalize it so the
    # script itself stays ASCII.
    $Text = $Text.Replace(([char]0x00B5).ToString() + "s", "us")
    if ($Text -match '^([0-9]+(?:\.[0-9]+)?)(ns|us|ms|s)$') {
        $value = [double]$Matches[1]
        $unit = $Matches[2]
        if ($unit -eq 'ns') { return $value / 1000000.0 }
        if ($unit -eq 'us') { return $value / 1000.0 }
        if ($unit -eq 'ms') { return $value }
        if ($unit -eq 's') { return $value * 1000.0 }
    }
    return $null
}

function Format-Number {
    param([object]$Value, [int]$Digits = 3)
    if ($null -eq $Value) { return "-" }
    $number = [double]$Value
    $culture = [System.Globalization.CultureInfo]::InvariantCulture
    if ($number -ne 0.0 -and [math]::Abs($number) -lt 0.01) {
        return $number.ToString("0.###E+0", $culture)
    }
    $format = "{0:0." + ("#" * $Digits) + "}"
    return [string]::Format($culture, $format, $number)
}

$buildOk = $true
if ($SkipBuild) {
    Write-Host "Skipping the release build (-SkipBuild)"
    Add-Check -Id "build" -Metric "release build" -Unit "exit" -Measured $null `
        -Status "SKIP" -Detail "skipped by -SkipBuild"
} else {
    Write-Host "Building release binaries..."
    $buildLogPath = Join-Path $target "perf-build.log"
    try {
        $buildOutput = & cargo build --release --locked --manifest-path (Join-Path $repo "Cargo.toml") `
            -p aox-tui -p aox-acp -p aox-sdk -p aox-sandbox-win -p aox-bench 2>&1
        $buildExit = $LASTEXITCODE
    } catch {
        $buildOutput = @($_.Exception.Message)
        $buildExit = 1
    }
    @($buildOutput) | Set-Content -LiteralPath $buildLogPath -Encoding ASCII
    if ($buildExit -ne 0) {
        $buildOk = $false
        Add-Check -Id "build" -Metric "release build" -Unit "exit" -Measured $buildExit `
            -Status "FAIL" -Source "target/perf-build.log" `
            -Detail "cargo build failed (exit $buildExit)"
    } else {
        Add-Check -Id "build" -Metric "release build" -Unit "exit" -Measured 0 `
            -Status "PASS" -Source "target/perf-build.log"
    }
}

$bench = $null
$rss = $null
$terminalSmoke = $null
$size = $null
$tui = [ordered]@{}
$benchBudgets = [ordered]@{
    "startup_version_ms" = 30.0
    "session_open_10k_ms" = 150.0
    "append_1k_ms" = 80.0
    "cached_append_10k_ms" = 5.0
    "surface_append_messages_10k_ms" = 5.0
    "context_estimate_10k_ms" = 5.0
    "request_assembly_10k_ms" = 5.0
    "tool_schedule_ms" = 1.0
}

if ($buildOk) {
    $benchExe = Join-Path $target "release\aox-bench.exe"
    $benchJsonPath = Join-Path $target "perf-bench.json"
    $benchLogPath = Join-Path $target "perf-bench.log"
    $benchExit = 1
    $benchOutput = @()
    if (Test-Path -LiteralPath $benchExe) {
        if (Test-Path -LiteralPath $benchJsonPath) {
            Remove-Item -LiteralPath $benchJsonPath -Force
        }
        try {
            $benchOutput = & $benchExe --output $benchJsonPath --check (Join-Path $repo "benchmarks\baseline.json") 2>&1
            $benchExit = $LASTEXITCODE
        } catch {
            $benchOutput = @($_.Exception.Message)
            $benchExit = 1
        }
        @($benchOutput) | Set-Content -LiteralPath $benchLogPath -Encoding ASCII
        $bench = Read-JsonFile $benchJsonPath
    } else {
        $benchOutput = @("missing $benchExe; run without -SkipBuild")
        $benchOutput | Set-Content -LiteralPath $benchLogPath -Encoding ASCII
    }
    $benchStatus = "PASS"
    $benchDetail = ""
    if ($benchExit -ne 0) {
        $benchStatus = "FAIL"
        $benchDetail = "aox-bench --check failed"
        $regression = @($benchOutput) | Where-Object { "$_" -match "benchmark regression" } | Select-Object -Last 1
        if ($regression) { $benchDetail = "$regression" }
    }
    Add-Check -Id "bench.gate" -Metric "benchmark gate (relative regression + budgets)" `
        -Unit "exit" -Measured $benchExit -Status $benchStatus -Source "target/perf-bench.log" `
        -Detail $benchDetail

    $benchStats = Get-JsonValue $bench "stats"
    $benchMetrics = Get-JsonValue $bench "metrics"
    foreach ($entry in $benchBudgets.GetEnumerator()) {
        $name = $entry.Key
        $budget = [double]$entry.Value
        $stats = Get-JsonValue $benchStats $name
        $p50 = Get-JsonValue $stats "p50_ms"
        $p95 = Get-JsonValue $stats "p95_ms"
        $p99 = Get-JsonValue $stats "p99_ms"
        if ($null -eq $p50) { $p50 = Get-JsonValue $benchMetrics $name }
        Add-Check -Id "bench.$name" -Metric $name -Unit "ms" -Measured $p50 -Budget $budget `
            -CheckTolerance 1.0 -Source "target/perf-bench.json" -P50 $p50 -P95 $p95 -P99 $p99
    }

    if ($SkipTuiLatency) {
        Add-Check -Id "tui.latency" -Metric "TUI latency test" -Unit "exit" -Measured $null `
            -Status "SKIP" -Detail "skipped by -SkipTuiLatency"
    } else {
        $latencyLogPath = Join-Path $target "perf-tui-latency.log"
        try {
            $latencyOutput = & cargo test --release --locked --manifest-path (Join-Path $repo "Cargo.toml") `
                -p aox-tui --test latency -- --nocapture 2>&1
            $latencyExit = $LASTEXITCODE
        } catch {
            $latencyOutput = @($_.Exception.Message)
            $latencyExit = 1
        }
        @($latencyOutput) | Set-Content -LiteralPath $latencyLogPath -Encoding ASCII
        $line = @($latencyOutput) | Where-Object { "$_" -match "first frame .*keystroke p95" } | Select-Object -Last 1
        $firstFrame = $null
        $keystrokeP95 = $null
        $streamingP95 = $null
        if ($line -and ("$line" -match "first frame ([^,]+), keystroke p95 ([^,]+), streaming p95 (.+)$")) {
            $firstFrame = ConvertTo-Milliseconds $Matches[1]
            $keystrokeP95 = ConvertTo-Milliseconds $Matches[2]
            $streamingP95 = ConvertTo-Milliseconds $Matches[3]
        }
        $tui = [ordered]@{
            first_frame_ms = $firstFrame
            keystroke_p95_ms = $keystrokeP95
            streaming_p95_ms = $streamingP95
            exit = $latencyExit
        }
        $latencyStatus = "PASS"
        if ($latencyExit -ne 0) { $latencyStatus = "FAIL" }
        Add-Check -Id "tui.gate" -Metric "TUI latency test" -Unit "exit" -Measured $latencyExit `
            -Status $latencyStatus -Source "target/perf-tui-latency.log" `
            -Detail $(if ($latencyExit -ne 0) { "latency test failed" } else { "" })
        Add-Check -Id "tui.first_frame" -Metric "first frame" -Unit "ms" -Measured $firstFrame `
            -Budget 200.0 -CheckTolerance 1.0 -Source "target/perf-tui-latency.log" `
            -P50 $firstFrame -P95 $firstFrame -P99 $firstFrame
        Add-Check -Id "tui.keystroke_p95" -Metric "keystroke p95" -Unit "ms" -Measured $keystrokeP95 `
            -Budget 50.0 -CheckTolerance 1.0 -Source "target/perf-tui-latency.log" -P95 $keystrokeP95
        Add-Check -Id "tui.streaming_p95" -Metric "streaming p95" -Unit "ms" -Measured $streamingP95 `
            -Budget 100.0 -CheckTolerance 1.0 -Source "target/perf-tui-latency.log" -P95 $streamingP95
    }

    if ($SkipRss) {
        Add-Check -Id "rss" -Metric "RSS measurement" -Unit "MB" -Measured $null `
            -Status "SKIP" -Detail "skipped by -SkipRss"
    } else {
        $exe = Join-Path $target "release\aox.exe"
        if ($TrustWorkspace -and (Test-Path -LiteralPath $exe)) {
            $trustRoot = Join-Path $target "tmp\perf-trust\sessions"
            $trustConfig = Join-Path $target "tmp\perf-trust\config.toml"
            New-Item -ItemType Directory -Force -Path $trustRoot | Out-Null
            $trustPath = $trustRoot.Replace('\', '/')
            Set-Content -LiteralPath $trustConfig -Encoding ASCII -Value "[session]`nroot = `"$trustPath`"`n"
            $trustProcess = Start-Process -FilePath $exe `
                -ArgumentList @('--config', "`"$trustConfig`"", '--trust-project') `
                -WorkingDirectory $Workspace -WindowStyle Hidden -PassThru
            Start-Sleep -Seconds 2
            if (-not $trustProcess.HasExited) {
                Stop-Process -Id $trustProcess.Id -Force
                $trustProcess.WaitForExit()
            }
        }
        $rssJsonPath = Join-Path $target "perf-rss.json"
        $rssLogPath = Join-Path $target "perf-rss.log"
        try {
            $rssOutput = & (Join-Path $repo "scripts\measure-rss.ps1") -Workspace $Workspace `
                -MaxIdleMB (40.0 * $Tolerance) -MaxActiveMB (150.0 * $Tolerance) `
                -OutputPath $rssJsonPath 2>&1
            $rssExit = 0
        } catch {
            $rssOutput = @($_.Exception.Message)
            $rssExit = 1
        }
        @($rssOutput) | Set-Content -LiteralPath $rssLogPath -Encoding ASCII
        $rss = Read-JsonFile $rssJsonPath
        $idleRss = Get-JsonValue $rss "idle_rss_mb"
        $activeRss = Get-JsonValue $rss "active_rss_mb"
        Add-Check -Id "rss.idle" -Metric "idle TUI RSS" -Unit "MB" -Measured $idleRss `
            -Budget 40.0 -CheckTolerance $Tolerance -Source "target/perf-rss.json"
        Add-Check -Id "rss.active" -Metric "active TUI RSS (100k tokens)" -Unit "MB" -Measured $activeRss `
            -Budget 150.0 -CheckTolerance $Tolerance -Source "target/perf-rss.json"
        $rssStatus = "PASS"
        if ($rssExit -ne 0) { $rssStatus = "FAIL" }
        Add-Check -Id "rss.gate" -Metric "RSS measurement" -Unit "exit" -Measured $rssExit `
            -Status $rssStatus -Source "target/perf-rss.log" `
            -Detail $(if ($rssExit -ne 0) { "measure-rss.ps1 failed; check workspace trust and RSS budgets" } else { "" })
    }

    $smokeJsonPath = Join-Path $target "perf-terminal-smoke.json"
    $smokeLogPath = Join-Path $target "perf-terminal-smoke.log"
    try {
        $smokeOutput = & (Join-Path $repo "scripts\terminal-smoke.ps1") `
            -MaxRSSMB (60.0 * $Tolerance) -OutputPath $smokeJsonPath 2>&1
        $smokeExit = 0
    } catch {
        $smokeOutput = @($_.Exception.Message)
        $smokeExit = 1
    }
    @($smokeOutput) | Set-Content -LiteralPath $smokeLogPath -Encoding ASCII
    $terminalSmoke = Read-JsonFile $smokeJsonPath
    $smokeRss = Get-JsonValue $terminalSmoke "rss_mb"
    $smokeSessions = Get-JsonValue $terminalSmoke "sessions"
    Add-Check -Id "terminal_smoke.rss" -Metric "console smoke idle RSS" -Unit "MB" -Measured $smokeRss `
        -Budget 60.0 -CheckTolerance $Tolerance -Source "target/perf-terminal-smoke.json"
    $sessionStatus = "PASS"
    if ($null -eq $smokeSessions -or [int]$smokeSessions -lt 1) { $sessionStatus = "FAIL" }
    Add-Check -Id "terminal_smoke.sessions" -Metric "console smoke session created" -Unit "sessions" `
        -Measured $smokeSessions -Status $sessionStatus -Source "target/perf-terminal-smoke.json"
    $smokeStatus = "PASS"
    if ($smokeExit -ne 0) { $smokeStatus = "FAIL" }
    Add-Check -Id "terminal_smoke.gate" -Metric "native console smoke" -Unit "exit" -Measured $smokeExit `
        -Status $smokeStatus -Source "target/perf-terminal-smoke.log" `
        -Detail $(if ($smokeExit -ne 0) { "terminal-smoke.ps1 failed" } else { "" })

    $sizeJsonPath = Join-Path $target "perf-size.json"
    $sizeLogPath = Join-Path $target "perf-size.log"
    try {
        $sizeOutput = & (Join-Path $repo "scripts\check-size.ps1") -OutputPath $sizeJsonPath 2>&1
        $sizeExit = 0
    } catch {
        $sizeOutput = @($_.Exception.Message)
        $sizeExit = 1
    }
    @($sizeOutput) | Set-Content -LiteralPath $sizeLogPath -Encoding ASCII
    $size = Read-JsonFile $sizeJsonPath
    $sizeBinaries = Get-JsonValue $size "binaries"
    if ($null -ne $sizeBinaries) {
        foreach ($property in $sizeBinaries.PSObject.Properties) {
            $info = $property.Value
            $bytes = Get-JsonValue $info "bytes"
            $budgetBytes = Get-JsonValue $info "budget_bytes"
            $status = "FAIL"
            if ((Get-JsonValue $info "ok") -eq $true) { $status = "PASS" }
            Add-Check -Id "size.$($property.Name)" -Metric $property.Name -Unit "MB" `
                -Measured ($bytes / 1MB) -Budget ($budgetBytes / 1MB) -CheckTolerance 1.0 `
                -Status $status -Source "target/perf-size.json"
        }
    } else {
        Add-Check -Id "size" -Metric "binary size" -Unit "MB" -Measured $null `
            -Status "FAIL" -Source "target/perf-size.log" -Detail "no size report was produced"
    }
    $sizeStatus = "PASS"
    if ($sizeExit -ne 0) { $sizeStatus = "FAIL" }
    Add-Check -Id "size.gate" -Metric "binary size budgets" -Unit "exit" -Measured $sizeExit `
        -Status $sizeStatus -Source "target/perf-size.log" `
        -Detail $(if ($sizeExit -ne 0) { "check-size.ps1 failed" } else { "" })
}

Pop-Location
$hostInfo = [ordered]@{
    os = $env:OS
    arch = $arch
    cpu = $env:PROCESSOR_IDENTIFIER
    logical_cpus = $env:NUMBER_OF_PROCESSORS
    toolchain = "unknown"
}
try {
    $osInfo = Get-CimInstance Win32_OperatingSystem -ErrorAction Stop
    $cpuInfo = Get-CimInstance Win32_Processor -ErrorAction Stop | Select-Object -First 1
    $hostInfo.os = $osInfo.Caption
    $hostInfo.os_version = $osInfo.Version
    $hostInfo.os_build = $osInfo.BuildNumber
    $hostInfo.memory_mb = [math]::Round($osInfo.TotalVisibleMemorySize / 1KB, 0)
    $hostInfo.cpu = $cpuInfo.Name
    $hostInfo.logical_cpus = $cpuInfo.NumberOfLogicalProcessors
} catch {
    $hostInfo.cim_error = $_.Exception.Message
}
try {
    $rustcLines = & rustc -vV 2>&1
    if ($LASTEXITCODE -eq 0) {
        $hostInfo.toolchain = (@($rustcLines) -join "; ")
    }
} catch {
    $hostInfo.toolchain = "unknown"
}

$benchTolerance = "1.2 (default)"
if ($env:AOX_BENCH_TOLERANCE) {
    $benchTolerance = $env:AOX_BENCH_TOLERANCE
}
$report = [ordered]@{
    format = 1
    generated_at = (Get-Date).ToUniversalTime().ToString('o')
    target = "windows-x86_64"
    tolerance = $Tolerance
    bench_relative_tolerance = $benchTolerance
    workspace = $Workspace
    host = $hostInfo
    checks = $checks.ToArray()
    bench = $bench
    rss = $rss
    terminal_smoke = $terminalSmoke
    size = $size
    tui_latency = $tui
}
$utf8 = New-Object System.Text.UTF8Encoding -ArgumentList $false
[System.IO.File]::WriteAllText($outputFull, ($report | ConvertTo-Json -Depth 12), $utf8)

$markdown = New-Object System.Collections.Generic.List[string]
$markdown.Add("# AOX performance report")
$markdown.Add("")
$markdown.Add("Generated: $($report.generated_at)")
$markdown.Add("")
$markdown.Add("Windows x86_64 release budgets only. Unix lanes are not implemented (V2-44).")
$markdown.Add("")
$markdown.Add("## Host")
$markdown.Add("")
$markdown.Add("| Field | Value |")
$markdown.Add("|---|---|")
foreach ($key in $hostInfo.Keys) {
    $markdown.Add("| $key | $($hostInfo[$key]) |")
}
$markdown.Add("")
$markdown.Add("RSS tolerance: $Tolerance. Benchmark relative tolerance: $benchTolerance.")
$markdown.Add("")
$markdown.Add("## Budgets")
$markdown.Add("")
$markdown.Add("| Check | Metric | Measured | Unit | Budget | Limit | Tolerance | Status | Source | Detail |")
$markdown.Add("|---|---|---:|---|---:|---:|---:|---|---|---|")
foreach ($check in $checks) {
    $detail = "$($check.detail)" -replace '\|', '\|' -replace "`r|`n", " "
    $markdown.Add(("| {0} | {1} | {2} | {3} | {4} | {5} | {6} | {7} | {8} | {9} |" -f `
        $check.id, $check.metric, (Format-Number $check.measured), $check.unit, `
        (Format-Number $check.budget), (Format-Number $check.limit), `
        (Format-Number $check.tolerance 2), $check.status, $check.source, $detail))
}
if ($null -ne $bench) {
    $benchStats = Get-JsonValue $bench "stats"
    if ($null -ne $benchStats) {
        $markdown.Add("")
        $markdown.Add("## Benchmark percentiles")
        $markdown.Add("")
        $markdown.Add("Nearest-rank order statistics over $($bench.rounds) rounds. p95 and p99 are upper-tail bounds, not interpolated quantiles.")
        $markdown.Add("")
        $markdown.Add("| Metric | p50 | p95 | p99 | min | max | Samples | Budget (p50) | Status |")
        $markdown.Add("|---|---:|---:|---:|---:|---:|---:|---:|---|")
        foreach ($property in $benchStats.PSObject.Properties) {
            $name = $property.Name
            $stats = $property.Value
            $p50 = Get-JsonValue $stats "p50_ms"
            $p95 = Get-JsonValue $stats "p95_ms"
            $p99 = Get-JsonValue $stats "p99_ms"
            $budget = $benchBudgets[$name]
            $status = "INFO"
            if ($null -ne $budget) {
                $status = "FAIL"
                if ($null -ne $p50 -and [double]$p50 -le [double]$budget) { $status = "PASS" }
            }
            $markdown.Add(("| {0} | {1} | {2} | {3} | {4} | {5} | {6} | {7} | {8} |" -f `
                $name, (Format-Number $p50), (Format-Number $p95), (Format-Number $p99), `
                (Format-Number (Get-JsonValue $stats "min_ms")), (Format-Number (Get-JsonValue $stats "max_ms")), `
                (Get-JsonValue $stats "samples"), (Format-Number $budget), $status))
        }
    }
}
$markdown.Add("")
$markdown.Add("## Notes")
$markdown.Add("")
$markdown.Add("- Bench budgets compare p50; keystroke and streaming budgets compare p95; RSS and size are single measurements.")
$markdown.Add("- The TUI latency test exports p95 only for keystroke and streaming; first frame is one cold render sample.")
$markdown.Add("- Hosted CI uses -Tolerance 1.25 for RSS and AOX_BENCH_TOLERANCE=2.5 for relative benchmark regressions.")
$markdown.Add("- The dedicated runner uses fixed hardware at tolerance 1.0; see docs/performance.md.")
[System.IO.File]::WriteAllLines($markdownFull, $markdown.ToArray(), $utf8)

Write-Host ""
Write-Host "AOX performance report (Windows x86_64)"
Write-Host ("Host: {0}; {1}; {2}" -f $hostInfo.cpu, $hostInfo.os, $hostInfo.toolchain)
Write-Host ("RSS tolerance: {0}; benchmark relative tolerance: {1}" -f $Tolerance, $benchTolerance)
Write-Host ""
$display = $checks | ForEach-Object {
    [pscustomobject]@{
        Check = $_.id
        Metric = $_.metric
        Measured = Format-Number $_.measured
        Unit = $_.unit
        Budget = Format-Number $_.budget
        Limit = Format-Number $_.limit
        Tolerance = Format-Number $_.tolerance 2
        Status = $_.status
        Detail = $_.detail
    }
}
$display | Format-Table -AutoSize | Out-String -Width 260 | Write-Host
if ($null -ne $bench) {
    $benchStats = Get-JsonValue $bench "stats"
    if ($null -ne $benchStats) {
        Write-Host ""
        Write-Host "Benchmark percentiles (ms)"
        $statRows = foreach ($property in $benchStats.PSObject.Properties) {
            $stats = $property.Value
            $budget = $benchBudgets[$property.Name]
            [pscustomobject]@{
                Metric = $property.Name
                p50 = Format-Number (Get-JsonValue $stats "p50_ms")
                p95 = Format-Number (Get-JsonValue $stats "p95_ms")
                p99 = Format-Number (Get-JsonValue $stats "p99_ms")
                Samples = Get-JsonValue $stats "samples"
                Budget = Format-Number $budget
            }
        }
        $statRows | Format-Table -AutoSize | Out-String -Width 220 | Write-Host
    }
}
Write-Host "Report: $outputFull"
Write-Host "Markdown: $markdownFull"

$failed = @($checks | Where-Object { $_.status -eq "FAIL" })
$skipped = @($checks | Where-Object { $_.status -eq "SKIP" })
if ($failed.Count -gt 0) {
    Write-Host ("FAIL: {0} performance check(s) failed" -f $failed.Count)
    exit 1
}
if ($skipped.Count -gt 0) {
    Write-Host ("PASS with {0} skipped check(s)" -f $skipped.Count)
    exit 0
}
Write-Host "PASS: all performance budgets hold"
exit 0
