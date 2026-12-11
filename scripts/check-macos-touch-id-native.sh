#!/usr/bin/env bash
set -euo pipefail
umask 077

root=$(cd "$(dirname "$0")/.." && pwd)
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT

mkdir -p "$scratch/home/Library/Application Support"
xcrun clang -mmacosx-version-min=10.13 -fobjc-arc -Wall -Wextra -Werror \
  -framework Foundation -framework LocalAuthentication -framework Security \
  "$root/apps/desktop/src-tauri/native/touch_id_keychain_tests.m" -o "$scratch/touch-id-test"
"$scratch/touch-id-test" "$scratch/home"

rm "$scratch/home/Library/Application Support/dev.akei9.arca.touch-id/instance.lock"
codesign --force --sign - --identifier dev.akei9.arca "$scratch/touch-id-test"
"$scratch/touch-id-test" "$scratch/home"

xcrun clang -mmacosx-version-min=10.13 -fobjc-arc -Wall -Wextra -Werror \
  -framework AppKit -framework CoreGraphics -framework Foundation \
  "$root/apps/desktop/src-tauri/native/touch_id_lifecycle_tests.m" -o "$scratch/lifecycle-test"
"$scratch/lifecycle-test"
