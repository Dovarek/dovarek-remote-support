[CmdletBinding()]
param(
    [switch]$BridgeOnly,
    [switch]$SkipBridge,
    [switch]$SkipMsi
)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
$tools = Join-Path $repo 'target/windows-tools'
$out = Join-Path $repo 'target/dovarek-windows-x64'
$python = Join-Path $tools 'python/Scripts/python.exe'
$appId = 'Dovarek-Remote-Support'
$name = 'Dovarek Remote Support'
$publisher = 'Dovarek Technologies LLC'

function Invoke-Checked {
    param([string]$Program, [Parameter(ValueFromRemainingArguments)][string[]]$Arguments)
    & $Program @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Program exited with code $LASTEXITCODE" }
}

if ($BridgeOnly -and $SkipBridge) { throw 'Choose either -BridgeOnly or -SkipBridge.' }
& "$PSScriptRoot/setup-dovarek-windows-x64.ps1" -EnvironmentOnly

$lockfile = Join-Path $repo 'flutter/pubspec.lock'
$lockfileBytes = [IO.File]::ReadAllBytes($lockfile)
Push-Location $repo
try {
    $gitRoot = Split-Path (Split-Path (Get-Command git.exe).Source)
    Invoke-Checked "$gitRoot/bin/bash.exe" .github/scripts/validate-dovarek-config.sh
    if (!$SkipBridge) {
        $appFlutter = $env:FLUTTER_ROOT
        $appPath = $env:PATH
        $rustLog = $env:RUST_LOG
        $env:FLUTTER_ROOT = Join-Path $tools 'flutter-3.22.3/flutter'
        $env:PATH = "$env:FLUTTER_ROOT/bin;$appPath"
        $env:RUST_LOG = 'info'
        $pubspec = Join-Path $repo 'flutter/pubspec.yaml'
        $pubspecBytes = [IO.File]::ReadAllBytes($pubspec)
        try {
            Invoke-Checked git apply --check .github/patches/flutter_3.22_bridge_pubspec.lock.diff
            $manifest = [IO.File]::ReadAllText($pubspec)
            if (!$manifest.Contains('extended_text: 14.0.0')) { throw 'The Flutter 3.22 bridge manifest patch no longer applies.' }
            [IO.File]::WriteAllText($pubspec, $manifest.Replace('extended_text: 14.0.0', 'extended_text: 13.0.0'))
            Invoke-Checked git apply .github/patches/flutter_3.22_bridge_pubspec.lock.diff
            Push-Location flutter
            try { Invoke-Checked flutter.bat --no-version-check pub get --enforce-lockfile }
            finally { Pop-Location }
            Invoke-Checked flutter_rust_bridge_codegen.exe --rust-input ./src/flutter_ffi.rs --dart-output ./flutter/lib/generated_bridge.dart --c-output ./flutter/macos/Runner/bridge_generated.h --llvm-path (Split-Path $env:LIBCLANG_PATH)
            Copy-Item flutter/macos/Runner/bridge_generated.h flutter/ios/Runner/bridge_generated.h -Force
        } finally {
            [IO.File]::WriteAllBytes($pubspec, $pubspecBytes)
            [IO.File]::WriteAllBytes($lockfile, $lockfileBytes)
            $env:FLUTTER_ROOT = $appFlutter
            $env:PATH = $appPath
            $env:RUST_LOG = $rustLog
        }
    }
    foreach ($binding in @('src/bridge_generated.rs', 'src/bridge_generated.io.rs',
        'flutter/lib/generated_bridge.dart', 'flutter/lib/generated_bridge.freezed.dart')) {
        if (!(Test-Path -LiteralPath $binding -PathType Leaf)) { throw "Missing generated binding $binding" }
    }
    if ($BridgeOnly) { return }

    Push-Location flutter
    try { Invoke-Checked flutter.bat --no-version-check pub get --enforce-lockfile }
    finally { Pop-Location }
    Invoke-Checked "$env:VCPKG_ROOT/vcpkg.exe" install --triplet x64-windows-static "--x-install-root=$env:VCPKG_ROOT/installed"
    Invoke-Checked $python ./build.py --portable --flutter --skip-portable-pack --hwcodec --vram

    $version = (Select-String -Path flutter/pubspec.yaml -Pattern '^version:\s*(\d+\.\d+\.\d+)').Matches.Groups[1].Value
    if (!$version) { throw 'Unable to read the product version from flutter/pubspec.yaml.' }
    $artifact = "dovarek-remote-support-$version-windows-x64"
    $stage = Join-Path $out ([Guid]::NewGuid().ToString('N'))
    $payload = Join-Path $stage 'payload'
    New-Item -ItemType Directory -Path $payload -Force | Out-Null
    $release = Join-Path $repo 'flutter/build/windows/x64/runner/Release'
    Copy-Item "$release/*" $payload -Recurse
    Copy-Item LICENCE $payload
    foreach ($file in @('rustdesk.exe', 'librustdesk.dll', 'flutter_windows.dll',
        'dylib_virtual_display.dll', 'data/app.so', 'LICENCE')) {
        if (!(Test-Path "$payload/$file" -PathType Leaf)) { throw "Missing payload file $file" }
    }

    Push-Location libs/portable
    try { Invoke-Checked $python ./generate.py --folder $payload --output . --executable "$payload/rustdesk.exe" }
    finally { Pop-Location }
    $portable = Join-Path $out "$artifact-portable.exe"
    Copy-Item target/release/rustdesk-portable-packer.exe $portable -Force
    Get-FileHash -LiteralPath $portable
    if ($SkipMsi) { return }

    Rename-Item "$payload/rustdesk.exe" "$appId.exe"
    # The MSI preprocessor rewrites WiX sources. Work on a fresh copy for each build.
    foreach ($file in (Invoke-Checked git ls-files -- res/msi res/icon.ico)) {
        $destination = Join-Path $stage $file
        New-Item -ItemType Directory -Path (Split-Path $destination) -Force | Out-Null
        Copy-Item -LiteralPath $file -Destination $destination
    }
    Push-Location "$stage/res/msi"
    try {
        Invoke-Checked $python ./preprocess.py --arp --app-name $appId --display-name $name --manufacturer $publisher --dist-dir ../../payload
        Invoke-Checked "$tools/nuget.exe" restore msi.sln -NonInteractive
        Invoke-Checked msbuild.exe msi.sln /p:Configuration=Release /p:Platform=x64 /p:TargetVersion=Windows10
        $msi = Get-ChildItem 'Package/bin/*/Release/en-us/Package.msi' | Select-Object -First 1
        if (!$msi) { throw 'MSBuild did not produce Package.msi.' }
        $installer = Join-Path $out "$artifact.msi"
        Copy-Item -LiteralPath $msi.FullName -Destination $installer -Force
        Get-FileHash -LiteralPath $installer
    } finally {
        Pop-Location
    }
} finally {
    [IO.File]::WriteAllBytes($lockfile, $lockfileBytes)
    Pop-Location
}
