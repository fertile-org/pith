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

Prefer apt (updates via `apt upgrade`):

```sh
sudo install -d -m 0755 /usr/share/keyrings
sudo curl -fsSL -o /usr/share/keyrings/pith-archive-keyring.gpg \
  https://apt.pith.getcoppice.app/pith-archive-keyring.gpg
echo 'deb [arch=amd64 signed-by=/usr/share/keyrings/pith-archive-keyring.gpg] https://apt.pith.getcoppice.app stable main' \
  | sudo tee /etc/apt/sources.list.d/pith.list
sudo apt update
sudo apt install pith
```

Or install the release `.deb` once (registers the same apt source):

```sh
sudo apt install ./Pith-<version>-linux-amd64.deb
```

Then start **Pith** from your applications menu.

### Windows (`x64`)

Run `Pith-<version>-windows-x64.exe` and follow the installer.

## Updates

Settings › Updates has an **Automatic updates** switch and **Check for updates**. Signed macOS and Windows builds download in the background and install on restart. Unsigned builds offer **Download update**. Linux announces a new version and updates through apt (`sudo apt update && sudo apt install --only-upgrade pith`).

### Verify the download

Download `SHA256SUMS` next to the installer and run:

```sh
sha256sum --check --ignore-missing SHA256SUMS      # Linux
shasum -a 256 --check --ignore-missing SHA256SUMS  # macOS
```
