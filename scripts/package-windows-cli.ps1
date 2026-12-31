$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true

$asset = 'lumen-cli-x86_64-pc-windows-msvc'
$executable = (Resolve-Path "$asset.exe").Path
$archive = Join-Path $PWD "$asset.zip"
$work = (New-Item -ItemType Directory (Join-Path ([IO.Path]::GetTempPath()) "lumen-package-$([guid]::NewGuid())")).FullName
Push-Location $work
try {
    # Match the pinned Windows runtime CI package.
    $package = 'openssl-3.5.10-hcddeb53_0'
    $sha256 = '9573f874b2873e225e42fff83afa3c37dadab6d4cdf7b511385dbcaef3248d61'
    Invoke-WebRequest "https://conda.anaconda.org/conda-forge/win-64/$package.conda" -OutFile openssl.zip
    if ((Get-FileHash openssl.zip -Algorithm SHA256).Hash -ne $sha256) {
        throw 'OpenSSL package checksum mismatch'
    }
    Expand-Archive openssl.zip -DestinationPath package
    7z x "package/pkg-$package.tar.zst"
    7z x "package/info-$package.tar.zst"
    tar -xf "pkg-$package.tar" Library/bin
    tar -xf "info-$package.tar" info/licenses

    $null = New-Item -ItemType Directory bundle/openssl/bin
    Copy-Item $executable bundle
    foreach ($file in 'libssl-3-x64.dll', 'libcrypto-3-x64.dll') {
        Copy-Item "Library/bin/$file" bundle/openssl/bin
    }
    Copy-Item info/licenses bundle/openssl -Recurse

    # OpenSSL imports the MSVC runtime even on machines without the redistributable installed.
    $vswhere = "${env:ProgramFiles(x86)}/Microsoft Visual Studio/Installer/vswhere.exe"
    $crt = & $vswhere -latest -products '*' -find 'VC\Redist\MSVC\*\x64\Microsoft.VC*.CRT\vcruntime140.dll' |
        Select-Object -First 1
    if (!$crt) {
        throw 'The Visual Studio x64 C runtime redistributable was not found'
    }
    Copy-Item $crt bundle/openssl/bin
    Copy-Item $crt bundle
    Compress-Archive -Path bundle/* -DestinationPath $archive -Force
    Expand-Archive $archive -DestinationPath extracted

    # Generate a temporary certificate outside the bundle and exercise TLS from the extracted CLI.
    Set-Content openssl.cnf "[req]`ndistinguished_name = dn`n[dn]"
    Copy-Item $crt Library/bin
    & ./Library/bin/openssl.exe req -config openssl.cnf -x509 -newkey rsa:2048 -sha256 -days 1 -nodes -keyout key.pem -out cert.pem -subj /CN=localhost
    Remove-Item Env:OPENSSL_DIR,Env:OPENSSL_CONF -ErrorAction SilentlyContinue
    @"
const fs = require("node:fs"), tls = require("node:tls");
const timeout = setTimeout(() => {
    console.error("Windows TLS smoke test timed out");
    process.exit(1);
}, 15000);
const cert = fs.readFileSync("cert.pem");
const server = tls.createServer({ cert, key: fs.readFileSync("key.pem") }, socket => {
    socket.end("lumen TLS OK");
});
server.listen(0, "127.0.0.1", () => {
    // The certificate was generated for this loopback-only smoke test.
    const client = tls.connect({
        host: "127.0.0.1", port: server.address().port, servername: "localhost", rejectUnauthorized: false,
    });
    client.on("data", data => console.log(data.toString()));
    client.on("end", () => { clearTimeout(timeout); server.close(); });
});
"@ | Set-Content smoke.js
    $result = & "./extracted/$asset.exe" smoke.js
    if (($result -join [Environment]::NewLine) -cne 'lumen TLS OK') {
        throw "Unexpected Windows runtime smoke test output: $result"
    }
    Write-Output $result
} finally {
    Pop-Location
    Remove-Item -LiteralPath $work -Recurse -Force
}
