## Install

### macOS (Apple silicon: `mac-arm64`, Intel: `mac-x64`)

1. Open `Pith-<version>-mac-<arch>.dmg` and drag **Pith** to **Applications**.
2. Launch Pith from Applications.

{{MAC_UNSIGNED}}
> **This build is not signed by Apple.** macOS will say Pith "can't be opened" or "is damaged". The reliable fix is to run once:
>
> ```sh
> xattr -dr com.apple.quarantine /Applications/Pith.app
> ```
>
> Alternatively, after the first blocked launch open **System Settings → Privacy & Security**, click **Open Anyway** next to the Pith message, and confirm.
{{/MAC_UNSIGNED}}

### Linux (Ubuntu 22.04+ / Debian 12+, `amd64`)

```sh
sudo apt install ./Pith-<version>-linux-amd64.deb
```

Then start **Pith** from your applications menu.

### Windows (`x64`)

Run `Pith-<version>-windows-x64.exe` and follow the installer.

### Verify the download

Download `SHA256SUMS` next to the installer and run:

```sh
sha256sum --check --ignore-missing SHA256SUMS      # Linux
shasum -a 256 --check --ignore-missing SHA256SUMS  # macOS
```
