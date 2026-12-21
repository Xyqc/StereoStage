[CmdletBinding()]
param(
    [string]$OutputPath = (Join-Path $PSScriptRoot '..\diagnostics\EqualizerAPO-CaptureEndpoints.txt')
)

$ErrorActionPreference = 'Stop'
$base = 'Registry::HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Capture'
$fxPropSet = '{d04e05a6-594b-4fb6-a80d-01af5eed7d1d}'
$sysFxProp = '{1da5d803-d492-4edd-8c23-e0c0ffee7f0e},5'
$friendlyNameProp = '{a45c254e-df1c-4efd-8020-67d146a850e0},14'
$deviceDescProp = '{a45c254e-df1c-4efd-8020-67d146a850e0},2'

function Get-ApoClassInfo {
    param([string]$RawValue)
    $result = [ordered]@{ Clsid = ''; Friendly = ''; Server = ''; IsEqualizerAPO = $false }
    if ($RawValue -notmatch '^\s*\{?[0-9a-fA-F-]{36}\}?\s*$') { return [pscustomobject]$result }
    try { $clsid = ([Guid]$RawValue.Trim().Trim('{','}')).ToString('B') } catch { return [pscustomobject]$result }
    $result.Clsid = $clsid
    $classPath = 'Registry::HKEY_CLASSES_ROOT\CLSID\' + $clsid
    if (Test-Path -LiteralPath $classPath) {
        $classKey = Get-Item -LiteralPath $classPath
        $result.Friendly = [string]$classKey.GetValue('', '')
        $serverPath = Join-Path $classPath 'InprocServer32'
        if (Test-Path -LiteralPath $serverPath) {
            $serverKey = Get-Item -LiteralPath $serverPath
            $result.Server = [string]$serverKey.GetValue('', '')
        }
    }
    $result.IsEqualizerAPO = (($result.Friendly -match 'Equalizer\s*APO|EqualizerAPO') -or ($result.Server -match 'EqualizerAPO\.dll'))
    return [pscustomobject]$result
}

$report = New-Object System.Collections.Generic.List[string]
function Add-Line([string]$Text) { $report.Add($Text); Write-Host $Text }
Add-Line 'StereoStage / Equalizer APO capture endpoint inventory (read-only)'
Add-Line ('Timestamp: ' + (Get-Date -Format 'yyyy-MM-dd HH:mm:ss zzz'))
Add-Line ('Registry root: ' + $base)
Add-Line ''

if (-not (Test-Path -LiteralPath $base)) { throw "Windows capture endpoint registry root was not found: $base" }
$endpointKeys = @(Get-ChildItem -LiteralPath $base | Sort-Object PSChildName)
if ($endpointKeys.Count -eq 0) { Add-Line 'No capture endpoint registry keys were found.' }
$anyEapo = $false
$endpointIndex = 0

foreach ($endpointKeyItem in $endpointKeys) {
    $endpointIndex++
    $guid = $endpointKeyItem.PSChildName
    $endpointPath = Join-Path $base $guid
    $endpointKey = Get-Item -LiteralPath $endpointPath
    $deviceState = $endpointKey.GetValue('DeviceState', $null)
    $stateLabel = switch ([int]$deviceState) { 1 { 'Active' } 2 { 'Disabled' } 4 { 'NotPresent' } 8 { 'Unplugged' } default { 'Unknown' } }
    $propertiesPath = Join-Path $endpointPath 'Properties'
    $friendly = ''
    $description = ''
    if (Test-Path -LiteralPath $propertiesPath) {
        $propKey = Get-Item -LiteralPath $propertiesPath
        $friendly = [string]$propKey.GetValue($friendlyNameProp, '')
        $description = [string]$propKey.GetValue($deviceDescProp, '')
    }
    if ([string]::IsNullOrWhiteSpace($friendly)) { $friendly = '(friendly name not stored in endpoint Properties)' }

    Add-Line ('[' + $endpointIndex + '] ' + $friendly)
    Add-Line ('    Endpoint GUID: ' + $guid)
    Add-Line ('    Device state: ' + $stateLabel + ' (' + [string]$deviceState + ')')
    if ($description) { Add-Line ('    Device description: ' + $description) }

    $fxPath = Join-Path $endpointPath 'FxProperties'
    if (-not (Test-Path -LiteralPath $fxPath)) {
        Add-Line '    FxProperties: absent'
        Add-Line ''
        continue
    }
    $fxKey = Get-Item -LiteralPath $fxPath
    $disableFx = $fxKey.GetValue($sysFxProp, $null)
    if ($null -eq $disableFx) { $disableText = 'not explicitly disabled (property absent)' }
    elseif ([int]$disableFx -ne 0) { $disableText = 'DISABLED (value=' + [string]$disableFx + ')' }
    else { $disableText = 'enabled (value=0)' }
    Add-Line ('    Windows system effects: ' + $disableText)

    $fxNames = @($fxKey.GetValueNames() | Where-Object { $_ -match '^\{d04e05a6-594b-4fb6-a80d-01af5eed7d1d\},\d+$' } | Sort-Object)
    if ($fxNames.Count -eq 0) {
        Add-Line '    APO CLSID properties: none found'
    } else {
        foreach ($valueName in $fxNames) {
            $raw = [string]$fxKey.GetValue($valueName, '')
            $classInfo = Get-ApoClassInfo -RawValue $raw
            $descriptionText = if ($classInfo.Server) { $classInfo.Server } elseif ($classInfo.Friendly) { '[COM class: ' + $classInfo.Friendly + ']' } else { '[class not resolved]' }
            Add-Line ('    ' + $valueName + ' = ' + $raw + ' -> ' + $descriptionText)
            if ($classInfo.IsEqualizerAPO) {
                $anyEapo = $true
                Add-Line '        *** Equalizer APO detected on this endpoint ***'
            }
        }
    }
    Add-Line ''
}

Add-Line 'SUMMARY'
if ($anyEapo) {
    Add-Line 'Equalizer APO was identified on at least one Windows capture endpoint.'
    Add-Line 'Compare the endpoint GUID above with the microphone selected in Phoenix and Equalizer APO Device Selector.'
} else {
    Add-Line 'Equalizer APO was not identified in the standard FxProperties CLSID chain of any capture endpoint.'
    Add-Line 'This is not proof that Equalizer APO is not installed; check the Equalizer APO Device Selector and selected Capture device.'
}
Add-Line ''
Add-Line 'No registry values, drivers, device settings, audio formats, or Equalizer APO configuration were changed.'

$resolvedOutput = [System.IO.Path]::GetFullPath($OutputPath)
$outputDirectory = Split-Path -Parent $resolvedOutput
if (-not (Test-Path -LiteralPath $outputDirectory)) { New-Item -ItemType Directory -Force -Path $outputDirectory | Out-Null }
$report | Set-Content -LiteralPath $resolvedOutput -Encoding UTF8
Write-Host ''
Write-Host ('Report saved: ' + $resolvedOutput)
