# Run after cargo build --locked -p lumen-cli --bin lumen-cli.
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
    $expected = "https://github.com/lucid-softworks/lumen/releases/download/$expectedTag/lumen-cli-x86_64-pc-windows-msvc.exe"
    if ($Uri -ne $expected) { throw "Unexpected URL $Uri" }
    if ($badDownload) {
        [IO.File]::WriteAllText($OutFile, '<html>missing</html>')
    } else {
        [IO.File]::Copy($cli, $OutFile)
    }
}

$registry = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey($key)
try {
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

    $badDownload = $true
    try {
        $installer | Invoke-Expression
        throw 'Accepted an HTML response'
    } catch {
        if ($_.Exception.Message -notmatch 'Expected a Windows executable') { throw }
    }
    if (@(Get-ChildItem -LiteralPath $bin -Force).Count -ne 1) { throw 'Unexpected staging files' }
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
