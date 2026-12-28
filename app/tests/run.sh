#!/bin/sh
set -eu
cd "$(dirname "$0")"
mkdir -p ../build
swiftc -D DEMO ../Sources/Engine.swift ../Sources/Update.swift main.swift -o ../build/tests
DISKWIZ_BIN="${DISKWIZ_BIN:-$PWD/fake-engine}" ../build/tests
