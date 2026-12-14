# Build Baa for Windows: the core, then the tray app with the core bundled next to it as baa-core.exe.
# Needs: Rust (MSVC toolchain), the Tauri CLI (cargo install tauri-cli --version "^2"), WebView2 (Windows 11 has it).
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
Push-Location "$root\core"; cargo build --release; Pop-Location
New-Item -ItemType Directory -Force "$PSScriptRoot\src-tauri\binaries" | Out-Null
Copy-Item "$root\core\target\release\baa-core.exe" "$PSScriptRoot\src-tauri\binaries\baa-core-x86_64-pc-windows-msvc.exe" -Force
Push-Location "$PSScriptRoot\src-tauri"; cargo tauri build --config tauri.bundle.conf.json; Pop-Location
Write-Host "Installer: $PSScriptRoot\src-tauri\target\release\bundle\nsis"
