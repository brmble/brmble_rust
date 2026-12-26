# Makes the certificate file of a profile as the existing C# client does, with a new key for a test.
# usage: pwsh -File old-client.ps1 FOLDER
#
# The .NET calls are those of GenerateCertificate in src/Brmble.Client/Services/Certificate/
# CertificateService.cs. PowerShell 7 runs on the same .NET as that client. Prints the thumbprint.
param([Parameter(Mandatory)] [string] $Folder)
$ErrorActionPreference = 'Stop'

$ecdsa = [Security.Cryptography.ECDsa]::Create([Security.Cryptography.ECCurve+NamedCurves]::nistP256)
$request = [Security.Cryptography.X509Certificates.CertificateRequest]::new(
    'CN=Brmble User', $ecdsa, [Security.Cryptography.HashAlgorithmName]::SHA256)
$now = [DateTimeOffset]::UtcNow
$certificate = $request.CreateSelfSigned($now, $now.AddYears(100))
$bytes = $certificate.Export([Security.Cryptography.X509Certificates.X509ContentType]::Pfx)
[IO.File]::WriteAllBytes((Join-Path $Folder 'identity.pfx'), $bytes)
$certificate.Thumbprint
