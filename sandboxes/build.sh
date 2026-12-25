#!/usr/bin/env bash
# Build Turnout's shared Fedora bootc sandbox image for OCI containers and Incus VMs.
#
# Usage:
#   ./sandboxes/build.sh oci              # Build localhost/turnout-sandbox:latest (Podman/Docker)
#   ./sandboxes/build.sh incus-vm         # Build bootc qcow2 via bootc-image-builder and import into Incus as `turnout-sandbox`
#   ./sandboxes/build.sh incus-container  # Export OCI rootfs and import into Incus as `turnout-sandbox-container`
#   ./sandboxes/build.sh all              # Build OCI + import Incus VM & container images
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
RUNTIME="${CONTAINER:-$(command -v podman || command -v docker || true)}"
IMAGE="${TURNOUT_SANDBOX_IMAGE:-localhost/turnout-sandbox:latest}"
INCUS_ALIAS="${TURNOUT_INCUS_VM_ALIAS:-turnout-sandbox}"
INCUS_CTR_ALIAS="${TURNOUT_INCUS_CONTAINER_ALIAS:-turnout-sandbox-container}"
BIB_IMAGE="${TURNOUT_BIB_IMAGE:-quay.io/centos-bootc/bootc-image-builder:latest}"

if [ -z "$RUNTIME" ]; then
  echo "error: podman or docker is required" >&2
  exit 1
fi

is_rootless_podman() {
  [ "$(basename "$RUNTIME")" = "podman" ] && [ "$(id -u)" -ne 0 ] &&
    [ "$("$RUNTIME" info --format '{{.Host.Security.Rootless}}' 2>/dev/null || echo false)" = "true" ]
}

build_oci() {
  echo "==> Building shared Fedora bootc sandbox image: $IMAGE"
  "$RUNTIME" build --format docker -f "$ROOT/sandboxes/Containerfile" -t "$IMAGE" "$ROOT"
}

build_incus_vm() {
  command -v incus >/dev/null 2>&1 || { echo "error: incus CLI not found" >&2; exit 1; }
  local out
  out="$(mktemp -d "${TMPDIR:-/tmp}/turnout-bootc-XXXXXX")"
  trap 'rm -rf "$out"' RETURN

  local bib_cmd=("$RUNTIME")
  if is_rootless_podman; then
    echo "==> Rootless Podman detected: copying $IMAGE into rootful Podman storage for bootc-image-builder (requires sudo)"
    "$RUNTIME" save "$IMAGE" | sudo "$RUNTIME" load
    bib_cmd=(sudo "$RUNTIME")
  fi

  echo "==> Building bootable qcow2 disk image from $IMAGE via bootc-image-builder"
  "${bib_cmd[@]}" run --rm --privileged \
    --security-opt label=type:unconfined_t \
    -v "$out:/output" \
    -v /var/lib/containers/storage:/var/lib/containers/storage \
    "$BIB_IMAGE" \
    --type qcow2 \
    --local \
    "$IMAGE"

  if [ "${bib_cmd[0]}" = "sudo" ]; then
    sudo chown -R "$(id -u):$(id -g)" "$out"
  fi

  local qcow2="$out/qcow2/disk.qcow2"
  if [ ! -f "$qcow2" ]; then
    echo "error: expected qcow2 at $qcow2" >&2
    exit 1
  fi

  local arch
  case "$(uname -m)" in
    x86_64)  arch="x86_64" ;;
    aarch64) arch="aarch64" ;;
    *) arch="$(uname -m)" ;;
  esac

  cat > "$out/metadata.yaml" <<EOF
architecture: "${arch}"
creation_date: $(date +%s)
properties:
  description: "Turnout Code Sandbox (Fedora bootc VM)"
  os: "fedora"
  release: "bootc"
  architecture: "${arch}"
EOF
  tar -czf "$out/metadata.tar.gz" -C "$out" metadata.yaml

  echo "==> Importing into Incus as alias '$INCUS_ALIAS'"
  incus image delete "$INCUS_ALIAS" 2>/dev/null || true
  incus image import "$out/metadata.tar.gz" "$qcow2" --alias "$INCUS_ALIAS"
  echo "Imported Incus VM image: $INCUS_ALIAS"
}

build_incus_container() {
  command -v incus >/dev/null 2>&1 || { echo "error: incus CLI not found" >&2; exit 1; }
  local out cid
  out="$(mktemp -d "${TMPDIR:-/tmp}/turnout-incus-ctr-XXXXXX")"
  cid="$("$RUNTIME" create "$IMAGE" /bin/true)"
  trap '"$RUNTIME" rm -f "$cid" >/dev/null 2>&1 || true; rm -rf "$out"' RETURN

  echo "==> Exporting OCI rootfs from $IMAGE"
  "$RUNTIME" export "$cid" | gzip -1 > "$out/rootfs.tar.gz"

  local arch
  case "$(uname -m)" in
    x86_64)  arch="x86_64" ;;
    aarch64) arch="aarch64" ;;
    *) arch="$(uname -m)" ;;
  esac

  cat > "$out/metadata.yaml" <<EOF
architecture: "${arch}"
creation_date: $(date +%s)
properties:
  description: "Turnout Code Sandbox (Fedora bootc container)"
  os: "fedora"
  release: "bootc"
  architecture: "${arch}"
EOF
  tar -czf "$out/metadata.tar.gz" -C "$out" metadata.yaml

  echo "==> Importing into Incus as alias '$INCUS_CTR_ALIAS'"
  incus image delete "$INCUS_CTR_ALIAS" 2>/dev/null || true
  incus image import "$out/metadata.tar.gz" "$out/rootfs.tar.gz" --alias "$INCUS_CTR_ALIAS"
  echo "Imported Incus container image: $INCUS_CTR_ALIAS"
}

case "${1:-oci}" in
  oci)             build_oci ;;
  incus-vm)        build_oci && build_incus_vm ;;
  incus-container) build_oci && build_incus_container ;;
  all)             build_oci && build_incus_vm && build_incus_container ;;
  *)
    echo "usage: $0 [oci|incus-vm|incus-container|all]" >&2
    exit 2
    ;;
esac
