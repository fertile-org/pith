# Releasing Pith

Tag-driven draft releases. Pushing `vX.Y.Z` or `vX.Y.Z-rc.N` runs `.github/workflows/release.yml`, which builds four installers into a **draft** GitHub Release. A maintainer reviews the draft and clicks Publish.

Default release builds omit the `external-memory` feature and expose no external stdio or MCP command. Do not ship a real-client connection without a separate approval of the tested build and exposure preview. To roll back external access, revoke grants, terminate sessions, clear device-local audit metadata, and disable the feature. Local capture, internal JSON investigation, and Ask must keep working.

## Cut a release

```sh
git tag v0.1.0-rc.1
git push origin v0.1.0-rc.1
```

Re-running the workflow for the same tag reuses the draft and replaces its assets.

### Artifacts

Each installer is uploaded twice (versioned + stable):

| Versioned | Stable |
| --- | --- |
| `Pith-<version>-mac-arm64.dmg` | `Pith-mac-arm64.dmg` |
| `Pith-<version>-mac-x64.dmg` | `Pith-mac-x64.dmg` |
| `Pith-<version>-linux-amd64.deb` | `Pith-linux-amd64.deb` |
| `Pith-<version>-windows-x64.exe` | `Pith-windows-x64.exe` |

`SHA256SUMS` lists both. Stable names keep `releases/latest/download/<file>` fixed across tags.

When `TAURI_SIGNING_PRIVATE_KEY` is set, the release also uploads the in-place payloads (not listed in `SHA256SUMS`):

| Payload | Signature |
| --- | --- |
| `Pith-<version>-mac-arm64.app.tar.gz` | `Pith-<version>-mac-arm64.app.tar.gz.sig` |
| `Pith-<version>-mac-x64.app.tar.gz` | `Pith-<version>-mac-x64.app.tar.gz.sig` |
| `Pith-<version>-windows-x64.exe` | `Pith-<version>-windows-x64.exe.sig` |

Publishing the release writes `https://apt.pith.getcoppice.app/updates/latest.json`. That file always has the Coppice-style `tag` / `url` check fields. When the signed payloads are present it also carries Tauri `platforms` entries.

## Signing secrets (optional)

Secrets live on the GitHub Actions **`release`** environment. Use the **same Coppice secret names** so nothing has to be renamed when copying from Coppice:

| Secret | Contents |
| --- | --- |
| `CSC_LINK` | base64 of the Developer ID Application `.p12` |
| `CSC_KEY_PASSWORD` | password for that `.p12` |
| `APPLE_API_KEY` | contents of the App Store Connect API key (`.p8`) |
| `APPLE_API_KEY_ID` | key ID of that API key |
| `APPLE_API_ISSUER` | issuer ID (UUID) of that API key |
| `TAURI_SIGNING_PRIVATE_KEY` | minisign private key from `tauri signer generate` |
| `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | password for that private key |

The workflow maps those to Tauri’s `APPLE_*` names. Optional repository variable `APPLE_SIGNING_IDENTITY` overrides identity derivation from the imported certificate.

**Human step:** copy the cert / API key material into Pith’s `release` environment yourself — GitHub cannot copy secret values from Coppice.

### Unsigned builds

If those secrets are missing or empty, macOS builds stay **unsigned** and still succeed. The release notes then include the quarantine / “Open Anyway” install note.

In-place updates follow the same unsigned path as Coppice. macOS turns them on only when `CSC_LINK` and `TAURI_SIGNING_PRIVATE_KEY` are both set. Windows turns them on when `TAURI_SIGNING_PRIVATE_KEY` is set. Otherwise Settings › Updates offers **Download update**. Linux always updates through apt.

## Apt repository (Linux)

Publishing a release runs `.github/workflows/apt-repo.yml`, which deploys a signed `stable main` apt repo to GitHub Pages at `https://apt.pith.getcoppice.app` (custom domain already configured).

Secrets and variables:

| Name | Where | Purpose |
| --- | --- | --- |
| `PITH_APT_SIGNING_KEY` | `github-pages` environment secret | Armored private key that signs `InRelease` / `Release.gpg` |
| `PITH_APT_SIGNING_PASSPHRASE` | `github-pages` environment secret | Passphrase for that key (empty string if unprotected) |
| `PITH_APT_KEY_FINGERPRINT` | repository variable | 40-char fingerprint; must match the committed keyring and the signing key |

The public keyring in git is `app/src-tauri/linux/pith-archive-keyring.gpg` (`Pith Archive Signing Key <apt@pith.getcoppice.app>`). Expected fingerprint (must match `PITH_APT_KEY_FINGERPRINT` and the `github-pages` signing secret):

`8EC076AA3D42DBE5F87A1C72DEE9613C28AB06BD`

Release packaging stamps Debian `Version` (`-rc.` → `~rc.`) on the `.deb` and checks that fingerprint. Wrong or missing fingerprint fails the Linux release leg and the apt-repo workflow.

Install / upgrade on Ubuntu 22.04+:

```sh
sudo apt install ./Pith-<version>-linux-amd64.deb   # registers apt source
sudo apt update && sudo apt upgrade pith           # later releases
```

Or add the source manually as in `.github/release-notes/install.md`, then `sudo apt install pith`.

## Local check after a signed build

On a Mac with the downloaded `.dmg`:

```sh
spctl -a -vv /Applications/Pith.app
xcrun stapler validate /Applications/Pith.app
```

