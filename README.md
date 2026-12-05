# BubbleDesk

A GTK4 / Libadwaita desktop application for Linux that turns a Progressive Web
App into an Android app (a Trusted Web Activity) without using the command line.

BubbleDesk is a front end for Google's
[`@bubblewrap/cli`](https://github.com/GoogleChromeLabs/bubblewrap). Bubblewrap
generates and builds the Android project; BubbleDesk does not replace the
Android build system. BubbleDesk is not affiliated with Google.

## What it does

- Finds a site's web app manifest and checks the site
- Creates projects with a six step wizard, with an illustrative phone preview
- Edits `twa-manifest.json`, keeping properties it does not know about, with backups
- Builds signed APKs and App Bundles with live output and cancellation
- Keeps version history and a build history with logs and checksums
- Creates, imports, inspects and backs up signing keys
- Generates and verifies `assetlinks.json`
- Installs, launches, uninstalls and reads logs on devices through ADB
- Generates a web app manifest for sites that have none

## Requirements

| Component | Needed for | Notes |
|---|---|---|
| GTK ≥ 4.14, libadwaita ≥ 1.5, libdbus | running BubbleDesk | |
| Node.js and npm | Bubblewrap | install from your distribution |
| `@bubblewrap/cli` | everything Android | BubbleDesk can install it |
| JDK **17** | keys and builds | Bubblewrap accepts only 17.0.x; it can download one |
| Android SDK | builds | set up by Bubblewrap |
| ADB (platform tools) | devices | optional |
| A Secret Service keyring | remembering passwords | optional (GNOME Keyring, KWallet) |

The Android SDK is not bundled.

Verified against Bubblewrap **1.28.0**. Options shown in the interface are read
from the installed Bubblewrap, so other versions show what they support, but they
have not been tested.

## Installation

### From source

Fedora:

```bash
sudo dnf install cargo rust gcc make gtk4-devel libadwaita-devel dbus-devel nodejs npm
```

Ubuntu 24.04+ / Debian 13+ (a Rust toolchain at least as recent as current stable
is recommended, for example from rustup):

```bash
sudo apt install build-essential pkg-config libgtk-4-dev libadwaita-1-dev libdbus-1-dev cargo nodejs npm
```

Arch:

```bash
sudo pacman -S --needed base-devel rust gtk4 libadwaita dbus nodejs npm
```

Then build and install:

```bash
make build
```

```bash
sudo make install
```

For a per user install without `sudo`:

```bash
make install PREFIX="$HOME/.local"
```

Uninstall with `sudo make uninstall` (or `make uninstall PREFIX="$HOME/.local"`).
Uninstalling leaves your projects, keys and settings alone. To remove settings
and history as well, delete `~/.config/bubbledesk`, `~/.local/share/bubbledesk`,
`~/.local/state/bubbledesk` and `~/.cache/bubbledesk`. A Bubblewrap installed by
BubbleDesk for your user lives in `~/.local/share/bubbledesk`.

### Packages

| Format | Build with | Install |
|---|---|---|
| RPM | `packaging/rpm/build.sh` | `sudo dnf install dist/*.rpm` |
| DEB | `make build && packaging/deb/build.sh` | `sudo apt install ./dist/*.deb` |
| Arch | `cd packaging/arch && makepkg` | `sudo pacman -U bubbledesk-*.pkg.tar.zst` |
| AppImage | `make build && packaging/appimage/build.sh` | run the file |

The AppImage script needs `linuxdeploy` and `linuxdeploy-plugin-gtk`. It is not
part of the release workflow. Pushing a `v*` tag runs
`.github/workflows/release.yml`, which builds the RPM, DEB, Arch package and
binary archive and attaches them to a GitHub release.

Never run BubbleDesk itself as root.

## First start

BubbleDesk looks for the tools above and shows what is missing. On the
**Dependencies** page you can:

1. **Install** Bubblewrap (`npm install -g @bubblewrap/cli`). If the global npm
   folder is not writable it is installed for your user. `sudo` is never used.
2. **Run Bubblewrap Setup**, which runs `bubblewrap doctor`. Bubblewrap offers to
   download JDK 17 and the Android command line tools. You are shown its
   questions, including the Android SDK terms, and must answer them yourself.
3. Or **Select JDK / SDK** to reuse existing installations.
4. Install platform tools or build tools through `sdkmanager`; its licence is
   shown for you to accept or refuse.

## Building an Android app

1. **Create Application** → enter your website address → *Find Manifest*.
2. Check the name, package ID and version. The package ID cannot change after you
   publish.
3. Choose icons and colours, then features.
4. Generate a new signing key or choose an existing one.
5. Review and *Generate Project*.
6. On the project's **Build** tab, build. The first build downloads Gradle and
   Android dependencies and can take several minutes; it may also ask you to
   accept an SDK licence.
7. Export the APK or App Bundle, or *Install on device*.

New projects require Android 7.0 (API level 24) or newer. Bubblewrap 1.28.0
defaults to 21, which fails to build because a library it uses needs 24. For an
imported or older project, set **Android Features → Minimum Android API level**
to 24, save, then build.

A build is reported as successful only when Bubblewrap exits successfully and the
expected files exist. Bubblewrap always produces both the APK and the App Bundle.
Copies go to `releases/` in the project (or your output folder), and earlier
releases are not overwritten.

Existing Bubblewrap projects can be imported: choose the folder containing
`twa-manifest.json`.

### Versions

BubbleDesk manages version name and code itself and always runs
`bubblewrap update --skipVersionUpgrade`. Google Play requires each upload to
have a higher version code.

### Editing generated files

`bubblewrap update` regenerates the Android project, so manual edits to Gradle
files or Java sources may be overwritten.

## Signing keys

- Keys are created with the JDK's `keytool`. Existing keystores are never
  overwritten or modified.
- **Back up your keystore and passwords.** Without them you may be unable to
  update your app.
- Passwords are kept in your desktop keyring if you choose, otherwise asked for
  when needed. They are never written to project, settings or history files, and
  are redacted from logs. They reach `keytool` and Bubblewrap through
  environment variables, not command line arguments.
- Because Bubblewrap places passwords inside shell command strings, passwords and
  keystore paths may not contain `"`, `$`, `` ` `` or `\`.

## Digital Asset Links

Android hides the browser address bar only after verifying
`https://your.host/.well-known/assetlinks.json`.

1. Open the project's **Digital Asset Links** tab.
2. Add the fingerprint of your local key.
3. **If you publish on Google Play**, also add the *app signing key* fingerprint
   from Play Console (Test and release → Setup → App signing). Play re-signs your
   app, so installs from the store do not use your local key.
4. Export `assetlinks.json`, upload it yourself, then *Verify Hosted File*.

The tab includes notes for Apache, Nginx, cPanel, static hosting and GitHub
Pages. BubbleDesk never uploads anything to your site.

## Devices

Enable developer options (tap *Build number* seven times), turn on *USB
debugging*, connect, and accept the prompt on the phone. Wireless debugging can
be paired from the **Connected Devices** page. Uninstalling always asks first.

## Troubleshooting

| Problem | What to try |
|---|---|
| Bubblewrap not found | Install it on the Dependencies page, or set its path in Settings |
| Wrong Java version | Select a JDK 17 folder (one containing `release` and `bin/java`) |
| Invalid Android SDK path | The folder needs `tools/` or `bin/` from the command line tools |
| Build tools missing | Dependencies → Install, and read the licence shown |
| Wrong keystore password | Signing Keys → Forget Saved Passwords, then Verify |
| `minSdkVersion 21 cannot be smaller than version 24` | Set the minimum Android API level to 24 on the project's Android Features tab |
| Gradle failure | Expand the build output; export the log from Build History |
| Browser address bar in the app | Verify asset links, including the Play fingerprint |
| Device "unauthorized" | Unlock the phone and accept the debugging prompt |
| Passwords not remembered | Start or unlock a Secret Service keyring |
| A question BubbleDesk cannot answer | Type the answer in the embedded terminal in the task window |

## Privacy and security

No telemetry. Projects, settings and history stay on your computer. Network
access is limited to what you ask for: reading your website, manifest, icons and
asset links, checking the npm registry for updates, and whatever Bubblewrap,
npm, Gradle and sdkmanager download. Downloads made by BubbleDesk are size
limited, and website data is never passed to a shell. Local icons are served to
Bubblewrap from a temporary server bound to the loopback interface.

## Limitations

- Linux only. Platform specific code is isolated in `src/platform.rs`.
- Bubblewrap has no setting for hiding the launcher icon, so none is offered.
- The website check is static. It cannot prove that a site works as a PWA.
- The phone preview is illustrative.
- The embedded terminal is deliberately small and is not a full terminal emulator.

## Development

```bash
cargo run
```

```bash
make check
```

The ordinary tests use mocked CLI processes. This runs the real Bubblewrap
(`init` and `update`; also `build` if the build tools are installed):

```bash
cargo test --test real_bubblewrap -- --ignored --nocapture
```

To try the app without touching your own settings, point `XDG_CONFIG_HOME`,
`XDG_DATA_HOME`, `XDG_STATE_HOME` and `XDG_CACHE_HOME` at temporary folders.

Layout: `src/bubblewrap` (CLI, PTY runner, prompts, workflow), `src/android`
(ADB, SDK, signing, asset links), `src/pwa` (discovery, manifest, checks),
`src/projects`, `src/builds`, `src/dependencies`, `src/storage`,
`src/credentials`, and `src/ui`.

## Licence

Apache-2.0. See [LICENSE](LICENSE).
