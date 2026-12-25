[CmdletBinding()]
param(
    [string]$SunbirdHome = ''
)
$ErrorActionPreference = 'Stop'

$ProjectRoot = Split-Path -Parent $PSScriptRoot
$NativeManifest = Join-Path $ProjectRoot 'native\Cargo.toml'
$PluginTemplate = Join-Path $ProjectRoot 'plugin\stereo-stage.js'
$Dist = Join-Path $ProjectRoot 'dist'

if ($env:OS -ne 'Windows_NT' -or -not [Environment]::Is64BitOperatingSystem) {
    throw 'StereoStage currently builds only on Windows x64.'
}
if (-not (Get-Command cargo -ErrorAction SilentlyContinue) -or -not (Get-Command rustc -ErrorAction SilentlyContinue)) {
    throw 'Install Rust using https://rustup.rs, open a new PowerShell window, and rerun this script.'
}
if (-not (Test-Path $NativeManifest)) { throw "Missing native crate: $NativeManifest" }
if (-not (Test-Path $PluginTemplate)) { throw "Missing Sunbird plugin: $PluginTemplate" }

$RustInfo = (& rustc -vV 2>&1 | Out-String)
$HostLine = ($RustInfo -split "`r?`n" | Where-Object { $_ -match '^host:' } | Select-Object -First 1)
if (-not $HostLine) { throw 'Could not determine the Rust host target from rustc -vV.' }
$Target = $HostLine -replace '^host:\s*', ''
if ($Target -notmatch '^x86_64-pc-windows-') {
    throw "Rust host target '$Target' is not a Windows x64 target. Install the x86_64-pc-windows-msvc toolchain with rustup." 
}

Write-Host '== Running StereoStage native tests ==' -ForegroundColor Cyan
& cargo test --manifest-path $NativeManifest --target $Target
if ($LASTEXITCODE -ne 0) { throw "Cargo tests failed with exit code $LASTEXITCODE. The release DLL was not rebuilt." }

Write-Host '== Building your original StereoStage native module ==' -ForegroundColor Cyan
Write-Host "Rust target: $Target"
Write-Host "Sunbird home override: $(if ($SunbirdHome) { $SunbirdHome } else { '<auto-detect Phoenix runtime home>' })"
& cargo build --manifest-path $NativeManifest --release --target $Target
if ($LASTEXITCODE -ne 0) { throw "Cargo build failed with exit code $LASTEXITCODE." }

$Dll = Join-Path $ProjectRoot ("native\target\{0}\release\stereo_stage_native.dll" -f $Target)
if (-not (Test-Path $Dll)) { throw "Expected native DLL not found: $Dll" }
$Hash = (Get-FileHash -LiteralPath $Dll -Algorithm SHA256).Hash.ToLowerInvariant()
# phoenix.native.load reads exactly:
#   <state.home>\native\<sha256>.dll
# Its state.home is not %LOCALAPPDATA%\Sunbird (the launcher install folder).
# Official installs use %LOCALAPPDATA%\DiscordPhoenix\sunbird. Channel installs
# use either <channel>\phoenix\sunbird or, on newer builds,
# <channel>-PhoenixData\sunbird. PHOENIX_HOME overrides the computed location.
$Homes = @()
if ($SunbirdHome) {
    if (-not (Test-Path -LiteralPath $SunbirdHome -PathType Container)) {
        throw "The specified Sunbird runtime home does not exist: $SunbirdHome"
    }
    $Homes = @((Resolve-Path -LiteralPath $SunbirdHome).Path)
}
elseif ($env:PHOENIX_HOME) {
    $OverrideHome = [Environment]::ExpandEnvironmentVariables($env:PHOENIX_HOME)
    if (-not (Test-Path -LiteralPath $OverrideHome -PathType Container)) {
        New-Item -ItemType Directory -Force -Path $OverrideHome | Out-Null
    }
    $Homes = @((Resolve-Path -LiteralPath $OverrideHome).Path)
}
else {
    $Local = $env:LOCALAPPDATA
    if (-not $Local -or -not (Test-Path -LiteralPath $Local -PathType Container)) {
        throw 'LOCALAPPDATA is not available. Pass -SunbirdHome with the exact folder containing Sunbird plugins and native subfolders.'
    }

    $Candidates = @()

    # The official Phoenix installer keeps its data in this separate folder.
    $Candidates += Join-Path $Local 'DiscordPhoenix\sunbird'

    # Stable, PTB, Canary and Development channel installs. Newer Phoenix
    # builds may have moved the data folder beside the install root.
    foreach ($Channel in @('Discord', 'DiscordPTB', 'DiscordCanary', 'DiscordDevelopment')) {
        $ChannelRoot = Join-Path $Local $Channel
        $Candidates += Join-Path $ChannelRoot 'phoenix\sunbird'
        $Candidates += Join-Path $Local ("{0}-PhoenixData\sunbird" -f $Channel)
    }

    # Honour the install selected by the launcher, including custom paths.
    $SelectedInstallDirs = @()
    if ($env:SUNBIRD_DISCORD) {
        $SelectedInstallDirs += $env:SUNBIRD_DISCORD
    }
    $SavedSelection = Join-Path $Local 'Sunbird\discord.txt'
    if (Test-Path -LiteralPath $SavedSelection -PathType Leaf) {
        $SavedDir = (Get-Content -LiteralPath $SavedSelection -Raw).Trim()
        if ($SavedDir) { $SelectedInstallDirs += $SavedDir }
    }

    foreach ($SelectedDir in ($SelectedInstallDirs | Select-Object -Unique)) {
        $SelectedDir = [Environment]::ExpandEnvironmentVariables($SelectedDir.Trim('"'))
        if (-not (Test-Path -LiteralPath $SelectedDir -PathType Container)) { continue }

        $ChannelRoot = $null
        if (Test-Path -LiteralPath (Join-Path $SelectedDir 'Update.exe') -PathType Leaf) {
            $ChannelRoot = $SelectedDir
        }
        else {
            $SelectedLeaf = Split-Path -Path $SelectedDir -Leaf
            if ($SelectedLeaf -match '^phoenix-\d+(\.\d+){1,3}
foreach ($RuntimeHome in $Homes) {
    $NativeCache = Join-Path $RuntimeHome 'native'
    New-Item -ItemType Directory -Force -Path $NativeCache | Out-Null
    $CachedDll = Join-Path $NativeCache ("{0}.dll" -f $Hash)
    Copy-Item -LiteralPath $Dll -Destination $CachedDll -Force
    $CopiedHash = (Get-FileHash -LiteralPath $CachedDll -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($CopiedHash -ne $Hash) { throw "Native cache verification failed at $CachedDll" }
    Write-Host "Native DLL cached and verified: $CachedDll" -ForegroundColor Green
}

New-Item -ItemType Directory -Force -Path $Dist | Out-Null
$Plugin = Get-Content -LiteralPath $PluginTemplate -Raw
$Plugin = $Plugin.Replace('__NATIVE_SHA256__', $Hash)
$PluginOutput = Join-Path $Dist 'stereo-stage.js'
$Utf8NoBom = New-Object System.Text.UTF8Encoding -ArgumentList $false
[System.IO.File]::WriteAllText($PluginOutput, $Plugin, $Utf8NoBom)
Set-Content -LiteralPath (Join-Path $Dist 'stereo-stage.sha256') -Value $Hash -Encoding ASCII

Write-Host ''
Write-Host 'Build completed.' -ForegroundColor Green
Write-Host "Sunbird plugin:    $PluginOutput"
Write-Host ''
Write-Host 'Next: fully close Phoenix, then in Settings > Sunbird > Plugins choose Install from file and select dist\stereo-stage.js.' -ForegroundColor Yellow
Write-Host 'Enable StereoStage and accept its native-code permission prompt.' -ForegroundColor Yellow
Write-Host 'This build exports sunbird_native_early. Leave StereoStage enabled and fully restart Phoenix once so it can observe DME and WASAPI initialization during startup.' -ForegroundColor Yellow
Write-Host "StereoStage 0.8.3 defaults to the established four-stage Diffuse all-pass algorithm; Classic 7 ms delay remains available as a fallback. Force 2-channel is requested by Phoenix's high-level encoder wrapper; the low-level Opus constructor preserves its caller's channel count. Pseudo-stereo only processes a verified native stereo PCM layout. The original WASAPI capture format is preserved and no WASAPI Initialize format substitution is attempted. Opus SET return codes, encoder GET readbacks, cache statistics, local payload bitrate, packet-size distribution and input-level telemetry are included in native status. The displayed payload rate is not network bitrate." -ForegroundColor Yellow
Write-Host "The DLL was copied to the detected Phoenix runtime home(s). If Phoenix uses a different home, rerun with -SunbirdHome pointing to the folder containing plugins and native." -ForegroundColor Yellow
) {
                $PossibleRoot = Split-Path -Path $SelectedDir -Parent
                if (Test-Path -LiteralPath (Join-Path $PossibleRoot 'Update.exe') -PathType Leaf) {
                    $ChannelRoot = $PossibleRoot
                }
            }
        }

        if ($ChannelRoot) {
            $Candidates += Join-Path $ChannelRoot 'phoenix\sunbird'
            $ChannelParent = Split-Path -Path $ChannelRoot -Parent
            $ChannelName = Split-Path -Path $ChannelRoot -Leaf
            $MovedData = Join-Path $ChannelParent ("{0}-PhoenixData\sunbird" -f $ChannelName)
            $Candidates += $MovedData
        }
    }

    # Include other Discord channel data folders without assuming their
    # names are limited to the four standard install channels.
    Get-ChildItem -LiteralPath $Local -Directory -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -match '^Discord.*-PhoenixData
foreach ($RuntimeHome in $Homes) {
    $NativeCache = Join-Path $RuntimeHome 'native'
    New-Item -ItemType Directory -Force -Path $NativeCache | Out-Null
    $CachedDll = Join-Path $NativeCache ("{0}.dll" -f $Hash)
    Copy-Item -LiteralPath $Dll -Destination $CachedDll -Force
    $CopiedHash = (Get-FileHash -LiteralPath $CachedDll -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($CopiedHash -ne $Hash) { throw "Native cache verification failed at $CachedDll" }
    Write-Host "Native DLL cached and verified: $CachedDll" -ForegroundColor Green
}

New-Item -ItemType Directory -Force -Path $Dist | Out-Null
$Plugin = Get-Content -LiteralPath $PluginTemplate -Raw
$Plugin = $Plugin.Replace('__NATIVE_SHA256__', $Hash)
$PluginOutput = Join-Path $Dist 'stereo-stage.js'
$Utf8NoBom = New-Object System.Text.UTF8Encoding -ArgumentList $false
[System.IO.File]::WriteAllText($PluginOutput, $Plugin, $Utf8NoBom)
Set-Content -LiteralPath (Join-Path $Dist 'stereo-stage.sha256') -Value $Hash -Encoding ASCII

Write-Host ''
Write-Host 'Build completed.' -ForegroundColor Green
Write-Host "Sunbird plugin:    $PluginOutput"
Write-Host ''
Write-Host 'Next: fully close Phoenix, then in Settings > Sunbird > Plugins choose Install from file and select dist\stereo-stage.js.' -ForegroundColor Yellow
Write-Host 'Enable StereoStage and accept its native-code permission prompt.' -ForegroundColor Yellow
Write-Host 'This build exports sunbird_native_early. Leave StereoStage enabled and fully restart Phoenix once so it can observe DME and WASAPI initialization during startup.' -ForegroundColor Yellow
Write-Host "StereoStage 0.8.3 defaults to the established four-stage Diffuse all-pass algorithm; Classic 7 ms delay remains available as a fallback. Force 2-channel is requested by Phoenix's high-level encoder wrapper; the low-level Opus constructor preserves its caller's channel count. Pseudo-stereo only processes a verified native stereo PCM layout. The original WASAPI capture format is preserved and no WASAPI Initialize format substitution is attempted. Opus SET return codes, encoder GET readbacks, cache statistics, local payload bitrate, packet-size distribution and input-level telemetry are included in native status. The displayed payload rate is not network bitrate." -ForegroundColor Yellow
Write-Host "The DLL was copied to the detected Phoenix runtime home(s). If Phoenix uses a different home, rerun with -SunbirdHome pointing to the folder containing plugins and native." -ForegroundColor Yellow
 } |
        ForEach-Object { $Candidates += Join-Path $_.FullName 'sunbird' }

    $Homes = @(
        $Candidates |
            Where-Object { Test-Path -LiteralPath $_ -PathType Container } |
            ForEach-Object { (Resolve-Path -LiteralPath $_).Path } |
            Select-Object -Unique
    )

    if ($Homes.Count -eq 0) {
        throw 'Could not locate an existing Phoenix Sunbird runtime home. The builder checked %LOCALAPPDATA%\DiscordPhoenix\sunbird, channel Phoenix data folders, and the launcher-selected install. Re-run with -SunbirdHome set to the exact folder containing the plugins and native subfolders. Do not use %LOCALAPPDATA%\Sunbird; that is the launcher installation folder.'
    }
}
foreach ($RuntimeHome in $Homes) {
    $NativeCache = Join-Path $RuntimeHome 'native'
    New-Item -ItemType Directory -Force -Path $NativeCache | Out-Null
    $CachedDll = Join-Path $NativeCache ("{0}.dll" -f $Hash)
    Copy-Item -LiteralPath $Dll -Destination $CachedDll -Force
    $CopiedHash = (Get-FileHash -LiteralPath $CachedDll -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($CopiedHash -ne $Hash) { throw "Native cache verification failed at $CachedDll" }
    Write-Host "Native DLL cached and verified: $CachedDll" -ForegroundColor Green
}

New-Item -ItemType Directory -Force -Path $Dist | Out-Null
$Plugin = Get-Content -LiteralPath $PluginTemplate -Raw
$Plugin = $Plugin.Replace('__NATIVE_SHA256__', $Hash)
$PluginOutput = Join-Path $Dist 'stereo-stage.js'
$Utf8NoBom = New-Object System.Text.UTF8Encoding -ArgumentList $false
[System.IO.File]::WriteAllText($PluginOutput, $Plugin, $Utf8NoBom)
Set-Content -LiteralPath (Join-Path $Dist 'stereo-stage.sha256') -Value $Hash -Encoding ASCII

Write-Host ''
Write-Host 'Build completed.' -ForegroundColor Green
Write-Host "Sunbird plugin:    $PluginOutput"
Write-Host ''
Write-Host 'Next: fully close Phoenix, then in Settings > Sunbird > Plugins choose Install from file and select dist\stereo-stage.js.' -ForegroundColor Yellow
Write-Host 'Enable StereoStage and accept its native-code permission prompt.' -ForegroundColor Yellow
Write-Host 'This build exports sunbird_native_early. Leave StereoStage enabled and fully restart Phoenix once so it can observe DME and WASAPI initialization during startup.' -ForegroundColor Yellow
Write-Host "StereoStage 0.8.3 defaults to the established four-stage Diffuse all-pass algorithm; Classic 7 ms delay remains available as a fallback. Force 2-channel is requested by Phoenix's high-level encoder wrapper; the low-level Opus constructor preserves its caller's channel count. Pseudo-stereo only processes a verified native stereo PCM layout. The original WASAPI capture format is preserved and no WASAPI Initialize format substitution is attempted. Opus SET return codes, encoder GET readbacks, cache statistics, local payload bitrate, packet-size distribution and input-level telemetry are included in native status. The displayed payload rate is not network bitrate." -ForegroundColor Yellow
Write-Host "The DLL was copied to the detected Phoenix runtime home(s). If Phoenix uses a different home, rerun with -SunbirdHome pointing to the folder containing plugins and native." -ForegroundColor Yellow
