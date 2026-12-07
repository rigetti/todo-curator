#!/usr/bin/env bash

set -euo pipefail

hash todo-curator >/dev/null

# Source auth setup helper
# (`readlink -f` works on macOS since at least version 13)
script_dir="$(dirname "$(readlink -f "${BASH_SOURCE[0]}")")"
# shellcheck source=./auth-setup.sh
source "${script_dir}/auth-setup.sh"

# Run todo-curator with all arguments passed through
exec todo-curator "$@"
