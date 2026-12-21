[CmdletBinding()]
param(
    # Phoenix diagnostic log reported this endpoint for the selected microphone.
    [string]$EndpointGuid = 'f62f5a4b-c60a-44ea-a925-73e9c44c16fa',
    [string]$OutputPath = ''
)

$ErrorActionPreference = 'Stop'

function Write-Result {
    param([string]$Name, [string]$Value)
    Write-Host ('{0,-38} {1}' -f ($Name + ':'), $Value)
}

$EndpointGuid = $EndpointGuid.Trim().Trim('{', '}')
try { $parsedGuid = [Guid]$EndpointGuid } catch { throw "EndpointGuid is not a valid GUID: $EndpointGuid" }
$EndpointGuid = $parsedGuid.ToString('D')

$base = 'Registry::HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Capture'
$endpointKey = Join-Path $base ('{' + $EndpointGuid + '}')
$fxKey = Join-Path $endpointKey 'FxProperties'
$propertiesKey = Join-Path $endpointKey 'Properties'

$lines = New-Object System.Collections.Generic.List[string]
function Add-Line([string]$Line) {
    $lines.Add($Line)
    Write-Host $Line
}

Add-Line 'StereoStage / Equalizer APO capture-endpoint check'
Add-Line ('Timestamp: ' + (Get-Date -Format 'yyyy-MM-dd HH:mm:ss zzz'))
Add-Line ('Endpoint GUID: {' + $EndpointGuid + '}')
Add-Line ''

if (-not (Test-Path -LiteralPath $endpointKey)) {
    Add-Line 'RESULT: Endpoint registry key was not found.'
    Add-Line 'Check that Phoenix is using the microphone reported in its log, or rerun with -EndpointGuid.'
    if ($OutputPath) { $lines | Set-Content -LiteralPath $OutputPath -Encoding UTF8 }
    exit 2
}

$endpointItem = Get-Item -LiteralPath $endpointKey
$deviceState = $endpointItem.GetValue('DeviceState', $null)
$name = $null
if (Test-Path -LiteralPath $propertiesKey) {
    $propertiesItem = Get-Item -LiteralPath $propertiesKey
    $name = $propertiesItem.GetValue('{a45c254e-df1c-4efd-8020-67d146a850e0},14', $null)
}
if (-not $name) { $name = '(friendly name unavailable in registry)' }

Add-Line ('Endpoint name: ' + $name)
Add-Line ('DeviceState: ' + $(if ($null -eq $deviceState) { 'not found' } else { [string]$deviceState }))

$disableFxName = '{1da5d803-d492-4edd-8c23-e0c0ffee7f0e},5'
$enhancementsDisabled = $false
if (Test-Path -LiteralPath $fxKey) {
    $fxItem = Get-Item -LiteralPath $fxKey
    $disableFxValue = $fxItem.GetValue($disableFxName, $null)
    if ($null -ne $disableFxValue) { $enhancementsDisabled = ([int]$disableFxValue -ne 0) }
} else {
    $fxItem = $null
    $disableFxValue = $null
}

Add-Line ('FxProperties present: ' + [string](Test-Path -LiteralPath $fxKey))
Add-Line ('Windows audio enhancements disabled: ' + [string]$enhancementsDisabled)
if ($null -ne $disableFxValue) { Add-Line ('Disable-SysFx registry value: ' + [string]$disableFxValue) }
Add-Line ''
Add-Line 'APO registrations on this capture endpoint:'

$stageNames = @{
    '{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},1'  = 'LFX / pre-mix'
    '{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},2'  = 'GFX / post-mix'
    '{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},5'  = 'SFX / stream effect'
    '{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},6'  = 'MFX / mode effect'
    '{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},7'  = 'EFX / endpoint effect'
    '{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},13' = 'Multi-SFX'
    '{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},14' = 'Multi-MFX'
    '{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},15' = 'Multi-EFX'
}

$eapoFound = $false
$registeredCount = 0
if ($null -ne $fxItem) {
    foreach ($valueName in ($stageNames.Keys | Sort-Object)) {
        $raw = $fxItem.GetValue($valueName, $null)
        if ($null -eq $raw) { continue }
        $registeredCount++
        $rawText = [string]$raw
        $clsid = $null
        $server = $null
        $friendly = $null
        if ($rawText -match '^\s*\{?[0-9a-fA-F-]{36}\}?\s*$') {
            try { $clsid = ([Guid]$rawText.Trim().Trim('{','}')).ToString('B') } catch {}
        }
        if ($clsid) {
            $clsidPath = 'Registry::HKEY_CLASSES_ROOT\CLSID\' + $clsid
            if (Test-Path -LiteralPath $clsidPath) {
                $clsidItem = Get-Item -LiteralPath $clsidPath
                $friendly = $clsidItem.GetValue('', $null)
                $inproc = Join-Path $clsidPath 'InprocServer32'
                if (Test-Path -LiteralPath $inproc) {
                    $inprocItem = Get-Item -LiteralPath $inproc
                    $server = $inprocItem.GetValue('', $null)
                }
            }
        }
        $isEqualizerAPO = (($friendly -and ([string]$friendly -match 'Equalizer\s*APO|EqualizerAPO')) -or
                           ($server -and ([string]$server -match 'EqualizerAPO\.dll')))
        if ($isEqualizerAPO) { $eapoFound = $true }
        $serverText = if ($server) { [string]$server } elseif ($friendly) { '[COM class: ' + [string]$friendly + ']' } else { '[COM class not registered in HKCR]' }
        Add-Line ('  ' + $stageNames[$valueName] + ': ' + $rawText + ' -> ' + $serverText)
        if ($isEqualizerAPO) { Add-Line '    MATCH: Equalizer APO class detected on this endpoint.' }
    }
}
if ($registeredCount -eq 0) { Add-Line '  No standard APO CLSID values were found in FxProperties.' }

Add-Line ''
if ($eapoFound -and -not $enhancementsDisabled) {
    Add-Line 'RESULT: Equalizer APO appears registered on this microphone capture endpoint, and system effects are not disabled in this endpoint registry key.'
} elseif ($eapoFound -and $enhancementsDisabled) {
    Add-Line 'RESULT: Equalizer APO is registered here, but this endpoint has system effects disabled. It may not be applied.'
} else {
    Add-Line 'RESULT: Equalizer APO was not identified in this endpoint FxProperties list.'
    Add-Line 'This does not prove it is absent from another endpoint or installed under a different APO chain.'
}
Add-Line ''
Add-Line 'IMPORTANT: This is a registry/configuration check only. It cannot prove Phoenix is currently using shared-mode audio or that its stream has not requested RAW/bypass-system-processing.'
Add-Line 'Equalizer APO documents that applications bypassing the Windows system-effects path (for example, WASAPI exclusive mode) will bypass Equalizer APO.'
Add-Line 'This script is read-only. It does not alter Equalizer APO, endpoint properties, registry values, drivers, or audio formats.'

if ($OutputPath) {
    $parent = Split-Path -Parent $OutputPath
    if ($parent -and -not (Test-Path -LiteralPath $parent)) { New-Item -ItemType Directory -Force -Path $parent | Out-Null }
    $lines | Set-Content -LiteralPath $OutputPath -Encoding UTF8
    Write-Host ('Report saved: ' + (Resolve-Path -LiteralPath $OutputPath).Path)
}
