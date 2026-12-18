#!/usr/bin/env bash
set -euo pipefail

DEST_DIR="$(cd "$(dirname "$0")/.." && pwd)/assets/cyw43-firmware"
BASE_URL="https://raw.githubusercontent.com/embassy-rs/embassy/main/cyw43-firmware"

mkdir -p "$DEST_DIR"
for file in 43439A0.bin 43439A0_clm.bin LICENSE-permissive-binary-license-1.0.txt; do
    echo "Fetching $file..."
    curl -fsSL "$BASE_URL/$file" -o "$DEST_DIR/$file"
done

ls -lh "$DEST_DIR"
