#!/usr/bin/env bash
# Build, optionally install, and run the lightweight Harmonios XCTest system suite.
#
# Usage:
#   ./tests/ios-xctest/run.sh --device 10.0.0.140:37269              # fast run (assumes already installed)
#   ./tests/ios-xctest/run.sh --device 10.0.0.140:37269 --install    # build + install + run
#   ./tests/ios-xctest/run.sh --build-only                           # compile .app only
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
ROOT_DIR="$(cd "$SCRIPT_DIR/../.." && pwd)"
HARMONIOS_CLI="$ROOT_DIR/tools/converter/target/release/harmonios"
BUILD_DIR="$ROOT_DIR/tests/ios-xctest/.build"
APP="$BUILD_DIR/HarmoniosXCTestRunner.app"

DEVICE=""
DO_INSTALL=0
BUILD_ONLY=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    --device) DEVICE="$2"; shift 2 ;;
    --install) DO_INSTALL=1; shift ;;
    --build-only) BUILD_ONLY=1; shift ;;
    *) echo "Unknown arg: $1" >&2; exit 2 ;;
  esac
done

build_app() {
  local sdk plat
  sdk="$(xcrun --sdk iphoneos --show-sdk-path)"
  plat="$(xcrun --sdk iphoneos --show-sdk-platform-path)"
  rm -rf "$APP"
  mkdir -p "$APP/Frameworks"
  cp "$SCRIPT_DIR/Info.plist" "$APP/Info.plist"

  xcrun --sdk iphoneos clang -arch arm64 -miphoneos-version-min=17.0 -fobjc-arc \
    -isysroot "$sdk" \
    -F "$plat/Developer/Library/Frameworks" \
    -F "$plat/Developer/Library/PrivateFrameworks" \
    -Wl,-rpath,@executable_path/Frameworks \
    -framework UIKit -framework Foundation -framework CoreGraphics -framework CoreText \
    -framework Metal -framework Security -framework XCTest -lsqlite3 \
    "$SCRIPT_DIR/main.m" -o "$APP/HarmoniosXCTestRunner"

  thin_macho() {
    local bin="$1"
    if lipo -info "$bin" 2>/dev/null | grep -q "Architectures in the fat file"; then
      lipo "$bin" -thin arm64 -output "${bin}.arm64"
      mv "${bin}.arm64" "$bin"
    fi
  }

  for fw in \
    "$plat/Developer/Library/Frameworks/XCTest.framework" \
    "$plat/Developer/Library/Frameworks/XCUIAutomation.framework" \
    "$plat/Developer/Library/Frameworks/Testing.framework" \
    "$plat/Developer/Library/PrivateFrameworks/XCTestCore.framework" \
    "$plat/Developer/Library/PrivateFrameworks/XCTAutomationSupport.framework" \
    "$plat/Developer/Library/PrivateFrameworks/XCTestSupport.framework"; do
    local name base
    name="$(basename "$fw")"
    base="${name%.framework}"
    cp -R "$fw" "$APP/Frameworks/"
    rm -rf "$APP/Frameworks/$name/Headers" "$APP/Frameworks/$name/Modules" "$APP/Frameworks/$name/PrivateHeaders"
    thin_macho "$APP/Frameworks/$name/$base"
  done
  cp "$plat/Developer/usr/lib/lib_TestingInterop.dylib" "$APP/Frameworks/"
  thin_macho "$APP/Frameworks/lib_TestingInterop.dylib"

  codesign --force --sign - "$APP/Frameworks/"*.framework "$APP/Frameworks/"*.dylib "$APP" 2>/dev/null || true
  echo "==> built $APP ($(du -sh "$APP" | awk '{print $1}'))"
}

if [[ $BUILD_ONLY -eq 1 ]]; then
  build_app
  exit 0
fi

if [[ -z "$DEVICE" ]]; then
  echo "Usage: $0 --device <hdc-addr> [--install]" >&2
  exit 2
fi

hdc tconn "$DEVICE" >/dev/null 2>&1 || true

if [[ $DO_INSTALL -eq 1 ]]; then
  build_app
  "$HARMONIOS_CLI" install --device "$DEVICE" --via-installer --no-launch --no-screenshot "$APP"
  echo "==> restarting Harmonios simulator to register updated XCTest binary..."
  hdc -t "$DEVICE" shell "hilog -Q pidoff; hilog -r; aa force-stop fun.oboard.harmonios; aa start -b fun.oboard.harmonios -m harmonios -a HarmoniosAbility" >/dev/null
  sleep 16
fi

APP_BIN="$(hdc -t "$DEVICE" shell "hilog -x | grep 'Registered installed user app.*HarmoniosXCTestRunner' | tail -n 1" | sed -n 's/.*Registered installed user app \([^ ]*\) ->.*/\1/p' | tr -d '\r')"
if [[ -z "$APP_BIN" ]]; then
  UUID="$(hdc -t "$DEVICE" shell -b fun.oboard.harmonios "ls -d data/storage/el2/base/files/ios-root/private/var/containers/Bundle/Application/*/HarmoniosXCTestRunner.app 2>/dev/null | head -n 1" | sed -n 's|.*/Bundle/Application/\([^/]*\)/.*|\1|p' | tr -d '\r')"
  if [[ -n "$UUID" ]]; then
    APP_BIN="/private/var/containers/Bundle/Application/$UUID/HarmoniosXCTestRunner.app/HarmoniosXCTestRunner"
  fi
fi
if [[ -z "$APP_BIN" ]]; then
  echo "HarmoniosXCTestRunner.app not installed on $DEVICE. Re-run with --install." >&2
  exit 1
fi

hdc -t "$DEVICE" shell "hilog -r" >/dev/null 2>&1 || true
"$HARMONIOS_CLI" shell --device "$DEVICE" "simctl spawn booted $APP_BIN --cli"

for _ in $(seq 1 40); do
  out="$(hdc -t "$DEVICE" shell "hilog -x | grep -E '\[XCTEST\]|\[XCTEST_DONE\]'" 2>/dev/null || true)"
  if echo "$out" | grep -q '\[XCTEST_DONE\]'; then
    echo "$out" | sed -n 's/.*\(\[XCTEST\].*\)/\1/p'
    if echo "$out" | grep -q ', 0 failed'; then
      exit 0
    else
      exit 1
    fi
  fi
  sleep 0.5
done

echo "Timed out waiting for XCTest completion. Recent hilog:" >&2
hdc -t "$DEVICE" shell "hilog -x | grep -E '\[XCTEST\]|HarmoniosXCTestRunner|VPM fault' | tail -n 30" >&2
exit 1
