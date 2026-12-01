# Check the Authenticode signature of a file on Windows: which certificate signed it, whether the
# chain is trusted, and whether it carries a timestamp.
#
# Usage: scripts\check-signature.ps1 -Path <file> -Sha256 <fingerprint> [-RequireTrusted] [-RequireTimestamp]
#
# The file must carry a signature whose status is Valid or UnknownError (a signature that is
# intact but whose root this machine does not trust, as with a test certificate). NotSigned,
# HashMismatch and every other status fail. With -RequireTrusted only Valid passes, and
# `signtool verify /pa /v` must accept the file as well (its output is printed); signtool is
# taken from PATH, else from the newest Windows 10/11 SDK. The SHA-256 fingerprint of the signer
# certificate must equal -Sha256, compared without case and ignoring colons and spaces, so the
# `AB:CD:…` form a certificate viewer shows works as well as plain hex. Pinning the certificate
# rather than a name means a certificate of the same name issued to somebody else does not pass.
# With -RequireTimestamp the signature must also carry an RFC 3161 or Authenticode timestamp
# countersignature. An empty -Sha256 always fails, and its message prints the fingerprint and the
# subject found, which is how the value to expect is learned.
#
# On success it prints `signature ok: <path> signed by <subject>` and exits 0. On the first
# check that fails it writes `check-signature: <path>: <reason>` to stderr and exits 1.
param(
    [Parameter(Mandatory = $true)][string]$Path,
    [Parameter(Mandatory = $true)][AllowEmptyString()][string]$Sha256,
    [switch]$RequireTrusted,
    [switch]$RequireTimestamp
)

$ErrorActionPreference = 'Stop'

function Fail([string]$Message) {
    [Console]::Error.WriteLine("check-signature: ${Path}: $Message")
    exit 1
}

function Find-Signtool {
    $onPath = Get-Command signtool.exe -ErrorAction SilentlyContinue
    if ($onPath) { return $onPath.Source }
    $kits = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
    if (-not (Test-Path -LiteralPath $kits)) { return $null }
    $found = Get-ChildItem -LiteralPath $kits -Directory -Filter '10.*' |
        Sort-Object { [version]$_.Name } -Descending |
        ForEach-Object { Join-Path $_.FullName 'x64\signtool.exe' } |
        Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } |
        Select-Object -First 1
    return $found
}

if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
    Fail 'not a file'
}

$signature = Get-AuthenticodeSignature -LiteralPath $Path
$status = [string]$signature.Status

if ($status -ne 'Valid' -and $status -ne 'UnknownError') {
    Fail "signature status is $status ($($signature.StatusMessage))"
}
if ($RequireTrusted -and $status -ne 'Valid') {
    Fail "signature is not trusted: status $status ($($signature.StatusMessage))"
}

$certificate = $signature.SignerCertificate
if ($null -eq $certificate) {
    Fail 'no signer certificate'
}
$subject = $certificate.Subject
$found = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($certificate.RawData))

$expected = ($Sha256 -replace '[:\s]', '').ToUpperInvariant()
if ([string]::IsNullOrEmpty($expected)) {
    Fail "no expected certificate fingerprint given; the file is signed by $subject, SHA-256 $found"
}
if ($found -ne $expected) {
    Fail "signed by $subject with certificate SHA-256 $found, expected $expected"
}

if ($RequireTimestamp -and $null -eq $signature.TimeStamperCertificate) {
    Fail 'signature carries no timestamp'
}

if ($RequireTrusted) {
    $signtool = Find-Signtool
    if (-not $signtool) {
        Fail 'signtool.exe is neither on PATH nor in a Windows 10/11 SDK'
    }
    & $signtool verify /pa /v $Path
    if ($LASTEXITCODE -ne 0) {
        Fail "signtool verify /pa /v exited with status $LASTEXITCODE"
    }
}

Write-Output "signature ok: $Path signed by $subject"
exit 0
