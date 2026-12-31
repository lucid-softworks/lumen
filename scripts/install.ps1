# Install the Windows x64 lumen runtime. Run with:
#   irm https://lumenjs.org/install.ps1 | iex
#   iex "& {$(irm https://lumenjs.org/install.ps1)} -Version 1.2.3"
#
# LUMEN_INSTALL sets the install prefix (default: $HOME\.lumen).
# -Version takes precedence over LUMEN_RELEASE (default: nightly).
[CmdletBinding()]
param(
    [Alias('Version')]
    [string]$LumenVersion
)

& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'

    $architecture = $env:PROCESSOR_ARCHITECTURE
    if ($env:PROCESSOR_ARCHITEW6432) {
        $architecture = $env:PROCESSOR_ARCHITEW6432
    }
    if ($env:OS -ne 'Windows_NT' -or $architecture -ne 'AMD64') {
        throw 'This installer supports Windows x64. Build from source: cargo build --release -p lumen-cli'
    }

    function Add-BinToPath($currentPath, $binDirectory) {
        foreach ($entry in ($currentPath -split ';')) {
            $expanded = [Environment]::ExpandEnvironmentVariables($entry.Trim().Trim('"'))
            if ($expanded.Replace('/', '\').TrimEnd('\') -eq $binDirectory.TrimEnd('\')) {
                return $currentPath
            }
        }

        if ([string]::IsNullOrEmpty($currentPath) -or $currentPath.EndsWith(';')) {
            return "$currentPath$binDirectory"
        }
        return "$currentPath;$binDirectory"
    }

    $release = if ($env:LUMEN_RELEASE) { $env:LUMEN_RELEASE } else { 'nightly' }
    if ($LumenVersion) {
        if ($LumenVersion -eq 'nightly') {
            $release = 'nightly'
        } elseif ($LumenVersion -match '^v?([0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?)$') {
            $release = 'v' + $Matches[1]
        } else {
            throw 'Use -Version with a release such as 1.2.3, v1.2.3, or nightly.'
        }
    }
    $prefix = if ($env:LUMEN_INSTALL) { $env:LUMEN_INSTALL } else { Join-Path $HOME '.lumen' }
    $binDirectory = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath(
        (Join-Path $prefix 'bin')
    )
    if ($binDirectory.Contains(';')) {
        throw 'The install directory cannot contain a semicolon because PATH uses it as a separator.'
    }

    $target = 'x86_64-pc-windows-msvc'
    $tag = [Uri]::EscapeDataString($release)
    $url = "https://github.com/lucid-softworks/lumen/releases/download/$tag/lumen-cli-$target.zip"
    $destination = Join-Path $binDirectory 'lumen.exe'
    $work = Join-Path $binDirectory ('.lumen-' + [Guid]::NewGuid().ToString('N'))
    $archive = Join-Path $work 'runtime.zip'
    $bundle = Join-Path $work 'bundle'

    Write-Host "Installing lumen ($target, $release release)"
    $null = [IO.Directory]::CreateDirectory($work)
    try {
        Write-Host "Downloading $url ..."
        $tls = [Net.ServicePointManager]::SecurityProtocol
        try {
            if ($PSVersionTable.PSVersion.Major -eq 5) {
                [Net.ServicePointManager]::SecurityProtocol = $tls -bor [Net.SecurityProtocolType]::Tls12
            }
            Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $archive
        } catch {
            throw "Could not download $release. Check that this release includes the Windows x64 runtime ZIP. $($_.Exception.Message)"
        } finally {
            if ($PSVersionTable.PSVersion.Major -eq 5) {
                [Net.ServicePointManager]::SecurityProtocol = $tls
            }
        }

        Add-Type -AssemblyName System.IO.Compression.FileSystem
        [IO.Compression.ZipFile]::ExtractToDirectory($archive, $bundle)
        $staged = Join-Path $bundle "lumen-cli-$target.exe"
        $files = @('vcruntime140.dll', 'openssl\bin\libcrypto-3-x64.dll',
                   'openssl\bin\libssl-3-x64.dll', 'openssl\bin\vcruntime140.dll')
        foreach ($name in $files) {
            if (![IO.File]::Exists((Join-Path $bundle $name))) {
                throw "Missing runtime library: $name"
            }
        }
        $version = & $staged --version
        if ($LASTEXITCODE -ne 0 -or $version -notmatch '^lumen [0-9]') {
            throw 'The downloaded runtime failed its version check.'
        }
        if ($release -match '^v[0-9]+\.' -and $version -cne "lumen $($release.Substring(1))") {
            throw "Requested $release but the downloaded runtime reported '$version'."
        }

        # Replace only bundle files. Roll back if a running process locks a DLL or the CLI.
        [IO.File]::Move($staged, (Join-Path $bundle 'lumen.exe'))
        $licenses = Get-ChildItem -LiteralPath "$bundle\openssl\licenses" -File -Recurse
        $files += @($licenses | ForEach-Object { $_.FullName.Substring($bundle.Length + 1) })
        $installed = @()
        try {
            foreach ($name in ($files + 'lumen.exe')) {
                $source = Join-Path $bundle $name
                $path = Join-Path $binDirectory $name
                $backup = Join-Path $work $name
                $null = [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($path))
                if ([IO.File]::Exists($path)) {
                    $null = [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($backup))
                    [IO.File]::Replace($source, $path, $backup)
                } else {
                    [IO.File]::Move($source, $path)
                }
                $installed = @($name) + $installed
            }
        } catch {
            foreach ($name in $installed) {
                $path = Join-Path $binDirectory $name
                $backup = Join-Path $work $name
                if ([IO.File]::Exists($backup)) {
                    [IO.File]::Replace($backup, $path, [NullString]::Value)
                } else {
                    [IO.File]::Delete($path)
                }
            }
            throw
        }
    } finally {
        Remove-Item -LiteralPath $work -Force -Recurse
    }

    $userEnvironment = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
    try {
        $userPath = $userEnvironment.GetValue('Path', $null, 'DoNotExpandEnvironmentNames')
        $updatedPath = Add-BinToPath $userPath $binDirectory
        if ($updatedPath -ne $userPath) {
            # Preserve the registry type and unexpanded entries such as %USERPROFILE%.
            $kind = if ($null -eq $userPath) { 'ExpandString' } else { $userEnvironment.GetValueKind('Path') }
            $userEnvironment.SetValue('Path', $updatedPath, $kind)
        }
    } finally {
        $userEnvironment.Dispose()
    }

    $env:Path = Add-BinToPath $env:Path $binDirectory
    # Tell Explorer to refresh the environment inherited by new terminals.
    if ($updatedPath -ne $userPath) {
        try {
            if (!('Lumen.EnvironmentChange' -as [type])) {
                Add-Type -Namespace Lumen -Name EnvironmentChange -MemberDefinition @'
[System.Runtime.InteropServices.DllImport("user32.dll", CharSet = System.Runtime.InteropServices.CharSet.Unicode)]
public static extern IntPtr SendMessageTimeout(IntPtr window, uint message, UIntPtr param,
    string value, uint flags, uint timeout, IntPtr result);
'@
            }
            $null = [Lumen.EnvironmentChange]::SendMessageTimeout(
                [IntPtr]0xffff, 0x1a, [UIntPtr]::Zero, 'Environment', 2, 1000, [IntPtr]::Zero)
        } catch {
            Write-Warning 'Sign out and back in if new terminals do not see the updated PATH.'
        }
    }
    Write-Host "Installed $version -> $destination"
}
