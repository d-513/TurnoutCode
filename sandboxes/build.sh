#!/usr/bin/env bash
# Build Turnout's optional Fedora 45 dev OCI sandbox image (for Podman/Docker containers,
# krun/kata microVMs, and Incus OCI containers).
#
# Usage:
#   ./sandboxes/build.sh [OPTIONS]
#
# Options:
#   -t, --tag <image>           Target image tag (default: $TURNOUT_SANDBOX_IMAGE or localhost/turnout-sandbox:latest)
#   --base-image <image>        Base OCI image (default: registry.fedoraproject.org/fedora:45)
#   --with-turnoutd <path>      Bake a Linux `turnoutd` binary into /opt/turnout/turnoutd and write /etc/turnout/baked-daemon
#   --runtime <podman|docker>   Container CLI to use (default: $CONTAINER, else podman, else docker)
#   -h, --help                  Show this help
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
RUNTIME="${CONTAINER:-$(command -v podman || command -v docker || true)}"
IMAGE="${TURNOUT_SANDBOX_IMAGE:-localhost/turnout-sandbox:latest}"
BASE_IMAGE="${TURNOUT_SANDBOX_BASE_IMAGE:-registry.fedoraproject.org/fedora:45}"
TURNOUTD_PATH="${TURNOUT_SANDBOX_TURNOUTD:-}"

usage() {
  sed -n '2,13p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
}

while [ $# -gt 0 ]; do
  case "$1" in
    -t|--tag)
      [ $# -ge 2 ] || { echo "error: $1 requires an argument" >&2; exit 2; }
      IMAGE="$2"
      shift 2
      ;;
    --base-image)
      [ $# -ge 2 ] || { echo "error: $1 requires an argument" >&2; exit 2; }
      BASE_IMAGE="$2"
      shift 2
      ;;
    --with-turnoutd)
      [ $# -ge 2 ] || { echo "error: $1 requires an argument" >&2; exit 2; }
      TURNOUTD_PATH="$2"
      shift 2
      ;;
    --runtime)
      [ $# -ge 2 ] || { echo "error: $1 requires an argument" >&2; exit 2; }
      RUNTIME="$2"
      shift 2
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "error: unknown argument: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

if [ -z "$RUNTIME" ]; then
  echo "error: podman or docker is required" >&2
  exit 1
fi

ctx="$(mktemp -d "${TMPDIR:-/tmp}/turnout-sandbox-ctx-XXXXXX")"
trap 'rm -rf "$ctx"' EXIT

build_args=(
  --build-arg "BASE_IMAGE=${BASE_IMAGE}"
)

if [ -n "$TURNOUTD_PATH" ]; then
  if [ ! -f "$TURNOUTD_PATH" ]; then
    echo "error: turnoutd binary not found: $TURNOUTD_PATH" >&2
    exit 1
  fi
  if [ "$(od -An -tx1 -N4 "$TURNOUTD_PATH" 2>/dev/null | tr -d ' \n')" != "7f454c46" ]; then
    echo "warning: $TURNOUTD_PATH does not look like a Linux ELF binary; continuing anyway" >&2
  fi
  cp "$TURNOUTD_PATH" "$ctx/turnoutd"
  chmod 0755 "$ctx/turnoutd"
  build_args+=(--build-arg "TURNOUTD_BIN=turnoutd")
  echo "==> Building Fedora 45 dev sandbox image ($IMAGE) with baked turnoutd from $TURNOUTD_PATH"
else
  echo "==> Building Fedora 45 dev sandbox image ($IMAGE) (turnoutd will be injected at runtime)"
fi

"$RUNTIME" build \
  -f "$ROOT/sandboxes/Containerfile" \
  -t "$IMAGE" \
  "${build_args[@]}" \
  "$ctx"

echo "Built sandbox OCI image: $IMAGE"
