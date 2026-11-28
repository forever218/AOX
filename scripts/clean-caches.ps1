$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$targets = @(
    "target\debug\incremental",
    "target\doc",
    "target\release",
    "target\package"
)
foreach ($relative in $targets) {
    $path = Join-Path $root $relative
    if (Test-Path -LiteralPath $path) {
        Remove-Item -LiteralPath $path -Recurse -Force
    }
}
$tmp = Join-Path $root "target\tmp"
if (Test-Path -LiteralPath $tmp) {
    Get-ChildItem -LiteralPath $tmp -Directory -Filter ".tmp*" -ErrorAction SilentlyContinue |
        Remove-Item -Recurse -Force
}
$free = (Get-PSDrive -Name (Split-Path -Qualifier $root).TrimEnd(":")).Free
Write-Host ("AOX regenerable caches removed; {0:N1} GB free on {1}." -f ($free / 1GB), (Split-Path -Qualifier $root))
