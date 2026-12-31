# Bounded, noninteractive archive helpers for the Windows installer package.
# Dot-sourced by package.ps1. Every child process gets stdin closed, captured
# stdout/stderr, progress heartbeats, and a hard timeout with process-tree kill.

function Write-PackageProgress {
    param([Parameter(Mandatory)] [string] $Message)
    $stamp = [DateTime]::UtcNow.ToString('HH:mm:ss')
    Write-Host "package[$stamp]: $Message"
}

function Get-PackageArchiveTimeoutSeconds {
    param([int] $DefaultSeconds = 900)
    $raw = $env:OPENCODE_PACKAGE_ARCHIVE_TIMEOUT_SECONDS
    if ([string]::IsNullOrWhiteSpace($raw)) { return $DefaultSeconds }
    $parsed = 0
    if (-not [int]::TryParse($raw.Trim(), [ref] $parsed) -or $parsed -lt 5 -or $parsed -gt 3600) {
        throw "OPENCODE_PACKAGE_ARCHIVE_TIMEOUT_SECONDS must be an integer from 5 to 3600 (got '$raw')"
    }
    return $parsed
}

function Get-CurrentPwshPath {
    $path = (Get-Process -Id $PID).Path
    if ($path -and (Test-Path -LiteralPath $path -PathType Leaf)) { return $path }
    return 'pwsh'
}

function Invoke-BoundedProcess {
    param(
        [Parameter(Mandatory)] [string] $Label,
        [Parameter(Mandatory)] [string] $FilePath,
        [string[]] $ArgumentList = @(),
        [string] $WorkingDirectory = '',
        [int] $TimeoutSeconds = 900,
        [hashtable] $EnvironmentOverrides = @{}
    )
    $psi = [System.Diagnostics.ProcessStartInfo]::new()
    $psi.FileName = $FilePath
    foreach ($arg in $ArgumentList) { [void] $psi.ArgumentList.Add([string] $arg) }
    if ($WorkingDirectory) { $psi.WorkingDirectory = $WorkingDirectory }
    $psi.UseShellExecute = $false
    $psi.RedirectStandardInput = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.CreateNoWindow = $true
    foreach ($key in $EnvironmentOverrides.Keys) {
        $psi.Environment[[string] $key] = [string] $EnvironmentOverrides[$key]
    }
    $proc = [System.Diagnostics.Process]::new()
    $proc.StartInfo = $psi
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    try {
        [void] $proc.Start()
        # Archive tools must never wait on inherited stdin.
        try { $proc.StandardInput.Close() } catch {}
        $stdoutTask = $proc.StandardOutput.ReadToEndAsync()
        $stderrTask = $proc.StandardError.ReadToEndAsync()
        $nextProgress = 30
        while (-not $proc.WaitForExit(1000)) {
            $elapsed = $sw.Elapsed.TotalSeconds
            if ($elapsed -ge $TimeoutSeconds) {
                try { $proc.Kill($true) } catch { try { $proc.Kill() } catch {} }
                try { [void] $proc.WaitForExit(5000) } catch {}
                $stderrTail = ''
                $stdoutTail = ''
                try { if ($stderrTask.Wait(1000)) { $stderrTail = $stderrTask.GetAwaiter().GetResult() } } catch {}
                try { if ($stdoutTask.Wait(1000)) { $stdoutTail = $stdoutTask.GetAwaiter().GetResult() } } catch {}
                if ($stderrTail.Length -gt 600) { $stderrTail = $stderrTail.Substring($stderrTail.Length - 600) }
                if ($stdoutTail.Length -gt 400) { $stdoutTail = $stdoutTail.Substring($stdoutTail.Length - 400) }
                throw "package step '$Label' timed out after $([math]::Round($elapsed, 1))s (limit ${TimeoutSeconds}s); process tree terminated. stderr='$stderrTail' stdout='$stdoutTail'"
            }
            if ($elapsed -ge $nextProgress) {
                Write-PackageProgress "$Label still running after $([math]::Round($elapsed, 0))s (limit ${TimeoutSeconds}s)"
                $nextProgress += 30
            }
        }
        $proc.WaitForExit()
        $stdout = $stdoutTask.GetAwaiter().GetResult()
        $stderr = $stderrTask.GetAwaiter().GetResult()
        $elapsed = [math]::Round($sw.Elapsed.TotalSeconds, 1)
        if ($proc.ExitCode -ne 0) {
            $stderrTail = if ($stderr.Length -gt 800) { $stderr.Substring($stderr.Length - 800) } else { $stderr }
            $stdoutTail = if ($stdout.Length -gt 400) { $stdout.Substring($stdout.Length - 400) } else { $stdout }
            throw "package step '$Label' exited with code $($proc.ExitCode) after ${elapsed}s. stderr='$stderrTail' stdout='$stdoutTail'"
        }
        return [pscustomobject]@{
            Label = $Label
            ExitCode = $proc.ExitCode
            ElapsedSeconds = $elapsed
            StdOut = $stdout
            StdErr = $stderr
        }
    } finally {
        $proc.Dispose()
    }
}

function New-PackageZip {
    param(
        [Parameter(Mandatory)] [string] $Stage,
        [Parameter(Mandatory)] [string] $ZipPath,
        [int] $TimeoutSeconds = 900
    )
    if (-not (Test-Path -LiteralPath $Stage -PathType Container)) { throw "zip stage missing: $Stage" }
    if (Test-Path -LiteralPath $ZipPath) { throw "zip destination already exists: $ZipPath" }
    $stageFull = (Resolve-Path -LiteralPath $Stage).Path
    $zipFull = [System.IO.Path]::GetFullPath($ZipPath)
    $zipParent = Split-Path -Parent $zipFull
    if ($zipParent -and -not (Test-Path -LiteralPath $zipParent -PathType Container)) { throw "zip output directory missing: $zipParent" }
    $childScript = @'
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
Add-Type -AssemblyName System.IO.Compression.FileSystem
$src = $env:OPENCODE_PACKAGE_ZIP_STAGE
$dst = $env:OPENCODE_PACKAGE_ZIP_OUT
if (-not $src -or -not $dst) { throw 'zip environment missing' }
if ([System.IO.File]::Exists($dst) -or [System.IO.Directory]::Exists($dst)) { throw "zip destination already exists: $dst" }
[System.IO.Compression.ZipFile]::CreateFromDirectory($src, $dst, [System.IO.Compression.CompressionLevel]::Optimal, $false)
if (-not [System.IO.File]::Exists($dst) -or (Get-Item -LiteralPath $dst).Length -le 0) { throw 'zip output missing or empty' }
'@
    $pwsh = Get-CurrentPwshPath
    Write-PackageProgress "zip start: $stageFull -> $zipFull"
    $result = Invoke-BoundedProcess -Label 'zip archive' -FilePath $pwsh -ArgumentList @('-NoProfile', '-NonInteractive', '-Command', $childScript) -TimeoutSeconds $TimeoutSeconds -EnvironmentOverrides @{
        OPENCODE_PACKAGE_ZIP_STAGE = $stageFull
        OPENCODE_PACKAGE_ZIP_OUT = $zipFull
    }
    $bytes = (Get-Item -LiteralPath $zipFull).Length
    Write-PackageProgress "zip done: $bytes bytes in $($result.ElapsedSeconds)s"
}

function New-PackageTarZst {
    param(
        [Parameter(Mandatory)] [string] $Stage,
        [Parameter(Mandatory)] [string] $TarZstPath,
        [int] $TimeoutSeconds = 900
    )
    if (-not (Test-Path -LiteralPath $Stage -PathType Container)) { throw "tar stage missing: $Stage" }
    if (Test-Path -LiteralPath $TarZstPath) { throw "tar destination already exists: $TarZstPath" }
    $stageFull = (Resolve-Path -LiteralPath $Stage).Path
    $tarFull = [System.IO.Path]::GetFullPath($TarZstPath)
    $tarParent = Split-Path -Parent $tarFull
    if ($tarParent -and -not (Test-Path -LiteralPath $tarParent -PathType Container)) { throw "tar output directory missing: $tarParent" }
    $tar = Join-Path $env:SystemRoot 'System32\tar.exe'
    if (-not (Test-Path -LiteralPath $tar -PathType Leaf)) { throw "Windows tar.exe missing: $tar" }
    $entries = @(Get-ChildItem -LiteralPath $stageFull | Sort-Object Name | ForEach-Object Name)
    if ($entries.Count -eq 0) { throw "tar stage contains no entries: $stageFull" }
    try {
        $version = Invoke-BoundedProcess -Label 'tar version' -FilePath $tar -ArgumentList @('--version') -TimeoutSeconds 15
        $firstLine = ($version.StdOut -split "`r?`n")[0]
        if ($firstLine) { Write-PackageProgress "tar version: $firstLine" }
    } catch {
        Write-PackageProgress "tar version check unavailable: $($_.Exception.Message)"
    }
    $arguments = @('--format', 'paxr', '--zstd', '--options', 'zstd:compression-level=19', '-cf', $tarFull, '-C', $stageFull, '--') + $entries
    Write-PackageProgress "tar start: $($entries.Count) entries -> $tarFull"
    $result = Invoke-BoundedProcess -Label 'tar zstd archive' -FilePath $tar -ArgumentList $arguments -TimeoutSeconds $TimeoutSeconds
    $bytes = (Get-Item -LiteralPath $tarFull).Length
    Write-PackageProgress "tar done: $bytes bytes in $($result.ElapsedSeconds)s"
}
