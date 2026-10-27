# Android app (Agent Hub)

Builds our own signed Android release APK of the Orca mobile app: application id `dev.yocoms.agenthub`, launcher name
`Agent Hub`, deep-link scheme `agenthub`, with the Stably cloud paths removed. Source: `mobile/` on the `main` branch.
The upstream app is `com.stably.orca.mobile`; this build is a spike that pairs with a desktop bridge on our own network,
not a Stably release.

| Artifact | Where |
|---|---|
| `agenthub-<version>.apk` | `$AGENTHUB_ANDROID_CACHE/dist/android/` (default `~/.cache/agenthub-android/dist/android/`) |
| `SHA256SUMS` | same directory |
| Logs | `$AGENTHUB_ANDROID_CACHE/logs/` |

Nothing is committed or published by the build, and nothing is installed on a device or system-wide. The Android SDK,
JDK 17, Node 24 and pnpm live in the pinned builder image (`Containerfile`). The host needs `podman`, `sudo -n` (for the
systemd-creds store), `python3`, `git`, `keytool`, and build-tools 35.0.0 (`apksigner`, `aapt`).

## Commands

```bash
fork/android/build.sh keystore   # once per operator: create the release keystore, store its secrets with systemd-creds
fork/android/build.sh            # build, verify, write SHA256SUMS (same as `build`)
fork/android/build.sh verify     # re-verify the APK in the output directory
```

`FORK_REF` (default `main`) selects the commit. The build runs on a `git archive` of that commit, so uncommitted edits are
not built. The first run downloads the Gradle distribution and the npm/pnpm and Gradle dependencies, and builds the native
modules for the selected ABIs. Later runs reuse `$AGENTHUB_ANDROID_CACHE`.

### Target ABI

The default is `arm64-v8a`, which is what the phone uses. To build an x86_64 APK for the KVM emulator (the Android 35
`google_apis/x86_64` image):

```bash
AGENTHUB_ANDROID_ARCHS=x86_64 fork/android/build.sh build
```

The value is written to `reactNativeArchitectures` in the generated `android/gradle.properties`, and `verify` requires
the APK's `lib/` ABI set to match it. A different value gives a different APK; the output filename does not change, so
use a separate `AGENTHUB_ANDROID_CACHE` per ABI if you keep both.

### E2E build (Detox)

```bash
AGENTHUB_ANDROID_ARCHS=x86_64 AGENTHUB_E2E=1 fork/android/build.sh build
```

`AGENTHUB_E2E=1` adds the Detox inputs next to the usual APK: `$OUT/e2e/agenthub-e2e.apk` (the same signed release APK)
and `$OUT/e2e/agenthub-e2e-androidTest.apk` (the instrumentation that runs the suite against the release variant,
`-DtestBuildType=release`). `mobile/plugins/detox-android.js` adds the Detox Gradle project, the androidTest dependency
and `DetoxTest.java` only when this variable is `1`; a plain build has none of them. `verify` also checks the two E2E
APKs: the androidTest APK must instrument `dev.yocoms.agenthub`. `fork/e2e/run.sh all` runs the whole loop (build,
emulator, fixture backend, Detox specs).

## Identity

| Setting | Value | Where |
|---|---|---|
| Application id | `dev.yocoms.agenthub` | `mobile/app.json` (`android.package`, `ios.bundleIdentifier`) |
| App name | `Agent Hub` | `mobile/app.json` (`name`) |
| Deep-link scheme | `agenthub` | `mobile/app.json` (`scheme`) |
| Pairing links | `agenthub://pair?code=...` and legacy `orca://pair?code=...` | `mobile/src/transport/pairing.ts` (both parse; the OS routes only `agenthub`) |

## Cloud removal

Every item below was found by grep of `mobile/` and of the shared root code it imports. "Before" is the hostname as it
appeared in the source at `d5b2e2c2`, the upstream import.

| Surface | Before | Change |
|---|---|---|
| Firebase / FCM client config | `mobile/google-services.json` (project `onorca-cloud`, Stably Firebase API key), `googleServicesFile` in `app.json` | File deleted and the `app.json` entry removed. The APK has no `google-services` entry and no Firebase project resource values (checked by `build.sh`). Firebase library metadata (`firebase-*.properties`) remains as a transitive dependency; with no project config, no FCM registration can succeed. |
| Remote push tokens | `expo-notifications` APNs/FCM token minting; gateway `push.onorca.dev` (desktop side) | `src/notifications/push-token.ts`: `getDevicePushToken()` returns `null`, the listener is a no-op. Local notifications are untouched and need nothing cloud. |
| App self-update | GitHub REST `https://api.github.com/repos/stablyai/orca` (Android) and iTunes lookup `https://itunes.apple.com/lookup?bundleId=com.stably.orca.mobile` (iOS) | Both source modules and their fixtures are deleted. `src/app-update/app-update-runtime.ts` passes `source: null`, so the checker never requests anything. |
| Connection-diagnostics upload | `https://www.onorca.dev/v1/feedback` | `src/diagnostics/connection-diagnostics-submission.ts`: the endpoint is removed; `submitConnectionDiagnostics` returns `{ ok: false, error: 'report upload is disabled in this build' }` without a request. |
| Relay (cloud director and cells) | `https://relay.onorca.dev`, `https://relay-c1.onorca.dev`, `relay-c2`, `relay-staging`, `c1.relay-staging`, `relay-old` (desktop-side defaults; the phone reads them from a pairing offer) | `src/transport/pairing.ts` refuses any offer that carries a `relay` block, so the relay paths are not reachable from a scanned or pasted code. The relay code remains in the tree, unreachable. |
| Telemetry / crash upload | none in dependencies (no Sentry, PostHog, Firebase Analytics) | Nothing to remove; `SENTRY_DISABLE_AUTO_UPLOAD=true` is set for the build as a guard. |
| OTA / web-bundle download | `expo-updates` is not a dependency; the web shell loads the desktop's bundle over the paired LAN link, not from a cloud URL | Nothing to remove. `build.sh` fails if the APK manifest carries an update URL. |

### Hostnames that remain in the source (not removed)

These are static links or non-Stably endpoints. The app code does not request them, except where noted.

- `https://www.onorca.dev/privacy` (Settings), `https://www.onorca.dev/docs/*` (feature wall), `https://github.com/stablyai/orca` and its releases page (About, protocol-block screen). User-tap links, not contacted by the app.
- `https://dns.google/resolve?name=example.com&type=A` (`src/diagnostics/use-troubleshoot-diagnostics.ts`): a connectivity probe on the troubleshoot screen. Not Stably; left in place.
- `https://www.onorca.dev/...` and `https://onorca.dev` in the iOS podspecs (`mobile/modules/*/ios/*.podspec`). Not part of the Android APK.

`build.sh` refuses to produce an APK whose Hermes bundle contains any removed endpoint (the `REMOVED_HOSTS` list in
`build.sh`). The check is a byte grep: Hermes bytecode keeps string literals, so a removed URL in the code is visible.

## Signing

- Keystore: `~/.config/agenthub-android/agenthub-release.p12` (directory 700, file 600). PKCS12, RSA 4096, alias `agenthub`,
  validity 36500 days. Created by `build.sh keystore`, never committed.
- Secrets: the store password is in systemd-creds as `agenthub-android-keystore`
  (`/opt/homelab-creds/agenthub-android-keystore.cred`); an encrypted copy of the keystore file is
  `agenthub-android-keystore-file` (`/opt/homelab-creds/agenthub-android-keystore-file.cred`). `build.sh` restores the
  keystore from the second when it is missing and reads the password from the first. `AGENTHUB_KEYSTORE_PASSWORD`
  overrides the password. The password is never printed.
- Signing is injected by `signing.init.gradle` (passed with `gradlew -I`); the app's `build.gradle` is not edited.
- Certificate SHA-256: printed by `build.sh keystore` and by `verify` (apksigner's signer digest must equal it).
- Keystore loss means a new signing identity: an installed copy cannot be updated by an APK signed with a different key.

## Verification (run by `build.sh`)

1. `apksigner verify --print-certs` passes, and the signer digest equals the SHA-256 of the Agent Hub keystore certificate.
2. `aapt dump badging`: `package: name='dev.yocoms.agenthub'`, label `Agent Hub`.
3. Native ABIs in the APK equal `AGENTHUB_ANDROID_ARCHS` (default `arm64-v8a`).
4. No `google-services` entry in the zip listing; no Firebase resource values (`google_app_id`, `gcm_defaultSenderId`, ...).
5. `AndroidManifest.xml` has no `u.expo.dev` or `EXPO_UPDATE_URL`.
6. `assets/index.android.bundle` (Hermes) contains none of the `REMOVED_HOSTS` and contains the `agenthub://` pairing scheme.
7. `SHA256SUMS` written and verified.

## Crypto note

The Orca phone channel is classical: X25519 key agreement with XSalsa20-Poly1305 (`nacl.box`). It is acceptable for this
spike only because it runs inside WireGuard, which is also classical. A hybrid ML-KEM upgrade of the channel is a later
ticket (agent-hub #6). The homelab policy (`knowledge/policies/cryptography.md`) requires the post-quantum construction
for new key exchange; this build states the exception rather than assuming it.

## Limits

- Not installed or run on a device. Verified only by the checks above.
- Cleartext HTTP stays enabled (`android.usesCleartextTraffic: true`): the direct pairing endpoint is `ws://`.
- `expo-dev-client` remains a dependency, so the release APK still contains the dev launcher.
- Remote push is off: no OS notifications while the process is not alive, no push-driven badges.
- The unit tests for the changed modules were updated to the disabled behavior (`push-token.test.ts`,
  `connection-diagnostics-submission.test.ts`, `mobile-relay-pairing-offer.test.ts`); the test suite was not run here.
