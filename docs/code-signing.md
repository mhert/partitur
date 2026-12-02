# Windows code signing

A release signs its Windows files with Authenticode, so they run on machines that allow only signed
programs. The certificate is a Certum "Open Source Code Signing in the Cloud" certificate
(SimplySign), issued to the maintainer as an individual developer. Its key stays in Certum's
cloud. CI signs over plain HTTPS through the community action
[`IvanHanloth/super-simply-sign`](https://github.com/IvanHanloth/super-simply-sign). It needs no
SimplySign Desktop and no PKCS#11 module.

The certificate in use:

| | |
| --- | --- |
| Subject | `CN=Open Source Developer Mathias Hertlein, O=Open Source Developer, C=DE` |
| Issuer | `CN=Certum Code Signing 2021 CA, O=Asseco Data Systems S.A., C=PL` |
| Serial | `05F1D19ED417B76F82357E6BBC99DBD3` |
| Valid | 2026-12-02 to 2027-12-02 |
| SHA-256 | `4D96BCEB08C9C7371206BE15C5916169A73CCAEC3A75A630B8F2616E0DE32489` |

Until the signing secrets exist, releases go out **unsigned**. The run's job summary and the
release notes then say so, and nothing fails.

## What gets signed, and when

Only a real release signs: a pushed `v*` tag, or a dispatched release with "dry run" unchecked.
A dry run always builds unsigned files. The Windows part of `.github/workflows/release.yml` is
five jobs:

1. **`windows-build`** builds `x86_64-pc-windows-msvc` in release mode and stages the program,
   the widget engine, CEF and the adapter. It collects every PE file of the stage (`.exe`, `.dll`,
   `.node`, `.sys`) that carries no signature: Partitur's two executables and CEF's DLLs. Files
   that already carry their vendor's valid signature keep it, such as `node.exe` (OpenJS
   Foundation) and Microsoft's DLLs. A broken signature fails the job.
2. **`windows-sign-pe`** signs those files with the steps in `.github/actions/sign-windows`.
3. **`windows-package`** puts the signed files back into the stage and checks that every PE file
   is validly signed. It then zips the stage and builds the MSI from it, so the MSI installs
   signed programs.
4. **`windows-sign-msi`** signs the MSI the same way. It runs only when step 2 signed.
5. **`windows`** checks the MSI's and the zip's signatures and the installed copies'. It installs,
   smokes and uninstalls the build, then uploads the zip and the MSI to the release. It also
   writes "signed" or "UNSIGNED" into the job summary and adds or removes an unsigned warning in
   the release notes.

The `checksums` job then hashes every release asset into `SHA256SUMS`. That covers the signed
zip and MSI, because hashing happens after signing.

The two signing jobs, `windows-sign-pe` and `windows-sign-msi`, are the only jobs that can read
the secrets:

- They run in the GitHub Environment `codesign` with `contents: read` and nothing else. They are
  plain jobs rather than a reusable workflow, because a reusable workflow called without
  `secrets:` sees none of its environment's secrets.
- Only the third-party action's step uses the secrets. The step before it learns only whether
  each secret is set.
- They refuse pull request events and forks. They also refuse a commit that is not on `main`,
  because a tag can point anywhere.
- They sign with an RFC 3161 timestamp from `http://time.certum.pl/`, so signatures stay valid
  after the certificate expires.
- They check every signed file with `scripts/check-signature.ps1`. The check runs
  `signtool verify /pa /v` and requires a trusted chain and a timestamp. The signing certificate
  must be the one pinned by its SHA-256 in `CERTIFICATE_SHA256`, in the check step of
  `.github/actions/sign-windows/action.yml`, so another certificate on the account (a second
  card, a renewal) cannot sign a release unnoticed. Any failure fails the job.
- With neither secret set, they sign nothing and the release goes out unsigned. With only one of
  them set, they fail.

### About the action

The action is unofficial third-party code that handles the signing secret. It is pinned to the
commit `5cc1417f169e01640ae1627d5d3d9d687bb237c6` (tag `0.1.1`), which was reviewed before it was
pinned:

- Its HTTP clients are bound to an allowlist of origins: `cloudsign.webnotarius.pl` and the
  timestamp URL.
- It masks the seed and the one-time codes.
- It verifies the cloud's signature and the timestamp before it writes a file.
- It refuses `pull_request` events by itself.
- The bundled `dist/index.cjs` spawns no processes and names no other hosts.

It is a TypeScript reimplementation of the protocol of
[`Le-Syl21/ssign`](https://github.com/Le-Syl21/ssign) (`azeitler/ssign` is a fork of that). It
does not run `ssign`. To move to a newer version, read the diff between the two commits,
`dist/index.cjs` included, and only then change the SHA in `.github/actions/sign-windows/action.yml`.

## Setting it up

All of this happens in the GitHub web UI under the repository's **Settings**.

1. **Create the environment.** Go to **Environments → New environment** and name it `codesign`.
2. **Restrict where it deploys.** Under **Deployment branches and tags**, choose **Selected
   branches and tags** and add two rules:
   - the branch `main`, which a dispatched release runs on;
   - the tag `v*`, which a pushed tag runs on.

   Leave **Allow administrators to bypass configured protection rules** off.
3. **Optional: require approval.** Add yourself under **Required reviewers**. Every signature
   then waits for your click. A release then asks twice, once for the executables and once for
   the MSI.
4. **Add the environment secrets** (not repository secrets) under **Environment secrets**:
   - `CERTUM_EMAIL`: the e-mail address of the Certum account.
   - `CERTUM_OTP`: the TOTP seed of the SimplySign authenticator, either the Base32 secret or the
     whole `otpauth://totp/…` URI. Certum shows it as the QR code you scan when you activate
     SimplySign. Decode the QR code (for example `zbarimg qr.png`) to get the URI. The code is
     SHA-256, 6 digits, 30 seconds.
5. **Protect the tags.** Under **Rules → Rulesets**, add a tag ruleset for `v*` that restricts
   creation, update and deletion to maintainers. Push access then stays the only way in.
6. **Check the result.** Push a tag (or dispatch a real release). The `windows-sign-pe` and
   `windows-sign-msi` jobs then show **Super Simply Sign** steps, and the `windows` job's summary
   reads "Windows: signed".

The OTP seed is a long-lived secret. Anyone who holds it and the e-mail address can sign code as
you until the seed is re-issued. Keep it only in the environment secret and in your
authenticator, never in a file in the repository.

## Rotating the TOTP seed

Rotate it once a year, whenever someone else may have seen it, and after any suspicion of a leak:

1. In the Certum / SimplySign account, re-issue the SimplySign token (generate a new QR code).
   This invalidates the old seed at once.
2. Scan the new QR code into your authenticator, and decode it to get the new `otpauth://` URI.
3. In **Settings → Environments → codesign**, update `CERTUM_OTP` with the new value.
4. The next real release confirms that signing still works. A dry run does not sign, so it
   cannot show this.
5. If the e-mail address of the account changes, update `CERTUM_EMAIL` too.

## Renewing the certificate

The certificate expires on 2027-12-02. A renewed certificate has a new SHA-256, and until the
pin is updated the signing job fails with a message that names the new fingerprint. To renew:

1. Renew the certificate in the Certum shop and activate it in SimplySign. If the account then
   holds two certificates, remove the old card or make sure the new one comes first: the action
   signs with the account's first card.
2. Download the new certificate (`.cer`) from Certum and print its fingerprint with
   `openssl x509 -in <file>.cer -inform DER -noout -fingerprint -sha256`. On Windows, use
   `(Get-FileHash -Algorithm SHA256 <file>.cer).Hash`, which hashes the same DER bytes.
3. Put the new value into `CERTIFICATE_SHA256` in `.github/actions/sign-windows/action.yml`, update
   the table at the top of this page, and commit both to `main` before the next release.

Earlier releases keep verifying after the old certificate expires, thanks to their timestamps.

## Verifying a signed build locally

On Windows, with the Windows SDK installed:

```powershell
signtool verify /pa /v partitur.exe
signtool verify /pa /v partitur-<version>-x86_64-windows.msi
Get-AuthenticodeSignature partitur.exe | Format-List Status, SignerCertificate, TimeStamperCertificate
```

`signtool` must report "Successfully verified" and a timestamp, and the signer must be
"Open Source Developer Mathias Hertlein". The repository's own check also pins the certificate:

```powershell
.\scripts\check-signature.ps1 -Path partitur.exe -Sha256 4D96BCEB08C9C7371206BE15C5916169A73CCAEC3A75A630B8F2616E0DE32489 -RequireTrusted -RequireTimestamp
```

On Linux or macOS, `osslsigncode verify partitur.exe` checks the signature and the timestamp.

Without opening the files, compare each download's SHA-256 with its line in the release's
`SHA256SUMS`.

## When the action breaks

Certum may change its unofficial API, or the action may stop working. In that case the release
still produces artifacts, but `windows-sign-pe` fails, so nothing is published and the release
stays a draft. Then either:

- **Ship unsigned.** Clear `CERTUM_EMAIL` and `CERTUM_OTP` in the environment and use "Re-run
  failed jobs". The release goes out labelled unsigned.
- **Sign locally and upload by hand:**
  1. Download the run's `windows-stage` artifact. It holds the unsigned stage and is kept for one
     day; re-run `windows-build` if it has expired. A dry run's `windows` artifact also holds an
     unsigned zip and MSI.
  2. Sign every unsigned `.exe` and `.dll` of the stage (not `node.exe` or other files that
     already carry a vendor signature). Use either of these:
     - `ssign` ([Le-Syl21/ssign](https://github.com/Le-Syl21/ssign), `cargo install ssign`)
       signs PE files from any OS. Keep the seed out of the command line:

       ```sh
       export CERTUM_EMAIL=you@example.com
       ssign -T <current 6-digit code> partitur.exe partitur-widget-engine.exe libcef.dll …
       ```

     - SimplySign Desktop and signtool on Windows. Log in to SimplySign Desktop, then:

       ```powershell
       signtool sign /fd sha256 /tr http://time.certum.pl /td sha256 /a /n "<certificate name>" partitur.exe
       ```

  3. Build the MSI from the signed stage (`scripts\install-wix.ps1`, then
     `scripts\build-msi.ps1 -Version <x.y.z> -Stage stage -Output partitur-<x.y.z>-x86_64-windows.msi`)
     and sign it with signtool. `ssign` does not sign MSI files.
  4. Zip the stage (`7z a partitur-<x.y.z>-x86_64-windows.zip .\stage\*`).
  5. Verify everything with `signtool verify /pa /v` as above.
  6. Upload both files with `gh release upload v<x.y.z> <zip> <msi> --clobber`. The skipped
     `checksums` and `publish` jobs do not run on their own, so download every asset but
     `SHA256SUMS`, write a new one with `sha256sum -- * > SHA256SUMS`, upload it with `--clobber`,
     and publish with `gh release edit v<x.y.z> --draft=false`.
