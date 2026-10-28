#!/usr/bin/env bash
# Build the Agent Hub Android release APK (see fork/android/README.md).
#
#   fork/android/build.sh keystore   create the release keystore and store its secrets with systemd-creds (once)
#   fork/android/build.sh [build]    build dist/android/agenthub-<version>.apk, verify it, write SHA256SUMS
#   fork/android/build.sh verify     verify the APK already in the output directory
#
# Environment:
#   FORK_REF                    git ref to build (default: main). The build runs on a `git archive` snapshot of that
#                               commit under $CACHE/work/<sha>; the live worktree is never built in place.
#   AGENTHUB_ANDROID_CACHE      root for snapshots, Gradle/pnpm caches, logs and output
#                               (default: ~/.cache/agenthub-android). Output: $CACHE/dist/android.
#   AGENTHUB_ANDROID_KEY_DIR    keystore directory (default: ~/.config/agenthub-android, mode 700).
#   AGENTHUB_ANDROID_ARCHS      native ABI list (default: arm64-v8a). The emulator build is AGENTHUB_ANDROID_ARCHS=x86_64.
#   AGENTHUB_KEYSTORE_PASSWORD  keystore password. Default: decrypted from systemd-creds (sudo -n).
#   ANDROID_BUILD_TOOLS         host build-tools for apksigner and aapt (default: ~/Android/Sdk/build-tools/35.0.0).
#   AGENTHUB_E2E                1: E2E build for the Detox suite (fork/e2e/run.sh). Also assembles the androidTest APK;
#                               both APKs are copied to $OUT_DIR/e2e/. The Detox wiring is mobile/plugins/detox-android.js.
set -euo pipefail

SELF="$(readlink -f "${BASH_SOURCE[0]}")"
HERE="$(dirname "$SELF")"

# ---- pinned inputs ----
IMAGE=localhost/agenthub-android:bookworm           # built from fork/android/Containerfile (pinned there)
APP_DIR=mobile
PACKAGE_ID=dev.yocoms.agenthub
APP_NAME="Agent Hub"
KEY_ALIAS=agenthub
CRED_PASSWORD_NAME=agenthub-android-keystore                                  # systemd-creds name
CRED_PASSWORD_FILE=/opt/homelab-creds/agenthub-android-keystore.cred
CRED_KEYSTORE_NAME=agenthub-android-keystore-file                             # systemd-creds name
CRED_KEYSTORE_FILE=/opt/homelab-creds/agenthub-android-keystore-file.cred
CONTAINER_KEYSTORE=/run/agenthub/release.p12
GRADLE_JVM_ARGS="-Xmx6144m -XX:MaxMetaspaceSize=1024m -Dfile.encoding=UTF-8"
# The host passes BUILD_ARCHS into the container (-e BUILD_ARCHS); keep it there instead of re-reading the
# host-only AGENTHUB_ANDROID_ARCHS, which the container does not receive.
BUILD_ARCHS="${BUILD_ARCHS:-${AGENTHUB_ANDROID_ARCHS:-arm64-v8a}}"

CACHE="${AGENTHUB_ANDROID_CACHE:-$HOME/.cache/agenthub-android}"
KEY_DIR="${AGENTHUB_ANDROID_KEY_DIR:-$HOME/.config/agenthub-android}"
KEYSTORE="$KEY_DIR/agenthub-release.p12"
BUILD_TOOLS="${ANDROID_BUILD_TOOLS:-$HOME/Android/Sdk/build-tools/35.0.0}"
# One output directory per ABI set, so an emulator build never replaces the phone APK.
if [[ "$BUILD_ARCHS" == "arm64-v8a" ]]; then OUT_DIR="$CACHE/dist/android"; else OUT_DIR="$CACHE/dist/android-${BUILD_ARCHS//,/-}"; fi
# E2E mode (AGENTHUB_E2E=1): also assemble the androidTest APK for the Detox suite into $E2E_DIR.
E2E="${AGENTHUB_E2E:-0}"
E2E_DIR="$OUT_DIR/e2e"

# Hostnames of Stably's cloud services and the update/feedback endpoints this build removed. None may appear in the
# Hermes bundle. Pre-removal sources are listed in fork/android/README.md.
REMOVED_HOSTS=(
  'www.onorca.dev/v1/feedback'
  'itunes.apple.com/lookup'
  'api.github.com/repos/stablyai/orca'
  'relay.onorca.dev'
  'relay-c1.onorca.dev'
  'relay-c2.onorca.dev'
  'relay-staging.onorca.dev'
  'c1.relay-staging.onorca.dev'
  'relay-old.onorca.dev'
  'login.onorca.dev'
  'push.onorca.dev'
  'connector.onorca.dev'
  'share.onorca.dev'
)

log() { printf '[agenthub-android] %s\n' "$*" >&2; }
die() { printf '[agenthub-android] ERROR: %s\n' "$*" >&2; exit 1; }

# ---- keystore ----

# The keystore password: the environment if set, else the systemd-creds store (same pattern as the other fork).
keystore_password() {
  if [[ -n "${AGENTHUB_KEYSTORE_PASSWORD:-}" ]]; then
    printf '%s' "$AGENTHUB_KEYSTORE_PASSWORD"
  else
    sudo -n systemd-creds decrypt --name="$CRED_PASSWORD_NAME" "$CRED_PASSWORD_FILE" - \
      || die "cannot decrypt the keystore password from $CRED_PASSWORD_FILE"
  fi
}

# SHA-256 of the DER signing certificate: the same value apksigner prints as the signer digest.
cert_sha256() {
  local pw tmp
  pw="$(keystore_password)"
  tmp="$(mktemp "$CACHE/tmp/cert.XXXXXX")"
  AGENTHUB_KEYSTORE_PASSWORD="$pw" keytool -exportcert -keystore "$KEYSTORE" -storetype PKCS12 \
    -alias "$KEY_ALIAS" -storepass:env AGENTHUB_KEYSTORE_PASSWORD -file "$tmp" >/dev/null
  sha256sum "$tmp" | cut -d' ' -f1
  rm -f "$tmp"
}

make_keystore() {
  [[ ! -e "$KEYSTORE" ]] || die "keystore already exists: $KEYSTORE (not overwriting)"
  command -v keytool >/dev/null || die "keytool not found (JDK 17 or newer)"
  mkdir -p "$KEY_DIR" "$CACHE/tmp"
  chmod 700 "$KEY_DIR"
  local pw
  pw="$(head -c 36 /dev/urandom | base64 -w0)"
  (
    umask 077
    AGENTHUB_STOREPASS="$pw" keytool -genkeypair -keystore "$KEYSTORE" -storetype PKCS12 \
      -storepass:env AGENTHUB_STOREPASS -alias "$KEY_ALIAS" -keyalg RSA -keysize 4096 -validity 36500 \
      -dname "CN=Agent Hub Android release, O=yocoms homelab" -noprompt
  )
  chmod 600 "$KEYSTORE"
  printf '%s' "$pw" | sudo -n systemd-creds encrypt --name="$CRED_PASSWORD_NAME" - "$CRED_PASSWORD_FILE" \
    || die "failed to store the keystore password with systemd-creds"
  sudo -n systemd-creds encrypt --name="$CRED_KEYSTORE_NAME" - "$CRED_KEYSTORE_FILE" <"$KEYSTORE" \
    || die "failed to store the keystore file with systemd-creds"
  log "keystore: $KEYSTORE"
  log "cert SHA-256: $(cert_sha256)"
}

# Restores the keystore file from systemd-creds when it is missing on this host.
ensure_keystore() {
  if [[ ! -f "$KEYSTORE" ]]; then
    mkdir -p "$KEY_DIR"
    chmod 700 "$KEY_DIR"
    log "restoring $KEYSTORE from systemd-creds"
    (
      umask 077
      sudo -n systemd-creds decrypt --name="$CRED_KEYSTORE_NAME" "$CRED_KEYSTORE_FILE" - >"$KEYSTORE.part"
    ) || die "cannot decrypt the keystore file from $CRED_KEYSTORE_FILE"
    mv -f "$KEYSTORE.part" "$KEYSTORE"
  fi
  chmod 600 "$KEYSTORE"
  AGENTHUB_KEYSTORE_PASSWORD="$(keystore_password)" keytool -list -keystore "$KEYSTORE" -storetype PKCS12 \
    -storepass:env AGENTHUB_KEYSTORE_PASSWORD >/dev/null || die "the keystore password does not open $KEYSTORE"
}

# ---- host: snapshot, image, container ----

snapshot() {
  local repo sha
  repo="$(git -C "$HERE" rev-parse --show-toplevel)"
  sha="$(git -C "$repo" rev-parse --verify --quiet "${FORK_REF:-main}^{commit}")" \
    || die "FORK_REF=${FORK_REF:-main} does not resolve in $repo"
  WORK="$CACHE/work/$sha"
  if [[ ! -f "$WORK/.snapshot-ok" ]]; then
    log "exporting $sha to $WORK"
    rm -rf "$WORK"
    mkdir -p "$WORK"
    git -C "$repo" archive --format=tar "$sha" | tar -x -C "$WORK"
    touch "$WORK/.snapshot-ok"
  fi
  FORK_SHA="$sha"
}

build_image() {
  log "image: $IMAGE"
  podman build -q -t "$IMAGE" -f "$HERE/Containerfile" "$HERE" >"$CACHE/logs/image.log" 2>&1 \
    || die "podman build failed, see $CACHE/logs/image.log"
}

# Runs the whole Android build inside the image: pnpm install, expo prebuild, Gradle.
run_container() {
  local pw
  pw="$(keystore_password)"
  export AGENTHUB_KEYSTORE_PASSWORD="$pw"
  mkdir -p "$CACHE/home" "$CACHE/tmp" "$CACHE/gradle" "$CACHE/pnpm-store" "$CACHE/npm-cache" "$CACHE/logs" "$OUT_DIR"
  log "building in $IMAGE (logs: $CACHE/logs/android-build.log)"
  podman run --rm --userns=keep-id --user "$(id -u):$(id -g)" --security-opt label=disable \
    -v "$CACHE:$CACHE" \
    -v "$KEYSTORE:$CONTAINER_KEYSTORE:ro" \
    -w "$WORK" \
    -e HOME="$CACHE/home" -e TMPDIR="$CACHE/tmp" -e GRADLE_USER_HOME="$CACHE/gradle" \
    -e PNPM_HOME="$CACHE/home/.pnpm" -e npm_config_store_dir="$CACHE/pnpm-store" -e npm_config_cache="$CACHE/npm-cache" \
    -e WORK="$WORK" -e OUT="$OUT_DIR" -e VERSION="$VERSION" -e BUILD_ARCHS="$BUILD_ARCHS" -e AGENTHUB_E2E="$E2E" \
    -e EXPO_PUBLIC_AGENTHUB_E2E="$E2E" \
    -e AGENTHUB_KEYSTORE="$CONTAINER_KEYSTORE" -e AGENTHUB_KEY_ALIAS="$KEY_ALIAS" \
    -e AGENTHUB_KEYSTORE_PASSWORD \
    -e GRADLE_JVM_ARGS="$GRADLE_JVM_ARGS" \
    -e CI=1 \
    -e ONNXRUNTIME_NODE_INSTALL_CUDA=skip \
    -e SENTRY_DISABLE_AUTO_UPLOAD=true \
    "$IMAGE" bash "$WORK/fork/android/build.sh" _in_container >"$CACHE/logs/android-build.log" 2>&1 \
    || die "Android build failed, see $CACHE/logs/android-build.log"
}

# ---- container: runs inside $IMAGE with WORK, OUT, VERSION, BUILD_ARCHS and the signing variables set ----

in_container() {
  cd "$WORK/$APP_DIR"
  echo "[agenthub-android] pnpm install (frozen lockfile)"
  pnpm install --frozen-lockfile
  echo "[agenthub-android] expo prebuild (android)"
  node_modules/.bin/expo prebuild --platform android --no-install --clean
  # Native ABIs and Gradle heap: set in the generated gradle.properties, the app's source is not edited.
  sed -i -e "s/^reactNativeArchitectures=.*/reactNativeArchitectures=${BUILD_ARCHS}/" \
    -e "s|^org.gradle.jvmargs=.*|org.gradle.jvmargs=${GRADLE_JVM_ARGS}|" android/gradle.properties
  grep -qx "reactNativeArchitectures=${BUILD_ARCHS}" android/gradle.properties \
    || { echo "[agenthub-android] reactNativeArchitectures not set in android/gradle.properties" >&2; exit 1; }
  cd android
  local gradle_tasks=(:app:assembleRelease)
  local gradle_props=()
  if [[ "${AGENTHUB_E2E:-0}" == 1 ]]; then
    # Detox instruments the release variant: app/build.gradle reads testBuildType (plugins/detox-android.js).
    gradle_tasks+=(:app:assembleAndroidTest)
    gradle_props+=(-DtestBuildType=release)
  fi
  echo "[agenthub-android] gradle ${gradle_tasks[*]} (ABIs: $BUILD_ARCHS)"
  ./gradlew --no-daemon --console=plain "${gradle_props[@]}" -I "$WORK/fork/android/signing.init.gradle" \
    "${gradle_tasks[@]}" -x lintVitalRelease -x lintVitalAnalyzeRelease
  local apk="app/build/outputs/apk/release/app-release.apk"
  [[ -f "$apk" ]] || { echo "[agenthub-android] missing $apk" >&2; exit 1; }
  cp -f "$apk" "$OUT/agenthub-$VERSION.apk"
  echo "[agenthub-android] wrote $OUT/agenthub-$VERSION.apk"
  if [[ "${AGENTHUB_E2E:-0}" == 1 ]]; then
    local test_apk="app/build/outputs/apk/androidTest/release/app-release-androidTest.apk"
    [[ -f "$test_apk" ]] || { echo "[agenthub-android] missing $test_apk" >&2; exit 1; }
    mkdir -p "$OUT/e2e"
    cp -f "$apk" "$OUT/e2e/agenthub-e2e.apk"
    cp -f "$test_apk" "$OUT/e2e/agenthub-e2e-androidTest.apk"
    echo "[agenthub-android] wrote $OUT/e2e/agenthub-e2e.apk and agenthub-e2e-androidTest.apk"
  fi
}

# ---- host: verification ----

verify_output() {
  mkdir -p "$CACHE/logs" "$CACHE/tmp"
  local apk="$OUT_DIR/agenthub-$VERSION.apk" apksigner aapt signer_digest keystore_digest bundle_tmp host
  apksigner="$BUILD_TOOLS/apksigner"
  aapt="$BUILD_TOOLS/aapt"
  [[ -x "$apksigner" && -x "$aapt" ]] || die "build-tools not found at $BUILD_TOOLS (set ANDROID_BUILD_TOOLS)"
  [[ -f "$apk" ]] || die "APK missing: $apk"

  # Signature: verifies, and the signer is the Agent Hub keystore.
  "$apksigner" verify --print-certs "$apk" >"$CACHE/logs/apksigner.txt" 2>&1 || die "apksigner verify failed"
  signer_digest="$(sed -n 's/^Signer #1 certificate SHA-256 digest: //p' "$CACHE/logs/apksigner.txt")"
  keystore_digest="$(cert_sha256)"
  [[ -n "$signer_digest" && "$signer_digest" == "$keystore_digest" ]] \
    || die "signer digest '$signer_digest' is not the Agent Hub keystore '$keystore_digest'"
  log "verify: signed by the Agent Hub keystore (SHA-256 $signer_digest)"

  # Identity.
  "$aapt" dump badging "$apk" >"$CACHE/logs/badging.txt"
  grep -q "^package: name='$PACKAGE_ID'" "$CACHE/logs/badging.txt" || die "aapt: package is not $PACKAGE_ID"
  grep -q "^application-label:'$APP_NAME'" "$CACHE/logs/badging.txt" || die "aapt: label is not '$APP_NAME'"
  log "verify: $(grep -m1 '^package:' "$CACHE/logs/badging.txt")"

  # Native ABIs in the APK are exactly BUILD_ARCHS.
  local abis expected
  abis="$(unzip -Z1 "$apk" | sed -n 's|^lib/\([^/]*\)/.*|\1|p' | sort -u | tr '\n' ' ')"
  expected="$(printf '%s\n' ${BUILD_ARCHS//,/ } | sort -u | tr '\n' ' ')"
  [[ "$abis" == "$expected" ]] || die "APK native ABIs '$abis' differ from '$expected'"
  log "verify: native ABIs: $abis"

  # No Firebase/Google services config: no google-services.json, no Firebase resource values.
  if unzip -l "$apk" | grep -qi 'google-services'; then die "APK contains a google-services file"; fi
  "$aapt" dump resources "$apk" >"$CACHE/logs/resources.txt"
  if grep -qE 'google_app_id|gcm_defaultSenderId|google_api_key|google_storage_bucket' "$CACHE/logs/resources.txt"; then
    die "APK resources carry Firebase configuration"
  fi
  log "verify: no google-services.json and no Firebase resource values"

  # Native manifest: no Expo update URL.
  "$aapt" dump xmltree "$apk" AndroidManifest.xml >"$CACHE/logs/manifest.txt"
  if grep -q 'u\.expo\.dev\|EXPO_UPDATE_URL' "$CACHE/logs/manifest.txt"; then die "AndroidManifest carries an update URL"; fi
  log "verify: manifest carries no update URL"

  # JS bundle (Hermes): no removed cloud endpoint; the pairing scheme is compiled in.
  bundle_tmp="$(mktemp "$CACHE/tmp/bundle.XXXXXX")"
  unzip -p "$apk" assets/index.android.bundle >"$bundle_tmp" || die "APK has no assets/index.android.bundle"
  for host in "${REMOVED_HOSTS[@]}"; do
    if grep -aq -- "$host" "$bundle_tmp"; then die "bundle still contains removed endpoint: $host"; fi
  done
  grep -aq 'agenthub://pair' "$bundle_tmp" || die "bundle lacks the agenthub:// pairing scheme"
  rm -f "$bundle_tmp"
  log "verify: bundle has none of the ${#REMOVED_HOSTS[@]} removed cloud endpoints"
  if [[ "$E2E" == 1 ]]; then
    verify_e2e
  fi

  (cd "$OUT_DIR" && sha256sum -- "agenthub-$VERSION.apk" >SHA256SUMS && sha256sum -c --quiet SHA256SUMS)
  log "APK: $apk ($(stat -c %s "$apk") bytes)"
  log "SHA256SUMS:"
  cat "$OUT_DIR/SHA256SUMS" >&2
}

# E2E mode: the androidTest APK instruments the release APK that verify_output has just checked; both are in $E2E_DIR.
verify_e2e() {
  local app="$E2E_DIR/agenthub-e2e.apk" test_apk="$E2E_DIR/agenthub-e2e-androidTest.apk"
  local aapt="$BUILD_TOOLS/aapt"
  [[ -f "$app" && -f "$test_apk" ]] || die "E2E APKs missing in $E2E_DIR"
  cmp -s "$app" "$OUT_DIR/agenthub-$VERSION.apk" || die "E2E app APK is not the verified release APK"
  "$aapt" dump xmltree "$test_apk" AndroidManifest.xml >"$CACHE/logs/e2e-test-manifest.txt"
  grep -q "targetPackage.*\"$PACKAGE_ID\"" "$CACHE/logs/e2e-test-manifest.txt" \
    || die "androidTest APK does not instrument $PACKAGE_ID"
  (cd "$E2E_DIR" && sha256sum -- agenthub-e2e.apk agenthub-e2e-androidTest.apk >SHA256SUMS && sha256sum -c --quiet SHA256SUMS)
  log "verify(e2e): $E2E_DIR (release app APK and androidTest APK instrumenting $PACKAGE_ID)"
}

build() {
  command -v podman >/dev/null || die "podman not found"
  command -v sudo >/dev/null || die "sudo not found"
  [[ "$E2E" == 0 || "$E2E" == 1 ]] || die "AGENTHUB_E2E must be 0 or 1, got '$E2E'"
  mkdir -p "$CACHE/logs" "$CACHE/tmp" "$CACHE/work" "$OUT_DIR"
  ensure_keystore
  snapshot
  VERSION="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["expo"]["version"])' "$WORK/$APP_DIR/app.json")"
  build_image
  rm -f "$OUT_DIR"/agenthub-*.apk "$OUT_DIR/SHA256SUMS"
  rm -rf "$E2E_DIR"
  run_container
  verify_output
}

main() {
  if [[ "${1:-}" == _in_container ]]; then
    in_container
    return
  fi
  case "${1:-build}" in
    keystore) make_keystore ;;
    build) build ;;
    verify)
      snapshot
      VERSION="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["expo"]["version"])' "$WORK/$APP_DIR/app.json")"
      verify_output
      ;;
    *) die "usage: $0 [keystore|build|verify]" ;;
  esac
}

main "$@"
