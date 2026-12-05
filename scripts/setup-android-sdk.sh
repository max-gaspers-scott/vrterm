#!/usr/bin/env bash
# Installs the Android SDK command-line tools, platform, build-tools and NDK into ~/Android/Sdk.
# You will be asked to review and accept Google's SDK licenses.
set -euo pipefail
SDK="$HOME/Android/Sdk"
CMDLINE_ZIP="commandlinetools-linux-17093898_latest.zip"
PACKAGES=("platforms;android-37.0" "build-tools;37.0.0" "ndk;30.0.16248370")

export JAVA_HOME=/usr/lib/jvm/java-21-openjdk
mkdir -p "$SDK/cmdline-tools"
if [ ! -x "$SDK/cmdline-tools/latest/bin/sdkmanager" ]; then
  tmp=$(mktemp -d)
  curl -fL "https://dl.google.com/android/repository/$CMDLINE_ZIP" -o "$tmp/c.zip"
  (cd "$tmp" && unzip -q c.zip)
  rm -rf "$SDK/cmdline-tools/latest"
  mv "$tmp/cmdline-tools" "$SDK/cmdline-tools/latest"
  rm -rf "$tmp"
fi
SM="$SDK/cmdline-tools/latest/bin/sdkmanager"
"$SM" --sdk_root="$SDK" --licenses
"$SM" --sdk_root="$SDK" "${PACKAGES[@]}"
echo
echo "Done. SDK at $SDK"
