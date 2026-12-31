#!/bin/bash
# macOS only. No signing, install, account access or upload.
set -euo pipefail
source "$(dirname "$0")/environment.sh"
plutil -lint Info.plist App/PrivacyInfo.xcprivacy
cargo test --locked --manifest-path Engine/Cargo.toml
cargo test --locked --manifest-path Engine/Cargo.toml --features online
mkdir -p Engine/target
swiftc -parse-as-library -D XINGQI_ONLINE -D SESSION_CHECKS App/Session.swift \
    -o Engine/target/session-check
Engine/target/session-check

xcodegen generate
# Type-check the login screen even when both app builds are offline.
xcrun --sdk iphonesimulator swiftc -typecheck -swift-version 5 \
    -target arm64-apple-ios16.0-simulator -sdk "$(xcrun --sdk iphonesimulator --show-sdk-path)" \
    -D XINGQI_ONLINE -import-objc-header Engine/include/XingQi.h App/*.swift
common=(-project XingQi.xcodeproj -scheme XingQi CODE_SIGNING_ALLOWED=NO
        "XINGQI_ONLINE=${XINGQI_ONLINE:-NO}")
xcodebuild "${common[@]}" -configuration Debug -destination 'generic/platform=iOS Simulator' build
xcodebuild "${common[@]}" -configuration Release -destination 'generic/platform=iOS' build
