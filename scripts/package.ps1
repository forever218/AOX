param(
    [switch]$SkipBuild
)

$ErrorActionPreference = "Stop"

$Root = Split-Path -Parent $PSScriptRoot
$Manifest = Join-Path $Root "Cargo.toml"
$VersionMatch = Select-String -Path $Manifest -Pattern '^version = "([^"]+)"' | Select-Object -First 1
if (-not $VersionMatch) {
    throw "Could not read the workspace version from $Manifest"
}
$Version = $VersionMatch.Matches[0].Groups[1].Value

$HostTriple = (& rustc -vV | Select-String '^host: ').ToString().Substring(6).Trim()
if (-not $HostTriple) {
    throw "Could not determine the rustc host triple"
}

$Commit = if (-not [string]::IsNullOrWhiteSpace($env:AOX_BUILD_COMMIT)) {
    $env:AOX_BUILD_COMMIT
} else {
    $GitCommit = $null
    if (Test-Path -LiteralPath (Join-Path $Root ".git")) {
        try {
            $GitCommit = & git -C $Root rev-parse --short=12 HEAD 2>$null
        } catch {
            $GitCommit = $null
        }
    }
    if (-not [string]::IsNullOrWhiteSpace($GitCommit)) {
        $GitCommit.Trim()
    } else {
        "unknown"
    }
}
$env:AOX_BUILD_COMMIT = $Commit
$env:AOX_BUILD_TARGET = $HostTriple

if (-not $SkipBuild) {
    Push-Location $Root
    try {
        & cargo build --release --locked -p aox-tui -p aox-acp -p aox-sdk -p aox-sandbox-win
        if ($LASTEXITCODE -ne 0) {
            throw "product release build failed with exit code $LASTEXITCODE"
        }
    } finally {
        Pop-Location
    }
}

$Binary = Join-Path $Root "target\release\aox.exe"
$Helper = Join-Path $Root "target\release\aox-sandbox-win.exe"
$Acp = Join-Path $Root "target\release\aox-acp.exe"
$Sdk = Join-Path $Root "target/release/aox-sdk.exe"
foreach ($Path in @($Binary, $Helper, $Acp, $Sdk)) {
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        throw "Missing release binary: $Path"
    }
}

$PackageName = "aox-$Version-$HostTriple"
$PackageRoot = Join-Path $Root "target\package"
$Stage = Join-Path $PackageRoot $PackageName
$Dist = Join-Path $Root "dist"
New-Item -ItemType Directory -Force -Path $PackageRoot, $Dist | Out-Null

if (Test-Path -LiteralPath $Stage) {
    Remove-Item -LiteralPath $Stage -Recurse -Force
}
New-Item -ItemType Directory -Force -Path $Stage | Out-Null

Copy-Item -LiteralPath $Binary -Destination (Join-Path $Stage "aox.exe")
Copy-Item -LiteralPath $Helper -Destination (Join-Path $Stage "aox-sandbox-win.exe")
Copy-Item -LiteralPath $Acp -Destination (Join-Path $Stage "aox-acp.exe")
Copy-Item -LiteralPath $Sdk -Destination (Join-Path $Stage "aox-sdk.exe")
Copy-Item -LiteralPath (Join-Path $Root "README.md") -Destination $Stage
Copy-Item -LiteralPath (Join-Path $Root "LICENSE") -Destination $Stage
Copy-Item -LiteralPath (Join-Path $Root "AGENTS.md") -Destination $Stage
Copy-Item -LiteralPath (Join-Path $Root "SECURITY.md") -Destination $Stage
Copy-Item -LiteralPath (Join-Path $Root "examples\config.toml") -Destination (Join-Path $Stage "config.example.toml")
Copy-Item -LiteralPath (Join-Path $Root "docs") -Destination $Stage -Recurse

$Built = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ")
@(
    "aox $Version"
    "host: $HostTriple"
    "commit: $Commit"
    "built: $Built"
    "helper: aox-sandbox-win.exe"
    "acp: aox-acp.exe"
    "sdk: aox-sdk.exe"
) | Set-Content -Encoding ASCII (Join-Path $Stage "BUILD-INFO.txt")

& (Join-Path $PSScriptRoot "sbom.ps1") `
    -Output (Join-Path $Stage "aox-sbom.cdx.json") `
    -Notices (Join-Path $Stage "THIRD-PARTY-NOTICES.txt")

$VersionOutput = & (Join-Path $Stage "aox.exe") --version
if ($LASTEXITCODE -ne 0) {
    throw "Packaged aox.exe --version failed"
}
if ($Commit -ne "unknown" -and $VersionOutput -notmatch [regex]::Escape($Commit)) {
    throw "Packaged aox.exe --version does not name commit $Commit"
}
$AcpVersion = & (Join-Path $Stage "aox-acp.exe") --version
if ($LASTEXITCODE -ne 0) {
    throw "Packaged aox-acp.exe --version failed"
}
$SdkVersion = & (Join-Path $Stage "aox-sdk.exe") --version
if ($LASTEXITCODE -ne 0) {
    throw "Packaged aox-sdk.exe --version failed"
}
Write-Host "Packaged version: $VersionOutput"
Write-Host "Packaged ACP:    $AcpVersion"
Write-Host "Packaged SDK:    $SdkVersion"
Start-Sleep -Milliseconds 500

$Zip = Join-Path $Dist "$PackageName.zip"
for ($Attempt = 1; $Attempt -le 3; $Attempt++) {
    if (Test-Path -LiteralPath $Zip) {
        Remove-Item -LiteralPath $Zip -Force
    }
    try {
        Compress-Archive -Path $Stage -DestinationPath $Zip -CompressionLevel Optimal
        if (Test-Path -LiteralPath $Zip) {
            break
        }
    } catch {
        if ($Attempt -eq 3) {
            throw
        }
        Start-Sleep -Milliseconds 750
    }
}
if (-not (Test-Path -LiteralPath $Zip)) {
    throw "Compress-Archive did not create $Zip"
}

$Hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $Zip).Hash.ToLowerInvariant()
$HashLine = "$Hash  $([System.IO.Path]::GetFileName($Zip))"
$HashLine | Set-Content -Encoding ASCII (Join-Path $Dist "$PackageName.zip.sha256")

Copy-Item -LiteralPath (Join-Path $Stage "aox-sbom.cdx.json") -Destination (Join-Path $Dist "$PackageName.sbom.cdx.json")
Copy-Item -LiteralPath (Join-Path $Stage "THIRD-PARTY-NOTICES.txt") -Destination (Join-Path $Dist "$PackageName.THIRD-PARTY-NOTICES.txt")

$ZipInfo = Get-Item -LiteralPath $Zip
Write-Host ("Package: {0}" -f $Zip)
Write-Host ("Size:    {0} bytes" -f $ZipInfo.Length)
Write-Host ("SHA256:  {0}" -f $Hash)
