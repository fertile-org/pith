# Releasing Pith

Tag-driven draft releases. Pushing `vX.Y.Z` or `vX.Y.Z-rc.N` runs `.github/workflows/release.yml`, which builds four installers into a **draft** GitHub Release. A maintainer reviews the draft and clicks Publish.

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

## Signing secrets (optional)

Secrets live on the GitHub Actions **`release`** environment. Use the **same Coppice secret names** so nothing has to be renamed when copying from Coppice:

| Secret | Contents |
| --- | --- |
| `CSC_LINK` | base64 of the Developer ID Application `.p12` |
| `CSC_KEY_PASSWORD` | password for that `.p12` |
| `APPLE_API_KEY` | contents of the App Store Connect API key (`.p8`) |
| `APPLE_API_KEY_ID` | key ID of that API key |
| `APPLE_API_ISSUER` | issuer ID (UUID) of that API key |

The workflow maps those to Tauri’s `APPLE_*` names. Optional repository variable `APPLE_SIGNING_IDENTITY` overrides identity derivation from the imported certificate.

**Human step:** copy the cert / API key material into Pith’s `release` environment yourself — GitHub cannot copy secret values from Coppice.

### Unsigned builds

If those secrets are missing or empty, macOS builds stay **unsigned** and still succeed. The release notes then include the quarantine / “Open Anyway” install note.

## Local check after a signed build

On a Mac with the downloaded `.dmg`:

```sh
spctl -a -vv /Applications/Pith.app
xcrun stapler validate /Applications/Pith.app
```
