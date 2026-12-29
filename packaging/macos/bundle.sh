#!/usr/bin/env bash
# Build and package Turnout Code as a self-contained macOS `.app` bundle and `.dmg`.
#
# Bundles:
#   - `turnout-desktop` (main Tauri v2 GUI executable with embedded web UI)
#   - `turnoutd`        (sibling node daemon; exposed by Homebrew Cask and staged into Tart VMs)
#   - `turnout`         (CLI & interactive TUI; exposed by Homebrew Cask and emitted standalone too)
#
# Signing:
#   - Default: ad-hoc (`codesign --sign -`).
#   - If `APPLE_SIGNING_IDENTITY` is set (and not `-`), signs with Developer ID + Hardened Runtime
#     (`packaging/macos/entitlements.plist`) + secure timestamp.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
APP_NAME="Turnout Code"
BUNDLE_ID="dev.turnout.code"
MIN_MACOS="13.0"

SKIP_BUILD=0
ALLOW_NON_SYSTEM_DYLIBS=0
TARGET="aarch64-apple-darwin"
OUT_DIR="${ROOT}/dist/macos"
VERSION=""
BUNDLE_VERSION=""
COMMIT=""

usage() {
  cat <<'EOF'
Usage: packaging/macos/bundle.sh [options]
  --skip-build               Reuse existing apps/web/dist and release binaries
  --version <ver>            Display/release version (default: <cargo>-<YYYYMMDD>.<run>-<sha>)
  --bundle-version <ver>     Numeric CFBundleVersion (default: <YYYYMMDD>.<run>)
  --commit <sha>             Commit hash baked into TURNOUT_COMMIT (default: git rev-parse --short=12 HEAD)
  --target <triple>          Rust target triple (default: aarch64-apple-darwin)
  --out-dir <dir>            Output directory (default: dist/macos)
  --allow-non-system-dylibs  Warn instead of failing on non-Apple dylibs (local Nix builds)
EOF
}

while [ $# -gt 0 ]; do
  case "$1" in
    --skip-build) SKIP_BUILD=1; shift ;;
    --allow-non-system-dylibs) ALLOW_NON_SYSTEM_DYLIBS=1; shift ;;
    --version) VERSION="$2"; shift 2 ;;
    --bundle-version) BUNDLE_VERSION="$2"; shift 2 ;;
    --commit) COMMIT="$2"; shift 2 ;;
    --target) TARGET="$2"; shift 2 ;;
    --out-dir) OUT_DIR="$2"; shift 2 ;;
    -h|--help) usage; exit 0 ;;
    *) echo "unknown option: $1" >&2; usage >&2; exit 2 ;;
  esac
done

if [ "$(uname -s)" != "Darwin" ]; then
  echo "packaging/macos/bundle.sh must run on macOS" >&2
  exit 1
fi

BASE_VERSION="$(awk '/^\[workspace\.package\]/{s=1} s && /^version *=/{gsub(/"/,"",$3); print $3; exit}' "${ROOT}/Cargo.toml")"
if [ -z "$BASE_VERSION" ]; then
  echo "failed to read [workspace.package] version from Cargo.toml" >&2
  exit 1
fi

if [ -z "$COMMIT" ]; then
  COMMIT="$(git -C "$ROOT" rev-parse --short=12 HEAD 2>/dev/null || echo "dev")"
fi
SHORT_SHA="${COMMIT:0:7}"
DATE_UTC="$(date -u +%Y%m%d)"
RUN_NUM="${GITHUB_RUN_NUMBER:-0}"

if [ -z "$BUNDLE_VERSION" ]; then
  BUNDLE_VERSION="${DATE_UTC}.${RUN_NUM}"
fi
if [ -z "$VERSION" ]; then
  VERSION="${BASE_VERSION}-${DATE_UTC}.${RUN_NUM}-${SHORT_SHA}"
fi

case "$TARGET" in
  aarch64-apple-darwin) ARCH_LABEL="arm64"; EXPECTED_LIPO_ARCH="arm64" ;;
  x86_64-apple-darwin)  ARCH_LABEL="x86_64"; EXPECTED_LIPO_ARCH="x86_64" ;;
  *) echo "unsupported macOS target: $TARGET" >&2; exit 2 ;;
esac

export MACOSX_DEPLOYMENT_TARGET="$MIN_MACOS"
export TURNOUT_COMMIT="$COMMIT"

if [ "$SKIP_BUILD" -eq 0 ]; then
  echo "==> Building web UI (apps/web)"
  (cd "${ROOT}/apps/web" && pnpm install --frozen-lockfile && pnpm run build)

  echo "==> Building macOS release binaries (${TARGET}, commit=${COMMIT}, minOS=${MIN_MACOS})"
  (
    cd "$ROOT"
    cargo build --release --target "$TARGET" \
      -p turnout-desktop -p turnout-daemon -p turnout-cli \
      --features turnout-desktop/custom-protocol
  )
fi

BIN_DIR="${ROOT}/target/${TARGET}/release"
for bin in turnout-desktop turnoutd turnout; do
  if [ ! -x "${BIN_DIR}/${bin}" ]; then
    echo "missing release binary: ${BIN_DIR}/${bin}" >&2
    exit 1
  fi
done

mkdir -p "$OUT_DIR"
APP_DIR="${OUT_DIR}/${APP_NAME}.app"
CONTENTS="${APP_DIR}/Contents"
MACOS_DIR="${CONTENTS}/MacOS"
RESOURCES_DIR="${CONTENTS}/Resources"

rm -rf "$APP_DIR"
mkdir -p "$MACOS_DIR" "$RESOURCES_DIR"

echo "==> Assembling ${APP_NAME}.app"
for bin in turnout-desktop turnoutd turnout; do
  cp "${BIN_DIR}/${bin}" "${MACOS_DIR}/${bin}"
  chmod 755 "${MACOS_DIR}/${bin}"
  # Use Apple's native strip only (never Nix cctools strip, which corrupts macOS Mach-O binaries).
  if [ -x /usr/bin/strip ]; then
    /usr/bin/strip -x "${MACOS_DIR}/${bin}"
  fi
done

cp "${ROOT}/crates/desktop/icons/icon.icns" "${RESOURCES_DIR}/icon.icns"
printf 'APPL????' > "${CONTENTS}/PkgInfo"

cat > "${CONTENTS}/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDevelopmentRegion</key>
	<string>en</string>
	<key>CFBundleDisplayName</key>
	<string>${APP_NAME}</string>
	<key>CFBundleExecutable</key>
	<string>turnout-desktop</string>
	<key>CFBundleIconFile</key>
	<string>icon.icns</string>
	<key>CFBundleIdentifier</key>
	<string>${BUNDLE_ID}</string>
	<key>CFBundleInfoDictionaryVersion</key>
	<string>6.0</string>
	<key>CFBundleName</key>
	<string>${APP_NAME}</string>
	<key>CFBundlePackageType</key>
	<string>APPL</string>
	<key>CFBundleShortVersionString</key>
	<string>${BASE_VERSION}</string>
	<key>CFBundleVersion</key>
	<string>${BUNDLE_VERSION}</string>
	<key>LSApplicationCategoryType</key>
	<string>public.app-category.developer-tools</string>
	<key>LSMinimumSystemVersion</key>
	<string>${MIN_MACOS}</string>
	<key>NSHighResolutionCapable</key>
	<true/>
	<key>NSPrincipalClass</key>
	<string>NSApplication</string>
	<key>NSSupportsAutomaticGraphicsSwitching</key>
	<true/>
	<key>NSMicrophoneUsageDescription</key>
	<string>Turnout Code listens while you dictate a message.</string>
	<key>NSLocalNetworkUsageDescription</key>
	<string>Turnout Code connects to your Hub and local sandbox nodes on the network.</string>
	<key>NSAppleEventsUsageDescription</key>
	<string>Turnout Code uses Finder dialogs to pick project folders.</string>
	<key>TurnoutCommit</key>
	<string>${COMMIT}</string>
	<key>TurnoutReleaseVersion</key>
	<string>${VERSION}</string>
</dict>
</plist>
EOF

/usr/bin/plutil -lint "${CONTENTS}/Info.plist"

echo "==> Verifying architecture and dynamic libraries (no Homebrew/Nix collisions)"
for bin in turnout-desktop turnoutd turnout; do
  path="${MACOS_DIR}/${bin}"
  actual_arch="$(/usr/bin/lipo -archs "$path")"
  if [ "$actual_arch" != "$EXPECTED_LIPO_ARCH" ]; then
    echo "architecture mismatch for ${bin}: expected ${EXPECTED_LIPO_ARCH}, got ${actual_arch}" >&2
    exit 1
  fi
  bad_libs="$(/usr/bin/otool -L "$path" | tail -n +2 | awk '{print $1}' | grep -Ev '^(/System/Library/|/usr/lib/)' || true)"
  if [ -n "$bad_libs" ]; then
    echo "Non-system dynamic libraries linked into ${bin}:" >&2
    echo "$bad_libs" >&2
    if [ "$ALLOW_NON_SYSTEM_DYLIBS" -eq 0 ]; then
      echo "Refusing to ship non-portable macOS binaries (use Apple SDK/toolchain, or pass --allow-non-system-dylibs locally)." >&2
      exit 1
    fi
  fi
done

SIGN_IDENTITY="${APPLE_SIGNING_IDENTITY:-}"
SIGNED_MODE="adhoc"
if [ -n "$SIGN_IDENTITY" ] && [ "$SIGN_IDENTITY" != "-" ]; then
  SIGNED_MODE="developer-id"
  echo "==> Signing ${APP_NAME}.app with Developer ID (${SIGN_IDENTITY})"
  /usr/bin/codesign --force --options runtime --timestamp --sign "$SIGN_IDENTITY" "${MACOS_DIR}/turnout"
  /usr/bin/codesign --force --options runtime --timestamp --sign "$SIGN_IDENTITY" "${MACOS_DIR}/turnoutd"
  /usr/bin/codesign --force --options runtime --timestamp \
    --entitlements "${ROOT}/packaging/macos/entitlements.plist" \
    --sign "$SIGN_IDENTITY" \
    "$APP_DIR"
else
  echo "==> Ad-hoc signing ${APP_NAME}.app"
  /usr/bin/codesign --force --sign - "${MACOS_DIR}/turnout"
  /usr/bin/codesign --force --sign - "${MACOS_DIR}/turnoutd"
  /usr/bin/codesign --force --sign - "$APP_DIR"
fi

/usr/bin/codesign --verify --deep --strict --verbose=2 "$APP_DIR"

# Also emit standalone `turnout` CLI/TUI binary (already stripped, Apple-only verified, and signed).
STANDALONE_CLI_NAME="turnout-darwin-${ARCH_LABEL}"
STANDALONE_CLI_PATH="${OUT_DIR}/${STANDALONE_CLI_NAME}"
cp "${MACOS_DIR}/turnout" "$STANDALONE_CLI_PATH"
chmod 755 "$STANDALONE_CLI_PATH"
STANDALONE_CLI_SHA256="$(/usr/bin/shasum -a 256 "$STANDALONE_CLI_PATH" | awk '{print $1}')"
printf '%s  %s\n' "$STANDALONE_CLI_SHA256" "$STANDALONE_CLI_NAME" > "${STANDALONE_CLI_PATH}.sha256"

DMG_NAME="TurnoutCode-${VERSION}-${ARCH_LABEL}.dmg"
DMG_PATH="${OUT_DIR}/${DMG_NAME}"
STAGE_DIR="$(mktemp -d "${TMPDIR:-/tmp}/turnout-dmg.XXXXXX")"
trap 'rm -rf "$STAGE_DIR"' EXIT

cp -R "$APP_DIR" "${STAGE_DIR}/${APP_NAME}.app"
ln -s /Applications "${STAGE_DIR}/Applications"

echo "==> Creating ${DMG_NAME}"
rm -f "$DMG_PATH" "${DMG_PATH}.sha256"
/usr/bin/hdiutil create \
  -volname "$APP_NAME" \
  -srcfolder "$STAGE_DIR" \
  -ov \
  -format UDZO \
  -imagekey zlib-level=9 \
  "$DMG_PATH"

if [ "$SIGNED_MODE" = "developer-id" ]; then
  /usr/bin/codesign --force --timestamp --sign "$SIGN_IDENTITY" "$DMG_PATH"
fi

SHA256="$(/usr/bin/shasum -a 256 "$DMG_PATH" | awk '{print $1}')"
printf '%s  %s\n' "$SHA256" "$DMG_NAME" > "${DMG_PATH}.sha256"

cat > "${OUT_DIR}/metadata.env" <<EOF
VERSION=${VERSION}
BASE_VERSION=${BASE_VERSION}
BUNDLE_VERSION=${BUNDLE_VERSION}
COMMIT=${COMMIT}
ARCH=${ARCH_LABEL}
DMG_NAME=${DMG_NAME}
DMG_PATH=${DMG_PATH}
SHA256=${SHA256}
SIGNED_MODE=${SIGNED_MODE}
EOF

echo "==> Done: ${DMG_PATH}"
echo "    sha256: ${SHA256}"
echo "    signed: ${SIGNED_MODE}"
