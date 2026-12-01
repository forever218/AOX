param(
    [string]$Output = "dist/aox-sbom.cdx.json",
    [string]$Notices = "dist/THIRD-PARTY-NOTICES.txt",
    [string]$Commit = $env:AOX_BUILD_COMMIT,
    [string]$Target = $env:AOX_BUILD_TARGET
)

$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
$Manifest = Join-Path $Root "Cargo.toml"
$VersionMatch = Select-String -Path $Manifest -Pattern '^version = "([^"]+)"' | Select-Object -First 1
if (-not $VersionMatch) {
    throw "Could not read the workspace version from $Manifest"
}
$Version = $VersionMatch.Matches[0].Groups[1].Value

Push-Location $Root
try {
    $MetadataJson = & cargo metadata --format-version 1 --locked
    if ($LASTEXITCODE -ne 0) {
        throw "cargo metadata failed with exit code $LASTEXITCODE"
    }
    $Metadata = $MetadataJson | ConvertFrom-Json
} finally {
    Pop-Location
}

$Seen = @{}
$Components = @()
$NoticeLines = @()
foreach ($Package in ($Metadata.packages | Sort-Object name, version)) {
    $Key = "$($Package.name)@$($Package.version)"
    if ($Seen.ContainsKey($Key)) {
        continue
    }
    $Seen[$Key] = $true
    $License = if ([string]::IsNullOrWhiteSpace($Package.license)) {
        "NOASSERTION"
    } else {
        $Package.license
    }
    $Source = if ([string]::IsNullOrWhiteSpace($Package.source)) {
        "workspace"
    } else {
        $Package.source
    }
    $Component = [ordered]@{
        type = "library"
        name = $Package.name
        version = $Package.version
        purl = "pkg:cargo/$($Package.name)@$($Package.version)"
        licenses = @(@{ license = @{ name = $License } })
    }
    if (-not [string]::IsNullOrWhiteSpace($Package.source)) {
        $Component.externalReferences = @(@{ type = "distribution"; url = $Package.source })
    }
    $Components += $Component
    $NoticeLines += "$($Package.name) $($Package.version) | $License | $Source"
}

$Properties = @()
if (-not [string]::IsNullOrWhiteSpace($Commit)) {
    $Properties += [ordered]@{ name = "aox:build:commit"; value = $Commit }
}
if (-not [string]::IsNullOrWhiteSpace($Target)) {
    $Properties += [ordered]@{ name = "aox:build:target"; value = $Target }
}

$BomMetadata = [ordered]@{
    tools = @(@{ vendor = "AOX"; name = "aox-sbom"; version = "1" })
    component = [ordered]@{
        type = "application"
        name = "aox"
        version = $Version
        purl = "pkg:cargo/aox@$Version"
    }
}
if ($Properties.Count -gt 0) {
    $BomMetadata.properties = $Properties
}

$Bom = [ordered]@{
    bomFormat = "CycloneDX"
    specVersion = "1.5"
    version = 1
    metadata = $BomMetadata
    components = $Components
}

$OutputPath = if ([System.IO.Path]::IsPathRooted($Output)) { $Output } else { Join-Path $Root $Output }
$NoticesPath = if ([System.IO.Path]::IsPathRooted($Notices)) { $Notices } else { Join-Path $Root $Notices }
foreach ($Path in @($OutputPath, $NoticesPath)) {
    $Parent = Split-Path -Parent $Path
    if ($Parent) {
        New-Item -ItemType Directory -Force -Path $Parent | Out-Null
    }
}

$Utf8 = [System.Text.UTF8Encoding]::new($false)
$Json = $Bom | ConvertTo-Json -Depth 12
[System.IO.File]::WriteAllText($OutputPath, $Json, $Utf8)

$BuildParts = @()
if (-not [string]::IsNullOrWhiteSpace($Target)) {
    $BuildParts += "target $Target"
}
if (-not [string]::IsNullOrWhiteSpace($Commit)) {
    $BuildParts += "commit $Commit"
}
$NoticeText = "AOX $Version third-party notices`n"
if ($BuildParts.Count -gt 0) {
    $NoticeText += "Build: $($BuildParts -join ', ')`n"
}
$NoticeText += "This file lists cargo dependencies and their declared licenses.`n`n" + ($NoticeLines -join "`n")
[System.IO.File]::WriteAllText($NoticesPath, $NoticeText + "`n", $Utf8)
Write-Host "SBOM:    $OutputPath"
Write-Host "Notices: $NoticesPath"
Write-Host "Components: $($Components.Count)"
