# LanClip

English | [简体中文](README.md)

Share a clipboard directly between Mac, Windows and Android devices on the same local network: **plain text, files and folders**. No account, cloud service, or internet connection is required. Each computer can establish independent trust with work and home machines, and the system tray shows file-transfer progress.

LanClip is a native desktop app: Rust handles clipboard access, encryption, networking and file streaming, while Tauri provides the menu bar / system tray and settings window. Full clipboard contents and file data do not enter the WebView; the clipboard list receives only short previews through app state, while complete text stays in the runtime for copying again.

## Features

- Two-way plain-text sync (up to 256 KiB), preserving Unicode, line breaks and whitespace. Files and folders copied in Finder / File Explorer are streamed to the other device.
- Multiple paired devices are supported. A local copy goes to **all paired devices that are online and enabled**; content received from another device applies locally only and is not forwarded. Sync can be disabled per device.
- Each device pair has one trust relationship and encrypted session. Add device can add more devices, each with its own pairing key.
- Pairing uses a one-time 8-character code (valid for two minutes and locked after five failures), SPAKE2 and encrypted confirmation. Long-lived sessions use Noise XXpsk3 bound to both identities and the pairing key.
- Only new copies made while both devices are online are synced. Disconnects, restarts and wake from sleep do not resend old content. The main window or tray can actively send the current clipboard to one online device.
- Received files go into a separate batch folder under `~/LanClip/Inbox` (configurable). The clipboard is not changed until verification completes; failed, cancelled or interrupted batches are cleaned up.
- The inbox location can be customized in settings: choose it with the system folder picker, or enter an absolute path and click Apply. To avoid scanning or deleting unrelated files, only an empty folder or an existing LanClip-managed inbox is accepted; it cannot be changed while a file is being received. Files in the old location are not migrated or deleted, and the new location keeps its own batch index.
- The inbox is cleaned automatically: received batches are kept for **7 days** by default (configurable to 1 / 3 / 7 / 14 / 30 days, or daily cleanup disabled for quota-only cleanup). When usage reaches **90%** of the quota, the oldest unprotected batches are deleted down to roughly **80%**; the quota itself is a hard limit for accepting new files. The batch referenced by the current clipboard and source files still being sent are never cleaned automatically; manual cleanup or changing the inbox can break old clipboard references.
- Closing the window hides it to the tray. Choosing Open LanClip from the menu bar / tray menu, clicking the macOS Dock icon, or restarting the app brings the window back.
- The Clipboard tab lists text / files copied locally or received remotely **during the current session**, up to 50 items (512 KiB total text budget). Duplicate content is merged and moved to the top; sensitive / temporary clipboard content is never recorded. The list is cleared on exit. Clicking Copy writes that item back to the system clipboard and shares it as a fresh local copy with online devices. If the item is exactly the same as the current clipboard, only its list position / time is updated: nothing is resent, and transfers in progress are not cancelled.
- The UI supports **Simplified Chinese / English**. Switch via Settings → Preferences → Language; the change takes effect immediately and is saved. The main window, activity / self-check text, pairing dialogs and tray menu all switch. Existing config files without a language field default to Chinese.
- The main window has four tabs: **Devices / Clipboard / Transfers / Settings**. Devices contains only this device, paired devices and the network self-check (on wide windows the pair list and self-check sit side by side, and the device status appears only once). Clipboard shows recent session items; Transfers shows live progress and the inbox; Settings holds lower-frequency options. The top status bar and tab bar stay visible while scrolling, and the arrow keys switch tabs.
- File-transfer progress appears in the **circular menu-bar / tray icon**, tooltip, tray menu and main window. On macOS the menu bar also shows the percentage and direction; the Windows tray icon does not keep a number, but tooltip and menu show exact values.
- Tooltip / menu progress is based on bytes confirmed, written and verified by the receiver. File paths are written to the clipboard only after every entry is committed.
- **Android client**: pair with existing Mac / Windows devices, manage peers, and sync text while LanClip is in the foreground with input focus. Share text to LanClip from the Android share sheet, send files through the system file picker, and receive files into the clipboard. Android 10+ blocks background clipboard reads and LanClip does not bypass it. Desktop-only inbox path, tray and login-autostart controls are hidden. See [docs/ANDROID.md](docs/ANDROID.md) (currently in Chinese).
- Network self-check runs at startup and is shown at the top of the window: local LAN interfaces, TCP listener, mDNS / UDP broadcast discovery, system permissions and Windows firewall. On macOS a Network.framework NWBrowser actively triggers the Local Network permission prompt and reads allowed / pending / denied-or-unavailable state. On Windows, listening triggers the firewall prompt and checks the Private / Public network profile. A previously denied permission can only be re-enabled via Open network settings; after network changes or permission changes click Recheck.

## Not included in this release

- In-app image bitmaps, rich-text formatting, audio / video formats; images, archives and executables copied as files can still be shared. When the clipboard contains both files and other data, files take precedence and no separate text is sent.
- Resume after interruption, offline queue, groups / relay, account, cloud sync, auto-update and persistent clipboard history across restarts. The clipboard list exists only in memory for the current session.
- A file transfer is discarded as a whole on failure: temporary batches are cleaned up, with no resume, automatic retry or queued content for later. Connection recovery is used only for later events; copying again or using manual send is a new transfer. When Windows briefly locks the clipboard, only the local write is retried, never a network resend.
- Symlinks, ACLs, extended attributes and Windows alternate data streams are not transferred. Directory and file contents, names, empty directories and modification times are preserved; names that cannot be represented on the other OS are renamed safely.
- Automatic code signing and notarization are not configured yet. Local and GitHub builds do not yet use an Apple Developer ID / Windows code-signing certificate; the OS may show an unidentified-developer warning. GitHub candidate Releases are built from a tag or by manual trigger.
- The first Android build does not yet support file share targets, folder picking, reading external file clipboards, or release keystore signing, and is not submitted to Play. Only a clearly labelled debug-signed APK is provided.

## Run from source

Requirements: Rust (stable), Node.js 20+, pnpm. macOS needs Xcode Command Line Tools; Windows needs Visual Studio Build Tools with the “Desktop development with C++” workload, WebView2 and the Rust MSVC toolchain.

```bash
git clone https://github.com/1102210843/lanclip.git
cd lanclip/ui
pnpm install
pnpm build
cd ../src-tauri
../ui/node_modules/.bin/tauri build --debug --bundles app   # local macOS .app smoke build
# From the repository root, build a release on macOS / Windows:
#   cd src-tauri && ../ui/node_modules/.bin/tauri build
```

For development run `cd ui && pnpm dev` in one terminal and `cd src-tauri && cargo run` in another (the debug build uses `http://127.0.0.1:5173`). Alternatively run `../ui/node_modules/.bin/tauri dev` from `src-tauri`.

Android needs the Android SDK, NDK, JDK 17/21 and the Rust Android targets; see [docs/ANDROID.md](docs/ANDROID.md) for setup, local build commands and device limitations.

Build artifacts and signing keys are not committed. Normal pushes do not publish installers; candidate Releases are built only by manually running the workflow or pushing a `v*` tag.

### GitHub Actions installers

`.github/workflows/build-installers.yml` runs in two cases:

- Manually from GitHub under **Actions → build-installers → Run workflow**. Download the installers from that run's artifacts.
- Pushing a `v*` tag (for example `git tag v0.1.1 && git push origin v0.1.1`). Besides artifacts, it creates a GitHub Release with `SHA256SUMS.txt`.

Build matrix:

- `macos-arm64`: Apple Silicon DMG (`macos-15`)
- `macos-x64`: Intel Mac DMG (`macos-15-intel`)
- `windows-x64`: Windows NSIS `setup.exe` and MSI installers (`windows-latest`)
- `android-arm64`: Android arm64 debug-signed APK on `ubuntu-latest` (artifact `lanclip-android-arm64-debug`)

`ci.yml` still runs formatting, lint, tests and UI checks for normal pushes / PRs. The installer workflow does not upload on ordinary main pushes.

No Apple Developer ID or Windows code-signing certificate is configured for GitHub builds yet, so these are **unsigned, unnotarized** candidate packages; macOS Gatekeeper and Windows SmartScreen may warn about an unidentified developer. Add certificates via repository Secrets before adding signing and notarization steps.

### macOS signing and Keychain prompts

LanClip stores the device identity and each paired device key in the login Keychain. macOS binds Keychain access control to the app's code signature:

- The first read asks for the Keychain password. Allow grants this launch only; **Always Allow** remembers that app signature. Identity and each peer key are separate items, so several prompts may appear the first time.
- With **ad-hoc signing**, the signing identity is the binary hash. Every rebuild changes it, so macOS treats the new build as another app and asks again even if you clicked Always Allow last time.
- Builds signed with the same code-signing certificate have a stable designated requirement. The current install uses the existing `Mac Developer: Yu Sun (NX647356KW)` identity; after updating, the first read of old items may still ask for Always Allow once, and later launches do not repeatedly prompt because of rebuilds.
- After rebuilding locally, sign with the same identity again or the prompt returns:

```bash
codesign --force --deep --sign "Mac Developer: Yu Sun (NX647356KW)" target/release/bundle/macos/LanClip.app
```

If the same signature was allowed with Always Allow and the prompt still appears every launch, the login Keychain itself is locked or its password changed. Unlock / repair the login Keychain in Keychain Access; this is not an app-signing issue.

## Usage

1. Install and start LanClip on both devices. On first launch, allow LAN access; if Windows Firewall prompts, allow **Private networks**.
2. On device A click Add device → Show pairing code on this device. On device B click Add device, choose A under Nearby LanClip devices, or enter the IP:port shown by A, then enter the code. After A shows the name and fingerprint, click Allow pairing.
3. Wait a moment after pairing until both devices show Online. From then on, copy text or files on either device.
4. To connect another device, repeat the add-device flow; existing pairings are kept. You can pause auto-sync, disable a device individually, or unpair on each device.

### Troubleshooting

- **Always offline**: Start with the Devices tab's Startup check. Make sure both devices share a subnet and that client / guest isolation is off; check that both firewalls allow LanClip. Discovery uses mDNS (UDP 5353) plus LAN UDP broadcast on fixed port 45874 as a fallback; when mDNS is filtered by the router or firewall, broadcast can still discover the other device on the same subnet. VPNs and virtual adapters can cause mDNS to advertise a wrong address; reopen the window or add the other address manually.
- **Neither mDNS nor broadcast works**: in Add device, enter the IP:port from either device's Local address and the pairing code. The default port is 45873; if occupied, use the port shown by the pairing page. Windows Firewall must allow inbound UDP for LanClip on Private networks.
- **Still cannot find a nearby device after updating**: make sure both devices run a build with the UDP broadcast fallback. The Automatic discovery self-check should say both mDNS and LAN UDP broadcast are running; if only one is shown, check firewall ports UDP 5353 / 45874 as prompted.
- **Wrong pairing code**: generate a new code on A. After five failures the old code expires immediately.
- **Cannot receive files**: the transfer is rejected if quota or disk space is exceeded after cleanup. The batch referenced by the current clipboard is protected; copy something else and retry, or raise the quota, adjust retention days, or change the inbox location in settings. The location cannot be changed while a transfer is active.
- **Pasting gives a path instead of files**: make sure the target app accepts dropped files (Finder, File Explorer), and that the inbox files have not been manually removed.
- **Clipboard busy**: other clipboard tools on Windows may briefly lock the clipboard; LanClip retries. Persistent failure appears in the main window.

## Verification

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cd ui && pnpm build
cargo check -p lanclip-platform --target x86_64-pc-windows-msvc  # platform compile check when this target is installed on macOS
cargo check -p lanclip --target aarch64-linux-android              # requires the Android Rust target
```

See [docs/TESTING.md](docs/TESTING.md) for the current delivery record and remaining real-device checks. **Clipboard, tray and two-device flows have not yet been verified on real Windows hardware; cross-compilation is not a substitute for real devices.**

## Documentation

- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md): components, pairing / sessions, sync ordering, file protocol and tray progress (currently in Chinese).
- [docs/SECURITY.md](docs/SECURITY.md): security boundary, pairing protection, data storage and remaining risks (currently in Chinese).
- [docs/TESTING.md](docs/TESTING.md): automated checks, manual probes and two-device acceptance checklist (currently in Chinese).
- [docs/ANDROID.md](docs/ANDROID.md): Android client scope, permissions, build steps and limitations (currently in Chinese).

## License

MIT, see [LICENSE](LICENSE).
