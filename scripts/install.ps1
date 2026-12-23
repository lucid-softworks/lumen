# Install the Windows x64 lumen runtime. Run with:
#   irm https://lumenjs.org/install.ps1 | iex
#
# LUMEN_INSTALL sets the install prefix (default: $HOME\.lumen).
# LUMEN_RELEASE sets the release tag (default: nightly).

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
    $prefix = if ($env:LUMEN_INSTALL) { $env:LUMEN_INSTALL } else { Join-Path $HOME '.lumen' }
    $binDirectory = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath(
        (Join-Path $prefix 'bin')
    )
    if ($binDirectory.Contains(';')) {
        throw 'The install directory cannot contain a semicolon because PATH uses it as a separator.'
    }

    $target = 'x86_64-pc-windows-msvc'
    $tag = [Uri]::EscapeDataString($release)
    $url = "https://github.com/lucid-softworks/lumen/releases/download/$tag/lumen-cli-$target.exe"
    $destination = Join-Path $binDirectory 'lumen.exe'
    $staged = Join-Path $binDirectory ('.lumen-' + [Guid]::NewGuid().ToString('N') + '.tmp')

    Write-Host "Installing lumen ($target, $release release)"
    $null = [IO.Directory]::CreateDirectory($binDirectory)
    try {
        Write-Host "Downloading $url ..."
        $tls = [Net.ServicePointManager]::SecurityProtocol
        try {
            if ($PSVersionTable.PSVersion.Major -eq 5) {
                [Net.ServicePointManager]::SecurityProtocol = $tls -bor [Net.SecurityProtocolType]::Tls12
            }
            Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $staged
        } finally {
            if ($PSVersionTable.PSVersion.Major -eq 5) {
                [Net.ServicePointManager]::SecurityProtocol = $tls
            }
        }

        $reader = [IO.BinaryReader]::new([IO.File]::OpenRead($staged))
        try {
            # Check the DOS header and the PE signature, machine, and optional header.
            $stream = $reader.BaseStream
            $valid = $false
            if ($stream.Length -ge 64 -and $reader.ReadUInt16() -eq 0x5a4d) {
                $stream.Position = 60
                $offset = $reader.ReadInt32()
                if ($offset -ge 64 -and $offset -le ($stream.Length - 26)) {
                    $stream.Position = $offset
                    if ($reader.ReadUInt32() -eq 0x4550 -and $reader.ReadUInt16() -eq 0x8664) {
                        $stream.Position = $offset + 20
                        $headerSize = $reader.ReadUInt16()
                        $flags = $reader.ReadUInt16()
                        $valid = $headerSize -ge 112 -and
                            ($offset + 24 + $headerSize) -le $stream.Length -and
                            ($flags -band 0x2002) -eq 2 -and $reader.ReadUInt16() -eq 0x20b
                    }
                }
            }
            if (-not $valid) {
                throw 'The downloaded file is not a Windows x64 executable.'
            }
        } finally {
            $reader.Dispose()
        }

        if ([IO.File]::Exists($destination)) {
            [IO.File]::Replace($staged, $destination, [NullString]::Value)
        } else {
            [IO.File]::Move($staged, $destination)
        }
    } finally {
        [IO.File]::Delete($staged)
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
    Write-Host "Installed lumen -> $destination"
}
