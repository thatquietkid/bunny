<#
.SYNOPSIS
    Signs Island's Windows binaries with a self-signed code-signing certificate.

.DESCRIPTION
    Creates (once) a self-signed code-signing certificate in the current user's
    certificate store, then signs every executable passed in. Tester machines
    must trust the certificate before Windows SmartScreen will trust the
    installer; see docs/tester-install.md.

.PARAMETER Path
    Files to sign. Defaults to the Island exe and the NSIS installer if they
    exist under src-tauri/target/release.

.PARAMETER CertificateName
    Subject common name for the generated certificate.

.PARAMETER PfxPath
    Optional path to export a password-protected PFX for other build machines.

.EXAMPLE
    pwsh ./scripts/sign-windows.ps1
    pwsh ./scripts/sign-windows.ps1 -Path src-tauri/target/release/bundle/nsis/Island_0.1.0_x64-setup.exe
#>
[CmdletBinding()]
param(
    [string[]]$Path,
    [string]$CertificateName = "Island Tester Build",
    [string]$PfxPath,
    [SecureString]$PfxPassword,
    [string]$CertificateOutPath,
    [switch]$TrustCertificate
)

$ErrorActionPreference = "Stop"

function Find-SignTool {
    $command = Get-Command signtool.exe -ErrorAction SilentlyContinue
    if ($command) {
        return $command.Source
    }

    $kitsRoot = "${env:ProgramFiles(x86)}\Windows Kits\10\bin"
    if (Test-Path $kitsRoot) {
        $candidate = Get-ChildItem $kitsRoot -Directory |
            Sort-Object Name -Descending |
            ForEach-Object { Join-Path $_.FullName "x64\signtool.exe" } |
            Where-Object { Test-Path $_ } |
            Select-Object -First 1
        if ($candidate) {
            return $candidate
        }
    }

    throw "signtool.exe was not found. Install the Windows SDK, then run this script again."
}

function Get-SigningCertificate {
    param([string]$Name)

    $valid = Get-ChildItem Cert:\CurrentUser\My |
        Where-Object {
            $_.Subject -like "*CN=$Name*" -and
            $_.HasPrivateKey -and
            $_.NotAfter -gt (Get-Date).AddDays(30)
        } |
        Sort-Object NotAfter -Descending |
        Select-Object -First 1

    if ($valid) {
        return $valid
    }

    Write-Host "Creating a self-signed code-signing certificate: $Name"
    return New-SelfSignedCertificate `
        -Type CodeSigningCert `
        -Subject "CN=$Name" `
        -KeyUsage DigitalSignature `
        -KeyAlgorithm RSA `
        -KeyLength 3072 `
        -HashAlgorithm SHA256 `
        -CertStoreLocation "Cert:\CurrentUser\My" `
        -NotAfter (Get-Date).AddYears(3) `
        -TextExtension @("2.5.29.37={text}1.3.6.1.5.5.7.3.3")
}

$signTool = Find-SignTool
$certificate = Get-SigningCertificate -Name $CertificateName

if ($PfxPath) {
    if (-not $PfxPassword) {
        $PfxPassword = Read-Host -AsSecureString "Password for $PfxPath"
    }
    $directory = Split-Path -Parent $PfxPath
    if ($directory -and -not (Test-Path $directory)) {
        New-Item -ItemType Directory -Path $directory | Out-Null
    }
    Export-PfxCertificate -Cert $certificate -FilePath $PfxPath -Password $PfxPassword | Out-Null
    Write-Host "Exported certificate to $PfxPath"
    Write-Host "Tester machines can install it into Trusted Root Certification Authorities."
}

if (-not $Path) {
    $release = Join-Path $PSScriptRoot "../src-tauri/target/release"
    $Path = @(
        (Join-Path $release "Island.exe"),
        (Join-Path $release "bundle/nsis/Island_0.1.0_x64-setup.exe")
    ) | Where-Object { Test-Path $_ }
}

if (-not $Path -or $Path.Count -eq 0) {
    throw "No files to sign. Run 'npm run tauri build' first, or pass -Path."
}

if (-not $CertificateOutPath) {
    $CertificateOutPath = Join-Path $PSScriptRoot "../src-tauri/target/release/bundle/nsis/Island-tester-certificate.cer"
}
$certificateDirectory = Split-Path -Parent $CertificateOutPath
if ($certificateDirectory -and -not (Test-Path $certificateDirectory)) {
    New-Item -ItemType Directory -Path $certificateDirectory | Out-Null
}
Export-Certificate -Cert $certificate -FilePath $CertificateOutPath -Type CERT | Out-Null
Write-Host "Exported the public certificate to $CertificateOutPath"

if ($TrustCertificate) {
    Import-Certificate -FilePath $CertificateOutPath -CertStoreLocation "Cert:\CurrentUser\Root" | Out-Null
    Write-Host "Trusted the certificate for the current Windows user."
}

foreach ($file in $Path) {
    $resolved = (Resolve-Path $file).Path
    Write-Host "Signing $resolved"
    & $signTool sign /sha1 $certificate.Thumbprint /fd SHA256 /td SHA256 /tr "http://timestamp.digicert.com" $resolved
    if ($LASTEXITCODE -ne 0) {
        # A blocked network should not stop a local tester build.
        Write-Warning "Timestamping failed; signing without a timestamp."
        & $signTool sign /sha1 $certificate.Thumbprint /fd SHA256 $resolved
        if ($LASTEXITCODE -ne 0) {
            throw "signtool failed for $resolved"
        }
    }
}

Write-Host ""
Write-Host "Signature check:"
$untrusted = $false
foreach ($file in $Path) {
    $resolved = (Resolve-Path $file).Path
    $signature = Get-AuthenticodeSignature -FilePath $resolved
    Write-Host ("  {0}: {1}" -f (Split-Path -Leaf $resolved), $signature.Status)
    if (-not $signature.SignerCertificate -or $signature.SignerCertificate.Thumbprint -ne $certificate.Thumbprint) {
        throw "The signature on $resolved is missing or came from another certificate."
    }
    if ($signature.Status -ne "Valid") {
        $untrusted = $true
    }
}

if ($untrusted) {
    Write-Host ""
    Write-Host "The files are signed, but the self-signed root is not trusted on this PC."
    Write-Host "Testers must trust $CertificateOutPath before Windows shows the publisher."
}
