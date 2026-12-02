#!/usr/bin/env bash
# Fails if deputyOS CE carries anything from the connected (proprietary)
# edition: its service addresses, private network, tunnels, account, payments,
# Konty, private crates or proprietary licence markings. Run in CI and before
# every commit.
set -euo pipefail
cd "$(dirname "$0")/.."

fail=0
# Words that must never appear (case-insensitive) outside this script.
pattern='api\.deputyos\.com|cdn\.deputyos\.com|web\.deputyos\.com|deputynet|cloudflared|ultrallm|deputyos-core|konty|everyday|stripe|telemetry|heartbeat|LicenseRef-deputyOS|"UNLICENSED"|deputyos-client|deputyos-ai|deputyos-payments|deputyd\.sock'
if hits=$(git ls-files -co --exclude-standard -z \
    | grep -zv -e '^scripts/check-clean.sh$' -e '^LICENSE$' -e 'package-lock.json$' -e 'Cargo.lock$' \
    | xargs -0 -r grep -nIiE "$pattern" -- 2>/dev/null); then
  echo "check-clean: found connected-edition material:" >&2
  echo "$hits" >&2
  fail=1
fi

# Every crate is Apache-2.0 through the workspace.
for manifest in crates/*/Cargo.toml; do
  [[ -f $manifest ]] || continue
  if ! grep -q '^license.workspace = true' "$manifest"; then
    echo "check-clean: $manifest must use license.workspace = true (Apache-2.0)" >&2
    fail=1
  fi
done

# Every npm package is Apache-2.0.
while IFS= read -r -d '' pkg; do
  if ! grep -q '"license": "Apache-2.0"' "$pkg"; then
    echo "check-clean: $pkg must declare \"license\": \"Apache-2.0\"" >&2
    fail=1
  fi
done < <(git ls-files -co --exclude-standard -z -- 'web/*/package.json' 'package.json')

if ((fail)); then exit 1; fi
echo "check-clean: ok"
