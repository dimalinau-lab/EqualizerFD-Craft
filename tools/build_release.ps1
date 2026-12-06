param (
    [string]$Version = "1.3.4"
)
# Build and package Equalizer FD CRAFT
$ErrorActionPreference = "Stop"

function Copy-AiModels {
    param([string]$DestRoot)
    $modelsDest = Join-Path $DestRoot "models"
    New-Item -ItemType Directory -Path $modelsDest -Force | Out-Null
    Copy-Item "models\DeepFilterNet3_ll_onnx.tar.gz" -Destination $modelsDest -Force
}

Write-Host ">>> [1/6] Building release binaries via Cargo..."
cargo build --release -p resona_apo --lib
if ($LASTEXITCODE -ne 0) { throw "Cargo build failed for resona_apo" }
cargo build --release -p equalizer_fd_craft --bin EqualizerFD-Craft
if ($LASTEXITCODE -ne 0) { throw "Cargo build failed for equalizer_fd_craft" }

Write-Host ">>> [2/6] Copying release binaries to root directory..."
$procs = Get-Process -Name "EqualizerFD-Craft" -ErrorAction SilentlyContinue
if ($procs) {
    $procs | Stop-Process -Force -ErrorAction SilentlyContinue
    $procs | Wait-Process -Timeout 5 -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 300
}
Copy-Item "target\release\EqualizerFD-Craft.exe" -Destination "EqualizerFD-Craft.exe" -Force
Copy-Item "target\release\resona_apo.dll" -Destination "ResonaAPO.dll" -Force

Write-Host ">>> [3/6] Compiling Inno Setup installers..."
if (-not (Test-Path "dist")) {
    New-Item -ItemType Directory -Path "dist" | Out-Null
}

& "D:\Inno Setup 6\ISCC.exe" "/DMyAppVersion=$Version" "installer.iss"
if ($LASTEXITCODE -ne 0) { throw "Inno Setup failed for installer.iss (exit code $LASTEXITCODE)" }
& "D:\Inno Setup 6\ISCC.exe" "/DMyAppVersion=$Version" "installer_update.iss"
if ($LASTEXITCODE -ne 0) { throw "Inno Setup failed for installer_update.iss (exit code $LASTEXITCODE)" }

Write-Host ">>> [4/6] Packaging EqualizerFD-Craft-Update.zip..."
$updateZipPath = "dist\EqualizerFD-Craft-Update.zip"
if (Test-Path $updateZipPath) { Remove-Item $updateZipPath -Force }

$stagingUpdate = "target\staging_update"
if (Test-Path $stagingUpdate) { Remove-Item $stagingUpdate -Recurse -Force }
New-Item -ItemType Directory -Path $stagingUpdate -Force | Out-Null
Copy-Item "EqualizerFD-Craft.exe" -Destination $stagingUpdate
Copy-Item "EqualizerFD-Craft.ico" -Destination $stagingUpdate
Copy-Item "ResonaAPO.dll" -Destination $stagingUpdate
Copy-Item "web" -Destination $stagingUpdate -Recurse
Copy-AiModels -DestRoot $stagingUpdate

Compress-Archive -Path "$stagingUpdate\*" -DestinationPath $updateZipPath -CompressionLevel Optimal
Remove-Item $stagingUpdate -Recurse -Force

Write-Host ">>> [5/6] Packaging EqualizerFD-Craft-v$Version-Portable.zip..."
$portableZipPath = "dist\EqualizerFD-Craft-v$Version-Portable.zip"
if (Test-Path $portableZipPath) { Remove-Item $portableZipPath -Force }

$stagingPortable = "target\staging_portable"
if (Test-Path $stagingPortable) { Remove-Item $stagingPortable -Recurse -Force }
New-Item -ItemType Directory -Path $stagingPortable -Force | Out-Null
Copy-Item "config.example.txt" -Destination $stagingPortable
Copy-Item "EqualizerFD-Craft.exe" -Destination $stagingPortable
Copy-Item "EqualizerFD-Craft.ico" -Destination $stagingPortable
Copy-Item "LICENSE" -Destination $stagingPortable
Copy-Item "README.md" -Destination $stagingPortable
Copy-Item "ResonaAPO.dll" -Destination $stagingPortable
Copy-AiModels -DestRoot $stagingPortable
Copy-Item "tools\vbcable" -Destination "$stagingPortable\vbcable" -Recurse
Copy-Item "web" -Destination $stagingPortable -Recurse

Compress-Archive -Path "$stagingPortable\*" -DestinationPath $portableZipPath -CompressionLevel Optimal
Remove-Item $stagingPortable -Recurse -Force

Write-Host "`n>>> [6/6] Build complete! Artifacts in dist/:"
Get-Item "dist\EqualizerFD-Craft-Setup-v$Version.exe", "dist\EqualizerFD-Craft-Update-Installer.exe", "dist\EqualizerFD-Craft-Update.zip", "dist\EqualizerFD-Craft-v$Version-Portable.zip" | Select-Object Name, Length, LastWriteTime | Format-Table
