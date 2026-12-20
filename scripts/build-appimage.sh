#!/usr/bin/env bash
#
# Build a self-contained send-to-claude AppImage in dist/.
#
# Usage:
#   scripts/build-appimage.sh
#
# Environment:
#   APPIMAGETOOL   Path to an appimagetool binary/AppImage to use instead of
#                  downloading one into ~/.cache/send-to-claude-tools/.
#   APPIMAGE_EXTRACT_AND_RUN=1
#                  Force extraction instead of FUSE when running appimagetool.
#
# Requirements:
#   cargo, curl, squashfs-tools (mksquashfs) if the appimagetool bundle does
#   not provide one. FUSE (libfuse2) is optional: the script automatically
#   extracts appimagetool when FUSE mounting is unavailable.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

if [[ -n "${SEND_TO_CLAUDE_VERSION:-}" ]]; then
    VERSION="$SEND_TO_CLAUDE_VERSION"
else
    commit_count="$(git rev-list --count HEAD 2>/dev/null || true)"
    if [[ "$commit_count" =~ ^[0-9]+$ ]] && [[ "$commit_count" -gt 0 ]]; then
        VERSION="1.0.${commit_count}"
    else
        VERSION="$(sed -n 's/^version[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' Cargo.toml | head -n 1)"
    fi
fi
if [[ -z "$VERSION" ]]; then
    echo "error: could not determine version (SEND_TO_CLAUDE_VERSION, git, Cargo.toml)" >&2
    exit 1
fi
export SEND_TO_CLAUDE_VERSION="$VERSION"

ARCH="x86_64"
APPIMAGETOOL_URL="https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage"
TOOLS_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/send-to-claude-tools"
DEFAULT_TOOL="$TOOLS_DIR/appimagetool-x86_64.AppImage"

DIST="$ROOT/dist"
APPDIR="$DIST/AppDir"
OUTPUT="$DIST/send-to-claude-${VERSION}-${ARCH}.AppImage"

echo "==> Building release binary (version $VERSION)"
cargo build --release --locked

BIN="$ROOT/target/release/send-to-claude"
if [[ ! -x "$BIN" ]]; then
    echo "error: release binary not found at $BIN" >&2
    exit 1
fi

echo "==> Assembling AppDir"
rm -rf "$APPDIR"
mkdir -p \
    "$APPDIR/usr/bin" \
    "$APPDIR/usr/share/applications" \
    "$APPDIR/usr/share/icons/hicolor/512x512/apps" \
    "$APPDIR/usr/share/icons/hicolor/256x256/apps"

install -m 755 "$BIN" "$APPDIR/usr/bin/send-to-claude"
# Relative symlink: the AppImage runtime execs AppRun directly, no shell.
ln -s usr/bin/send-to-claude "$APPDIR/AppRun"
install -m 644 packaging/send-to-claude.desktop "$APPDIR/send-to-claude.desktop"
install -m 644 packaging/send-to-claude.desktop "$APPDIR/usr/share/applications/send-to-claude.desktop"
install -m 644 packaging/send-to-claude.png "$APPDIR/send-to-claude.png"
install -m 644 packaging/send-to-claude.png "$APPDIR/usr/share/icons/hicolor/512x512/apps/send-to-claude.png"
if [[ -f packaging/send-to-claude-256.png ]]; then
    install -m 644 packaging/send-to-claude-256.png \
        "$APPDIR/usr/share/icons/hicolor/256x256/apps/send-to-claude.png"
fi

# Make sure the desktop file and icons are also visible where AppImage tools expect them.
install -m 644 packaging/send-to-claude.png "$APPDIR/.DirIcon"

echo "==> Locating appimagetool"
TOOL="${APPIMAGETOOL:-}"
if [[ -z "$TOOL" ]]; then
    TOOL="$DEFAULT_TOOL"
    if [[ ! -x "$TOOL" ]]; then
        mkdir -p "$TOOLS_DIR"
        echo "    downloading $APPIMAGETOOL_URL"
        tmp="$TOOL.part"
        if ! curl -fL --retry 3 --connect-timeout 20 -o "$tmp" "$APPIMAGETOOL_URL"; then
            rm -f "$tmp"
            echo "error: failed to download appimagetool from $APPIMAGETOOL_URL" >&2
            echo "       download it manually and pass APPIMAGETOOL=/path/to/appimagetool" >&2
            exit 1
        fi
        chmod +x "$tmp"
        mv "$tmp" "$TOOL"
    fi
fi
if [[ ! -x "$TOOL" ]]; then
    echo "error: appimagetool is not executable: $TOOL" >&2
    exit 1
fi

# Resolve how to invoke the tool (direct vs. extracted for FUSE-less systems).
TOOL_RUNNER=()
EXTRACT_MARKER="$TOOLS_DIR/.appimagetool-extracted"
EXTRACTED_HOME="$TOOLS_DIR/appimagetool-extract"
if [[ "$TOOL" == *.AppImage ]] && [[ "${APPIMAGE_EXTRACT_AND_RUN:-0}" != "1" ]]; then
    if "$TOOL" --version >/dev/null 2>&1; then
        TOOL_RUNNER=("$TOOL")
    fi
elif [[ "$TOOL" == *.AppImage ]]; then
    TOOL_RUNNER=()
else
    TOOL_RUNNER=("$TOOL")
fi

if [[ ${#TOOL_RUNNER[@]} -eq 0 ]]; then
    if [[ "$TOOL" == *.AppImage ]]; then
        echo "    FUSE unavailable or extraction requested; extracting appimagetool"
        mkdir -p "$EXTRACTED_HOME"
        # Re-extract when the cached marker is missing or tool path/size changed.
        marker_value="$(stat -c '%n:%s' "$TOOL" 2>/dev/null || echo "$TOOL")"
        if [[ ! -x "$EXTRACTED_HOME/squashfs-root/AppRun" ]] || [[ "$(cat "$EXTRACT_MARKER" 2>/dev/null || true)" != "$marker_value" ]]; then
            rm -rf "$EXTRACTED_HOME/squashfs-root"
            (cd "$EXTRACTED_HOME" && "$TOOL" --appimage-extract >/dev/null)
            printf '%s' "$marker_value" > "$EXTRACT_MARKER"
        fi
        TOOL_RUNNER=("$EXTRACTED_HOME/squashfs-root/AppRun")
    else
        TOOL_RUNNER=("$TOOL")
    fi
fi

# mksquashfs is required by appimagetool unless the bundle ships its own.
if ! command -v mksquashfs >/dev/null 2>&1; then
    if [[ -x "$EXTRACTED_HOME/squashfs-root/usr/bin/mksquashfs" ]]; then
        export PATH="$EXTRACTED_HOME/squashfs-root/usr/bin:$PATH"
    elif [[ -x "$EXTRACTED_HOME/squashfs-root/bin/mksquashfs" ]]; then
        export PATH="$EXTRACTED_HOME/squashfs-root/bin:$PATH"
    elif [[ "$TOOL" == *.AppImage ]]; then
        # The appimagetool AppImage bundle ships its own mksquashfs in usr/bin.
        echo "    system mksquashfs not found; relying on appimagetool's bundled copy"
    else
        echo "error: mksquashfs not found. Install squashfs-tools (e.g. 'sudo apt-get install squashfs-tools') and retry." >&2
        exit 1
    fi
fi

ARGS=(--no-appstream)
if ! "${TOOL_RUNNER[@]}" --help 2>&1 | grep -q -- '--no-appstream'; then
    ARGS=()
fi

echo "==> Packaging $OUTPUT"
rm -f "$OUTPUT"
ARCH="$ARCH" "${TOOL_RUNNER[@]}" "${ARGS[@]}" "$APPDIR" "$OUTPUT"

if [[ ! -f "$OUTPUT" ]]; then
    echo "error: AppImage was not created at $OUTPUT" >&2
    exit 1
fi
chmod +x "$OUTPUT"

SUMS="$DIST/SHA256SUMS"
echo "==> Generating $SUMS"
(
    cd "$DIST"
    sha256sum "$(basename "$OUTPUT")" > SHA256SUMS
    sha256sum -c SHA256SUMS
)

size="$(du -h "$OUTPUT" | cut -f1)"
echo "==> Done: $OUTPUT ($size)"
echo "==> Checksums: $SUMS"
