param(
    [string]$OutputPath = "target/size.json"
)

$ErrorActionPreference = "Stop"
$repo = Split-Path -Parent $PSScriptRoot
$budgets = [ordered]@{
    "aox.exe" = 20MB
    "aox-acp.exe" = 20MB
    "aox-sdk.exe" = 20MB
    "aox-sandbox-win.exe" = 5MB
}
$results = [ordered]@{}
$failed = @()
foreach ($entry in $budgets.GetEnumerator()) {
    $path = Join-Path $repo "target\release\$($entry.Key)"
    if (-not (Test-Path -LiteralPath $path)) {
        throw "missing release binary: $path"
    }
    $size = (Get-Item -LiteralPath $path).Length
    $results[$entry.Key] = [ordered]@{
        bytes = $size
        budget_bytes = $entry.Value
        ok = $size -le $entry.Value
    }
    if ($size -gt $entry.Value) {
        $failed += "$($entry.Key) is $size bytes (budget $($entry.Value))"
    }
}
$report = [ordered]@{
    format = 1
    generated_at = (Get-Date).ToUniversalTime().ToString('o')
    binaries = $results
}
$report | ConvertTo-Json -Depth 5 | Write-Output
if ($OutputPath) {
    $path = if ([System.IO.Path]::IsPathRooted($OutputPath)) { $OutputPath } else { Join-Path $repo $OutputPath }
    $parent = Split-Path -Parent $path
    if ($parent) { New-Item -ItemType Directory -Force -Path $parent | Out-Null }
    Set-Content -LiteralPath $path -Encoding ASCII -Value ($report | ConvertTo-Json -Depth 5)
}
if ($failed.Count -gt 0) {
    throw ($failed -join "; ")
}
Write-Host "Size budgets pass"
