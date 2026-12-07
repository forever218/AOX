param(
    [ValidateSet("short", "long")]
    [string]$Mode = "short"
)

$ErrorActionPreference = "Stop"
if (-not $env:CARGO_HOME) {
    $env:CARGO_HOME = "E:\AOX\target\tmp\cargo-home"
}

New-Item -ItemType Directory -Force -Path "E:\AOX\target\soak" | Out-Null

Write-Host "== Running fault-injection matrix =="
cargo test --locked -p aox-session-jsonl --test faults
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

cargo test --locked -p aox-api --test fault_matrix
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Write-Host "== Running TUI render soak smoke =="
cargo test --locked -p aox-tui --test soak short_endurance_soak_exercises_session_turns_and_tui_frames_within_budget
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

if ($Mode -eq "short") {
    $env:AOX_SOAK_LONG = "1"
    $env:AOX_SOAK_HEADLESS_SECS = "5"
    $env:AOX_SOAK_TUI_SECS = "5"
    $env:AOX_SOAK_SAMPLE_SECS = "1"
    $ErrorActionPreference = "Continue"
    cargo test --locked -p aox-tui --test soak headless_soak_stays_within_budget -- --ignored --nocapture 2>&1 | Tee-Object -FilePath "E:\AOX\target\soak\headless-short.log"
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    cargo test --locked -p aox-tui --test soak tui_soak_stays_within_budget -- --ignored --nocapture 2>&1 | Tee-Object -FilePath "E:\AOX\target\soak\tui-short.log"
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
} else {
    $env:AOX_SOAK_LONG = "1"
    $env:AOX_SOAK_HEADLESS_SECS = "28800"
    $env:AOX_SOAK_TUI_SECS = "3600"
    $ErrorActionPreference = "Continue"
    cargo test --release --locked -p aox-tui --test soak headless_soak_stays_within_budget -- --ignored --nocapture 2>&1 | Tee-Object -FilePath "E:\AOX\target\soak\headless-8h.log"
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    cargo test --release --locked -p aox-tui --test soak tui_soak_stays_within_budget -- --ignored --nocapture 2>&1 | Tee-Object -FilePath "E:\AOX\target\soak\tui-1h.log"
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

Write-Host "soak.ps1 ($Mode) passed"
