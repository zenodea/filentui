#!/bin/sh
# Execute only the synthetic script paired with this test symlink. The executable
# itself is never open for writing when concurrent tests fork (Linux ETXTBSY).
set -eu
. "$0.sh"
