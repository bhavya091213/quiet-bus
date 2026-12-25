#!/bin/bash
# Builds QuietbusMic.driver, runs its tests and signs it. Installs nothing.
set -euo pipefail
cd "$(dirname "$0")/.."

cmake -S . -B build -Wno-dev
cmake --build build --parallel
ctest --test-dir build --output-on-failure
scripts/sign.sh
echo "Built $PWD/build/QuietbusMic.driver"
