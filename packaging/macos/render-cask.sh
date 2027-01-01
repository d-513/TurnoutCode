#!/usr/bin/env bash
# Render the Homebrew Cask formula (`Casks/turnout-code.rb`) for a macOS rolling release.
set -euo pipefail

REPO="d-513/TurnoutCode"
VERSION=""
SHA256=""
TAG=""
DMG_NAME=""
NOTARIZED="false"
OUTPUT=""

usage() {
  cat <<'EOF'
Usage: packaging/macos/render-cask.sh --version <ver> --sha256 <hex> --tag <tag> [options]
  --repo <owner/repo>   GitHub repository (default: d-513/TurnoutCode)
  --dmg-name <file>     Asset filename (default: TurnoutCode-<version>-arm64.dmg)
  --notarized <bool>    true if Apple-notarized, false if ad-hoc signed (default: false)
  --output <path>       Write to file instead of stdout
EOF
}

while [ $# -gt 0 ]; do
  case "$1" in
    --repo) REPO="$2"; shift 2 ;;
    --version) VERSION="$2"; shift 2 ;;
    --sha256) SHA256="$2"; shift 2 ;;
    --tag) TAG="$2"; shift 2 ;;
    --dmg-name) DMG_NAME="$2"; shift 2 ;;
    --notarized) NOTARIZED="$2"; shift 2 ;;
    --output) OUTPUT="$2"; shift 2 ;;
    -h|--help) usage; exit 0 ;;
    *) echo "unknown option: $1" >&2; usage >&2; exit 2 ;;
  esac
done

if [ -z "$VERSION" ] || [ -z "$SHA256" ] || [ -z "$TAG" ]; then
  echo "--version, --sha256, and --tag are required" >&2
  usage >&2
  exit 2
fi

if [ -z "$DMG_NAME" ]; then
  DMG_NAME="TurnoutCode-${VERSION}-arm64.dmg"
fi

# Strictly validate all inputs before interpolating into the Ruby Cask template.
validate_re() {
  local name="$1" val="$2" re="$3"
  if [[ ! "$val" =~ $re ]]; then
    echo "invalid ${name}: ${val}" >&2
    exit 2
  fi
}

validate_re "--repo" "$REPO" '^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$'
validate_re "--version" "$VERSION" '^[0-9]+(\.[0-9]+)+([.-][A-Za-z0-9]+)*$'
validate_re "--sha256" "$SHA256" '^[0-9a-f]{64}$'
validate_re "--tag" "$TAG" '^[A-Za-z0-9._-]+$'
validate_re "--dmg-name" "$DMG_NAME" '^[A-Za-z0-9._-]+\.dmg$'
validate_re "--notarized" "$NOTARIZED" '^(true|false)$'

for field in "$REPO" "$TAG" "$DMG_NAME"; do
  if [[ "$field" == *".."* ]]; then
    echo "invalid path traversal sequence in input: ${field}" >&2
    exit 2
  fi
done

# Express the asset path using Homebrew's `#{version}` interpolation when it matches our naming scheme.
URL_DMG="${DMG_NAME//${VERSION}/\#\{version\}}"
URL_TAG="${TAG//${VERSION}/\#\{version\}}"

QUARANTINE_BLOCK=""
CAVEATS_BLOCK=""
if [ "$NOTARIZED" != "true" ]; then
  QUARANTINE_BLOCK='
  postflight do
    system_command "/usr/bin/xattr",
                   args:         ["-dr", "com.apple.quarantine", "#{appdir}/Turnout Code.app"],
                   must_succeed: false
  end
'
  CAVEATS_BLOCK='
  caveats <<~EOS
    This rolling build is ad-hoc signed (not Apple-notarized), so Homebrew cleared
    com.apple.quarantine on Turnout Code.app after install.

    `turnout` (CLI & interactive TUI — run `turnout` or `turnout tui`) and `turnoutd`
    are linked on PATH from inside the app bundle so the CLI/TUI, daemon, and desktop
    app always stay on the exact same build.
    To run the node as a background LaunchAgent, run:
      turnoutd join <hub-url> --join-token <token>
  EOS
'
else
  CAVEATS_BLOCK='
  caveats <<~EOS
    `turnout` (CLI & interactive TUI — run `turnout` or `turnout tui`) and `turnoutd`
    are linked on PATH from inside the app bundle so the CLI/TUI, daemon, and desktop
    app always stay on the exact same build.
    To run the node as a background LaunchAgent, run:
      turnoutd join <hub-url> --join-token <token>
  EOS
'
fi

CASK_BODY="$(cat <<EOF
cask "turnout-code" do
  version "${VERSION}"
  sha256 "${SHA256}"

  url "https://github.com/${REPO}/releases/download/${URL_TAG}/${URL_DMG}",
      verified: "github.com/${REPO}/"
  name "Turnout Code"
  desc "Self-hosted control plane for coding agents"
  homepage "https://github.com/${REPO}"

  livecheck do
    url "https://github.com/${REPO}/releases"
    regex(/^rolling-(\d+(?:\.\d+)+-\d+\.\d+-[0-9a-f]+)$/i)
    strategy :github_releases
  end

  depends_on arch: :arm64
  depends_on macos: ">= :ventura"

  app "Turnout Code.app"
  binary "#{appdir}/Turnout Code.app/Contents/MacOS/turnout"
  binary "#{appdir}/Turnout Code.app/Contents/MacOS/turnoutd"
${QUARANTINE_BLOCK}
  uninstall quit: "dev.turnout.code"

  zap trash: [
    "~/Library/Application Support/dev.turnout.code",
    "~/Library/Caches/dev.turnout.code",
    "~/Library/HTTPStorages/dev.turnout.code",
    "~/Library/LaunchAgents/dev.turnout.code.plist",
    "~/Library/LaunchAgents/dev.turnout.node.plist",
    "~/Library/Preferences/dev.turnout.code.plist",
    "~/Library/Saved Application State/dev.turnout.code.savedState",
    "~/Library/WebKit/dev.turnout.code",
    "~/.config/turnout",
    "~/.local/state/turnout",
  ]
${CAVEATS_BLOCK}end
EOF
)"

if [ -n "$OUTPUT" ]; then
  mkdir -p "$(dirname "$OUTPUT")"
  printf '%s\n' "$CASK_BODY" > "$OUTPUT"
else
  printf '%s\n' "$CASK_BODY"
fi
