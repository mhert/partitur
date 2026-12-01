# Tests for scripts\check-signature.ps1, on Windows.
#
# Usage: pwsh -NoProfile -File scripts\check-signature.test.ps1
#
# It creates two self-signed code-signing certificates in Cert:\CurrentUser\My and an unsigned
# PE file (a small .dll) built from a one-line C# program (Windows' own binaries are already signed). It
# signs copies of that executable without a timestamp, runs `pwsh -File check-signature.ps1`
# over them and compares each exit code with the expected one. Because the certificates' root
# is not trusted, a valid signature reports UnknownError, which is the status -RequireTrusted
# rejects. The trusted path, signtool included, runs over the pwsh.exe that runs these tests,
# which Microsoft signs and timestamps. Both certificates are removed again whatever happens. One
# line is printed per case; the script exits with status 1 if any case came out wrong.
$ErrorActionPreference = 'Stop'

$checker = Join-Path $PSScriptRoot 'check-signature.ps1'
$work = Join-Path ([IO.Path]::GetTempPath()) ("partitur-sigtest-" + [Guid]::NewGuid())
New-Item -ItemType Directory -Path $work | Out-Null
$certificates = @()
$failures = 0

# Runs the checker with $Arguments over $File; returns its exit code and stderr.
function Invoke-Check([string]$File, [string[]]$Arguments) {
    $err = Join-Path $work 'stderr.txt'
    & pwsh -NoProfile -NonInteractive -File $checker -Path $File @Arguments 2> $err | Out-Null
    [pscustomobject]@{
        Code   = $LASTEXITCODE
        Stderr = [string](Get-Content -Raw -LiteralPath $err)
    }
}

function Assert-Case([string]$Name, [string]$File, [string[]]$Arguments, [int]$Expected, [string]$StderrContains = '') {
    $run = Invoke-Check $File $Arguments
    $ok = ($run.Code -eq $Expected)
    if ($ok -and $StderrContains -and -not $run.Stderr.Contains($StderrContains)) {
        $ok = $false
    }
    if ($ok) {
        Write-Output "ok   $Name (exit $($run.Code))"
    } else {
        Write-Output "FAIL ${Name}: exit $($run.Code), expected $Expected; stderr: $($run.Stderr.Trim())"
        $script:failures++
    }
}

try {
    $good = New-SelfSignedCertificate -Type CodeSigningCert -Subject 'CN=Partitur Signature Test' `
        -CertStoreLocation Cert:\CurrentUser\My
    $certificates += $good
    $other = New-SelfSignedCertificate -Type CodeSigningCert -Subject 'CN=Partitur Signature Test Other' `
        -CertStoreLocation Cert:\CurrentUser\My
    $certificates += $other

    $unsigned = Join-Path $work 'unsigned.dll'
    Add-Type -OutputAssembly $unsigned -OutputType Library `
        -TypeDefinition 'public static class P { public static int Answer() { return 42; } }'

    function New-Signed([string]$Name, $Certificate) {
        $copy = Join-Path $work $Name
        Copy-Item -LiteralPath $unsigned -Destination $copy
        $result = Set-AuthenticodeSignature -LiteralPath $copy -Certificate $Certificate
        if ($result.Status -ne 'Valid' -and $result.Status -ne 'UnknownError') {
            throw "could not sign ${Name}: $($result.Status) $($result.StatusMessage)"
        }
        $copy
    }

    $signed = New-Signed 'signed.dll' $good
    $signedOther = New-Signed 'signed-other.dll' $other
    $tampered = New-Signed 'tampered.dll' $good
    # Offset 0x4E is the text of the DOS stub, inside the hashed range: change it to another byte.
    $stream = [IO.File]::Open($tampered, [IO.FileMode]::Open, [IO.FileAccess]::ReadWrite)
    try {
        $null = $stream.Seek(0x4E, [IO.SeekOrigin]::Begin)
        $byte = $stream.ReadByte()
        $null = $stream.Seek(0x4E, [IO.SeekOrigin]::Begin)
        $stream.WriteByte([byte](($byte + 1) % 256))
    } finally { $stream.Dispose() }

    function Get-Fingerprint($Certificate) {
        [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($Certificate.RawData))
    }
    $fp = Get-Fingerprint $good
    # The `ab:cd:…` form a certificate viewer or Node's X509Certificate shows.
    $fpColons = (($fp.ToLowerInvariant() -split '(..)' | Where-Object { $_ }) -join ':')

    Assert-Case 'unsigned file' $unsigned @('-Sha256', $fp) 1
    Assert-Case 'signed by the test certificate' $signed @('-Sha256', $fp) 0
    Assert-Case 'fingerprint in lower case with colons' $signed @('-Sha256', $fpColons) 0
    Assert-Case 'untrusted root with -RequireTrusted' $signed @('-Sha256', $fp, '-RequireTrusted') 1
    Assert-Case 'no timestamp with -RequireTimestamp' $signed @('-Sha256', $fp, '-RequireTimestamp') 1
    Assert-Case 'signed by another certificate' $signedOther @('-Sha256', $fp) 1
    Assert-Case 'fingerprint that is only a prefix' $signed @('-Sha256', $fp.Substring(0, 32)) 1
    Assert-Case 'one hashed byte changed after signing' $tampered @('-Sha256', $fp) 1
    Assert-Case 'empty fingerprint prints the one found' $signed @('-Sha256', '') 1 $fp

    $pwsh = (Get-Process -Id $PID).Path
    $pwshFp = Get-Fingerprint (Get-AuthenticodeSignature -LiteralPath $pwsh).SignerCertificate
    Assert-Case 'trusted and timestamped, through signtool' $pwsh @('-Sha256', $pwshFp, '-RequireTrusted', '-RequireTimestamp') 0
    Assert-Case 'trusted, but signed by another certificate' $pwsh @('-Sha256', $fp, '-RequireTrusted') 1
} finally {
    foreach ($certificate in $certificates) {
        Remove-Item -LiteralPath "Cert:\CurrentUser\My\$($certificate.Thumbprint)" -DeleteKey -ErrorAction SilentlyContinue
    }
    Remove-Item -Recurse -Force -LiteralPath $work -ErrorAction SilentlyContinue
}

if ($failures -gt 0) {
    [Console]::Error.WriteLine("check-signature.test: $failures case(s) failed")
    exit 1
}
Write-Output 'check-signature.test: all cases passed'
exit 0
