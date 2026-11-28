param(
    [int]$WaitSeconds = 3,
    [double]$MaxRSSMB = 60,
    [string]$OutputPath
)

$ErrorActionPreference = "Stop"
$repo = Split-Path -Parent $PSScriptRoot
$exe = Join-Path $repo "target\release\aox.exe"
if (-not (Test-Path -LiteralPath $exe)) {
    throw "missing $exe; run: cargo build --release -p aox-tui -p aox-sandbox-win"
}

$root = Join-Path $repo "target\tmp\terminal-smoke"
$config = Join-Path $root "config.toml"
$sessions = Join-Path $root "sessions"
$start = Join-Path $root "start.cmd"
if (Test-Path -LiteralPath $root) {
    Remove-Item -LiteralPath $root -Recurse -Force
}
New-Item -ItemType Directory -Force -Path $root, $sessions | Out-Null
$sessionPath = $sessions.Replace('\', '/')
Set-Content -LiteralPath $config -Encoding ASCII -Value "[session]`nroot = `"$sessionPath`"`n"

# Start in a new native console. Start-Process alone inherits the runner's
# non-interactive handles, which makes IsTerminal() false.
$command = "@echo off`r`nstart `"`" /min `"$exe`" --config `"$config`" --trust-project`r`n"
Set-Content -LiteralPath $start -Encoding ASCII -Value $command
Start-Process -FilePath "cmd.exe" -ArgumentList "/c `"$start`"" -WindowStyle Hidden | Out-Null
Start-Sleep -Seconds $WaitSeconds

$process = Get-CimInstance Win32_Process -Filter "Name = 'aox.exe'" |
    Where-Object { $_.CommandLine -like "*$config*" } |
    Select-Object -First 1
if (-not $process) {
    throw "aox is not running after $WaitSeconds s in a real Windows console"
}
$native = Get-Process -Id $process.ProcessId
$rss = [math]::Round($native.WorkingSet64 / 1MB, 1)
Stop-Process -Id $native.Id -Force
$native.WaitForExit()

$created = Get-ChildItem -LiteralPath $sessions -Directory
if (-not $created) {
    throw "aox did not create a session under $sessions"
}
$result = [ordered]@{
    format = 1
    generated_at = (Get-Date).ToUniversalTime().ToString('o')
    wait_seconds = $WaitSeconds
    rss_mb = $rss
    sessions = $created.Count
}
$result | ConvertTo-Json | Write-Output
if ($OutputPath) {
    Set-Content -LiteralPath $OutputPath -Encoding ASCII -Value ($result | ConvertTo-Json)
}
if ($rss -gt $MaxRSSMB) {
    throw "idle RSS $rss MB exceeds $MaxRSSMB MB"
}
Write-Host "Console smoke: alive after $WaitSeconds s, RSS $rss MB"
