<#
.SYNOPSIS
Install ethyr from a GitHub release on Windows.

.DESCRIPTION
Downloads the Windows archive of a release, checks it against the release's
SHA-256 manifest, installs ethyr.exe and adds its directory to the user PATH.

  irm https://github.com/pytgaen/ethyr/releases/latest/download/install.ps1 | iex
  & ([scriptblock]::Create((irm .../install.ps1))) -Version v0.2.0 -NoModifyPath

.PARAMETER Version
Release to install, for example v0.2.0. Default: the latest release.

.PARAMETER BinDir
Installation directory. Default: $env:ETHYR_INSTALL_DIR, or
$env:LOCALAPPDATA\Programs\ethyr.

.PARAMETER NoModifyPath
Do not add the installation directory to the user PATH.
#>
param(
    [string]$Version = '',
    [string]$BinDir = '',
    [switch]$NoModifyPath
)

function Install-Ethyr {
    param([string]$Version, [string]$BinDir, [bool]$NoModifyPath)
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'
    # Windows PowerShell 5.1 may not offer TLS 1.2 by default.
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

    $releases = if ($env:ETHYR_INSTALL_BASE_URL) { $env:ETHYR_INSTALL_BASE_URL } else { 'https://github.com/pytgaen/ethyr/releases' }
    $sourceBuild = 'build from source instead: https://github.com/pytgaen/ethyr/blob/main/docs/guides/installation.md#build-from-source'
    # HTTPS only, except plain HTTP to a loopback test server.
    $base = $null
    if (-not [Uri]::TryCreate($releases, [UriKind]::Absolute, [ref]$base) -or -not (
            $base.Scheme -eq 'https' -or ($base.Scheme -eq 'http' -and $base.IsLoopback -and -not $base.UserInfo))) {
        throw 'ETHYR_INSTALL_BASE_URL must use https (http is accepted only for 127.0.0.1 or localhost)'
    }

    $arch = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
    switch ($arch) {
        'AMD64' { $note = $null }
        # Windows 11 on ARM runs x64 executables through emulation.
        'ARM64' { $note = 'no native ARM64 archive; installing the x64 build, which Windows 11 runs through emulation' }
        default { throw "no release archive for Windows $arch; $sourceBuild" }
    }
    $target = 'x86_64-pc-windows-msvc'

    $latest = ''
    if (-not $Version) {
        # The latest release redirects to its tag page.
        $request = [Net.HttpWebRequest]::Create("$releases/latest")
        $request.Method = 'HEAD'
        try {
            $response = $request.GetResponse()
        } catch {
            throw "no published release found at $releases; $sourceBuild"
        }
        $url = $response.ResponseUri.AbsoluteUri
        $response.Close()
        if ($url -match '/tag/(v[^/?#]+)$') {
            $Version = $Matches[1]
        } else {
            throw "no published release found at $releases; $sourceBuild"
        }
        $latest = ' (latest)'
    }
    if (-not $Version.StartsWith('v')) { $Version = "v$Version" }
    if ($Version -notmatch '^v[0-9][A-Za-z0-9.-]*$') {
        throw "invalid version: $Version (expected vX.Y.Z)"
    }

    $archive = "ethyr-$Version-$target.zip"
    $manifest = "ethyr-$Version-sha256sums.txt"
    $temp = Join-Path ([IO.Path]::GetTempPath()) ("ethyr-" + [Guid]::NewGuid())
    New-Item -ItemType Directory -Path $temp | Out-Null
    try {
        Write-Host 'ethyr installer'
        Write-Host "  version    $Version$latest"
        Write-Host "  platform   $target"
        if ($note) { Write-Host "note: $note" }
        try {
            Invoke-WebRequest -UseBasicParsing -Uri "$releases/download/$Version/$manifest" -OutFile (Join-Path $temp $manifest)
        } catch {
            throw "release $Version not found at $releases"
        }
        $expected = $null
        foreach ($line in Get-Content (Join-Path $temp $manifest)) {
            $fields = $line -split '\s+', 2
            if ($fields.Count -eq 2 -and $fields[1].TrimStart('*') -eq $archive) {
                $expected = $fields[0]
                break
            }
        }
        if (-not $expected) { throw "release $Version has no archive for $target" }
        $archivePath = Join-Path $temp $archive
        try {
            Invoke-WebRequest -UseBasicParsing -Uri "$releases/download/$Version/$archive" -OutFile $archivePath
        } catch {
            throw "cannot download $archive"
        }
        if ((Get-FileHash -Algorithm SHA256 $archivePath).Hash -ne $expected) {
            throw "checksum mismatch for $archive; nothing was installed"
        }
        Write-Host "  checksum   verified ($manifest)"

        $extract = Join-Path $temp 'extract'
        Expand-Archive -Path $archivePath -DestinationPath $extract
        $staged = Join-Path $extract 'ethyr.exe'
        if (-not (Test-Path -LiteralPath $staged -PathType Leaf)) {
            throw "cannot extract ethyr.exe from $archive"
        }

        if (-not $BinDir) {
            $BinDir = if ($env:ETHYR_INSTALL_DIR) { $env:ETHYR_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'Programs\ethyr' }
        }
        $BinDir = (New-Item -ItemType Directory -Force -Path $BinDir).FullName
        $destination = Join-Path $BinDir 'ethyr.exe'
        $previous = $null
        if (Test-Path -LiteralPath $destination -PathType Leaf) {
            try { $previous = (& $destination -V 2>$null) -join ' ' } catch { $previous = $null }
        }
        try {
            Copy-Item -LiteralPath $staged -Destination $destination -Force
        } catch {
            throw "cannot write $destination; close running ethyr processes or choose another -BinDir"
        }
        if ($previous) { Write-Host "  replaced   $previous" }
        Write-Host "  installed  $destination"

        $inPath = ($env:Path -split ';') -contains $BinDir
        if (-not $NoModifyPath) {
            # Edit the registry value directly to keep %VARIABLE% references expandable.
            $key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
            try {
                $userPath = [string]$key.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
                $entries = @($userPath -split ';' | Where-Object { $_ })
                if ($entries -notcontains $BinDir) {
                    $key.SetValue('Path', (($entries + $BinDir) -join ';'), [Microsoft.Win32.RegistryValueKind]::ExpandString)
                    Send-EnvironmentChange
                    Write-Host '  PATH       added to your user PATH; open a new terminal'
                }
            } finally {
                $key.Close()
            }
            if (-not $inPath) { $env:Path = "$env:Path;$BinDir" }
        } elseif (-not $inPath) {
            Write-Host "note: $BinDir is not on PATH; add it to your user PATH or omit -NoModifyPath"
        }
        & $destination -V
        if ($LASTEXITCODE -ne 0) { throw 'the installed executable does not run on this machine' }
        Write-Host ''
        Write-Host 'To start:'
        Write-Host '  ethyr          your hosts, their files and their Git'
        Write-Host '  ethyr doctor   checks ssh, git and the other tools it can use'
        Write-Host ''
        Write-Host 'To type `ety` instead of `ethyr`, and complete hosts with Tab, add this line'
        Write-Host 'at the end of your PowerShell profile (notepad $PROFILE):'
        Write-Host '  ethyr setup shell powershell | Out-String | Invoke-Expression'
        if ((Get-ExecutionPolicy -Scope CurrentUser) -eq 'Undefined' -and
            (Get-ExecutionPolicy -Scope LocalMachine) -in 'Undefined', 'Restricted') {
            Write-Host 'Windows PowerShell only reads a profile once scripts are allowed:'
            Write-Host '  Set-ExecutionPolicy -Scope CurrentUser RemoteSigned'
        }
    } finally {
        Remove-Item -LiteralPath $temp -Recurse -Force -ErrorAction SilentlyContinue
    }
}

# Tells running programs, such as Explorer, that the user environment changed.
function Send-EnvironmentChange {
    if (-not ('Ethyr.Environment' -as [type])) {
        Add-Type -Namespace Ethyr -Name Environment -MemberDefinition @'
[DllImport("user32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
public static extern IntPtr SendMessageTimeout(IntPtr hWnd, uint Msg, UIntPtr wParam, string lParam, uint fuFlags, uint uTimeout, out UIntPtr lpdwResult);
'@
    }
    $result = [UIntPtr]::Zero
    # HWND_BROADCAST, WM_SETTINGCHANGE, SMTO_ABORTIFHUNG, 5 seconds.
    [void][Ethyr.Environment]::SendMessageTimeout([IntPtr]0xffff, 0x1a, [UIntPtr]::Zero, 'Environment', 2, 5000, [ref]$result)
}

Install-Ethyr -Version $Version -BinDir $BinDir -NoModifyPath $NoModifyPath.IsPresent
