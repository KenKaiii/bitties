param([Parameter(Mandatory)][ValidateSet('rehearse','sign','payload','functions')][string]$Mode)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Invoke-Release {
    & python scripts/release.py @args
    if ($LASTEXITCODE -ne 0) { throw 'Windows package check failed' }
}

function Assert-Provider {
    if ($env:WIN_CERT_SHA1 -notmatch '^[A-F0-9]{40}$' -or !$env:WIN_PUBLISHER -or !$env:WIN_ISSUER -or
        $env:WIN_TIMESTAMP -notmatch '^https://[a-z0-9.-]+(/[a-z0-9./_-]*)?$') {
        throw 'Approved certificate, issuer, publisher and timestamp provider required'
    }
}

function Assert-Signer($Signature) {
    if ($Signature.Status -ne 'Valid' -or $Signature.SignatureType -ne 'Authenticode' -or
        !$Signature.TimeStamperCertificate -or !$Signature.SignerCertificate -or
        $Signature.SignerCertificate.Thumbprint -ne $env:WIN_CERT_SHA1 -or
        $Signature.SignerCertificate.Subject -cne $env:WIN_PUBLISHER -or
        $Signature.SignerCertificate.Issuer -cne $env:WIN_ISSUER) {
        throw 'Untrusted, untimestamped or unexpected Windows signature'
    }
}

function Test-SignedFile([string]$Path) {
    & $env:BITTIES_SIGNTOOL verify /pa /all /tw /q $Path
    if ($LASTEXITCODE -ne 0) { throw 'Authenticode chain or timestamp verification failed' }
    Assert-Signer (Get-AuthenticodeSignature -LiteralPath $Path)
}

function Sign-File([string]$Path) {
    & $env:BITTIES_SIGNTOOL sign /q /sha1 $env:WIN_CERT_SHA1 /fd SHA256 /tr $env:WIN_TIMESTAMP /td SHA256 $Path
    if ($LASTEXITCODE -ne 0) { throw 'Signing failed' }
    Test-SignedFile $Path
}

function Assert-Hash($Path, $Expected) {
    if ((Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash -ne $Expected) { throw 'File changed' }
}

function Test-Payload([string]$Root, [bool]$Sign) {
    $uninstall = Join-Path $Root 'Resources/uninstall'
    # The bundled uninstaller is an extensionless PE; use the PE trust provider.
    $tempExe = Join-Path $env:BITTIES_WIN_TEMP 'uninstall.exe'
    Copy-Item -LiteralPath $uninstall -Destination $tempExe -Force
    $files = @(Get-ChildItem -LiteralPath (Join-Path $Root 'bin') -File -Force | Where-Object { $_.Extension -in '.exe','.dll' })
    foreach ($file in (@($files.FullName) + @($tempExe))) {
        if ($Sign) { Sign-File $file } else { Test-SignedFile $file }
    }
    if ($Sign) { Copy-Item -LiteralPath $tempExe -Destination $uninstall -Force }
    Assert-Hash $uninstall (Get-FileHash $tempExe).Hash
}

if ($Mode -eq 'functions') { return }
if (!$IsWindows -or [Runtime.InteropServices.RuntimeInformation]::OSArchitecture -ne 'X64') { throw 'Native Windows x64 required' }
if ($Mode -eq 'payload') {
    $root = Join-Path $env:ELECTROBUN_BUILD_DIR 'bitties'
    if ($env:ELECTROBUN_BUILD_ENV -ne 'stable' -or $env:ELECTROBUN_OS -ne 'win' -or
        $env:ELECTROBUN_ARCH -ne 'x64' -or (Test-Path "$root/Resources/version.json") -or
        !(Test-Path "$root/bin/main.exe" -PathType Leaf)) { throw 'Wrong postBuild phase' }
    if ($env:BITTIES_RELEASE_MODE -eq 'win-sign') {
        Assert-Provider
        Test-Payload $root $true
    } elseif ($env:BITTIES_RELEASE_MODE -ne 'win-rehearse') { throw 'Unexpected build mode' }
    Invoke-Release win-snapshot $root $env:BITTIES_WIN_TEMP
    return
}
if ((Test-Path build) -or (Test-Path artifacts)) { throw 'Need a clean workspace' }
$work = (New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid()))).FullName
$env:BITTIES_WIN_TEMP = $work
$env:BITTIES_RELEASE_MODE = "win-$Mode"
$imported = @()
try {
    if ($Mode -eq 'sign') {
        Assert-Provider
        if ($env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or $env:GITHUB_REF -ne 'refs/heads/main' -or
            !$env:WIN_PFX_BASE64 -or !$env:WIN_PFX_PASSWORD) { throw 'Missing approved Windows signing credentials' }
        $kit = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits/10/bin'
        $env:BITTIES_SIGNTOOL = (Get-ChildItem "$kit/*/x64/signtool.exe" -File | Sort-Object FullName -Descending | Select-Object -First 1).FullName
        $pfx = Join-Path $work 'provider.pfx'
        [IO.File]::WriteAllBytes($pfx, [Convert]::FromBase64String($env:WIN_PFX_BASE64))
        $password = ConvertTo-SecureString $env:WIN_PFX_PASSWORD -AsPlainText -Force
        Remove-Item Env:WIN_PFX_BASE64,Env:WIN_PFX_PASSWORD
        $target = "Cert:\CurrentUser\My\$env:WIN_CERT_SHA1"
        if (Test-Path $target) { throw 'Need a fresh certificate store' }
        $prior = @(Get-ChildItem Cert:\CurrentUser\My | ForEach-Object Thumbprint)
        $imported = @(Import-PfxCertificate -FilePath $pfx -Password $password -CertStoreLocation Cert:\CurrentUser\My)
        $leaf = @($imported | Where-Object HasPrivateKey)
        Remove-Item -LiteralPath $pfx
        if ($leaf.Count -ne 1) { throw 'Expected one signing key' }
        if ($leaf[0].Thumbprint -ne $env:WIN_CERT_SHA1 -or $leaf[0].Subject -cne $env:WIN_PUBLISHER -or
            $leaf[0].Issuer -cne $env:WIN_ISSUER -or !$leaf[0].Verify()) { throw 'Unapproved publisher' }
    }
    & hutch run build
    if ($LASTEXITCODE -ne 0) { throw 'Build failed' }
    Invoke-Release inventory win-x64
    $source = 'artifacts/win-x64-bitties-Setup.zip'
    $folder = Join-Path $work 'original'
    Invoke-Release win-inspect $source $folder $work
    if ($Mode -eq 'sign') {
        Test-Payload "$folder/decoded/bitties" $false
        Sign-File "$folder/bitties-Setup.exe"
        $signedHash = (Get-FileHash "$folder/bitties-Setup.exe").Hash
        $final = 'dist/windows-x64.zip'
        New-Item -ItemType Directory -Path dist | Out-Null
        Invoke-Release win-repack $folder $final
        $check = Join-Path $work 'final'
        Invoke-Release win-inspect $final $check $work
        Assert-Hash "$check/bitties-Setup.exe" $signedHash
        Test-SignedFile "$check/bitties-Setup.exe"
        Test-Payload "$check/decoded/bitties" $false
        $verified = (Get-FileHash -Algorithm SHA256 $final).Hash
        Add-Content -LiteralPath $env:GITHUB_OUTPUT -Value "sha256=$verified"
        Write-Host "Windows setup ZIP SHA-256: $verified"
    } else {
        Get-FileHash -Algorithm SHA256 $source
    }
} finally {
    try {
        foreach ($cert in $imported) {
            if ($cert.Thumbprint -notin $prior) {
                Remove-Item -LiteralPath $cert.PSPath -DeleteKey:($cert.HasPrivateKey)
            }
        }
    } finally { Remove-Item -LiteralPath $work -Recurse -Force }
}
