# Releasing BenCode

BenCode ships through **GitHub Releases** and a **landing page** on GitHub
Pages, not the App Store. Each release has one disk image per
architecture, `BenCode-arm64.dmg` (Apple Silicon) and `BenCode-x86_64.dmg`
(Intel), for macOS 12 or later, and `BenCode-x86_64.windows.zip` for Windows 10
1809 or later.

| Piece | Where |
| :--- | :--- |
| App icon (source: `icon.mjs`; generates the SVG and the 1024 PNG) | `packaging/macos/icon.mjs`, `icon.svg`, `icon-1024.png` |
| `Info.plist`, entitlements | `packaging/macos/` |
| `.app` / `.dmg` bundling script | `packaging/macos/bundle.sh` |
| Windows zip script; the exe's icon and manifest (embedded by `build.rs`) | `packaging/windows/package.sh`, `bencode.ico`, `bencode.exe.manifest` |
| Self-signed signing certificate (run once) | `packaging/macos/make-signing-cert.sh` |
| Release workflow (`v*` tags) | `.github/workflows/release.yml` |
| Landing page | `site/index.html`, deployed by `.github/workflows/pages.yml` |
| Release notes | `CHANGELOG.md` |
| Self-update (app side) | `src/updater.rs`, `src/app/updater.rs`, `src/ui/rail/update.rs` |

---

## One-time setup

1. **Enable GitHub Pages:** repo › Settings › Pages › *Build and deployment* ›
   Source: **GitHub Actions**. Then run the **Pages** workflow (Actions › Pages
   › Run workflow), or push a change under `site/` to `main`. The page is
   served at `https://benitdev.github.io/bencode/`.
2. **The bundle ID** is `com.benitdev.bencode` (`packaging/macos/Info.plist`).
   If you want to change it, do so before the first release: macOS ties the
   permissions a user has granted (Documents, Desktop…) to the bundle ID.
3. **Update keys** let the app update itself, see "Self-update" below. Without
   them the app still runs; it just does not update itself.
4. **Signing** keeps users' permissions across updates; a self-signed
   certificate is enough for that, notarization needs a Developer ID. See the
   last two sections.

---

## Every release

1. Bump `version` under `[workspace.package]` in `Cargo.toml` (the app, its
   host and `bencode-core` share it), then run `cargo check` so `Cargo.lock`
   follows.
2. In `CHANGELOG.md`, change `## [x.y.z] - Unreleased` to the release date
   (`## [0.1.0] - 2026-10-10`) and list the changes. That section becomes the
   release notes; without it GitHub lists the commits instead.
3. Commit and merge into `main`.
4. Tag and push:

   ```bash
   git tag v0.1.0
   git push origin v0.1.0
   ```

5. Watch **Actions › Release**. The workflow builds both architectures with
   LTO, so it takes about 30 to 60 minutes. When it finishes, Release `v0.1.0`
   has `BenCode-arm64.dmg`, `BenCode-x86_64.dmg` and
   `BenCode-x86_64.windows.zip` (built on `windows-latest`, signed and added to
   `latest.json` by the `publish` job), each with its `.sha256`,
   and the host packages Settings › Connections installs on a machine:
   `bencode-host-{darwin,linux}-{arm64,x64}.tar.gz` with theirs
   (`packaging/host/package.sh`; Linux is cross-built with cargo-zigbuild).
6. Test on another machine (or a fresh macOS user): download from the landing
   page, drag into Applications, launch for the first time, run a turn with an
   agent, open the terminal, Help › Show Logs. On Windows: unzip, run
   `BenCode\bencode.exe`, and check the same, plus a notification and the
   Bots tray icon.

The workflow stops immediately if the tag does not match the version in
`Cargo.toml`.

**Pre-releases:** a tag with a hyphen (`v0.2.0-beta.1`) is marked as a
pre-release. The landing page's `releases/latest/download/BenCode-<arch>.dmg`
links skip pre-releases, so they keep pointing at the latest stable build.

**Trial build without releasing:** Actions › Release › Run workflow. By default
a trial run builds Apple Silicon only and turns on *Quick build* (thin LTO,
parallel codegen), so it finishes much sooner; select both architectures and
turn *Quick build* off to build exactly like a release. The dmg is under that
run's *Artifacts*.

**Building locally:**

```bash
rustup target add aarch64-apple-darwin x86_64-apple-darwin
packaging/macos/bundle.sh                              # both architectures
TARGETS=aarch64-apple-darwin packaging/macos/bundle.sh # Apple Silicon only, faster
open target/bundle/BenCode-arm64.dmg
```

**Changing the icon:** the icon ("Ember Bronze") is drawn in code, in
`packaging/macos/icon.mjs`. Edit that file, then run:

```bash
NODE_PATH="$(npm root -g)" node packaging/macos/icon.mjs   # needs playwright
```

This rewrites `icon.svg` (also used by the landing page), `icon-1024.png` (from
which `bundle.sh` builds `AppIcon.icns`) and `assets/app-icon.png` (the
"Updated to" card on the rail). Do not edit those three files by hand.

---

## Self-update

The app checks for a new version once at launch, and whenever you choose
**BenCode › Check for Updates…** or Settings › About. When one is available the
rail shows an "Update to X" button. Clicking it makes the app:

1. download its architecture's archive (`BenCode-arm64.app.tar.gz` or
   `BenCode-x86_64.app.tar.gz`) from the latest Release;
2. verify its minisign signature against the public key embedded at build time;
3. check the bundle ID, the version and `codesign --verify`;
4. replace the running `BenCode.app` with the new one and relaunch.

On Windows the archive is `BenCode-x86_64.windows.zip` (the `windows-x86_64`
entry): the app checks its signature and `VERSION`, moves its running files
aside as `*.old` (Windows renames a running exe but will not overwrite it),
puts the new ones in place and restarts; the next launch removes the `*.old`
files. A folder without `VERSION` (`cargo run`) does not update itself.
The terminal host (`bencode.exe --pty-host`, which keeps the dock's shells
across the restart) runs on from the old executable until its shells end;
that `bencode.exe.old` is removed on a later launch.

On the next launch the rail shows an "Updated to X / What's new" card. The
notes come from the `CHANGELOG.md` embedded in the app.

**Changing the Windows icon:** `packaging/windows/bencode.ico` holds 16 to 256
px PNGs made from `packaging/macos/icon-1024.png` (`sips -z` for each size,
then packed into one `.ico`); regenerate it when the icon changes.

The app reads `https://github.com/Benitdev/bencode/releases/latest/download/latest.json`
(Tauri's `latest.json` format). `bundle.sh` generates that file together with
each architecture's archive and signature; the Release workflow uploads them
all to every Release.

**Generating the keys (once, on your machine):**

```bash
brew install minisign
minisign -G -W -p bencode-update.pub -s bencode-update.key   # -W: no password
```

Then go to repo › Settings › Secrets and variables › Actions:

| Kind | Name | Value |
| :--- | :--- | :--- |
| Variable | `BENCODE_UPDATE_PUBKEY` | the second line of `bencode-update.pub` (the string starting with `RW`) |
| Secret | `MINISIGN_SECRET_KEY` | the entire contents of `bencode-update.key` |

Set both or neither; with only one of them the workflow stops with an error.
Keep `bencode-update.key` somewhere safe (a password manager) and never commit
it. If the key is lost, installed copies can no longer receive updates and
users have to download the new version by hand.

**Notes:**

- Only builds made with `BENCODE_UPDATE_PUBKEY` update themselves. `cargo run`
  has no key: "Check for Updates…" says this build does not self-update and
  links to Releases.
- The app has to live somewhere writable (usually `/Applications`). If macOS is
  running BenCode from a temporary copy (App Translocation, when it is opened
  straight from Downloads) or from the dmg, the app asks you to drag it into
  Applications first.
- A download made with `curl` carries no quarantine flag, so an update never
  asks for "Open Anyway" again.

---

## Without an Apple Developer ID: the self-signed certificate

macOS keeps the permissions a user grants (Screen Recording, Accessibility,
Documents, Keychain items…) against the app's designated requirement. An ad
hoc signature's requirement is the binary's hash, which every build changes:
after each update the switch in System Settings still shows on, but for the
old build, and macOS asks again. A certificate fixes that, even one Apple
does not know: the requirement becomes `identifier "com.benitdev.bencode" and
certificate leaf = H"…"`, the same for every release.

1. Create it once (`packaging/macos/make-signing-cert.sh`): a 20-year,
   self-signed code signing certificate, as a `.p12` and its password.
2. Add the `MACOS_CERTIFICATE` and `MACOS_CERTIFICATE_PASSWORD` secrets the
   script prints (the same two a Developer ID uses, below).
3. Keep both files in a password manager. A lost or replaced certificate
   makes every user grant their permissions once more; a leaked one lets
   anyone sign an app macOS treats as BenCode for those permissions.

The workflow signs with it without the hardened runtime (only notarization
needs it) and does not notarize, so users still confirm the first launch
(System Settings › Privacy & Security › Open Anyway, or
`xattr -dr com.apple.quarantine /Applications/BenCode.app`); the release
notes, the README and the landing page carry these instructions. The first
release signed with it, and later the move to a Developer ID, each change the
requirement once, so users grant their permissions again that one time.

With neither secret set, the app is signed ad hoc and loses the permissions
on every update.

## Turning on signing and notarization

This requires the Apple Developer Program (99 USD/year). It has nothing to do
with the App Store: a Developer ID only makes Gatekeeper trust a build
downloaded from the web.

1. Create a **Developer ID Application** certificate (Xcode › Settings ›
   Accounts › Manage Certificates, or developer.apple.com › Certificates), then
   export it from Keychain Access as a password-protected `.p12` file.
2. Create an app-specific password at [account.apple.com](https://account.apple.com)
   › Sign-In and Security › App-Specific Passwords.
3. Add these secrets under repo › Settings › Secrets and variables › Actions:

   | Secret | Value |
   | :--- | :--- |
   | `MACOS_CERTIFICATE` | `base64 -i DeveloperID.p12 \| pbcopy` (replaces the self-signed one) |
   | `MACOS_CERTIFICATE_PASSWORD` | the `.p12` file's password |
   | `APPLE_ID` | the developer account's Apple ID email |
   | `APPLE_TEAM_ID` | the 10-character Team ID (developer.apple.com › Membership) |
   | `APPLE_APP_PASSWORD` | the app-specific password from step 2 |

4. From the next release on, the workflow signs the app with the hardened
   runtime and `packaging/macos/entitlements.plist`, notarizes and staples each
   dmg, and drops the "First launch" section from the release notes.
5. Remove the "Confirm the first launch" step from the landing page
   (`#first-launch` in `site/index.html`) and step 3 of Install in the README.

The first time signing is on, try a signed build (Actions › Release › Run
workflow): open the app, run an agent turn, open the terminal, and try a
command that needs a permission (for example `ls ~/Documents`). If the hardened
runtime blocks something, add the matching entitlement to `entitlements.plist`.
