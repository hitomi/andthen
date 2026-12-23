#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
exec dx serve --desktop --hot-patch --features hot-reload --always-on-top false "$@"
