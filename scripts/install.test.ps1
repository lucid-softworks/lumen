# Run after cargo build --locked -p lumen-cli --bin lumen-cli.
param([string]$FixtureArchive)
$ErrorActionPreference = 'Stop'
$cli = (Resolve-Path "$PSScriptRoot\..\target\debug\lumen-cli.exe").Path
$id = [guid]::NewGuid().ToString('N')
$root = Join-Path ([IO.Path]::GetTempPath()) "lumen install $id"
$key = "Software\LumenTest-$id"
$originalPath = $env:Path
$originalInstall = $env:LUMEN_INSTALL
$originalRelease = $env:LUMEN_RELEASE

# Redirect the installer to a disposable user registry key.
$source = Get-Content "$PSScriptRoot\install.ps1" -Raw
$installer = $source.Replace("CreateSubKey('Environment')", "CreateSubKey('$key')")
if ($installer -eq $source) { throw 'Failed to isolate the user PATH' }

function Invoke-WebRequest([switch]$UseBasicParsing, $Uri, $OutFile) {
    $expected = "https://github.com/lucid-softworks/lumen/releases/download/$expectedTag/lumen-cli-x86_64-pc-windows-msvc.zip"
    if ($Uri -ne $expected) { throw "Unexpected URL $Uri" }
    if ($badDownload) {
        [IO.File]::WriteAllText($OutFile, '<html>missing</html>')
    } else {
        [IO.File]::Copy($FixtureArchive, $OutFile)
    }
}

$registry = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey($key)
try {
    if (!$FixtureArchive) {
        $fixture = Join-Path $root 'fixture'
        $null = [IO.Directory]::CreateDirectory("$fixture\openssl\bin")
        $null = [IO.Directory]::CreateDirectory("$fixture\openssl\licenses")
        [IO.File]::Copy($cli, "$fixture\lumen-cli-x86_64-pc-windows-msvc.exe")
        foreach ($name in 'vcruntime140.dll', 'libssl-3-x64.dll', 'libcrypto-3-x64.dll') {
            Set-Content "$fixture\openssl\bin\$name" 'fixture'
        }
        Copy-Item "$env:SystemRoot\System32\vcruntime140.dll" $fixture
        Set-Content "$fixture\openssl\licenses\LICENSE" 'fixture'
        $FixtureArchive = Join-Path $root 'fixture.zip'
        Compress-Archive "$fixture\*" $FixtureArchive -CompressionLevel NoCompression
    }
    $registry.SetValue('Path', '%USERPROFILE%\tools', 'ExpandString')
    $env:LUMEN_INSTALL = $root
    $env:LUMEN_RELEASE = $null
    $badDownload = $false
    $expectedTag = 'nightly'
    $installer | Invoke-Expression
    $expectedTag = 'v1.0.0'
    $env:LUMEN_RELEASE = $expectedTag
    $installer | Invoke-Expression

    $bin = Join-Path $root 'bin'
    if (@($env:Path -split ';' | Where-Object { $_ -eq $bin }).Count -ne 1) { throw 'Invalid process PATH' }
    $stored = $registry.GetValue('Path', $null, 'DoNotExpandEnvironmentNames')
    if ($stored -ne "%USERPROFILE%\tools;$bin") { throw "Invalid user PATH $stored" }

    # Force the last replacement to fail after the libraries have been updated.
    $library = "$bin\openssl\bin\libssl-3-x64.dll"
    $before = [IO.File]::GetLastWriteTimeUtc($library).AddDays(-1)
    [IO.File]::SetLastWriteTimeUtc($library, $before)
    $lock = [IO.File]::OpenRead("$bin\lumen.exe")
    $failed = $false
    try { $installer | Invoke-Expression } catch { $failed = $true } finally { $lock.Dispose() }
    if (!$failed -or [IO.File]::GetLastWriteTimeUtc($library) -ne $before) {
        throw 'Failed to roll back a locked install'
    }

    $badDownload = $true
    $failed = $false
    try { $installer | Invoke-Expression } catch { $failed = $true }
    if (!$failed) { throw 'Accepted an HTML response' }
    if (Get-ChildItem -LiteralPath $bin -Force -Filter '.lumen-*') { throw 'Unexpected staging files' }
    if (!(Test-Path "$bin\openssl\bin\libssl-3-x64.dll")) { throw 'Missing OpenSSL' }
    $result = & "$bin\lumen.exe" -e 'console.log(typeof Lumen.serve)'
    if ($LASTEXITCODE -ne 0 -or $result -ne 'function') { throw 'Runtime smoke test failed' }
} finally {
    $env:Path = $originalPath
    $env:LUMEN_INSTALL = $originalInstall
    $env:LUMEN_RELEASE = $originalRelease
    $registry.Dispose()
    [Microsoft.Win32.Registry]::CurrentUser.DeleteSubKey($key)
    if (Test-Path -LiteralPath $root) { Remove-Item -LiteralPath $root -Recurse -Force }
}
