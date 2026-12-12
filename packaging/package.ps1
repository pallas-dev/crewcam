# Builds a release crewcam.exe and packs it with the license files as
#   dist\crewcam-<version>-windows-x64-setup.exe   (installer)
#   dist\crewcam-<version>-windows-x64.zip         (portable)
# each with a .sha256 file.
#
#   powershell -ExecutionPolicy Bypass -File packaging\package.ps1
#
# Needs cargo-about for the third-party notices:
#   cargo install cargo-about --locked --features cli
# and Inno Setup 6 for the installer (skipped with a warning if missing):
#   winget install --id JRSoftware.InnoSetup -e --scope user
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

function Write-Checksum([string]$file) {
    $hash = (Get-FileHash $file -Algorithm SHA256).Hash.ToLower()
    "$hash  $(Split-Path -Leaf $file)" | Set-Content -Encoding ascii "$file.sha256"
    Write-Host "== $file"
    Write-Host "   sha256 $hash"
}
Write-Checksum $zip

# Installer. ISCC from $env:ISCC, PATH, or the usual install folders.
$iscc = @(
    $env:ISCC,
    (Get-Command ISCC.exe -ErrorAction SilentlyContinue).Source,
    "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe",
    "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
    "$env:ProgramFiles\Inno Setup 6\ISCC.exe"
) | Where-Object { $_ -and (Test-Path $_) } | Select-Object -First 1
if (-not $iscc) {
    Write-Warning "Inno Setup 6 not found; skipped the installer."
    return
}
$setup = Join-Path "dist" "$name-setup.exe"
if (Test-Path $setup) { Remove-Item -Force $setup }
& $iscc /Q "/DAppVersion=$version" "/DStage=$(Resolve-Path $stage)" "/O$(Resolve-Path dist)" packaging\crewcam.iss
if ($LASTEXITCODE) { throw "ISCC failed" }
Write-Checksum $setup
