#!/usr/bin/env bash
# Boot latency of a confidential Linux TVM that attests and receives a secret,
# against the same Linux booted directly on QEMU (no TSM, no attestation).
#
#   scripts/run-linux-boot-latency.sh [runs] [output-directory]
#
# Times are taken on the host: each serial line is stamped with $EPOCHREALTIME
# (microseconds) as it leaves QEMU, relative to the instant QEMU is launched. A
# guest clock would miss everything before the kernel (QEMU, OpenSBI, the TSM
# building the TVM). The guest prints two markers:
#   BOOT_USERSPACE <uptime>  first thing init runs: the kernel is up
#   BOOT_READY               the workload can start: tvm has its secret
# The TVM attests to the verifier (verifier/) over its second UART; the native
# VM has nothing to attest, so it is READY right after mounting filesystems.
set -euo pipefail
export LC_ALL=C # $EPOCHREALTIME must use a '.' decimal separator

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
RUNS=${1:-10}
OUT=${2:-"$ROOT/experiments/boot-latency/run-$(date -u +%Y%m%dT%H%M%SZ)"}
TIMEOUT=${TIMEOUT:-300}
RUSTFLAGS=${RUSTFLAGS:--C target-feature=+h}
TARGET=riscv64imac-unknown-none-elf
LINUX_TARGET=riscv64gc-unknown-linux-musl
# Build profile of the TSM under test: debug (default) or release.
PROFILE=${PROFILE:-debug}
case $PROFILE in
    debug) CARGO_PROFILE=() ;;
    release) CARGO_PROFILE=(--release) ;;
    *) echo "PROFILE must be debug or release, got: $PROFILE" >&2; exit 2 ;;
esac

[[ $RUNS =~ ^[1-9][0-9]*$ ]] || { echo "usage: $0 [runs] [output-directory]" >&2; exit 2; }

for tool in cargo cpio dtc fdtput gzip qemu-system-riscv64 taskset timeout; do
    command -v "$tool" >/dev/null || { echo "missing tool: $tool" >&2; exit 1; }
done

# Guest artifacts, plus the platform DICE package and root key from `make firmware`.
BASE_INITRD=${BASE_INITRD:-"$ROOT/target/linux-tvm-initramfs.cpio.gz"}
KERNEL_IMAGE=${KERNEL_IMAGE:-"$ROOT/target/guest/linux/arch/riscv/boot/Image"}
KERNEL_ELF=${KERNEL_ELF:-"$ROOT/target/guest/linux/vmlinux"}
DICE_PACKAGE=${DICE_PACKAGE:-"$ROOT/target/artifacts/shadowfax.dice.bin"}
ROOT_KEY=${ROOT_KEY:-"$ROOT/shadowfax/keys/root_of_trust_pub.bin"}
# Reference measurements and the secret. Not in git (experiments/ keeps only
# results); the first run prints the TVM's measurements to verifier.log.
DATABASE=${DATABASE:-"$ROOT/experiments/boot-latency/database.toml"}
for file in "$BASE_INITRD" "$KERNEL_IMAGE" "$KERNEL_ELF" "$DICE_PACKAGE" "$ROOT_KEY"; do
    [[ -f "$file" ]] || { echo "missing artifact: $file" >&2; exit 1; }
done
if [[ ! -f "$DATABASE" ]]; then
    mkdir -p "$(dirname "$DATABASE")"
    echo 'measurements = []  # add the [[measurements]] printed in verifier.log' >"$DATABASE"
fi

# setup temporary working directory
WORK=$(mktemp -d /tmp/shadowfax-boot-latency.XXXXXX)
VERIFIER_PID=
cleanup() {
    [[ -z $VERIFIER_PID ]] || kill "$VERIFIER_PID" 2>/dev/null || true
    rm -rf "$WORK"
}
trap cleanup EXIT
trap 'printf "\nInterrupted. Partial logs are in %s\n" "$OUT" >&2; exit 130' INT
[[ ! -e "$OUT" ]] || { echo "output already exists: $OUT" >&2; exit 1; }
mkdir -p "$WORK/rootfs" "$OUT"

# Guest client (stripped: a smaller initramfs is less to load and measure) and
# host verifier. Without RUSTFLAGS: .cargo/config.toml makes the client static.
echo "BUILD attestation-client, verifier"
(
    cd "$ROOT"
    env -u RUSTFLAGS CARGO_PROFILE_RELEASE_STRIP=true cargo build --quiet --release \
        -p attestation-client --target "$LINUX_TARGET"
    env -u RUSTFLAGS cargo build --quiet --release -p verifier
)
VERIFIER="$ROOT/target/release/verifier"

(
    cd "$WORK/rootfs"
    gzip -dc "$BASE_INITRD" | cpio -idmu --quiet
)
# Shared TVM init (BusyBox init, rcS, motd) on top of the user's base rootfs.
cp -a "$ROOT/guest/linux/rootfs/." "$WORK/rootfs/"
mkdir -p "$WORK/rootfs/usr/bin"
cp "$ROOT/target/$LINUX_TARGET/release/attestation-client" "$WORK/rootfs/usr/bin/"

# Like rv8: the shared rcS (mounts, motd) runs as sysinit, then this script
# once. The userspace marker is its first line, after rcS in both modes.
cat >"$WORK/rootfs/etc/init.d/boot-latency" <<'EOF'
#!/bin/sh
read -r uptime _ </proc/uptime
echo "BOOT_USERSPACE $uptime"

mode=unknown
for arg in $(cat /proc/cmdline); do
    case $arg in bootlat.mode=*) mode=${arg#bootlat.mode=};; esac
done
if [ "$mode" != tvm ]; then
    echo BOOT_READY
elif attestation-client attest -d /dev/ttyS1 >/tmp/secret && [ -s /tmp/secret ]; then
    echo BOOT_READY
else
    echo BOOT_FAILED
fi
sync
sleep 1
poweroff -f
EOF
chmod +x "$WORK/rootfs/etc/init.d/boot-latency"
cat >"$WORK/rootfs/etc/inittab" <<'EOF'
::sysinit:/etc/init.d/rcS
::once:/etc/init.d/boot-latency
EOF

# Reproducible archive: the TVM measurement covers the initramfs, so it must be
# byte-identical across invocations for the database entry to keep matching.
INITRD="$WORK/boot-latency-initramfs.cpio.gz"
(
    cd "$WORK/rootfs"
    find . -exec touch -h -d @0 {} +
    find . -print0 | LC_ALL=C sort -z |
        cpio --null -o --format=newc --reproducible --quiet | gzip -9n >"$INITRD"
)

# One boot: every serial line is prefixed with its host timestamp; the first
# line is the launch instant. Prints the CSV row (without the mode).
boot() {
    local mode=$1 run=$2
    local log="$OUT/$mode-$run.log"
    shift 2
    {
        echo "$EPOCHREALTIME LAUNCH"
        timeout "$TIMEOUT" taskset -c 0 qemu-system-riscv64 "$@" 2>&1 || true
    } | while IFS= read -r line; do
        printf '%s %s\n' "$EPOCHREALTIME" "${line%$'\r'}"
    done >"$log"
    # The LAUNCH line is stamped twice: "<reader> <launch> LAUNCH".
    awk -v run="$run" '
        NR == 1 { launch = $2 }
        /BOOT_USERSPACE/ && !user { user = $1 - launch; uptime = $NF }
        /BOOT_READY/ && !ready { ready = $1 - launch }
        END {
            if (!user || !ready) exit 1
            printf "%d,%.6f,%.6f,%.6f,%s\n", run, user, ready, ready - user, uptime
        }' "$log"
}

RESULTS="$OUT/results.csv"
echo 'mode,run,userspace_s,ready_s,ready_minus_userspace_s,kernel_uptime_s' >"$RESULTS"

# Baseline: OpenSBI starts Linux directly. There is no TSM in this command.
echo "===== NATIVE LINUX: direct QEMU, host CPU 0 ====="
for run in $(seq "$RUNS"); do
    row=$(boot native "$run" \
        -M virt -m 256M -smp 1 -display none -monitor none \
        -chardev stdio,id=console,signal=on -serial chardev:console -no-reboot \
        -kernel "$KERNEL_IMAGE" -initrd "$INITRD" \
        -append "console=ttyS0,115200 bootlat.mode=native") || {
        echo "native run $run did not finish: $OUT/native-$run.log" >&2
        exit 1
    }
    echo "native,$row" | tee -a "$RESULTS"
done

# The TVM: same kernel and initramfs, launched by the standalone TSM, which
# derives its attestation context from the platform DICE package.
TVM_DTB="$WORK/linux-tvm.dtb"
dtc -I dts -O dtb -o "$TVM_DTB" "$ROOT/guest/linux/linux-tvm.dts"
INITRD_START=$((0x01000000))
INITRD_END=$((INITRD_START + $(stat -c %s "$INITRD")))
fdtput -t s "$TVM_DTB" /chosen bootargs "console=ttyS0,115200 bootlat.mode=tvm"
fdtput -t x "$TVM_DTB" /chosen linux,initrd-start 0 "0x$(printf '%x' "$INITRD_START")"
fdtput -t x "$TVM_DTB" /chosen linux,initrd-end 0 "0x$(printf '%x' "$INITRD_END")"

echo "BUILD standalone TSM ($PROFILE)"
if ! TSM_GUEST_ELF="$KERNEL_ELF" \
    TSM_GUEST_DTB="$TVM_DTB" \
    TSM_GUEST_INITRD="$INITRD" \
    TSM_DICE_PACKAGE="$DICE_PACKAGE" \
    RUSTFLAGS="$RUSTFLAGS" \
    cargo build --quiet --manifest-path "$ROOT/Cargo.toml" --target "$TARGET" \
        --target-dir "$ROOT/target/standalone" \
        -p tsm "${CARGO_PROFILE[@]}" --features standalone >"$WORK/tsm-build.log" 2>&1; then
    cat "$WORK/tsm-build.log" >&2
    exit 1
fi

# QEMU connects the TVM's second UART to this socket, one session per boot.
SOCKET="$WORK/verifier.sock"
"$VERIFIER" -s "$SOCKET" -d "$DATABASE" -u "$ROOT_KEY" 2>"$OUT/verifier.log" &
VERIFIER_PID=$!
for _ in $(seq 50); do [[ -S $SOCKET ]] && break; sleep 0.1; done
[[ -S $SOCKET ]] || { cat "$OUT/verifier.log" >&2; exit 1; }

echo "===== TVM LINUX: QEMU -> TSM -> guest Linux -> verifier, host CPU 0 ====="
for run in $(seq "$RUNS"); do
    row=$(boot tvm "$run" \
        -M virt -m 1G -smp 1 -display none -monitor none \
        -chardev stdio,id=console,signal=on -serial chardev:console -no-reboot \
        -kernel "$ROOT/target/standalone/$TARGET/$PROFILE/tsm" \
        -device pci-serial,chardev=net0 -chardev socket,id=net0,path="$SOCKET") || {
        echo "tvm run $run did not get its secret: $OUT/tvm-$run.log" >&2
        echo "verifier.log (an unknown TVM's measurements go in $DATABASE):" >&2
        cat "$OUT/verifier.log" >&2
        exit 1
    }
    echo "tvm,$row" | tee -a "$RESULTS"
done

SUMMARY="$OUT/summary.csv"
awk -F, '
    NR > 1 {
        n[$1]++
        for (c = 3; c <= 6; c++) { sum[$1, c] += $c; sq[$1, c] += $c * $c }
    }
    END {
        print "mode,runs,userspace_mean_s,userspace_std_s,ready_mean_s,ready_std_s,ready_minus_userspace_mean_s,ready_minus_userspace_std_s,kernel_uptime_mean_s,kernel_uptime_std_s"
        split("native tvm", modes, " ")
        for (i = 1; i <= 2; i++) {
            m = modes[i]
            line = m "," n[m]
            for (c = 3; c <= 6; c++) {
                mean = sum[m, c] / n[m]
                var = n[m] > 1 ? (sq[m, c] - n[m] * mean * mean) / (n[m] - 1) : 0
                line = line sprintf(",%.6f,%.6f", mean, var > 0 ? sqrt(var) : 0)
            }
            print line
        }
    }' "$RESULTS" >"$SUMMARY"

echo
column -s, -t "$SUMMARY"
echo "Results: $RESULTS"
echo "Summary: $SUMMARY"
