[CmdletBinding()]
param([switch]$EnvironmentOnly)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
$tools = Join-Path $repo 'target/windows-tools'
$rust = '1.75.0-x86_64-pc-windows-msvc'
$vcpkgCommit = '9e593bb18ea69cc5095e012465dcd675a822ed0d'
$python = Join-Path $env:LOCALAPPDATA 'Programs/Python/Python312/python.exe'
$llvm = Join-Path $tools 'llvm-15.0.6'

function Invoke-Checked {
    param([string]$Program, [Parameter(ValueFromRemainingArguments)][string[]]$Arguments)
    & $Program @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Program exited with code $LASTEXITCODE" }
}

function Get-Download($Url, $File, $Sha256) {
    if (Test-Path -LiteralPath $File) {
        if (!$Sha256 -or (Get-FileHash -LiteralPath $File).Hash -eq $Sha256) { return }
    }
    Invoke-Checked curl.exe -fsSL --retry 3 -o "$File.part" $Url
    if ($Sha256 -and (Get-FileHash -LiteralPath "$File.part").Hash -ne $Sha256) {
        throw "SHA-256 mismatch for $Url"
    }
    Move-Item -LiteralPath "$File.part" -Destination $File -Force
}

function Install-Flutter($Version, $Sha256) {
    $destination = Join-Path $tools "flutter-$Version"
    if (Test-Path "$destination/flutter/bin/cache/dart-sdk/bin/dart.exe") { return }
    $archive = Join-Path $tools "flutter-$Version.zip"
    Get-Download "https://storage.googleapis.com/flutter_infra_release/releases/stable/windows/flutter_windows_$Version-stable.zip" $archive $Sha256
    New-Item -ItemType Directory -Path $destination -Force | Out-Null
    Invoke-Checked tar.exe -xf $archive -C $destination
}

if (![Environment]::Is64BitProcess) { throw 'Run this script from 64-bit PowerShell.' }
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio/Installer/vswhere.exe'
$vs = Invoke-Checked $vswhere -latest -version '[17.0,18.0)' -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if (!$vs) { throw 'Install Visual Studio 2022 with Desktop development with C++ and a Windows SDK.' }
$cmake = Join-Path $vs 'Common7/IDE/CommonExtensions/Microsoft/CMake/CMake/bin'
$devShell = Join-Path $vs 'Common7/Tools/Launch-VsDevShell.ps1'
& $devShell -Arch amd64 -HostArch amd64 -SkipAutomaticLocation
if (!$env:WindowsSdkDir -or !(Get-Command cl.exe -ErrorAction SilentlyContinue)) {
    throw 'Visual Studio did not initialize MSVC and the Windows SDK.'
}
if (!(Test-Path "$cmake/cmake.exe")) { throw 'Install the Visual Studio C++ CMake tools for Windows component.' }

$env:FLUTTER_ROOT = Join-Path $tools 'flutter-3.24.5/flutter'
$env:VCPKG_ROOT = Join-Path $tools 'vcpkg'
$env:VCPKG_DEFAULT_HOST_TRIPLET = 'x64-windows-static'
$env:VCPKG_DEFAULT_TRIPLET = 'x64-windows-static'
$env:RUSTUP_TOOLCHAIN = $rust
$env:LIBCLANG_PATH = Join-Path $llvm 'bin'
$env:PATH = "$env:FLUTTER_ROOT/bin;$tools/bridge/bin;$env:LIBCLANG_PATH;$cmake;$([IO.Path]::GetDirectoryName($python));$env:PATH"

if (!$EnvironmentOnly) {
    New-Item -ItemType Directory -Path $tools -Force | Out-Null
    Invoke-Checked git -C $repo submodule update --init --recursive
    Invoke-Checked rustup toolchain install $rust --profile minimal --component rustfmt
    if (!(Test-Path $python) -or (& $python --version) -ne 'Python 3.12.10') {
        Invoke-Checked winget install --id Python.Python.3.12 -e --version 3.12.10 --scope user --silent --accept-package-agreements --accept-source-agreements
    }
    if (!(Test-Path "$env:LIBCLANG_PATH/libclang.dll")) {
        $installer = Join-Path $tools 'llvm.exe'
        Get-Download 'https://github.com/llvm/llvm-project/releases/download/llvmorg-15.0.6/LLVM-15.0.6-win64.exe' $installer '22e2f2c38be4c44db7a1e9da5e67de2a453c5b4be9cf91e139592a63877ac0a2'
        $process = Start-Process $installer -ArgumentList "/S /D=$llvm" -Wait -PassThru -WindowStyle Hidden
        if ($process.ExitCode -ne 0) { throw "LLVM installer exited with code $($process.ExitCode)" }
    }
    Install-Flutter '3.24.5' 'b8a7485acd3c6fb23a76b7ac09f89e8d93d62fbff7147c6f5f8c5686d949eeac'
    Install-Flutter '3.22.3' 'fd7e3e4f4484a8608866bdb12d82051d34f525f80710e87ecae84f5104fc264d'
    $flutter = Join-Path $env:FLUTTER_ROOT 'bin/flutter.bat'
    Invoke-Checked $flutter --no-version-check precache --windows
    $patch = Join-Path $repo '.github/patches/flutter_3.24.4_dropdown_menu_enableFilter.diff'
    try {
        $ErrorActionPreference = 'Continue'
        & git -C $env:FLUTTER_ROOT apply --reverse --check $patch 2>$null
        $patchApplied = $LASTEXITCODE -eq 0
    } finally {
        $ErrorActionPreference = 'Stop'
    }
    if (!$patchApplied) { Invoke-Checked git -C $env:FLUTTER_ROOT apply $patch }
    $engineArchive = Join-Path $tools 'windows-x64-release.zip'
    Get-Download 'https://github.com/rustdesk/engine/releases/download/main/windows-x64-release.zip' $engineArchive 'ec8cabf36ee4ff24c8d98de25b00e70781eb03876265aee84d0fe554a110036e'
    Invoke-Checked tar.exe -xf $engineArchive -C "$env:FLUTTER_ROOT/bin/cache/artifacts/engine/windows-x64-release"
    if (!(Test-Path "$env:VCPKG_ROOT/.git")) {
        Invoke-Checked git clone --no-checkout https://github.com/microsoft/vcpkg.git $env:VCPKG_ROOT
    }
    if ((Invoke-Checked git -C $env:VCPKG_ROOT rev-parse HEAD) -ne $vcpkgCommit) {
        Invoke-Checked git -C $env:VCPKG_ROOT checkout --detach $vcpkgCommit
    }
    if (!(Test-Path "$env:VCPKG_ROOT/vcpkg.exe")) {
        Invoke-Checked "$env:VCPKG_ROOT/bootstrap-vcpkg.bat" -disableMetrics
    }
    Get-Download 'https://dist.nuget.org/win-x86-commandline/v6.14.0/nuget.exe' (Join-Path $tools 'nuget.exe') '92DBED160DDEE0F64B901E907439E021211B428E57C089ECC12FC38DCC4BD9A5'
    Invoke-Checked $python -m venv "$tools/python"
    Invoke-Checked "$tools/python/Scripts/python.exe" -m pip install 'brotli==1.2.1'
    Invoke-Checked cargo install cargo-expand --version 1.0.95 --locked --root "$tools/bridge"
    Invoke-Checked cargo install flutter_rust_bridge_codegen --version 1.80.1 --features uuid --locked --root "$tools/bridge"
}

foreach ($file in @("$env:FLUTTER_ROOT/bin/flutter.bat", "$env:LIBCLANG_PATH/libclang.dll",
    "$env:VCPKG_ROOT/vcpkg.exe", "$tools/python/Scripts/python.exe", "$tools/nuget.exe",
    "$tools/bridge/bin/flutter_rust_bridge_codegen.exe")) {
    if (!(Test-Path -LiteralPath $file -PathType Leaf)) { throw "Missing $file. Run the setup script without -EnvironmentOnly." }
}
if (!$EnvironmentOnly) {
    Invoke-Checked git -C $repo config --local user.name 'Dovarek Technologies LLC'
    Invoke-Checked git -C $repo config --local user.email 'support@dovarek.com'
}
