#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Managed by deputyOS CE. Example hook for /etc/deputyos/hooks.d/update-applied/.
#
# Convention:
#   * Files in /etc/deputyos/hooks.d/<event>/ are executed in
#     lexical order whenever <event> fires.
#   * Each hook reads a single JSON event payload from stdin.
#   * Exit 0 means success; non-zero is logged and (for non-blocking
#     events) ignored.
#   * Hooks shipped by the role end in `.disabled` and are NOT
#     executable; rename to remove the suffix and `chmod +x` to opt in.
#
# Available events:
#   * pre-message      JSON: { "channel": "...", "user": "...", "text": "..." }
#   * post-message     JSON: { "channel": "...", "ms": 1234, "tokens": {...} }
#   * cost-alert       JSON: { "provider": "...", "spent_usd": 1.23, ... }
#   * update-applied   JSON: { "kind": "update-applied", "platform": "openclaw",
#                            "from_version": "2026.4.25", "to_version": "2026.11.3", ... }
#
# This example reads the JSON, logs a one-liner to syslog, and exits 0.
# It is wired up at /etc/deputyos/hooks.d/update-applied/00-example.sh.disabled.

set -euo pipefail

payload="$(cat)"
logger -t deputyos-hook "update-applied: ${payload}"
exit 0
