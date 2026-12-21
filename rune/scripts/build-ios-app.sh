#!/usr/bin/env bash
# Build, bundle, sign, and optionally package Micro DAW as an iPadOS/iOS `.app` (or `.ipa`).
#
# Usage:
#   rune/scripts/build-ios-app.sh [options]
#
# Options:
#   --target <mode>               Target: sim (default), device, or sim-x86_64
#   --debug                       Build debug profile (default for sim)
#   --release                     Build release profile (default for device)
#   --bundle-id <id>              CFBundleIdentifier (default: com.yemirhan.micro-daw)
#   --sign <identity>             codesign identity (default: "-" ad-hoc on sim; none on device)
#   --no-sign                     Skip codesign
#   --provisioning-profile <path> Embed .mobileprovision as embedded.mobileprovision
#   --entitlements <path>         Entitlements plist passed to codesign
#   --ipa                         Package Payload/Micro DAW.app into <out>/Micro DAW.ipa
#   --ipa-out <path>              Package .ipa at explicit path (implies --ipa)
#   --out <dir>                   Output directory (default: rune/dist/ios)
#   -h, --help                    Show this help and exit
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
REPO_ROOT="$(cd "$ROOT/.." && pwd)"
MANIFEST_PATH="$ROOT/Cargo.toml"
PKG="mdaw-app"
BIN_NAME="micro-daw"
APP_NAME="Micro DAW"
DISPLAY_NAME="Micro DAW"
BUNDLE_ID="com.yemirhan.micro-daw"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)"
[ -n "$VERSION" ] || VERSION="0.1.0"
BUILD_NUMBER="$VERSION"
DEPLOYMENT_TARGET="${IPHONEOS_DEPLOYMENT_TARGET:-15.0}"
ICON_PATH="$REPO_ROOT/docs/images/icon.png"

TARGET_MODE="sim"
PROFILE=""
SIGN_IDENTITY=""
SIGN_SET=0
NO_SIGN=0
PROVISIONING_PROFILE=""
ENTITLEMENTS=""
MAKE_IPA=0
IPA_OUT=""
OUT_DIR="$ROOT/dist/ios"

CLEANUP_PATHS=()
cleanup() {
  local p
  for p in "${CLEANUP_PATHS[@]+"${CLEANUP_PATHS[@]}"}"; do
    rm -rf "$p"
  done
}
trap cleanup EXIT

usage() {
  sed -n '2,19p' "$0" | sed 's/^# \{0,1\}//'
}

die() {
  echo "build-ios-app: $*" >&2
  exit 1
}

xml_escape() {
  printf '%s' "$1" | sed -e 's/&/\&amp;/g' -e 's/</\&lt;/g' -e 's/>/\&gt;/g' -e 's/"/\&quot;/g' -e "s/'/\&apos;/g"
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --target)
      shift
      [ "$#" -gt 0 ] || die "--target requires a value"
      TARGET_MODE="$1"
      ;;
    --debug)
      PROFILE="debug"
      ;;
    --release)
      PROFILE="release"
      ;;
    --bundle-id)
      shift
      [ "$#" -gt 0 ] || die "--bundle-id requires a value"
      BUNDLE_ID="$1"
      ;;
    --sign)
      shift
      [ "$#" -gt 0 ] || die "--sign requires a value"
      SIGN_IDENTITY="$1"
      SIGN_SET=1
      ;;
    --no-sign)
      NO_SIGN=1
      ;;
    --provisioning-profile)
      shift
      [ "$#" -gt 0 ] || die "--provisioning-profile requires a value"
      PROVISIONING_PROFILE="$1"
      ;;
    --entitlements)
      shift
      [ "$#" -gt 0 ] || die "--entitlements requires a value"
      ENTITLEMENTS="$1"
      ;;
    --ipa)
      MAKE_IPA=1
      ;;
    --ipa-out)
      shift
      [ "$#" -gt 0 ] || die "--ipa-out requires a value"
      MAKE_IPA=1
      IPA_OUT="$1"
      ;;
    --out)
      shift
      [ "$#" -gt 0 ] || die "--out requires a value"
      OUT_DIR="$1"
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      die "unknown option: $1 (pass --help for usage)"
      ;;
  esac
  shift
done

IS_SIM=0
case "$TARGET_MODE" in
  sim|simulator)
    RUST_TARGET="aarch64-apple-ios-sim"
    IS_SIM=1
    ;;
  sim-x86_64)
    RUST_TARGET="x86_64-apple-ios-sim"
    IS_SIM=1
    ;;
  device)
    RUST_TARGET="aarch64-apple-ios"
    IS_SIM=0
    ;;
  *)
    die "unsupported --target value: $TARGET_MODE (expected sim, device, or sim-x86_64)"
    ;;
esac

if [ -z "$PROFILE" ]; then
  if [ "$IS_SIM" -eq 1 ]; then
    PROFILE="debug"
  else
    PROFILE="release"
  fi
fi

if [ "$(uname -s)" != "Darwin" ]; then
  die "macOS with Xcode is required to build and bundle iOS apps"
fi

CARGO_BIN="${CARGO:-cargo}"
TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"

if command -v rustup >/dev/null 2>&1; then
  if ! rustup target list --installed | grep -qx "$RUST_TARGET"; then
    die "missing Rust target: $RUST_TARGET. Install with: rustup target add $RUST_TARGET"
  fi
fi

CARGO_ARGS=(--manifest-path "$MANIFEST_PATH" --target "$RUST_TARGET" -p "$PKG" --bin "$BIN_NAME")
[ "$PROFILE" = "release" ] && CARGO_ARGS+=(--release)

export IPHONEOS_DEPLOYMENT_TARGET="$DEPLOYMENT_TARGET"
echo "[ios-app] cargo build ($RUST_TARGET, $PROFILE, version $VERSION, iOS $DEPLOYMENT_TARGET)"
(cd "$ROOT" && "$CARGO_BIN" build "${CARGO_ARGS[@]}")

EXEC_SRC="$TARGET_DIR/$RUST_TARGET/$PROFILE/$BIN_NAME"
[ -f "$EXEC_SRC" ] || die "expected binary not found: $EXEC_SRC"

mkdir -p "$OUT_DIR"
APP_DIR="$OUT_DIR/${APP_NAME}.app"
rm -rf "$APP_DIR"
mkdir -p "$APP_DIR"

cp "$EXEC_SRC" "$APP_DIR/$BIN_NAME"
chmod +x "$APP_DIR/$BIN_NAME"
printf 'APPL????' >"$APP_DIR/PkgInfo"

ICON_PLIST_FRAGMENT=""
if [ -f "$ICON_PATH" ]; then
  if command -v sips >/dev/null 2>&1; then
    sips -z 120 120 "$ICON_PATH" --out "$APP_DIR/AppIcon60x60@2x.png" >/dev/null
    sips -z 180 180 "$ICON_PATH" --out "$APP_DIR/AppIcon60x60@3x.png" >/dev/null
    sips -z 152 152 "$ICON_PATH" --out "$APP_DIR/AppIcon76x76@2x.png" >/dev/null
    sips -z 167 167 "$ICON_PATH" --out "$APP_DIR/AppIcon83.5x83.5@2x.png" >/dev/null
  else
    cp "$ICON_PATH" "$APP_DIR/AppIcon60x60@2x.png"
    cp "$ICON_PATH" "$APP_DIR/AppIcon60x60@3x.png"
    cp "$ICON_PATH" "$APP_DIR/AppIcon76x76@2x.png"
    cp "$ICON_PATH" "$APP_DIR/AppIcon83.5x83.5@2x.png"
  fi
  ICON_PLIST_FRAGMENT='    <key>CFBundleIcons</key>
    <dict>
        <key>CFBundlePrimaryIcon</key>
        <dict>
            <key>CFBundleIconFiles</key>
            <array>
                <string>AppIcon60x60</string>
            </array>
        </dict>
    </dict>
    <key>CFBundleIcons~ipad</key>
    <dict>
        <key>CFBundlePrimaryIcon</key>
        <dict>
            <key>CFBundleIconFiles</key>
            <array>
                <string>AppIcon60x60</string>
                <string>AppIcon76x76</string>
                <string>AppIcon83.5x83.5</string>
            </array>
        </dict>
    </dict>'
else
  echo "[ios-app] warning: icon not found at $ICON_PATH; continuing without app icon" >&2
fi

ESC_EXEC="$(xml_escape "$BIN_NAME")"
ESC_BUNDLE_ID="$(xml_escape "$BUNDLE_ID")"
ESC_APP_NAME="$(xml_escape "$APP_NAME")"
ESC_DISPLAY_NAME="$(xml_escape "$DISPLAY_NAME")"
ESC_VERSION="$(xml_escape "$VERSION")"
ESC_BUILD="$(xml_escape "$BUILD_NUMBER")"
ESC_MIN_OS="$(xml_escape "$DEPLOYMENT_TARGET")"

if [ "$RUST_TARGET" = "x86_64-apple-ios-sim" ]; then
  REQ_CAPS='        <string>metal</string>'
else
  REQ_CAPS='        <string>arm64</string>
        <string>metal</string>'
fi

cat >"$APP_DIR/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>en</string>
    <key>CFBundleDisplayName</key>
    <string>${ESC_DISPLAY_NAME}</string>
    <key>CFBundleExecutable</key>
    <string>${ESC_EXEC}</string>
    <key>CFBundleIdentifier</key>
    <string>${ESC_BUNDLE_ID}</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>${ESC_APP_NAME}</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>${ESC_VERSION}</string>
    <key>CFBundleVersion</key>
    <string>${ESC_BUILD}</string>
    <key>LSRequiresIPhoneOS</key>
    <true/>
    <key>MinimumOSVersion</key>
    <string>${ESC_MIN_OS}</string>
    <key>CADisableMinimumFrameDurationOnPhone</key>
    <true/>
    <key>UIApplicationSupportsIndirectInputEvents</key>
    <true/>
    <key>UIApplicationSceneManifest</key>
    <dict>
        <key>UIApplicationSupportsMultipleScenes</key>
        <false/>
        <key>UISceneConfigurations</key>
        <dict>
            <key>UIWindowSceneSessionRoleApplication</key>
            <array>
                <dict>
                    <key>UISceneConfigurationName</key>
                    <string>Default Configuration</string>
                    <key>UISceneDelegateClassName</key>
                    <string>RuneIosSceneDelegate</string>
                </dict>
            </array>
        </dict>
    </dict>
    <key>UIDeviceFamily</key>
    <array>
        <integer>2</integer>
    </array>
    <key>UILaunchScreen</key>
    <dict/>
    <key>UIRequiredDeviceCapabilities</key>
    <array>
${REQ_CAPS}
    </array>
    <key>UIRequiresFullScreen</key>
    <false/>
    <key>UISupportedInterfaceOrientations~ipad</key>
    <array>
        <string>UIInterfaceOrientationLandscapeLeft</string>
        <string>UIInterfaceOrientationLandscapeRight</string>
        <string>UIInterfaceOrientationPortrait</string>
        <string>UIInterfaceOrientationPortraitUpsideDown</string>
    </array>
    <key>UIBackgroundModes</key>
    <array>
        <string>audio</string>
    </array>
    <key>NSMicrophoneUsageDescription</key>
    <string>Micro DAW uses the microphone or audio interface input for recording audio tracks and the tuner.</string>
    <key>UIFileSharingEnabled</key>
    <true/>
    <key>LSSupportsOpeningDocumentsInPlace</key>
    <true/>
    <key>CFBundleDocumentTypes</key>
    <array>
        <dict>
            <key>CFBundleTypeName</key>
            <string>Micro DAW Project</string>
            <key>CFBundleTypeRole</key>
            <string>Editor</string>
            <key>LSHandlerRank</key>
            <string>Owner</string>
            <key>LSItemContentTypes</key>
            <array>
                <string>com.yemirhan.micro-daw.project</string>
            </array>
        </dict>
    </array>
    <key>UTExportedTypeDeclarations</key>
    <array>
        <dict>
            <key>UTTypeConformsTo</key>
            <array>
                <string>public.json</string>
                <string>public.data</string>
            </array>
            <key>UTTypeDescription</key>
            <string>Micro DAW Project</string>
            <key>UTTypeIdentifier</key>
            <string>com.yemirhan.micro-daw.project</string>
            <key>UTTypeTagSpecification</key>
            <dict>
                <key>public.filename-extension</key>
                <array>
                    <string>mdaw</string>
                </array>
            </dict>
        </dict>
    </array>
${ICON_PLIST_FRAGMENT}
</dict>
</plist>
EOF

cat >"$APP_DIR/PrivacyInfo.xcprivacy" <<'EOF'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>NSPrivacyTracking</key>
    <false/>
    <key>NSPrivacyTrackingDomains</key>
    <array/>
    <key>NSPrivacyCollectedDataTypes</key>
    <array/>
    <key>NSPrivacyAccessedAPITypes</key>
    <array/>
</dict>
</plist>
EOF

if command -v plutil >/dev/null 2>&1; then
  plutil -lint "$APP_DIR/Info.plist" >/dev/null
  plutil -lint "$APP_DIR/PrivacyInfo.xcprivacy" >/dev/null
fi

if [ -n "$PROVISIONING_PROFILE" ]; then
  [ -f "$PROVISIONING_PROFILE" ] || die "provisioning profile not found: $PROVISIONING_PROFILE"
  cp "$PROVISIONING_PROFILE" "$APP_DIR/embedded.mobileprovision"
  if [ -z "$ENTITLEMENTS" ] && [ "$IS_SIM" -eq 0 ]; then
    AUTO_ENT="$(mktemp "${TMPDIR:-/tmp}/mdaw-ios-entitlements.XXXXXX.plist")"
    CLEANUP_PATHS+=("$AUTO_ENT")
    python3 - "$PROVISIONING_PROFILE" "$BUNDLE_ID" "$AUTO_ENT" <<'PY'
import plistlib, subprocess, sys
profile_path, bundle_id, out_path = sys.argv[1], sys.argv[2], sys.argv[3]
xml = subprocess.check_output(["security", "cms", "-D", "-i", profile_path], stderr=subprocess.DEVNULL)
data = plistlib.loads(xml)
ent = dict(data.get("Entitlements", {}))
app_id = ent.get("application-identifier", "")
if app_id.endswith(".*"):
    ent["application-identifier"] = app_id[:-1] + bundle_id
if "keychain-access-groups" in ent:
    ent["keychain-access-groups"] = [
        (g[:-1] + bundle_id) if isinstance(g, str) and g.endswith(".*") else g
        for g in ent["keychain-access-groups"]
    ]
with open(out_path, "wb") as f:
    plistlib.dump(ent, f)
PY
    ENTITLEMENTS="$AUTO_ENT"
  fi
fi

if [ "$NO_SIGN" -eq 0 ]; then
  if [ "$SIGN_SET" -eq 0 ] && [ "$IS_SIM" -eq 1 ]; then
    SIGN_IDENTITY="-"
  fi
  if [ -n "$SIGN_IDENTITY" ]; then
    SIGN_ARGS=(--force --sign "$SIGN_IDENTITY")
    if [ "$SIGN_IDENTITY" = "-" ]; then
      SIGN_ARGS+=(--timestamp=none)
    fi
    if [ -n "$ENTITLEMENTS" ]; then
      [ -f "$ENTITLEMENTS" ] || die "entitlements plist not found: $ENTITLEMENTS"
      SIGN_ARGS+=(--entitlements "$ENTITLEMENTS")
    fi
    echo "[ios-app] codesign ($SIGN_IDENTITY)"
    codesign "${SIGN_ARGS[@]}" "$APP_DIR"
    codesign --verify --strict "$APP_DIR"
  else
    echo "[ios-app] note: skipping codesign for device bundle (pass --sign <identity> to sign for device)."
  fi
fi

echo "[ios-app] built app bundle: $APP_DIR"

if [ "$MAKE_IPA" -eq 1 ]; then
  command -v zip >/dev/null 2>&1 || die "zip not found (required for --ipa)"
  [ -n "$IPA_OUT" ] || IPA_OUT="$OUT_DIR/${APP_NAME}.ipa"
  mkdir -p "$(dirname "$IPA_OUT")"
  IPA_ABS="$(cd "$(dirname "$IPA_OUT")" && pwd)/$(basename "$IPA_OUT")"
  IPA_STAGE="$(mktemp -d "${TMPDIR:-/tmp}/mdaw-ios-ipa.XXXXXX")"
  CLEANUP_PATHS+=("$IPA_STAGE")
  mkdir -p "$IPA_STAGE/Payload"
  cp -R "$APP_DIR" "$IPA_STAGE/Payload/${APP_NAME}.app"
  rm -f "$IPA_ABS"
  (cd "$IPA_STAGE" && zip -qry "$IPA_ABS" Payload)
  echo "[ios-app] built IPA: $IPA_ABS"
fi
