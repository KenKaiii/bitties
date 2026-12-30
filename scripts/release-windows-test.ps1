$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/release-windows.ps1" functions
function Must-Reject([scriptblock]$Check) {
    try { & $Check } catch { return }
    throw 'Negative release fixture passed unexpectedly'
}
$env:WIN_CERT_SHA1 = ''
Must-Reject { Assert-Provider }
$env:WIN_CERT_SHA1 = 'A' * 40
$env:WIN_PUBLISHER = 'CN=Fixture'
$env:WIN_ISSUER = 'CN=Fixture CA'
$env:WIN_TIMESTAMP = 'https://timestamp.invalid'
Assert-Provider
$cert = @{Thumbprint=$env:WIN_CERT_SHA1; Subject=$env:WIN_PUBLISHER; Issuer=$env:WIN_ISSUER}
$sig = @{Status='Valid'; SignatureType='Authenticode'; TimeStamperCertificate=$true; SignerCertificate=$cert}
Assert-Signer $sig
foreach ($key in 'Thumbprint','Subject','Issuer') {
    $previous = $cert[$key]
    $cert[$key] = 'wrong'
    Must-Reject { Assert-Signer $sig }
    $cert[$key] = $previous
}
$sig.Status = 'HashMismatch'
Must-Reject { Assert-Signer $sig }
$sig.Status = 'Valid'
$sig.TimeStamperCertificate = $null
Must-Reject { Assert-Signer $sig }
$file = New-TemporaryFile
try {
    Set-Content $file.FullName 'fixture'
    $hash = (Get-FileHash $file.FullName).Hash
    Assert-Hash $file.FullName $hash
    Add-Content $file.FullName 'tampered'
    Must-Reject { Assert-Hash $file.FullName $hash }
} finally { Remove-Item -LiteralPath $file.FullName }
Write-Host 'Windows signer fixtures passed'
