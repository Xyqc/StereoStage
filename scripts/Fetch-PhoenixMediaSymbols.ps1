[CmdletBinding()]
param(
    [string]$MediaDllPath = '',
    [string]$OutputDirectory = ''
)

$ErrorActionPreference = 'Stop'
$SymbolServer = 'https://storage.googleapis.com/discord-public-symbols'
$PdbName = 'discord_media_core.pdb'
$PdbIndex = 'BBA2C0BCD5D1DF764C4C44205044422E1' # CodeView GUID + age from Phoenix 2.0.101989 DLL
$ExpectedSha256 = '5669DDAD2E87F04F74E26F737AF5564F87681046E0F5C1386509C43DD98E4DA0'

$ProjectRoot = Split-Path -Parent $PSScriptRoot
if ([string]::IsNullOrWhiteSpace($OutputDirectory)) {
    $OutputDirectory = Join-Path $ProjectRoot 'diagnostics\Symbols'
}
New-Item -ItemType Directory -Force -Path $OutputDirectory | Out-Null
$CacheDirectory = Join-Path $OutputDirectory 'SymbolCache'
New-Item -ItemType Directory -Force -Path $CacheDirectory | Out-Null
$ReportPath = Join-Path $OutputDirectory 'PhoenixMediaSymbols-Report.txt'
$LogPath = Join-Path $OutputDirectory 'symchk-output.txt'

if ([string]::IsNullOrWhiteSpace($MediaDllPath)) {
    $Candidates = @(
        (Join-Path $env:LOCALAPPDATA 'Discord\phoenix-2.0.101989\discord_media_core.dll'),
        (Join-Path $env:LOCALAPPDATA 'Discord\phoenix\discord_media_core.dll'),
        (Join-Path $ProjectRoot 'diagnostics\PhoenixMediaBuild\discord_media_core_5669DDAD2E87.dll')
    )
    $MediaDllPath = $Candidates | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
}
if ([string]::IsNullOrWhiteSpace($MediaDllPath) -or -not (Test-Path -LiteralPath $MediaDllPath -PathType Leaf)) {
    throw 'Could not locate discord_media_core.dll. Pass -MediaDllPath with the active Phoenix DLL.'
}
$MediaDllPath = (Resolve-Path -LiteralPath $MediaDllPath).Path
$MediaHash = (Get-FileHash -LiteralPath $MediaDllPath -Algorithm SHA256).Hash.ToUpperInvariant()

$Lines = New-Object System.Collections.Generic.List[string]
$Lines.Add('StereoStage / Phoenix media PDB symbol lookup')
$Lines.Add(('Timestamp: {0}' -f (Get-Date -Format 'yyyy-MM-dd HH:mm:ss zzz')))
$Lines.Add(('Media DLL: {0}' -f $MediaDllPath))
$Lines.Add(('Media DLL SHA-256: {0}' -f $MediaHash))
$Lines.Add(('Expected SHA-256: {0}' -f $ExpectedSha256))
$Lines.Add(('PDB: {0}' -f $PdbName))
$Lines.Add(('PDB GUID+age index: {0}' -f $PdbIndex))
$Lines.Add(('Symbol server: {0}' -f $SymbolServer))
$Lines.Add('')

if ($MediaHash -ne $ExpectedSha256) {
    $Lines.Add('WARNING: This is not the exact Phoenix media DLL observed in the earlier diagnostics. The PDB index below belongs to the known 2.0.101989 build; symbol lookup may correctly fail for a different build.')
}

$PdbUrl = '{0}/{1}/{2}/{1}' -f $SymbolServer, $PdbName, $PdbIndex
$FoundPdb = $null

# Prefer SymChk because it verifies that a downloaded PDB matches the DLL's
# CodeView GUID and age. Search standard Windows SDK Debugging Tools locations.
$SymChk = (Get-Command symchk.exe -ErrorAction SilentlyContinue | Select-Object -First 1).Source
if (-not $SymChk) {
    $SymChkCandidates = @(
        "${env:ProgramFiles(x86)}\Windows Kits\10\Debuggers\x64\symchk.exe",
        "${env:ProgramFiles(x86)}\Windows Kits\10\Debuggers\x86\symchk.exe",
        "$env:ProgramFiles\Windows Kits\10\Debuggers\x64\symchk.exe"
    )
    $SymChk = $SymChkCandidates | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
}

if ($SymChk) {
    Write-Host "Using SymChk: $SymChk" -ForegroundColor Cyan
    $SymbolPath = 'srv*{0}*{1}' -f $CacheDirectory, $SymbolServer

    # Windows PowerShell 5.1 can turn native EXE stderr into terminating
    # NativeCommandError records when ErrorActionPreference=Stop. SymChk writes
    # status/progress to stderr on some builds, so capture both streams through
    # System.Diagnostics.Process instead of invoking it with the call operator.
    # /v belongs before FileNames in SymChk's documented command-line syntax.
    $ProcessInfo = New-Object System.Diagnostics.ProcessStartInfo
    $ProcessInfo.FileName = $SymChk
    $ProcessInfo.Arguments = '/v "{0}" /s "{1}"' -f $MediaDllPath, $SymbolPath
    $ProcessInfo.UseShellExecute = $false
    $ProcessInfo.CreateNoWindow = $true
    $ProcessInfo.RedirectStandardOutput = $true
    $ProcessInfo.RedirectStandardError = $true

    $SymChkProcess = New-Object System.Diagnostics.Process
    $SymChkProcess.StartInfo = $ProcessInfo
    if (-not $SymChkProcess.Start()) {
        throw 'Could not start SymChk.'
    }

    # Drain both pipes asynchronously to avoid a full stdout/stderr pipe
    # blocking the child process.
    $StdOutTask = $SymChkProcess.StandardOutput.ReadToEndAsync()
    $StdErrTask = $SymChkProcess.StandardError.ReadToEndAsync()
    $SymChkProcess.WaitForExit()
    $SymChkStdOut = $StdOutTask.GetAwaiter().GetResult()
    $SymChkStdErr = $StdErrTask.GetAwaiter().GetResult()
    $SymChkExit = $SymChkProcess.ExitCode
    $SymChkProcess.Dispose()

    $SymChkLog = New-Object System.Collections.Generic.List[string]
    $SymChkLog.Add('=== SymChk standard output ===')
    if (-not [string]::IsNullOrWhiteSpace($SymChkStdOut)) {
        $SymChkLog.Add($SymChkStdOut.TrimEnd())
        Write-Host $SymChkStdOut.TrimEnd()
    }
    $SymChkLog.Add('=== SymChk standard error / diagnostic stream ===')
    if (-not [string]::IsNullOrWhiteSpace($SymChkStdErr)) {
        $SymChkLog.Add($SymChkStdErr.TrimEnd())
        Write-Host $SymChkStdErr.TrimEnd() -ForegroundColor DarkYellow
    }
    $SymChkLog | Out-File -LiteralPath $LogPath -Encoding UTF8

    $Lines.Add(('SymChk: {0}' -f $SymChk))
    $Lines.Add(('SymChk exit code: {0}' -f $SymChkExit))
    $Lines.Add(('SymChk symbol path: {0}' -f $SymbolPath))
    if ($SymChkExit -eq 0) {
        $Lines.Add('SymChk process completed with exit code 0. Inspect symchk-output.txt for PASS/FAILED details.')
    } else {
        $Lines.Add(('SymChk returned a non-zero exit code ({0}). Its output was captured; this is a symbol lookup result, not a PowerShell stream failure.' -f $SymChkExit))
    }
    $FoundPdb = Get-ChildItem -LiteralPath $CacheDirectory -Filter $PdbName -File -Recurse -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty FullName
} else {
    $Lines.Add('SymChk was not found. Attempting direct download using the PE CodeView GUID+age path.')
    Write-Host 'SymChk is not installed. Attempting direct PDB download from Discord public symbol server.' -ForegroundColor Yellow
}

# If SymChk is absent or did not populate the cache, try the exact symbol-server
# object path. The GUID+age path is derived from the CodeView record embedded in
# the user's matching discord_media_core.dll.
if (-not $FoundPdb) {
    $DirectPdb = Join-Path $OutputDirectory $PdbName
    try {
        Invoke-WebRequest -Uri $PdbUrl -OutFile $DirectPdb -UseBasicParsing -TimeoutSec 60
        if (Test-Path -LiteralPath $DirectPdb -PathType Leaf) {
            $FoundPdb = $DirectPdb
            $Lines.Add('Direct symbol-server download: completed.')
        }
    } catch {
        $Lines.Add(('Direct symbol-server download failed: {0}' -f $_.Exception.Message))
        Write-Warning ('PDB download failed: {0}' -f $_.Exception.Message)
    }
}

if ($FoundPdb -and (Test-Path -LiteralPath $FoundPdb -PathType Leaf)) {
    $HeaderBytes = New-Object byte[] 32
    $Stream = [System.IO.File]::OpenRead($FoundPdb)
    try { [void]$Stream.Read($HeaderBytes, 0, $HeaderBytes.Length) } finally { $Stream.Dispose() }
    $Header = [System.Text.Encoding]::ASCII.GetString($HeaderBytes)
    if (-not $Header.StartsWith('Microsoft C/C++ MSF 7.00')) {
        $Lines.Add(('Downloaded file does not have the expected MSF PDB header: {0}' -f $FoundPdb))
        throw 'The symbol server response was not a Microsoft PDB. No symbol file has been accepted.'
    }

    $FinalPdb = Join-Path $OutputDirectory $PdbName
    if ([System.IO.Path]::GetFullPath($FoundPdb) -ne [System.IO.Path]::GetFullPath($FinalPdb)) {
        Copy-Item -LiteralPath $FoundPdb -Destination $FinalPdb -Force
    }
    $PdbHash = (Get-FileHash -LiteralPath $FinalPdb -Algorithm SHA256).Hash.ToUpperInvariant()
    $PdbSize = (Get-Item -LiteralPath $FinalPdb).Length
    $Lines.Add(('PDB file: {0}' -f $FinalPdb))
    $Lines.Add(('PDB size: {0}' -f $PdbSize))
    $Lines.Add(('PDB SHA-256: {0}' -f $PdbHash))
    $Lines.Add('PDB header: valid Microsoft C/C++ MSF 7.00 signature.')
    if ($SymChk) {
        $Lines.Add('Matching status: SymChk was run against the exact DLL and symbol server. Review symchk-output.txt; a PASS confirms the PDB matches the DLL.')
    } else {
        $Lines.Add('Matching status: header and GUID+age object path checked; install Windows SDK Debugging Tools and rerun with SymChk for definitive GUID+age verification.')
    }
    Write-Host "PDB collected: $FinalPdb" -ForegroundColor Green
    Write-Host "PDB SHA-256: $PdbHash"
    Write-Host 'Review symchk-output.txt if SymChk was available. A SymChk PASS is the definitive match check.' -ForegroundColor Yellow
} else {
    $Lines.Add('PDB was not retrieved. The symbol may not be published on this server, or the server may be unreachable.')
    $Lines.Add(('Tried URL: {0}' -f $PdbUrl))
    Write-Warning 'No PDB was retrieved. The DLL and existing StereoStage installation were not changed.'
}

$Lines | Out-File -LiteralPath $ReportPath -Encoding UTF8
Write-Host ''
Write-Host "Report: $ReportPath" -ForegroundColor Cyan
Write-Host 'This script does not modify Discord, Phoenix, audio devices, Windows registry, or Equalizer APO.' -ForegroundColor Green

if (-not $FoundPdb) { exit 2 }
