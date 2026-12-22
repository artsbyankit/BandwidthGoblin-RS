# Builds target\BandwidthGoblin-<version>-windows-<arch>.zip: the app and its icon.
# It is not signed: Windows SmartScreen will warn about it on other computers.
# Run it from anywhere: powershell -ExecutionPolicy Bypass -File scripts\bundle-windows.ps1
$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..")
# The C library goes inside the exe, so it runs without the Visual C++ package installed.
$env:RUSTFLAGS = "$env:RUSTFLAGS -C target-feature=+crt-static".Trim()
# aws-lc's assembly comes ready made, so NASM isn't needed.
$env:AWS_LC_SYS_PREBUILT_NASM = "1"
cargo build --release -p bandwidthgoblin
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.*)"' | Select-Object -First 1).Matches[0].Groups[1].Value
$arch = if ($env:PROCESSOR_ARCHITECTURE -eq "ARM64") { "arm64" } else { "x64" }
# Cargo may be set up to build somewhere other than target\.
$built = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { "target" }
$folder = "target\BandwidthGoblin"
$zip = "target\BandwidthGoblin-$version-windows-$arch.zip"
if (Test-Path $folder) { Remove-Item -Recurse -Force $folder }
if (Test-Path $zip) { Remove-Item -Force $zip }
New-Item -ItemType Directory -Force $folder | Out-Null
Copy-Item (Join-Path $built "release\bandwidthgoblin.exe") "$folder\BandwidthGoblin.exe"
Copy-Item "assets\icon\icon.ico" "$folder\BandwidthGoblin.ico"
Copy-Item "LICENSE" "$folder\LICENSE.txt"
Copy-Item "THIRD-PARTY-LICENSES.txt" "$folder\THIRD-PARTY-LICENSES.txt"
Copy-Item "crates\bg-desktop\fonts\Inter-OFL.txt" "$folder\Inter-OFL.txt"
Compress-Archive -Path $folder -DestinationPath $zip
Write-Host "Built $zip"
