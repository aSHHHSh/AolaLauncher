#!/bin/bash
# Shared by Xcode's Run Script phase and the unsigned macOS build.
cd "$(dirname "${BASH_SOURCE[0]}")/.."
export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"
if [[ -z "${JAVA_HOME:-}" ]]; then
    JAVA_HOME=$(/usr/libexec/java_home -F -v 17 2>/dev/null || true)
    if [[ -z "$JAVA_HOME" ]]; then
        JAVA_HOME="$(brew --prefix openjdk@17)/libexec/openjdk.jdk/Contents/Home"
    fi
    export JAVA_HOME
fi
if [[ ! -x "$JAVA_HOME/bin/java" ]]; then
    echo "error: Install JDK 17 and set JAVA_HOME to its home directory." >&2
    exit 1
fi
export PATH="$JAVA_HOME/bin:$PATH"
for file in Engine/Cargo.lock ../AolaLauncher/upstream/ruffle/tools/asc/asc.jar; do
    if [[ ! -s "$file" ]]; then
        echo "error: Missing $file. Use a complete checkout of the repository." >&2
        exit 1
    fi
done
