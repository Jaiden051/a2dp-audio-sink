$ErrorActionPreference = "Stop"

$Root = Split-Path -Parent $PSScriptRoot
Push-Location $Root
try {
    Write-Host "1. Generating monochrome icon assets..."
    cargo run -p icon-gen -- assets
    if ($LASTEXITCODE -ne 0) { throw "icon-gen failed" }

    Write-Host "2. Running workspace tests..."
    cargo test --workspace
    if ($LASTEXITCODE -ne 0) { throw "cargo test failed" }

    Write-Host "3. Building release a2dp-audio-sink.exe..."
    cargo build --release -p a2dp-audio-sink
    if ($LASTEXITCODE -ne 0) { throw "a2dp-audio-sink release build failed" }

    $Dist = Join-Path $Root "dist"
    New-Item -ItemType Directory -Force -Path $Dist | Out-Null
    Copy-Item -Force (Join-Path $Root "target\release\a2dp-audio-sink.exe") (Join-Path $Dist "a2dp-audio-sink.exe")

    Write-Host "4. Building Sparse MSIX package (for optional HFP Mic Passthrough)..."
    $MakeAppxItem = Get-ChildItem "C:\Program Files (x86)\Windows Kits\10\bin\*\x64\makeappx.exe" -ErrorAction SilentlyContinue | Sort-Object FullName -Descending | Select-Object -First 1
    $SparseDir = Join-Path $Dist "sparse_stage"
    Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $SparseDir
    New-Item -ItemType Directory -Force -Path (Join-Path $SparseDir "assets") | Out-Null
    Copy-Item -Force (Join-Path $Root "packaging\AppxManifest.xml") (Join-Path $SparseDir "AppxManifest.xml")
    Copy-Item -Force (Join-Path $Root "assets\icon.png") (Join-Path $SparseDir "assets\icon.png")

    $SparseMsix = Join-Path $Dist "a2dp-audio-sink-sparse.msix"
    if ($MakeAppxItem) {
        & $MakeAppxItem.FullName pack /o /nv /d $SparseDir /p $SparseMsix
        if ($LASTEXITCODE -ne 0) { throw "makeappx failed" }
    } else {
        Write-Warning "makeappx.exe not found; writing placeholder sparse.msix"
        Set-Content -Path $SparseMsix -Value "MAKEAPPX_NOT_PRESENT"
    }
    Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $SparseDir

    Write-Host "5. Building standalone installer a2dp-audio-sink-setup.exe..."
    $env:SINK_BUNDLE_DIR = $Dist
    cargo build --release -p a2dp-audio-sink-setup
    if ($LASTEXITCODE -ne 0) { throw "installer release build failed" }
    Remove-Item Env:\SINK_BUNDLE_DIR -ErrorAction SilentlyContinue

    Copy-Item -Force (Join-Path $Root "target\release\a2dp-audio-sink-setup.exe") (Join-Path $Dist "a2dp-audio-sink-setup.exe")

    Write-Host "Release artifacts ready in ${Dist}:"
    Get-ChildItem $Dist | Select-Object Name, Length
}
finally {
    Pop-Location
}
