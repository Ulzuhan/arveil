# Building experimental client packages

For installation without development tools, see [Install and try](INSTALLATION.md).
This page is for maintainers. Packaging does not publish a GitHub release.

For signed in-app Android updates, pass a private `--update-config` file and
follow [Signed Android updates](CLIENT_UPDATES.md). That guide adds a dedicated
offline manifest key and a signed announcement to the release process; realm
configuration never enters the client package.

## Requirements

Use the pinned [Flutter/Rust toolchain](PLATFORMS.md), Python 3.10 or newer,
and a clean committed checkout. macOS packages require an Apple silicon Mac,
Xcode with its license accepted and CocoaPods. Android packages require Java,
the Android SDK/NDK and build tools (`apksigner`, `aapt2` and `dexdump`); set `ANDROID_HOME`
for your installation, and `JAVA_HOME` if Flutter does not already find a JDK
(`flutter doctor -v`). Put Flutter and Java tools on `PATH`.

The initial package targets are Apple silicon macOS and Android ARM64.
The helper records the minimum OS/SDK in `BUILD.json`. Builds are experimental:
the current GUI supports invitation enrollment, pairing and identity-kit
export/restore, KeyPackage replenishment, conversations with offline text and
sync, saved contacts, attachments, device revocation and encrypted history
export/import. Existing candidates are tied to
their recorded source revision; these changes do not update old binaries.

## Android: create the signing key once

From the repository root:

```sh
python3 scripts/package_clients.py init-android-key
```

This creates `.local/signing/android-release.keystore` and
`.local/signing/android-signing.json`, with private permissions. The directory
is ignored by Git. Passwords are randomly generated and never passed in command
arguments. The certificate contains only project metadata.

Keep an encrypted backup of **both files** outside the checkout before publishing,
and [check that it can be restored](#back-up-the-signing-files).
Reuse this key for every update; losing it prevents updates to installed APKs.
Do not recreate it per build, commit it, attach it to a release, or share build
logs containing signing configuration. The command refuses to replace an
existing signing directory. See [Android app signing](https://developer.android.com/studio/publish/app-signing).

## Build packages

```sh
python3 scripts/package_clients.py build android \
  --signing-config .local/signing/android-signing.json
python3 scripts/package_clients.py build macos
```

The version and default build number come from `clients/flutter/pubspec.yaml`.
It is the build of the latest published beta. For the next one, pass a higher
`--build-number`; Android does not install a lower build over the current one.
After publishing, raise the number in `pubspec.yaml` with a pull request.
`--flutter` accepts an explicit Flutter executable. `--allow-dirty` is only for
unpublished local candidates and is recorded in their metadata. The version and commit also reach the app
(`--dart-define`), which shows them in its diagnostic report; a local build
without the script says "local build". The time of the commit reaches it as well
and only serves to recognise a device whose date is wrong.

`apksigner` needs a Java runtime. Without `JAVA_HOME`, the helper uses the JDK
Flutter builds with (`flutter config --jdk-dir`, or Android Studio's bundled
JDK). If no Java runtime starts, it stops before building and asks for
`JAVA_HOME`, for example Android Studio's JDK (`/Applications/Android
Studio.app/Contents/jbr/Contents/Home`).

Release builds shrink the Android code. The helper reads the result with
`dexdump` and refuses a package without the method that the Rust library calls
to report to the notice service, since that app would open but never notify.
Before publishing, also run the
[notice acceptance on the reduced app](https://github.com/Ulzuhan/arveil/blob/main/clients/flutter/README.md#native-notification-and-external-viewer-acceptance).

Android builds run Gradle without a daemon and compile Kotlin inside the Gradle
process, so consecutive packaging builds need no daemon cleanup. Each build
reaches the Android SDK through a temporary directory that is deleted
afterwards: a daemon kept alive with it broke the next build with Kotlin
classpath errors, and stopping shared daemons instead can interrupt a build in
another checkout.

Android release builds refuse missing signing configuration. CI can supply
`ARVEIL_ANDROID_KEYSTORE`, `ARVEIL_ANDROID_STORE_PASSWORD`,
`ARVEIL_ANDROID_KEY_ALIAS` and `ARVEIL_ANDROID_KEY_PASSWORD` as private
environment variables instead of the JSON file. Never use a debug or disposable
CI key for a public APK.

The helper copies Git-visible source into an isolated temporary directory,
resolves the committed lockfile, builds `lib/main.dart` in release mode,
remaps native source paths, removes native debug symbols and scans decompressed
package contents for private home paths and test configuration markers. A failed
build or audit produces no output package. This targeted audit supplements the
repository secret scan; it is not an exhaustive malware or secret detector.

Output is under `dist/clients/<version>+<build>/<platform>/`:

- The `.apk` or `.zip` containing `arveil.app`.
- `BUILD.json`: source revision, version, architecture, minimum OS and signing status.
- `SHA256SUMS.txt`: hashes of the package and metadata.

Logs, debug symbols and unverified audit candidates stay under `.local/client-builds/`. Only the three output
files belong in a release. Output directories are never overwritten. macOS
packages have ad-hoc signatures, with no Developer ID or Apple notarization.
Android packages are checked for a valid release certificate, native code for
ARM64 (`arm64-v8a`) only, network permission and a non-debuggable manifest.

CI exercises both packaging paths. Its Android signing key is disposable and
its test APK is not uploaded. Public APKs must always use the maintained key.

`clients/flutter/integration_test/profile_upgrade_acceptance.dart` is a private
release-mode acceptance entry point for a disposable Android installation.
Build it with `ARVEIL_TEST_UPGRADE=create`, install and launch it, then build
with `ARVEIL_TEST_UPGRADE=reopen` and a higher build number using the same signing
key. Install with `adb install -r` and launch again. Its fixed
`ARVEIL_TEST_UPGRADE_OK:<stage>` signal confirms that native SQLCipher opens
the same stored identity with the retained platform key across processes and
APK replacement. Never publish this test build; rebuild the normal main entry
point with the packaging helper afterward.

## Release with two commands

`scripts/release_clients.py` runs every step below and in
[Signed Android updates](CLIENT_UPDATES.md#announce-a-release) for one
release. It checks each finished step instead of repeating it, so a command can
be run again after a failure. Keys stay on this machine: the APK is signed
locally, and the update key's passphrase is typed on the terminal.

```sh
python3 scripts/release_clients.py prepare --tag clients-v0.1.0-beta.3 --build 21
python3 scripts/release_clients.py publish --tag clients-v0.1.0-beta.3
```

**`prepare`** creates a draft on GitHub and publishes nothing. It:
- requires a commit on `origin/main` whose `CI` and `Repository hygiene` runs passed; other workflows, such as the daily check of the live announcement, do not count;
- refuses a build number lower than one already announced;
- builds both packages, or reuses the ones already built for that commit;
- stages them with `SHA256SUMS-clients.txt`;
- writes release-note templates, which must lose every `TODO`;
- creates a draft prerelease, targeted at that exact commit, holding the packages and their metadata.

Nothing is signed yet, so the offer for the current build can still be renewed
while you test the draft.

`--revision` releases an earlier commit on `origin/main` whose packages were
already built and tested, without rebuilding them.

**`publish`** makes the release public only when everything it needs is in place,
because it cannot be changed afterwards. In this order, it:
- checks that the draft still holds exactly the staged bytes;
- checks that the tap checkout is clean and up to date, and that the next sequence is higher than the one in the website's repository;
- asks you to type the tag;
- signs the announcement with the next sequence, which asks for the update key's passphrase, or reuses the one from an earlier run if it has at least 30 days left;
- attaches the announcement to the draft, checks every file again and publishes the release.

After that it:
- bumps the Homebrew cask;
- opens a pull request on the website's repository, as described below.

If the release is already public and its announcement has expired or has 7 days
or fewer left, `publish` signs a new sequence for the website only: the
website's checks would refuse the old one.

### The website's pull request

The website deploys its own releases, so neither `publish` nor `renew` writes to
its main branch or its server. They work on a temporary clone, with Node and npm
installed, and touch no website checkout on this machine. The website's build
runs on the signing machine, so its main branch must be code you trust. The pull
request holds the signed announcement, the fixed `/download/…` redirects with the rules
that test them, and the pages that the website's own build makes from it.

1. Merge the pull request once its checks pass.
2. Publish a release of the website, as its README explains.
3. Run the same command again. It checks that the live site serves the
   announcement and that its download links lead to the release.

Until then, running the command again finds the open pull request instead of
opening another. If the announcement had to be signed again because it waited
too long, the command opens a new pull request and names the one to close. If
the website changed meanwhile and the pull request has conflicts, delete its
branch and run the command again.

An HTTP error other than 404 is not cured by another website release: check
[how the front end treats the updater's requests](TUNNEL.md#browser-integrity-check).

These repositories are public, so the commits use the address set for this
checkout with `git config --local user.email`. Without one, the commands stop
before signing.

### Operator settings

The operator settings live in the ignored `.local/release.json`. The website
and tap sections are optional:

```json
{
  "signing_config": ".local/signing/android-signing.json",
  "update_config": ".local/distribution.json",
  "update_key": ".local/update-signing/update.pem",
  "web": {"repo": "<owner/name of the website on GitHub>", "site": "https://<site>"},
  "tap": {"repo": "<homebrew tap checkout>", "cask": "Casks/arveil.rb"}
}
```

The sections below describe the same steps by hand.

### Renew the offer for an existing build

Run this on the signing machine, in the checkout whose `.local/` folder has the settings and the channel ledger:

```sh
python3 scripts/release_clients.py renew --tag clients-v0.1.0-beta.7
```

The command uses the packages in `dist/` and the release notes in `.local/releases/`. If they are gone, it downloads the published files and accepts them only if they match the signed offer and the release. A local package that no longer matches its checksums stops the renewal.

It checks the published artifacts and the offer in the website's repository against the signing ledger. With 30 days of validity left or fewer, or after expiry, it signs a new sequence, valid for 60 days, and asks for the update key's passphrase on the terminal. A live announcement that the ledger does not know, or an HTTP error other than 404, stops a new signature. Then it asks before opening [the website's pull request](#the-websites-pull-request); `--yes` skips that question.

A retry reuses the signed receipt while it has more than 30 days left. A published immutable GitHub release keeps its original attachment. Once the live site serves the renewal, check for updates from the published build.

The `Beta update feed` workflow checks the public signature and remaining lifetime daily using the distribution pinned in build 28. It opens the issue "Renew the signed update announcement" when 21 days are left, turns red with 7, and closes the issue once the announcement is valid again. GitHub stops scheduled workflows after 60 days without activity in the repository, so keep the date in a calendar too.

Once the live site serves a new sequence, open a pull request that raises `MIN_SEQUENCE` in `.github/workflows/update-feed.yml` to it. The reference tag and the SHA-256 of its `BUILD-android.json` identify the update URL, public key and channel. Change them only when one of those three changes in a published build. The hash is written by hand on purpose, because it detects a replaced file.

## Back up the signing files

Everything needed to publish the next version lives in folders that Git ignores,
on one machine. Keep two encrypted copies outside it, apart from each other:

- the Android copy: `android-release.keystore` and `android-signing.json`, plus the Google Play upload key if it is a different one;
- the updates copy: `update.pem`, `sequences.json`, `.local/distribution.json`, `.local/release.json` and `.local/releases/`.

Keep the update key's passphrase in a password manager, not in the copy.

A copy counts once it has been restored. Restore both into a temporary folder
outside the checkout, on this machine or another one with the same working files:

```sh
python3 scripts/release_clients.py doctor --restored <folder>
```

The command compares the restored keys, ledger, configuration and release notes
with the ones in use, wherever they are inside the folder. It asks for the
passphrase and checks that the restored update key is the one published apps
trust. Then it records the date and the last signed sequences in
`.local/backup-check.json`. Delete the temporary folder afterwards. It uses no
network and signs nothing; do not rehearse with `client_updates.py sign`, which
would produce a genuine announcement.

Each signature changes the ledger. Until you update the copy and repeat the
command, `python3 scripts/release_clients.py doctor` ends with an error that
names the sequences the copy lacks. It cannot check a separate Google Play key.

An `android-signing.json` created before the keystore was stored as a file name
holds an absolute path. Replace it with `"keystore": "android-release.keystore"`,
so that a restored copy uses its own keystore.

### If a key is lost or stolen

| What happened | Consequence | What to do |
|---|---|---|
| The Android key is lost | No new APK installs over the current ones. This cannot be repaired | Restore the copy. Without one, publish a new app with another key; each person restores their recovery kit and history archive in it |
| The Android key is stolen | Someone can build an APK that Android accepts as an update, although the app does not offer it without the update key | Warn people through the project's channels and plan the move to a new app. Sign no more versions with that key |
| The update key or its passphrase is lost | Clients accept no further announcements | Publish a build with another public key, signed with the Android key and installed by hand once |
| The update key is stolen | Together with control of the website, someone can announce another package. Android refuses it because of its certificate; macOS has no second barrier | Remove the announcement from the website, warn people and publish a build with another key |
| Only the sequence ledger is lost | `renew` and `publish` stop | Restore it. Without a copy, sign by hand with a `--sequence` higher than the last one published |

## Prepare the GitHub draft

Client releases use **`clients-v<version>`** tags, for example
`clients-v0.1.0-alpha.1`. The `v*` namespace belongs to the CLI/relay workflow;
client tags do not match that trigger, including at older source revisions.
The [GitHub tag filter](https://docs.github.com/en/actions/reference/workflows-and-actions/workflow-syntax#onpushbranchestagsbranches-ignoretags-ignore)
and the publication script both keep these releases separate.

1. Verify each platform's local `SHA256SUMS.txt` from its output directory with
   `shasum -a 256 --check SHA256SUMS.txt`. Check that both `BUILD.json` files
   report the same committed revision and version/build, with `dirty_source: false`.
2. Copy the tested ZIP and APK to a new, empty staging directory. Copy their
   metadata as `BUILD-macos.json` and `BUILD-android.json`, without changing its
   contents. Keep build logs, signing files and debug symbols outside that directory.
3. In the staging directory, create and verify the combined client manifest:

   ```sh
   shasum -a 256 arveil-*-macos-arm64.zip arveil-*-android-arm64.apk \
     BUILD-macos.json BUILD-android.json > SHA256SUMS-clients.txt
   shasum -a 256 --check SHA256SUMS-clients.txt
   ```

4. Create a **draft prerelease** using the client tag. Set its target to the exact
   source commit recorded in both metadata files, not a moving branch. Attach
   only the two packages, the two metadata files and `SHA256SUMS-clients.txt`.
   Record the scope and acceptance evidence below in its notes. The signed
   update announcement is attached too ([signed updates](CLIENT_UPDATES.md)).
5. Once the release is published, update the
   [Homebrew tap](https://github.com/kaicorplabs/homebrew-tap): in
   `Casks/arveil.rb`, set `version` to the public version and the build
   (`0.1.0-beta.2,20`) and `sha256` to the ZIP's, then run `brew style` and
   `brew fetch --cask arveil` against the published file.

The CLI/relay workflow publishes `SHA256SUMS-cli-relay.txt` with an explicit
binary list and refuses to overwrite existing release assets. A repeated upload
with duplicate names fails; investigate the existing release before retrying.
Do not use `--clobber` to replace a distributed package with a different build.

For a still-unpublished draft prepared under `v*`, first confirm no tag exists,
rename the draft tag to `clients-v*`, and rename its combined manifest to
`SHA256SUMS-clients.txt`. Update its notes and recheck remote asset hashes.
Preserve the original package bytes and source revision. A workflow fix on a
newer branch does not change the workflow stored at an older release commit.
Do not move a published tag to make its source appear newer.

## Acceptance before publication

Record the commit, package checksum, OS/device and each result:

1. Follow [the installation guide](INSTALLATION.md) on a clean user environment.
2. Open a profile, enroll in a disposable reachable relay, close and quit the app.
3. Reopen it and confirm the same enrollment without reentering the invitation.
4. Build the next version, install it over the existing app and reopen the profile.
5. On macOS, record any Keychain prompt and whether the user can grant access.
   Do not broaden an item's ACL to all applications to make a test pass.
6. On Android, verify the signing certificate is unchanged and the build number
   increased. Do not uninstall or clear data to pass an update test.
7. Review `BUILD.json`, checksums, artifact contents, documentation and repository
   hygiene. Publish only committed, tested artifacts with release notes stating
   the experimental scope and actual acceptance results.

An emulator result does not replace physical-phone acceptance. Local macOS
testing does not establish Gatekeeper behavior on a fresh downloaded install.
Keep invitations, live endpoints, screenshots containing them and test builds
private. See [the platform matrix](PLATFORMS.md) for recorded results.
