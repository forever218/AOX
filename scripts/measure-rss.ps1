param(
    [string]$Workspace,
    [int]$Tokens = 100000,
    [int]$WaitSeconds = 4,
    [double]$MaxIdleMB = 40,
    [double]$MaxActiveMB = 150,
    [string]$OutputPath
)

$ErrorActionPreference = 'Stop'
$repo = Split-Path $PSScriptRoot -Parent
if (-not $Workspace) {
    $Workspace = Join-Path $repo 'target\debug'
}
$exe = Join-Path $repo 'target\release\aox.exe'
$bench = Join-Path $repo 'target\release\aox-bench.exe'
foreach ($path in @($exe, $bench)) {
    if (-not (Test-Path $path)) {
        throw "missing $path; run: cargo build --workspace --release"
    }
}
if (-not (Test-Path $Workspace)) {
    throw "workspace not found: $Workspace"
}

# The workspace must already be trusted; otherwise the TUI stops at the trust
# prompt and the measurement is not comparable. `aox --trust-project` grants it.
$root = Join-Path $repo 'target\tmp\rss-sessions'
$config = Join-Path $repo 'target\tmp\rss-config.toml'
if (Test-Path $root) {
    Remove-Item -Path $root -Recurse -Force
}
New-Item -ItemType Directory -Path $root -Force | Out-Null
$configRoot = $root.Replace('\', '/')
$configText = "[session]`nroot = `"$configRoot`"`n"
Set-Content -Path $config -Value $configText -Encoding ASCII

function Measure-Aox {
    param([string[]]$Arguments)
    # Start in a new native console. Start-Process alone can inherit a
    # non-interactive handle, making the TUI refuse to start.
    $start = Join-Path $root "start.cmd"
    $quoted = $Arguments | ForEach-Object {
        if ($_ -match '\s') { '"' + $_ + '"' } else { $_ }
    }
    $command = "@echo off`r`nstart `"`" /min `"$exe`" $($quoted -join ' ')`r`n"
    Set-Content -LiteralPath $start -Encoding ASCII -Value $command
    Start-Process -FilePath "cmd.exe" -ArgumentList "/c `"$start`"" -WindowStyle Hidden | Out-Null
    Start-Sleep -Seconds $WaitSeconds
    $process = Get-CimInstance Win32_Process -Filter "Name = 'aox.exe'" |
        Where-Object { $_.CommandLine -like "*$config*" } |
        Select-Object -First 1
    if (-not $process) {
        throw "aox is not running after $WaitSeconds s; it likely refused the non-interactive console"
    }
    $native = Get-Process -Id $process.ProcessId
    $rss = [math]::Round($native.WorkingSet64 / 1MB, 1)
    Stop-Process -Id $native.Id -Force
    $native.WaitForExit()
    return $rss
}

$idle = Measure-Aox @('--config', $config, '--trust-project')
if (-not (Get-ChildItem -Path $root -Directory)) {
    throw "no session was created; the workspace is not trusted. Run aox --trust-project once in $Workspace first"
}

$seed = & $bench --seed-context $root $Tokens
$line = $seed | Where-Object { $_ -match '^session=' }
if (-not $line) {
    throw "seed failed: $seed"
}
$session = $line -replace '^session=', ''
$active = Measure-Aox @('--config', $config, '--session', $session, '--trust-project')

$result = [ordered]@{
    format = 1
    generated_at = (Get-Date).ToUniversalTime().ToString('o')
    workspace = $Workspace
    context_tokens = $Tokens
    idle_rss_mb = $idle
    active_rss_mb = $active
}
$result | ConvertTo-Json | Write-Output
if ($OutputPath) {
    Set-Content -Path $OutputPath -Value ($result | ConvertTo-Json) -Encoding ASCII
}
if ($idle -gt $MaxIdleMB) {
    throw "idle RSS $idle MB exceeds $MaxIdleMB MB"
}
if ($active -gt $MaxActiveMB) {
    throw "active RSS $active MB exceeds $MaxActiveMB MB"
}
