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
# phoenix.native.load reads from the runtime's state.home\native directory, not
# from the Sunbird launcher installation directory (%LOCALAPPDATA%\Sunbird).
# On Windows Phoenix builds this is normally <Discord data/install root>\sunbird.
$Homes = @()
if ($SunbirdHome) {
    if (-not (Test-Path -LiteralPath $SunbirdHome -PathType Container)) {
        throw "The specified Sunbird runtime home does not exist: $SunbirdHome"
    }
    $Homes = @((Resolve-Path -LiteralPath $SunbirdHome).Path)
} else {
    $Local = $env:LOCALAPPDATA
    $Roots = @()
    if (Test-Path -LiteralPath $Local) {
        $Roots += Get-ChildItem -LiteralPath $Local -Directory -ErrorAction SilentlyContinue |
            Where-Object { $_.Name -match '^Discord($|[- ])|^Discord-PhoenixData' } |
            ForEach-Object { $_.FullName }
    }
    $Candidates = foreach ($root in $Roots) {
        Join-Path $root 'phoenix\sunbird'
        Join-Path $root 'sunbird'
    }
    $Homes = @($Candidates | Where-Object { Test-Path -LiteralPath $_ -PathType Container } | Select-Object -Unique)
    if ($Homes.Count -eq 0) {
        throw 'Could not locate the active Phoenix Sunbird runtime home. Re-run with -SunbirdHome set to the folder that contains the plugins and native subfolders (for example, %LOCALAPPDATA%\Discord\phoenix\sunbird). Do NOT use %LOCALAPPDATA%\Sunbird; that is the launcher install folder.'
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
Write-Host "Diagnostic 0.8.1 preserves the original Phoenix WASAPI capture format and low-level Opus create channel arguments. Force 2-channel is requested by the high-level Phoenix encoder wrapper; pseudo-stereo only processes a registered native stereo PCM layout. Opus SET return codes and encoder GET readbacks are included in native status. Phoenix status also reports cumulative Opus payload bytes, encoded sample duration, average local payload bitrate, packet-size distribution, input RMS bands, stereo/mono-like input classifications, short/no-transmit frames and encode errors. The optional diffuse all-pass stereo mode is selected separately; Classic 7 ms delay remains the default. The rate is not network bitrate. No WASAPI Initialize format substitution is attempted." -ForegroundColor Yellow
Write-Host "The DLL was copied to the detected Phoenix runtime home(s). If Phoenix uses a different home, rerun with -SunbirdHome pointing to the folder containing plugins and native." -ForegroundColor Yellow
