#!/bin/bash
# Create a macOS .app bundle for Rift.
# Usage: scripts/bundle_macos.sh [--install]
#   --install  replace /Applications/Rift.app with the fresh bundle afterwards
set -e

APP_NAME="Rift"
BUNDLE_ID="com.overkazaf.rift"
# Version from Cargo.toml so the bundle never drifts from the crate.
VERSION="${RIFT_VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)}"
ICON_PNG="assets/icon.png"
INSTALL=0
for arg in "$@"; do
    case "$arg" in
        --install) INSTALL=1 ;;
        *) echo "Unknown option: $arg" >&2; exit 2 ;;
    esac
done

# Build release (CI sets SKIP_BUILD=1 after producing target/release/rift itself,
# e.g. a lipo'd universal binary)
if [ -z "${SKIP_BUILD:-}" ]; then
    echo "Building release..."
    cargo build --release --features gpu,webview 2>/dev/null || cargo build --release
fi

# Create bundle structure
BUNDLE="target/${APP_NAME}.app"
rm -rf "$BUNDLE"
mkdir -p "$BUNDLE/Contents/MacOS"
mkdir -p "$BUNDLE/Contents/Resources"

# Copy binary
cp "target/release/rift" "$BUNDLE/Contents/MacOS/rift"

# Generate .icns from PNG (macOS only)
if command -v sips &>/dev/null && command -v iconutil &>/dev/null; then
    ICONSET="target/rift.iconset"
    mkdir -p "$ICONSET"
    for size in 16 32 64 128 256 512; do
        sips -z $size $size "$ICON_PNG" --out "$ICONSET/icon_${size}x${size}.png" &>/dev/null
        double=$((size * 2))
        sips -z $double $double "$ICON_PNG" --out "$ICONSET/icon_${size}x${size}@2x.png" &>/dev/null
    done
    iconutil -c icns "$ICONSET" -o "$BUNDLE/Contents/Resources/rift.icns"
    rm -rf "$ICONSET"
    echo "Icon: rift.icns created"
else
    echo "Warning: sips/iconutil not found, skipping .icns generation"
fi

# Info.plist
cat > "$BUNDLE/Contents/Info.plist" << PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key>
    <string>${APP_NAME}</string>
    <key>CFBundleDisplayName</key>
    <string>${APP_NAME}</string>
    <key>CFBundleIdentifier</key>
    <string>${BUNDLE_ID}</string>
    <key>CFBundleVersion</key>
    <string>${VERSION}</string>
    <key>CFBundleShortVersionString</key>
    <string>${VERSION}</string>
    <key>CFBundleExecutable</key>
    <string>rift</string>
    <key>CFBundleIconFile</key>
    <string>rift</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSHumanReadableCopyright</key>
    <string>Copyright 2024-2026 overkazaf. MIT License.</string>
</dict>
</plist>
PLIST

# Sanity checks: catch the two drifts that have bitten before — a binary built
# without the optional features (cargo's default features are empty, so a
# plain `cargo build --release` ships no browser) and a version mismatch.
BIN="$BUNDLE/Contents/MacOS/rift"
BUILT_VERSION="$("$BIN" --version | awk '{print $2}')"
if [ "$BUILT_VERSION" != "$VERSION" ]; then
    echo "ERROR: binary reports $BUILT_VERSION but Cargo.toml says $VERSION" >&2
    exit 1
fi
if command -v otool &>/dev/null && ! otool -L "$BIN" | grep -q WebKit; then
    echo "ERROR: binary has no webview feature — built-in browser will be missing." >&2
    echo "       Rebuild with: cargo build --release --features gpu,webview" >&2
    exit 1
fi

if [ "$INSTALL" = 1 ]; then
    DEST="/Applications/${APP_NAME}.app"
    if pgrep -xq "$APP_NAME"; then
        echo "Note: Rift is running; quit and relaunch it to pick up the new build."
    fi
    rm -rf "$DEST"
    cp -R "$BUNDLE" "$DEST"
    echo "Installed: $DEST"
fi

echo ""
echo "Bundle created: $BUNDLE"
echo "Run with: open $BUNDLE"
echo "Or: $BUNDLE/Contents/MacOS/rift"
