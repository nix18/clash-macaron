#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
APP_DIR=""
ARCH=""
VERSION="2.0.5.12"
SIGNING_IDENTITY=""
APP_GROUP="group.org.nix18.clash-macaron"
TYPECHECK_ONLY=0

usage() {
  cat <<'EOF'
Usage: build-widget-extension.sh [options]

Compile, assemble, and sign the native macOS SwiftUI WidgetKit extension
(ClashMacaronWidget.appex) or run a zero-certificate Swift typecheck.

Options:
  --app-dir <path>             Path to assembled "Clash Macaron.app" bundle (required for full build)
  --arch <arm64|x86_64|x64>    Target Apple architecture (defaults to host `uname -m`)
  --version <ver>              Bundle version string injected into Info.plist (default: 2.0.5.12)
  --signing-identity <id>      Apple Developer codesign identity (required for full build)
  --app-group <group-id>       Shared App Group ID (default: group.org.nix18.clash-macaron)
  --typecheck-only             Run `swiftc -typecheck` only (zero certificate required)
  -h, --help                   Show this help message
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --app-dir)
      [[ $# -ge 2 ]] || { echo "Missing value for --app-dir" >&2; exit 1; }
      APP_DIR="$2"
      shift 2
      ;;
    --arch)
      [[ $# -ge 2 ]] || { echo "Missing value for --arch" >&2; exit 1; }
      ARCH="$2"
      shift 2
      ;;
    --version)
      [[ $# -ge 2 ]] || { echo "Missing value for --version" >&2; exit 1; }
      VERSION="$2"
      shift 2
      ;;
    --signing-identity)
      [[ $# -ge 2 ]] || { echo "Missing value for --signing-identity" >&2; exit 1; }
      SIGNING_IDENTITY="$2"
      shift 2
      ;;
    --app-group)
      [[ $# -ge 2 ]] || { echo "Missing value for --app-group" >&2; exit 1; }
      APP_GROUP="$2"
      shift 2
      ;;
    --typecheck-only)
      TYPECHECK_ONLY=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      usage >&2
      exit 1
      ;;
  esac
done

if [[ -z "${ARCH}" ]]; then
  ARCH="$(uname -m)"
fi

case "${ARCH}" in
  arm64|aarch64)
    SWIFT_ARCH="arm64"
    ;;
  x86_64|x64)
    SWIFT_ARCH="x86_64"
    ;;
  *)
    echo "Unsupported macOS architecture: ${ARCH} (expected arm64 or x86_64)" >&2
    exit 1
    ;;
esac

SDK_PATH="$(xcrun --show-sdk-path)"
SWIFT_TARGET="${SWIFT_ARCH}-apple-macos14.0"
SWIFT_SOURCES=(
  "${SCRIPT_DIR}/Sources/WidgetSnapshot.swift"
  "${SCRIPT_DIR}/Sources/MacaronWidgetTheme.swift"
  "${SCRIPT_DIR}/Sources/WidgetIntents.swift"
  "${SCRIPT_DIR}/Sources/ClashMacaronWidget.swift"
)

for src in "${SWIFT_SOURCES[@]}"; do
  if [[ ! -f "${src}" ]]; then
    echo "Missing Swift widget source file: ${src}" >&2
    exit 1
  fi
done

if [[ "${VERSION}" =~ [[:space:]] ]] || [[ "${APP_GROUP}" =~ [[:space:]] ]]; then
  echo "Error: --version and --app-group must not contain whitespace." >&2
  exit 1
fi

if [[ "${TYPECHECK_ONLY}" -eq 1 ]]; then
  echo "Typechecking ClashMacaronWidget Swift sources for ${SWIFT_TARGET} (SDK: ${SDK_PATH})..."
  swiftc \
    -typecheck \
    -application-extension \
    -parse-as-library \
    -target "${SWIFT_TARGET}" \
    -sdk "${SDK_PATH}" \
    "${SWIFT_SOURCES[@]}"
  echo "WidgetKit Swift typecheck passed (${SWIFT_TARGET})."
  exit 0
fi

if [[ -z "${APP_DIR}" || ! -d "${APP_DIR}" ]]; then
  echo "Error: --app-dir must point to an existing Clash Macaron.app bundle." >&2
  exit 1
fi

if [[ -z "${SIGNING_IDENTITY}" ]]; then
  echo "Error: --signing-identity is required to embed and sign ClashMacaronWidget.appex." >&2
  echo "Tip: Pass --typecheck-only to verify Swift sources without an Apple Developer certificate." >&2
  exit 1
fi

TMP_WORK="$(mktemp -d)"
cleanup() {
  rm -rf "${TMP_WORK}"
}
trap cleanup EXIT

APPEX_DIR="${APP_DIR}/Contents/PlugIns/ClashMacaronWidget.appex"
APPEX_BIN="${APPEX_DIR}/Contents/MacOS/ClashMacaronWidget"
APPEX_PLIST="${APPEX_DIR}/Contents/Info.plist"

rm -rf "${APPEX_DIR}"
mkdir -p "${APPEX_DIR}/Contents/MacOS"

echo "Compiling ClashMacaronWidget.appex binary (${SWIFT_TARGET})..."
CONST_VALUES_DIR="${TMP_WORK}/const-values"
mkdir -p "${CONST_VALUES_DIR}" "${APPEX_DIR}/Contents/Resources"

swiftc \
  -application-extension \
  -parse-as-library \
  -O \
  -module-name ClashMacaronWidget \
  -target "${SWIFT_TARGET}" \
  -sdk "${SDK_PATH}" \
  -framework Foundation \
  -framework SwiftUI \
  -framework WidgetKit \
  -framework AppIntents \
  -framework AppKit \
  "${SWIFT_SOURCES[@]}" \
  -o "${APPEX_BIN}"

chmod 755 "${APPEX_BIN}"

# Extract AppIntents metadata bundle when Xcode's appintentsmetadataprocessor is available
if xcrun --find appintentsmetadataprocessor >/dev/null 2>&1; then
  echo "Extracting AppIntents metadata for ClashMacaronWidget.appex..."
  for src in "${SWIFT_SOURCES[@]}"; do
    base="$(basename "${src}" .swift)"
    swiftc \
      -typecheck \
      -application-extension \
      -parse-as-library \
      -module-name ClashMacaronWidget \
      -target "${SWIFT_TARGET}" \
      -sdk "${SDK_PATH}" \
      -primary-file "${src}" \
      "${SWIFT_SOURCES[@]}" \
      -emit-const-values \
      -emit-const-values-path "${CONST_VALUES_DIR}/${base}.swiftconstvalues" || true
  done
  xcrun appintentsmetadataprocessor \
    --output "${APPEX_DIR}/Contents/Resources" \
    --toolchain-dir "$(dirname "$(dirname "$(xcrun --find swiftc)")")" \
    --module-name ClashMacaronWidget \
    --sdk-root "${SDK_PATH}" \
    --platform-family macOS \
    --deployment-target 14.0 \
    --target-triple "${SWIFT_TARGET}" \
    --binary-file "${APPEX_BIN}" \
    --dependency-file "${TMP_WORK}/appintents.d" \
    --swift-const-vals-list "${CONST_VALUES_DIR}" \
    --compile-time-extraction || echo "Warning: appintentsmetadataprocessor skipped; continuing bundle assembly." >&2
fi

BIN_INFO="$(file "${APPEX_BIN}")"
echo "Built widget binary: ${BIN_INFO}"
if [[ "${BIN_INFO}" != *"${SWIFT_ARCH}"* ]]; then
  echo "Unexpected Mach-O architecture for widget binary: ${BIN_INFO}" >&2
  exit 1
fi

# Render widget Info.plist with exact version & App Group ID
cp "${SCRIPT_DIR}/Info.plist" "${APPEX_PLIST}"
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString ${VERSION}" "${APPEX_PLIST}"
/usr/libexec/PlistBuddy -c "Set :CFBundleVersion ${VERSION}" "${APPEX_PLIST}"
/usr/libexec/PlistBuddy -c "Set :ClashMacaronAppGroup ${APP_GROUP}" "${APPEX_PLIST}"

# Inject ClashMacaronAppGroup into host app Info.plist for shared container discovery
APP_PLIST="${APP_DIR}/Contents/Info.plist"
if [[ -f "${APP_PLIST}" ]]; then
  if /usr/libexec/PlistBuddy -c "Print :ClashMacaronAppGroup" "${APP_PLIST}" >/dev/null 2>&1; then
    /usr/libexec/PlistBuddy -c "Set :ClashMacaronAppGroup ${APP_GROUP}" "${APP_PLIST}"
  else
    /usr/libexec/PlistBuddy -c "Add :ClashMacaronAppGroup string ${APP_GROUP}" "${APP_PLIST}"
  fi
fi

# Render temporary entitlements with the requested App Group ID
WIDGET_ENT="${TMP_WORK}/ClashMacaronWidget.entitlements"
APP_ENT="${TMP_WORK}/ClashMacaronApp.entitlements"
cp "${SCRIPT_DIR}/ClashMacaronWidget.entitlements" "${WIDGET_ENT}"
cp "${SCRIPT_DIR}/ClashMacaronApp.entitlements" "${APP_ENT}"
/usr/libexec/PlistBuddy -c "Set :com.apple.security.application-groups:0 ${APP_GROUP}" "${WIDGET_ENT}"
/usr/libexec/PlistBuddy -c "Set :com.apple.security.application-groups:0 ${APP_GROUP}" "${APP_ENT}"

# Sign nested Mach-O binaries bottom-up with Hardened Runtime + secure timestamp
echo "Signing nested sidecars, WidgetKit extension, and host app with '${SIGNING_IDENTITY}'..."
for core_bin in mihomo clash-rs mihomo-smart mihomo-alpha; do
  sidecar_path="${APP_DIR}/Contents/Resources/sidecar/${core_bin}"
  if [[ -f "${sidecar_path}" ]]; then
    codesign --force --options runtime --timestamp \
      --sign "${SIGNING_IDENTITY}" \
      "${sidecar_path}"
  fi
done

codesign --force --options runtime --timestamp \
  --entitlements "${WIDGET_ENT}" \
  --sign "${SIGNING_IDENTITY}" \
  "${APPEX_DIR}"

codesign --force --options runtime --timestamp \
  --entitlements "${APP_ENT}" \
  --sign "${SIGNING_IDENTITY}" \
  "${APP_DIR}/Contents/MacOS/clash-macaron"

codesign --force --options runtime --timestamp \
  --entitlements "${APP_ENT}" \
  --sign "${SIGNING_IDENTITY}" \
  "${APP_DIR}"

codesign --verify --deep --strict --verbose=2 "${APP_DIR}"
echo "Successfully built and signed ClashMacaronWidget.appex inside ${APP_DIR}."
