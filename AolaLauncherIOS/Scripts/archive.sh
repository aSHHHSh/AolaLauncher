#!/bin/bash
# Create a local signed archive. Review and upload separately in Xcode Organizer.
set -euo pipefail
source "$(dirname "$0")/environment.sh"
: "${XINGQI_TEAM_ID:?Set the Apple Developer team identifier}"
: "${XINGQI_BUNDLE_ID:?Set the App Store Connect bundle identifier}"
: "${XINGQI_BUILD_NUMBER:?Set a new integer build number}"
if [[ ! "$XINGQI_TEAM_ID" =~ ^[0-9A-Z]{10}$ ||
      ! "$XINGQI_BUNDLE_ID" =~ ^[a-zA-Z0-9-]+(\.[a-zA-Z0-9-]+)+$ ||
      "$XINGQI_BUNDLE_ID" == org.example.* ||
      ! "$XINGQI_BUILD_NUMBER" =~ ^[1-9][0-9]*$ ]]; then
    echo "error: Check team, bundle ID and build number." >&2
    exit 1
fi
case "${XINGQI_ONLINE:-NO}" in
    NO|YES) ;;
    *) echo "error: XINGQI_ONLINE must be YES or NO." >&2; exit 1 ;;
esac
archive="$PWD/build/XingQi-$XINGQI_BUILD_NUMBER.xcarchive"
if [[ -e "$archive" ]]; then
    echo "error: This archive already exists. Choose a new build number." >&2
    exit 1
fi
xcodegen generate
xcodebuild -project XingQi.xcodeproj -scheme XingQi -configuration Release \
    -destination 'generic/platform=iOS' -archivePath "$archive" \
    "DEVELOPMENT_TEAM=$XINGQI_TEAM_ID" "PRODUCT_BUNDLE_IDENTIFIER=$XINGQI_BUNDLE_ID" \
    "CURRENT_PROJECT_VERSION=$XINGQI_BUILD_NUMBER" "XINGQI_ONLINE=${XINGQI_ONLINE:-NO}" \
    -allowProvisioningUpdates archive
app="$archive/Products/Applications/XingQi.app"
codesign --verify --strict "$app"
plutil -lint "$app/PrivacyInfo.xcprivacy"
test "$(plutil -extract CFBundleIdentifier raw "$app/Info.plist")" = "$XINGQI_BUNDLE_ID"
test "$(plutil -extract CFBundleVersion raw "$app/Info.plist")" = "$XINGQI_BUILD_NUMBER"
echo "Archive ready for review in Organizer: $archive"
