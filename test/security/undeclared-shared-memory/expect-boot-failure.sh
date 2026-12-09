#!/usr/bin/env bash
# Stand-in for QEMU: boot the platform and expect Shadowfax to reject the
# device tree. A rejected tree panics and spins, so bound the run and look for
# the reason. The raw console is shown only on failure, so the test runner
# does not mistake the expected panic for a crash.
set -uo pipefail

output=$(timeout "${BOOT_TIMEOUT:-20}" qemu-system-riscv64 "$@" </dev/null 2>&1)
if grep -q 'overlap without shadowfax,shared' <<<"$output"; then
    echo "[HOST] PASS: undeclared RAM sharing was rejected at boot"
    exit 0
fi
printf '%s\n' "$output"
echo "[HOST] FAIL: Shadowfax booted a device tree with undeclared RAM sharing"
exit 1
