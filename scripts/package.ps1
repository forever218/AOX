param(
    [switch]$SkipBuild,
    [switch]$SkipBootSmoke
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

# The packaged executable set is exact: every shipped binary is listed here and
# test-only fixture binaries are rejected below.
$BinarySpecs = @(
    @{ Crate = "aox-tui"; Source = "target\release\aox.exe"; Name = "aox.exe" },
    @{ Crate = "aox-sandbox-win"; Source = "target\release\aox-sandbox-win.exe"; Name = "aox-sandbox-win.exe" },
    @{ Crate = "aox-acp"; Source = "target\release\aox-acp.exe"; Name = "aox-acp.exe" },
    @{ Crate = "aox-sdk"; Source = "target\release\aox-sdk.exe"; Name = "aox-sdk.exe" }
)
$BinaryNames = @($BinarySpecs | ForEach-Object { $_.Name })

if (-not $SkipBuild) {
    Push-Location $Root
    try {
        $CargoArgs = @("build", "--release", "--locked")
        foreach ($Spec in $BinarySpecs) {
            $CargoArgs += @("-p", $Spec.Crate)
        }
        & cargo @CargoArgs
        if ($LASTEXITCODE -ne 0) {
            throw "product release build failed with exit code $LASTEXITCODE"
        }
    } finally {
        Pop-Location
    }
}

foreach ($Spec in $BinarySpecs) {
    $Path = Join-Path $Root $Spec.Source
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

foreach ($Spec in $BinarySpecs) {
    Copy-Item -LiteralPath (Join-Path $Root $Spec.Source) -Destination (Join-Path $Stage $Spec.Name)
}
Copy-Item -LiteralPath (Join-Path $Root "README.md") -Destination $Stage
Copy-Item -LiteralPath (Join-Path $Root "LICENSE") -Destination $Stage
Copy-Item -LiteralPath (Join-Path $Root "AGENTS.md") -Destination $Stage
Copy-Item -LiteralPath (Join-Path $Root "SECURITY.md") -Destination $Stage
Copy-Item -LiteralPath (Join-Path $Root "CHANGELOG.md") -Destination $Stage
Copy-Item -LiteralPath (Join-Path $Root "examples\config.toml") -Destination (Join-Path $Stage "config.example.toml")
Copy-Item -LiteralPath (Join-Path $Root "docs") -Destination $Stage -Recurse

$Unexpected = Get-ChildItem -LiteralPath $Stage -Filter *.exe |
    Where-Object { $_.Name -notin $BinaryNames }
if ($Unexpected) {
    throw "Unexpected binary in package: $($Unexpected.Name -join ', ')"
}

$Built = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ")
@(
    "aox $Version"
    "host: $HostTriple"
    "commit: $Commit"
    "built: $Built"
    "helper: aox-sandbox-win.exe"
    "acp: aox-acp.exe"
    "sdk: aox-sdk.exe"
    "signing: unsigned (no Authenticode certificate)"
) | Set-Content -Encoding ASCII (Join-Path $Stage "BUILD-INFO.txt")

& (Join-Path $PSScriptRoot "sbom.ps1") `
    -Output (Join-Path $Stage "aox-sbom.cdx.json") `
    -Notices (Join-Path $Stage "THIRD-PARTY-NOTICES.txt")

[string]$VersionOutput = & (Join-Path $Stage "aox.exe") --version
if ($LASTEXITCODE -ne 0) {
    throw "Packaged aox.exe --version failed"
}
$VersionOutput = $VersionOutput.Trim()
if ($VersionOutput -notmatch [regex]::Escape("aox $Version ")) {
    throw "Packaged aox.exe --version does not report version $Version`: $VersionOutput"
}
if ($Commit -ne "unknown" -and $VersionOutput -notmatch [regex]::Escape($Commit)) {
    throw "Packaged aox.exe --version does not name commit $Commit"
}
[string]$AcpVersion = & (Join-Path $Stage "aox-acp.exe") --version
if ($LASTEXITCODE -ne 0) {
    throw "Packaged aox-acp.exe --version failed"
}
if ($AcpVersion.Trim() -ne "aox-acp $Version") {
    throw "Packaged aox-acp.exe --version does not report version $Version`: $AcpVersion"
}
[string]$SdkVersion = & (Join-Path $Stage "aox-sdk.exe") --version
if ($LASTEXITCODE -ne 0) {
    throw "Packaged aox-sdk.exe --version failed"
}
if ($SdkVersion.Trim() -ne "aox-sdk $Version") {
    throw "Packaged aox-sdk.exe --version does not report version $Version`: $SdkVersion"
}
Write-Host "Packaged version: $VersionOutput"
Write-Host "Packaged ACP:    $($AcpVersion.Trim())"
Write-Host "Packaged SDK:    $($SdkVersion.Trim())"

if (-not $SkipBootSmoke) {
    $Smoke = Join-Path $PSScriptRoot "terminal-smoke.ps1"
    if (-not (Test-Path -LiteralPath $Smoke -PathType Leaf)) {
        throw "Missing boot smoke script: $Smoke"
    }
    & $Smoke -WaitSeconds 5 -MaxRSSMB 60
    Write-Host "Packaged TUI boot smoke passed"
}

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
[System.IO.File]::WriteAllText((Join-Path $Dist "$PackageName.zip.sha256"), "$HashLine`n", [System.Text.ASCIIEncoding]::new())

$SbomAsset = Join-Path $Dist "$PackageName.sbom.cdx.json"
$NoticesAsset = Join-Path $Dist "$PackageName.THIRD-PARTY-NOTICES.txt"
Copy-Item -LiteralPath (Join-Path $Stage "aox-sbom.cdx.json") -Destination $SbomAsset
Copy-Item -LiteralPath (Join-Path $Stage "THIRD-PARTY-NOTICES.txt") -Destination $NoticesAsset

$Sums = foreach ($Asset in @($Zip, $SbomAsset, $NoticesAsset)) {
    $AssetHash = (Get-FileHash -Algorithm SHA256 -LiteralPath $Asset).Hash.ToLowerInvariant()
    "$AssetHash  $([System.IO.Path]::GetFileName($Asset))"
}
$SumText = ($Sums -join "`n") + "`n"
[System.IO.File]::WriteAllText((Join-Path $Dist "SHA256SUMS"), $SumText, [System.Text.ASCIIEncoding]::new())

$ZipInfo = Get-Item -LiteralPath $Zip
Write-Host ("Package: {0}" -f $Zip)
Write-Host ("Size:    {0} bytes" -f $ZipInfo.Length)
Write-Host ("SHA256:  {0}" -f $Hash)
Write-Host ("Sums:    {0}" -f (Join-Path $Dist "SHA256SUMS"))
