# Builds Veloria and publishes it as a GitHub release that installed copies update from.
# Usage: .\release.ps1            (uses the version in Cargo.toml)
#        .\release.ps1 -DryRun    (build and hash only, publish nothing)
param([switch]$DryRun)
$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
$repo = 'real69xaros/veloria'
$version = (Select-String -Path "$root\Cargo.toml" -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
if (-not $env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR = "$env:LOCALAPPDATA\Temp\fw-target" }

Push-Location $root
try {
  # cargo prints its progress on stderr; through cmd, Windows PowerShell does not treat that as an error.
  cmd /c "cargo build --release 2>&1"
  if ($LASTEXITCODE -ne 0) { throw 'build failed' }
} finally { Pop-Location }

$dist = "$root\dist"
New-Item -ItemType Directory -Force $dist | Out-Null
Copy-Item "$env:CARGO_TARGET_DIR\release\veloria.exe" "$dist\VeloriaSetup.exe" -Force
$hash = (Get-FileHash "$dist\VeloriaSetup.exe" -Algorithm SHA256).Hash.ToLower()
Set-Content -Path "$dist\VeloriaSetup.exe.sha256" -Value "$hash  VeloriaSetup.exe" -Encoding ascii -NoNewline
"v$version  $hash"

if ($DryRun) { return }
gh release create "v$version" "$dist\VeloriaSetup.exe" "$dist\VeloriaSetup.exe.sha256" --repo $repo --title "Veloria $version" --notes "Veloria $version"
