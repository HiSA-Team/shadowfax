#!/usr/bin/env bash
# End-to-end lifecycle of a confidential Linux TVM under Shadowfax: create,
# boot, attest, run a workload, terminate, destroy and reclaim, each phase
# timed separately; against the same Linux and workload booted directly on
# QEMU (no Shadowfax, no TSM, no attestation).
#
#   scripts/run-linux-tvm-lifecycle.sh [runs] [output-directory]
#
# Times come from the RISC-V `time` CSR (10 MHz on QEMU virt), which the TVM
# shares with its host: the launcher (test/linux-tvm) and the guest
# (`attestation-client mark`) print `TIMELINE,<event>,<ticks>` on one clock.
# The workload is /etc/workload.sh in the guest (WORKLOAD=path, default: none).
set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
RUNS=${1:-10}
OUT=${2:-"$ROOT/experiments/linux-tvm-lifecycle/run-$(date -u +%Y%m%dT%H%M%SZ)"}
TIMEOUT=${TIMEOUT:-900}
# Firmware and TSM build: release by default, debug inflates every TSM call.
PROFILE=${PROFILE:-release}
TICKS_PER_SECOND=10000000
LINUX_TARGET=riscv64gc-unknown-linux-musl

[[ $RUNS =~ ^[1-9][0-9]*$ ]] || { echo "usage: $0 [runs] [output-directory]" >&2; exit 2; }
[[ $PROFILE == debug || $PROFILE == release ]] || { echo "PROFILE: debug or release" >&2; exit 2; }
for tool in cargo cpio dtc fdtput gzip make qemu-system-riscv64 taskset timeout; do
    command -v "$tool" >/dev/null || { echo "missing tool: $tool" >&2; exit 1; }
done
"${PYTHON3:-python3}" -c 'import libfdt' 2>/dev/null ||
    { echo "layout.py needs libfdt: activate the venv (requirements.txt)" >&2; exit 1; }

BASE_INITRD=${BASE_INITRD:-"$ROOT/target/linux-tvm-initramfs.cpio.gz"}
KERNEL_IMAGE=${KERNEL_IMAGE:-"$ROOT/target/guest/linux/arch/riscv/boot/Image"}
KERNEL_ELF=${KERNEL_ELF:-"$ROOT/target/guest/linux/vmlinux"}
ROOT_KEY=${ROOT_KEY:-"$ROOT/shadowfax/keys/root_of_trust_pub.bin"}
WORKLOAD=${WORKLOAD:-}
# Reference measurements and the secret. Not in git; the first run prints the
# TVM's measurements to verifier.log.
DATABASE=${DATABASE:-"$ROOT/experiments/linux-tvm-lifecycle/database.toml"}
for file in "$BASE_INITRD" "$KERNEL_IMAGE" "$KERNEL_ELF" "$ROOT_KEY" ${WORKLOAD:+"$WORKLOAD"}; do
    [[ -f "$file" ]] || { echo "missing: $file" >&2; exit 1; }
done
if [[ ! -f "$DATABASE" ]]; then
    mkdir -p "$(dirname "$DATABASE")"
    echo 'measurements = []  # add the [[measurements]] printed in verifier.log' >"$DATABASE"
fi

WORK=$(mktemp -d /tmp/shadowfax-lifecycle.XXXXXX)
VERIFIER_PID=
cleanup() {
    [[ -z $VERIFIER_PID ]] || kill "$VERIFIER_PID" 2>/dev/null || true
    rm -rf "$WORK"
}
trap cleanup EXIT
trap 'printf "\nInterrupted. Partial logs are in %s\n" "$OUT" >&2; exit 130' INT
[[ ! -e "$OUT" ]] || { echo "output already exists: $OUT" >&2; exit 1; }
mkdir -p "$WORK/rootfs" "$OUT"

echo "BUILD firmware ($PROFILE), attestation-client, verifier"
make -C "$ROOT" --quiet PLATFORM=generic PROFILE="$PROFILE" firmware >"$WORK/build.log" 2>&1 ||
    { cat "$WORK/build.log" >&2; exit 1; }
(
    cd "$ROOT"
    env -u RUSTFLAGS CARGO_PROFILE_RELEASE_STRIP=true cargo build --quiet --release \
        -p attestation-client --target "$LINUX_TARGET"
    env -u RUSTFLAGS cargo build --quiet --release -p verifier
)
VERIFIER="$ROOT/target/release/verifier"

# Initramfs: base + shared TVM init + client + this experiment's init.
(cd "$WORK/rootfs" && gzip -dc "$BASE_INITRD" | cpio -idmu --quiet)
cp -a "$ROOT/guest/linux/rootfs/." "$WORK/rootfs/"
mkdir -p "$WORK/rootfs/usr/bin"
cp "$ROOT/target/$LINUX_TARGET/release/attestation-client" "$WORK/rootfs/usr/bin/"
if [[ -n $WORKLOAD ]]; then
    cp "$WORKLOAD" "$WORK/rootfs/etc/workload.sh"
else
    printf '#!/bin/sh\n# No workload yet: set WORKLOAD=path/to/script.\n' >"$WORK/rootfs/etc/workload.sh"
fi
chmod +x "$WORK/rootfs/etc/workload.sh"

# Like rv8: the shared rcS (mounts, motd) runs as sysinit, then this script.
cat >"$WORK/rootfs/etc/init.d/lifecycle" <<'EOF'
#!/bin/sh
attestation-client mark guest_userspace
mode=unknown
for arg in $(cat /proc/cmdline); do
    case $arg in lifecycle.mode=*) mode=${arg#lifecycle.mode=};; esac
done
status=OK
if [ "$mode" = tvm ]; then
    attestation-client mark attest_start
    attestation-client attest -d /dev/ttyS1 >/tmp/secret && [ -s /tmp/secret ] || status=FAILED
    attestation-client mark attest_end
fi
attestation-client mark workload_start
/etc/workload.sh || status=FAILED
attestation-client mark workload_end
echo "LIFECYCLE_$status"
attestation-client mark guest_poweroff
poweroff -f
EOF
chmod +x "$WORK/rootfs/etc/init.d/lifecycle"
cat >"$WORK/rootfs/etc/inittab" <<'EOF'
::sysinit:/etc/init.d/rcS
::once:/etc/init.d/lifecycle
EOF

# Reproducible archive: the TVM measurement covers the initramfs, so it must be
# byte-identical across invocations for the database entry to keep matching.
INITRD="$WORK/lifecycle-initramfs.cpio.gz"
(
    cd "$WORK/rootfs"
    find . -exec touch -h -d @0 {} +
    find . -print0 | LC_ALL=C sort -z |
        cpio --null -o --format=newc --reproducible --quiet | gzip -9n >"$INITRD"
)

TVM_DTB="$WORK/linux-tvm.dtb"
dtc -I dts -O dtb -o "$TVM_DTB" "$ROOT/guest/linux/linux-tvm.dts"
INITRD_START=$((0x01000000))
fdtput -t s "$TVM_DTB" /chosen bootargs "console=ttyS0,115200 lifecycle.mode=tvm"
fdtput -t x "$TVM_DTB" /chosen linux,initrd-start 0 "0x$(printf '%x' "$INITRD_START")"
fdtput -t x "$TVM_DTB" /chosen linux,initrd-end 0 \
    "0x$(printf '%x' $((INITRD_START + $(stat -c %s "$INITRD"))))"

# Phase durations (seconds) from one log's TIMELINE events, as mode,run,phase,s
# rows. Fails unless the guest finished (LIFECYCLE_OK).
phases() {
    local mode=$1 run=$2 log=$3
    tr -d '\r' <"$log" | awk -F, -v mode="$mode" -v run="$run" -v hz="$TICKS_PER_SECOND" '
        $1 == "TIMELINE" { t[$2] = $3 }
        /^LIFECYCLE_OK/ { ok = 1 }
        function phase(name, from, to) {
            if (!(from in t) || !(to in t)) { missing = missing " " name; return }
            printf "%s,%d,%s,%.6f\n", mode, run, name, (t[to] - t[from]) / hz
        }
        END {
            if (!ok) exit 1
            if (mode == "tvm") {
                phase("create", "create_start", "create_end")
                phase("boot", "run_start", "guest_userspace")
                phase("attest", "attest_start", "attest_end")
            } else {
                t["reset"] = 0  # the time CSR counts from machine reset
                phase("boot", "reset", "guest_userspace")
            }
            phase("workload", "workload_start", "workload_end")
            if (mode == "tvm") {
                phase("terminate", "guest_poweroff", "run_end")
                phase("destroy", "run_end", "destroy_end")
                phase("reclaim", "destroy_end", "reclaim_end")
                phase("total", "create_start", "reclaim_end")
            } else {
                phase("total", "reset", "guest_poweroff")
            }
            if (missing) { print "missing TIMELINE events for:" missing > "/dev/stderr"; exit 1 }
        }'
}

RESULTS="$OUT/results.csv"
COVH="$OUT/covh.csv"
echo 'mode,run,phase,seconds' >"$RESULTS"
echo 'run,call,count,seconds' >"$COVH"

# Baseline: OpenSBI starts Linux directly. No Shadowfax, no TSM, no verifier.
echo "===== NATIVE LINUX: direct QEMU, host CPU 0 ====="
for run in $(seq "$RUNS"); do
    log="$OUT/native-$run.log"
    timeout "$TIMEOUT" taskset -c 0 qemu-system-riscv64 \
        -M virt -m 256M -smp 1 -display none -monitor none -serial stdio -no-reboot \
        -kernel "$KERNEL_IMAGE" -initrd "$INITRD" \
        -append "console=ttyS0,115200 lifecycle.mode=native" </dev/null >"$log" 2>&1 || true
    phases native "$run" "$log" | tee -a "$RESULTS" ||
        { echo "native run $run did not finish: $log" >&2; exit 1; }
done

# The TVM: Shadowfax firmware, signed TSM, host launcher test/linux-tvm. QEMU
# connects the TVM's second UART to the verifier, one session per boot.
SOCKET="$WORK/verifier.sock"
"$VERIFIER" -s "$SOCKET" -d "$DATABASE" -u "$ROOT_KEY" 2>"$OUT/verifier.log" &
VERIFIER_PID=$!
for _ in $(seq 50); do [[ -S $SOCKET ]] && break; sleep 0.1; done
[[ -S $SOCKET ]] || { cat "$OUT/verifier.log" >&2; exit 1; }

echo "===== TVM LINUX: Shadowfax -> TSM -> guest Linux -> verifier, host CPU 0 ====="
for run in $(seq "$RUNS"); do
    log="$OUT/tvm-$run.log"
    timeout "$TIMEOUT" taskset -c 0 make -C "$ROOT/test/linux-tvm" --no-print-directory run \
        PROFILE="$PROFILE" KERNEL_ELF="$KERNEL_ELF" INITRD="$INITRD" GUEST_DTB="$TVM_DTB" \
        NET_CHARDEV="-chardev socket,id=net0,path=$SOCKET,reconnect-ms=1000" \
        </dev/null >"$log" 2>&1 || true
    phases tvm "$run" "$log" | tee -a "$RESULTS" || {
        echo "tvm run $run did not finish: $log" >&2
        echo "verifier.log (an unknown TVM's measurements go in $DATABASE):" >&2
        cat "$OUT/verifier.log" >&2
        exit 1
    }
    tr -d '\r' <"$log" | awk -F, -v run="$run" -v hz="$TICKS_PER_SECOND" \
        '$1 == "COVH" { printf "%d,%s,%d,%.6f\n", run, $2, $3, $4 / hz }' >>"$COVH"
done

SUMMARY="$OUT/summary.csv"
awk -F, '
    NR > 1 {
        key = $1 "," $3
        if (!(key in n)) order[++keys] = key
        n[key]++; sum[key] += $4; sq[key] += $4 * $4
    }
    END {
        print "mode,phase,runs,mean_s,std_s"
        for (i = 1; i <= keys; i++) {
            k = order[i]; mean = sum[k] / n[k]
            var = n[k] > 1 ? (sq[k] - n[k] * mean * mean) / (n[k] - 1) : 0
            printf("%s,%d,%.6f,%.6f\n", k, n[k], mean, (var > 0 ? sqrt(var) : 0))
        }
    }' "$RESULTS" >"$SUMMARY"

echo
column -s, -t "$SUMMARY"
echo "Results: $RESULTS (per run), $COVH (CoVE-H calls), $SUMMARY"
