#!/bin/sh
set -eu

test -f Cargo.toml
test -d packages

# Restored source timestamps can predate Cargo's shared target cache. Run this
# inside the cache-mounted build step so Cargo checks the copied workspace again.
# Leave build outputs, downloaded dependencies and source bytes untouched.
find . \( -path './target' -o -path './.git' -o -name node_modules \) -prune \
    -o -type f -exec touch -c {} +
