# Builds a release crewcam.exe and zips it with the license files into
# dist\crewcam-<version>-windows-x64.zip.
#
#   powershell -ExecutionPolicy Bypass -File packaging\package.ps1
#
# Needs cargo-about for the third-party notices:
#   cargo install cargo-about --locked --features cli
param(
    # Cargo target directory. Defaults to target\ like a plain cargo build.
    [string]$TargetDir = ""
)
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

$version = (Select-String -Path Cargo.toml -Pattern '^version\s*=\s*"([^"]+)"' |
    Select-Object -First 1).Matches[0].Groups[1].Value
if (-not $version) { throw "workspace version not found in Cargo.toml" }

if ($TargetDir) { $env:CARGO_TARGET_DIR = $TargetDir } else { $TargetDir = "target" }

Write-Host "== crewcam ${version}: release build"
cargo build --release -p crewcam
if ($LASTEXITCODE) { throw "cargo build failed" }

Write-Host "== third-party notices"
cargo about generate --locked -c packaging\about.toml packaging\about.hbs `
    -o packaging\THIRD-PARTY-NOTICES.md
if ($LASTEXITCODE) { throw "cargo about failed" }

$name = "crewcam-$version-windows-x64"
$stage = Join-Path "dist" $name
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force $stage | Out-Null

Copy-Item (Join-Path $TargetDir "release\crewcam.exe") $stage
Copy-Item LICENSE-MIT, LICENSE-APACHE, packaging\THIRD-PARTY-NOTICES.md $stage
# README.txt is UTF-8; add a BOM so Notepad on older Windows reads Korean.
$text = [IO.File]::ReadAllText((Join-Path $root "packaging\README.txt"))
[IO.File]::WriteAllText((Join-Path $root "$stage\README.txt"), $text.Replace("`r`n", "`n").Replace("`n", "`r`n"),
    (New-Object Text.UTF8Encoding $true))

$zip = Join-Path "dist" "$name.zip"
if (Test-Path $zip) { Remove-Item -Force $zip }
Compress-Archive -Path "$stage\*" -DestinationPath $zip

$hash = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLower()
"$hash  $name.zip" | Set-Content -Encoding ascii (Join-Path "dist" "$name.zip.sha256")
Write-Host "== $zip"
Write-Host "   sha256 $hash"
