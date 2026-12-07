param(
    [switch]$SkipBackendBuild,
    [switch]$SkipTauriBuild,
    [switch]$SkipBootSmoke,
    [switch]$SkipInstallSmoke,
    [string]$InnoCompiler = "E:\INNO SETUP\Inno Setup 7\ISCC.exe"
)

$ErrorActionPreference = "Stop"

$Root = Split-Path -Parent $PSScriptRoot
if ([string]::IsNullOrWhiteSpace($env:CARGO_HOME)) {
    $env:CARGO_HOME = Join-Path $Root "target\tmp\cargo-home"
}

$Manifest = Join-Path $Root "Cargo.toml"
$VersionMatch = Select-String -Path $Manifest -Pattern '^version = "([^"]+)"' | Select-Object -First 1
if (-not $VersionMatch) {
    throw "Could not read workspace version from $Manifest"
}
$Version = $VersionMatch.Matches[0].Groups[1].Value

$HostTriple = (& rustc -vV | Select-String '^host: ').ToString().Substring(6).Trim()
if (-not $HostTriple) {
    throw "Could not determine rustc host triple"
}

if (-not (Test-Path -LiteralPath $InnoCompiler -PathType Leaf)) {
    throw "Missing Inno Setup compiler: $InnoCompiler"
}

$PackageScript = Join-Path $PSScriptRoot "package.ps1"
$SizeScript = Join-Path $PSScriptRoot "check-size.ps1"
$IssScript = Join-Path $PSScriptRoot "aox-setup.iss"
if (-not (Test-Path -LiteralPath $IssScript -PathType Leaf)) {
    throw "Missing Inno Setup script: $IssScript"
}

# 1. Build and verify the core Rust backend/TUI release ZIP package.
$PackageArgs = @()
if ($SkipBackendBuild) { $PackageArgs += "-SkipBuild" }
if ($SkipBootSmoke) { $PackageArgs += "-SkipBootSmoke" }
& $PackageScript @PackageArgs
if ($LASTEXITCODE -ne 0) {
    throw "package.ps1 failed with exit code $LASTEXITCODE"
}

if (Test-Path -LiteralPath $SizeScript -PathType Leaf) {
    & $SizeScript
    if ($LASTEXITCODE -ne 0) {
        throw "check-size.ps1 failed with exit code $LASTEXITCODE"
    }
}

# 2. Build and test the Tauri GUI desktop app (frontend + embedded Rust core).
$TauriRoot = Join-Path $Root "crates\aox-gui-tauri"
$TauriManifest = Join-Path $TauriRoot "src-tauri\Cargo.toml"
$TauriTarget = Join-Path $Root "target\aox-gui-tauri"
$TauriExe = Join-Path $TauriTarget "release\aox-gui-tauri.exe"

$PrevTargetDir = $env:CARGO_TARGET_DIR
try {
    $env:CARGO_TARGET_DIR = $TauriTarget
    if (-not $SkipTauriBuild) {
        & cargo test --locked --manifest-path $TauriManifest
        if ($LASTEXITCODE -ne 0) {
            throw "Tauri backend tests failed with exit code $LASTEXITCODE"
        }

        Push-Location $TauriRoot
        try {
            # Use `tauri build --no-bundle` so Tauri enables `custom-protocol` and
            # embeds `frontendDist` instead of pointing WebView2 at `devUrl`.
            & npx --no-install tauri build --no-bundle --ci -- --locked
            if ($LASTEXITCODE -ne 0) {
                throw "Tauri desktop release build failed with exit code $LASTEXITCODE"
            }
        } finally {
            Pop-Location
        }
    }
} finally {
    $env:CARGO_TARGET_DIR = $PrevTargetDir
}

if (-not (Test-Path -LiteralPath $TauriExe -PathType Leaf)) {
    throw "Missing Tauri release binary: $TauriExe"
}

# Keep the sandbox helper beside the Tauri binary so a direct run from the
# build output resolves it without relying on the workspace search path.
$SandboxHelper = Join-Path $Root "target\release\aox-sandbox-win.exe"
if (Test-Path -LiteralPath $SandboxHelper -PathType Leaf) {
    Copy-Item -LiteralPath $SandboxHelper `
        -Destination (Join-Path $TauriTarget "release\aox-sandbox-win.exe") -Force
}

# 3. Assemble combined Desktop + Rust backend staging directory.
$BasePackageName = "aox-$Version-$HostTriple"
$BaseStage = Join-Path $Root "target\package\$BasePackageName"
$DesktopStage = Join-Path $Root "target\package\$BasePackageName-desktop"
if (-not (Test-Path -LiteralPath $BaseStage -PathType Container)) {
    throw "Missing base staged package: $BaseStage"
}
if (Test-Path -LiteralPath $DesktopStage) {
    Remove-Item -LiteralPath $DesktopStage -Recurse -Force
}
New-Item -ItemType Directory -Force -Path $DesktopStage | Out-Null
Copy-Item -Path (Join-Path $BaseStage "*") -Destination $DesktopStage -Recurse -Force
Copy-Item -LiteralPath $TauriExe -Destination (Join-Path $DesktopStage "aox-gui-tauri.exe")

Add-Content -LiteralPath (Join-Path $DesktopStage "BUILD-INFO.txt") -Encoding ASCII -Value "gui: aox-gui-tauri.exe"

$RequiredExes = @(
    "aox-gui-tauri.exe",
    "aox.exe",
    "aox-sandbox-win.exe",
    "aox-acp.exe",
    "aox-sdk.exe"
)
$ActualExes = @(Get-ChildItem -LiteralPath $DesktopStage -Filter *.exe | ForEach-Object { $_.Name })
foreach ($Name in $RequiredExes) {
    if ($Name -notin $ActualExes) {
        throw "Missing expected executable in desktop stage: $Name"
    }
}
foreach ($Name in $ActualExes) {
    if ($Name -notin $RequiredExes) {
        throw "Unexpected executable in desktop stage: $Name"
    }
}

$Dist = Join-Path $Root "dist"
$DesktopZip = Join-Path $Dist "$BasePackageName-desktop.zip"
if (Test-Path -LiteralPath $DesktopZip) {
    Remove-Item -LiteralPath $DesktopZip -Force
}
Compress-Archive -Path $DesktopStage -DestinationPath $DesktopZip -CompressionLevel Optimal
if (-not (Test-Path -LiteralPath $DesktopZip -PathType Leaf)) {
    throw "Compress-Archive did not create $DesktopZip"
}
$DesktopZipHash = (Get-FileHash -Algorithm SHA256 -LiteralPath $DesktopZip).Hash.ToLowerInvariant()
[System.IO.File]::WriteAllText(
    (Join-Path $Dist "$BasePackageName-desktop.zip.sha256"),
    "$DesktopZipHash  $([System.IO.Path]::GetFileName($DesktopZip))`n",
    [System.Text.ASCIIEncoding]::new()
)

# 4. Compile Inno Setup 7 setup.exe installer.
$IconPath = Join-Path $TauriRoot "src-tauri\icons\icon.ico"
$SetupExe = Join-Path $Dist "$BasePackageName-setup.exe"
if (Test-Path -LiteralPath $SetupExe) {
    Remove-Item -LiteralPath $SetupExe -Force
}

& $InnoCompiler `
    "--define=MyAppVersion=$Version" `
    "--define=MyAppArch=$HostTriple" `
    "--define=StageDir=$DesktopStage" `
    "--define=OutputDir=$Dist" `
    "--define=IconFile=$IconPath" `
    $IssScript
if ($LASTEXITCODE -ne 0) {
    throw "ISCC.exe failed with exit code $LASTEXITCODE"
}
if (-not (Test-Path -LiteralPath $SetupExe -PathType Leaf)) {
    throw "Inno Setup did not produce $SetupExe"
}

$SetupHash = (Get-FileHash -Algorithm SHA256 -LiteralPath $SetupExe).Hash.ToLowerInvariant()
[System.IO.File]::WriteAllText(
    (Join-Path $Dist "$BasePackageName-setup.exe.sha256"),
    "$SetupHash  $([System.IO.Path]::GetFileName($SetupExe))`n",
    [System.Text.ASCIIEncoding]::new()
)

# Refresh dist\SHA256SUMS across current version artifacts.
$Assets = @(
    "$BasePackageName.zip",
    "$BasePackageName-desktop.zip",
    "$BasePackageName-setup.exe",
    "$BasePackageName.sbom.cdx.json",
    "$BasePackageName.THIRD-PARTY-NOTICES.txt"
)
$Sums = foreach ($Name in $Assets) {
    $AssetPath = Join-Path $Dist $Name
    if (-not (Test-Path -LiteralPath $AssetPath -PathType Leaf)) {
        throw "Missing dist asset for SHA256SUMS: $AssetPath"
    }
    $Hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $AssetPath).Hash.ToLowerInvariant()
    "$Hash  $Name"
}
[System.IO.File]::WriteAllText(
    (Join-Path $Dist "SHA256SUMS"),
    (($Sums -join "`n") + "`n"),
    [System.Text.ASCIIEncoding]::new()
)

# 5. Silent install & uninstall smoke verification for setup.exe.
if (-not $SkipInstallSmoke) {
    $InstallDir = Join-Path $Root "target\tmp\installer-smoke"
    if (Test-Path -LiteralPath $InstallDir) {
        Remove-Item -LiteralPath $InstallDir -Recurse -Force
    }
    $InstallLog = Join-Path $Root "target\tmp\installer-smoke.log"
    if (Test-Path -LiteralPath $InstallLog) {
        Remove-Item -LiteralPath $InstallLog -Force
    }

    $InstallProc = Start-Process -FilePath $SetupExe -ArgumentList @(
        "/VERYSILENT",
        "/SUPPRESSMSGBOXES",
        "/NORESTART",
        "/SP-",
        "/CURRENTUSER",
        "/DIR=`"$InstallDir`"",
        "/LOG=`"$InstallLog`""
    ) -Wait -PassThru
    if ($InstallProc.ExitCode -ne 0) {
        throw "Silent setup.exe install failed with exit code $($InstallProc.ExitCode)"
    }

    foreach ($Name in $RequiredExes) {
        $InstalledExe = Join-Path $InstallDir $Name
        if (-not (Test-Path -LiteralPath $InstalledExe -PathType Leaf)) {
            throw "Installed file missing after setup.exe: $InstalledExe"
        }
    }

    $InstalledAox = & (Join-Path $InstallDir "aox.exe") --version
    if ($LASTEXITCODE -ne 0 -or $InstalledAox -notmatch [regex]::Escape("aox $Version")) {
        throw "Installed aox.exe --version failed: $InstalledAox"
    }
    $InstalledAcp = & (Join-Path $InstallDir "aox-acp.exe") --version
    if ($LASTEXITCODE -ne 0 -or $InstalledAcp.Trim() -ne "aox-acp $Version") {
        throw "Installed aox-acp.exe --version failed: $InstalledAcp"
    }
    $InstalledSdk = & (Join-Path $InstallDir "aox-sdk.exe") --version
    if ($LASTEXITCODE -ne 0 -or $InstalledSdk.Trim() -ne "aox-sdk $Version") {
        throw "Installed aox-sdk.exe --version failed: $InstalledSdk"
    }

    $Uninstaller = Join-Path $InstallDir "unins000.exe"
    if (-not (Test-Path -LiteralPath $Uninstaller -PathType Leaf)) {
        throw "Missing Inno Setup uninstaller: $Uninstaller"
    }
    $UninstallProc = Start-Process -FilePath $Uninstaller -ArgumentList @(
        "/VERYSILENT",
        "/SUPPRESSMSGBOXES",
        "/NORESTART"
    ) -Wait -PassThru
    if ($UninstallProc.ExitCode -ne 0) {
        throw "Silent uninstall failed with exit code $($UninstallProc.ExitCode)"
    }
    Start-Sleep -Milliseconds 500
    if (Test-Path -LiteralPath (Join-Path $InstallDir "aox-gui-tauri.exe")) {
        throw "Uninstaller did not remove aox-gui-tauri.exe"
    }
    if (Test-Path -LiteralPath $InstallDir) {
        Remove-Item -LiteralPath $InstallDir -Recurse -Force -ErrorAction SilentlyContinue
    }
    Write-Host "Installer silent install + verify + uninstall smoke passed"
}

$SetupInfo = Get-Item -LiteralPath $SetupExe
Write-Host ("Installer:   {0} ({1} bytes)" -f $SetupExe, $SetupInfo.Length)
Write-Host ("Desktop ZIP: {0}" -f $DesktopZip)
Write-Host ("Base ZIP:    {0}" -f (Join-Path $Dist "$BasePackageName.zip"))
Write-Host ("SHA256SUMS:  {0}" -f (Join-Path $Dist "SHA256SUMS"))
