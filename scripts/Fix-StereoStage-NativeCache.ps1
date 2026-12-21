[CmdletBinding()]
param(
    [string]$SunbirdHome = '',
    [string]$ProjectRoot = (Split-Path -Parent $PSScriptRoot)
)
$ErrorActionPreference = 'Stop'

function Get-CandidateHomes {
    param([string]$LocalAppData)
    $roots = @()
    if (Test-Path -LiteralPath $LocalAppData) {
        $roots = @(Get-ChildItem -LiteralPath $LocalAppData -Directory -ErrorAction SilentlyContinue |
            Where-Object { $_.Name -match '^Discord($|[- ])|^Discord-PhoenixData' } |
            ForEach-Object { $_.FullName })
    }
    $candidates = foreach ($root in $roots) {
        Join-Path $root 'phoenix\sunbird'
        Join-Path $root 'sunbird'
    }
    @($candidates | Where-Object { Test-Path -LiteralPath $_ -PathType Container } | Select-Object -Unique)
}

$distPlugin = Join-Path $ProjectRoot 'dist\stereo-stage.js'
$sourcePlugin = Join-Path $ProjectRoot 'plugin\stereo-stage.js'
$hash = $null
if (Test-Path -LiteralPath $distPlugin) {
    $text = Get-Content -LiteralPath $distPlugin -Raw
    $m = [regex]::Match($text, 'STEREOSTAGE_NATIVE_SHA256\s*=\s*["'']([0-9a-fA-F]{64})["'']')
    if ($m.Success) { $hash = $m.Groups[1].Value.ToLowerInvariant() }
}

$homes = @()
if ($SunbirdHome) {
    if (-not (Test-Path -LiteralPath $SunbirdHome -PathType Container)) {
        throw "SunbirdHome does not exist: $SunbirdHome"
    }
    $homes = @((Resolve-Path -LiteralPath $SunbirdHome).Path)
} else {
    $homes = @(Get-CandidateHomes -LocalAppData $env:LOCALAPPDATA)
}

# If dist is absent, discover the installed plugin copy in Phoenix's candidate homes.
if (-not $hash) {
    foreach ($RuntimeHome in $homes) {
        $plugins = Join-Path $RuntimeHome 'plugins'
        if (Test-Path -LiteralPath $plugins) {
            foreach ($file in (Get-ChildItem -LiteralPath $plugins -Filter '*.js' -File -Recurse -ErrorAction SilentlyContinue)) {
                $text = Get-Content -LiteralPath $file.FullName -Raw -ErrorAction SilentlyContinue
                $m = [regex]::Match($text, 'STEREOSTAGE_NATIVE_SHA256\s*=\s*["'']([0-9a-fA-F]{64})["'']')
                if ($m.Success -and $text.Contains('stereostage.invalid/stereo_stage_native.dll')) {
                    $hash = $m.Groups[1].Value.ToLowerInvariant()
                    break
                }
            }
        }
        if ($hash) { break }
    }
}
if (-not $hash) {
    throw 'Could not find the generated StereoStage SHA-256. Build the project first so dist\stereo-stage.js exists, or ensure the installed plugin copy is in a discovered Phoenix home.'
}

# Locate the exact matching DLL. A same-named file with a different hash is rejected.
$dllCandidates = @()
$targetDir = Join-Path $ProjectRoot 'native\target'
if (Test-Path -LiteralPath $targetDir) {
    $dllCandidates += Get-ChildItem -LiteralPath $targetDir -Filter 'stereo_stage_native.dll' -File -Recurse -ErrorAction SilentlyContinue |
        ForEach-Object { $_.FullName }
}
$oldCache = Join-Path $env:LOCALAPPDATA ("Sunbird\native\{0}.dll" -f $hash)
if (Test-Path -LiteralPath $oldCache) { $dllCandidates += $oldCache }
$sourceDll = $null
foreach ($candidate in ($dllCandidates | Select-Object -Unique)) {
    $candidateHash = (Get-FileHash -LiteralPath $candidate -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($candidateHash -eq $hash) { $sourceDll = $candidate; break }
}
if (-not $sourceDll) {
    throw "Could not find a DLL whose SHA-256 matches the plugin ($hash). Build it first with .\scripts\Build-StereoStage.ps1."
}

if ($homes.Count -eq 0) {
    throw 'No Phoenix runtime home was found. Pass -SunbirdHome with the folder containing the plugins and native folders. Do not pass %LOCALAPPDATA%\Sunbird; that is the launcher installation folder.'
}

$copied = 0
foreach ($RuntimeHome in $homes) {
    $pluginDir = Join-Path $RuntimeHome 'plugins'
    # When the installed copy is identifiable, only seed homes that contain it.
    $containsStereoStage = $false
    if (Test-Path -LiteralPath $pluginDir) {
        foreach ($file in (Get-ChildItem -LiteralPath $pluginDir -Filter '*.js' -File -Recurse -ErrorAction SilentlyContinue)) {
            $candidateText = Get-Content -LiteralPath $file.FullName -Raw -ErrorAction SilentlyContinue
            if ($candidateText -match [regex]::Escape($hash) -and $candidateText.Contains('stereostage.invalid/stereo_stage_native.dll')) {
                $containsStereoStage = $true
                break
            }
        }
    }
    if (-not $containsStereoStage -and -not $SunbirdHome) { continue }

    $nativeDir = Join-Path $RuntimeHome 'native'
    New-Item -ItemType Directory -Force -Path $nativeDir | Out-Null
    $destination = Join-Path $nativeDir ("{0}.dll" -f $hash)
    Copy-Item -LiteralPath $sourceDll -Destination $destination -Force
    $actual = (Get-FileHash -LiteralPath $destination -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actual -ne $hash) { throw "SHA-256 verification failed after copying to $destination" }
    Write-Host "Verified native library cache: $destination" -ForegroundColor Green
    $copied++
}
if ($copied -eq 0) {
    throw 'Found the DLL but no installed StereoStage plugin copy in the detected homes. Re-run with -SunbirdHome set to the active runtime home, or send the output of: Get-ChildItem "$env:LOCALAPPDATA" -Directory | Where-Object Name -match "Discord|Sunbird" | Select-Object -ExpandProperty FullName'
}
Write-Host ''
Write-Host 'StereoStage native cache is now seeded with the exact DLL hash.' -ForegroundColor Green
Write-Host 'In Phoenix: disable StereoStage, then enable it again. The next load should use the local hash-verified DLL and should not contact stereostage.invalid.' -ForegroundColor Yellow
