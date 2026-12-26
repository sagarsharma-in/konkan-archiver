# Run from the existing project. No release or Git operation is performed.
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path -Parent $PSScriptRoot)
function Invoke-Checked([scriptblock]$Command) {
    & $Command
    if ($LASTEXITCODE -ne 0) { throw "Command failed (exit $LASTEXITCODE): $Command" }
}
Invoke-Checked { npm ci }
Invoke-Checked { node scripts/prepare-release.mjs --resolve }
Invoke-Checked { node --check src/main.js }
Invoke-Checked { cargo test --locked --manifest-path src-tauri/Cargo.toml }
Write-Host 'Windows Rust tests and source checks passed. Review the license report, then run the manual release checklist.'
