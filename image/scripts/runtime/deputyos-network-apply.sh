#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# deputyos-network-apply.sh: boot-time egress firewall re-applier.
#
# ExecStart of deputyos-network-apply.service. Re-renders the deputyOS
# firewall (/etc/deputyos/firewall.d/deputyos.nft) from
# /etc/deputyos/network-policy.json and loads it. Only its own nftables table
# (`inet deputyos`) is replaced, so ufw's inbound rules survive. Re-applying at
# boot drops any rule a process injected at runtime and re-pins allow-list
# addresses.
set -eu

if [ ! -x /usr/local/bin/deputyctl ]; then
    echo "deputyos-network-apply: deputyctl missing, skipping" >&2
    exit 0
fi
exec /usr/local/bin/deputyctl network apply
