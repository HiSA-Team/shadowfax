#!/usr/bin/env bash
# End-to-end lifecycle of a confidential Linux TVM under Shadowfax (create,
# boot, attest, workload, terminate, destroy, reclaim) against the same Linux
# and workload booted directly on QEMU, for each payload size in PAYLOAD_MIB.
#
#   scripts/run-linux-tvm-lifecycle.sh [runs] [output-directory]
#
# The workload (guest/linux/dummy-workload) gzips and hashes a text payload.
# Native Linux gets it in plaintext; the TVM gets it encrypted and decrypts it
# with the key the verifier releases after attestation. Each boot prints
# TIMELINE,<event>,<ticks> lines on the shared `time` CSR; this script records
# them in results.csv and experiments/analyze.py turns them into phases.
#
# Every payload size is a different TVM measurement. Unknown ones are printed
# as database entries at the end: add them to DATABASE and run again.
set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
RUNS=${1:-10}
OUT=${2:-"$ROOT/experiments/linux-tvm-lifecycle/run-$(date -u +%Y%m%dT%H%M%SZ)"}
PROFILE=${PROFILE:-release}
PAYLOAD_MIB=${PAYLOAD_MIB:-"1 2 4 8 16"}
DATABASE=${DATABASE:-"$ROOT/experiments/linux-tvm-lifecycle/database.toml"}
PAYLOAD_KEY=${PAYLOAD_KEY:-"$ROOT/experiments/linux-tvm-lifecycle/payload.key"}
TIMEOUT=${TIMEOUT:-900}

BASE_INITRD="$ROOT/target/linux-tvm-initramfs.cpio.gz"
KERNEL_IMAGE="$ROOT/target/guest/linux/arch/riscv/boot/Image"
KERNEL_ELF="$ROOT/target/guest/linux/vmlinux"
GUEST_BIN="$ROOT/target/riscv64gc-unknown-linux-musl/release"

WORK=$(mktemp -d /tmp/shadowfax-lifecycle.XXXXXX)
VERIFIER_PID=
trap '[[ -z $VERIFIER_PID ]] || kill $VERIFIER_PID; rm -rf "$WORK"' EXIT
mkdir -p "$(dirname "$OUT")"
mkdir "$OUT"
[[ -f $DATABASE ]] || echo '# Verifier database: add the entries the script prints.' >"$DATABASE"

echo "Building firmware ($PROFILE), guest programs and verifier"
make -C "$ROOT" --quiet PLATFORM=generic PROFILE="$PROFILE" firmware >"$WORK/build.log" 2>&1 ||
    { cat "$WORK/build.log" >&2; exit 1; }
(
    cd "$ROOT"
    export -n RUSTFLAGS
    CARGO_PROFILE_RELEASE_STRIP=true cargo build --quiet --release \
        -p attestation-client -p dummy-workload --target riscv64gc-unknown-linux-musl
    cargo build --quiet --release -p verifier
)

# Guest root filesystem: base BusyBox, shared rcS, this experiment's init, the
# two programs. Only /data/payload differs between native and TVM.
mkdir -p "$WORK/rootfs/usr/bin" "$WORK/rootfs/data"
gzip -dc "$BASE_INITRD" | (cd "$WORK/rootfs" && cpio -idmu --quiet)
cp -a "$ROOT/guest/linux/rootfs/." "$WORK/rootfs/"
cp "$GUEST_BIN/attestation-client" "$GUEST_BIN/dummy-workload" "$WORK/rootfs/usr/bin/"

cat >"$WORK/rootfs/etc/inittab" <<'EOF'
::sysinit:/etc/init.d/rcS
::once:/etc/init.d/lifecycle
EOF

# lifecycle.mode on the kernel command line: native reads /data/payload in
# plaintext; tvm attests first and decrypts it with the released secret.
cat >"$WORK/rootfs/etc/init.d/lifecycle" <<'EOF'
#!/bin/sh
attestation-client mark guest_userspace

mode=native
for arg in $(cat /proc/cmdline); do
    case $arg in lifecycle.mode=*) mode=${arg#lifecycle.mode=} ;; esac
done

key=
if [ "$mode" = tvm ]; then
    attestation-client mark attest_start
    attestation-client attest >/tmp/secret || { echo LIFECYCLE_FAILED; poweroff -f; exit 1; }
    attestation-client mark attest_end
    key="--key-path /tmp/secret"
fi

attestation-client mark workload_start
if dummy-workload $key --blob-path /data/payload --result-path /tmp/result; then
    echo LIFECYCLE_OK
else
    echo LIFECYCLE_FAILED
fi
attestation-client mark workload_end

attestation-client mark guest_poweroff
poweroff -f
EOF
chmod +x "$WORK/rootfs/etc/init.d/lifecycle"

# A reproducible initramfs with the given payload: the TVM measurement covers
# it, so it must be byte-identical across invocations.
initramfs() {
    cp "$1" "$WORK/rootfs/data/payload"
    (
        cd "$WORK/rootfs"
        find . -exec touch -h -d @0 {} +
        find . -print0 | LC_ALL=C sort -z |
            cpio --null -o --format=newc --reproducible --quiet | gzip -9n
    ) >"$2"
}

# The TVM device tree, pointing at an initramfs of the given size.
tvm_dtb() {
    local start=0x01000000
    dtc -I dts -O dtb -o "$2" "$ROOT/guest/linux/linux-tvm.dts"
    fdtput -t s "$2" /chosen bootargs "console=ttyS0,115200 lifecycle.mode=tvm"
    fdtput -t x "$2" /chosen linux,initrd-start 0 "$start"
    fdtput -t x "$2" /chosen linux,initrd-end 0 "$(printf '0x%x' $((start + $(stat -c %s "$1"))))"
}

native_boot() {  # initrd log
    timeout "$TIMEOUT" taskset -c 0 qemu-system-riscv64 \
        -M virt -m 256M -smp 1 -display none -monitor none -serial stdio -no-reboot \
        -kernel "$KERNEL_IMAGE" -initrd "$1" \
        -append "console=ttyS0,115200 lifecycle.mode=native" </dev/null >"$2" 2>&1 || true
}

tvm_boot() {  # initrd dtb log
    timeout "$TIMEOUT" taskset -c 0 make -C "$ROOT/test/linux-tvm" --no-print-directory run \
        PROFILE="$PROFILE" KERNEL_ELF="$KERNEL_ELF" INITRD="$1" GUEST_DTB="$2" \
        NET_CHARDEV="-chardev socket,id=net0,path=$WORK/verifier.sock,reconnect-ms=1000" \
        </dev/null >"$3" 2>&1 || true
}

# Records one finished boot: its TIMELINE events and CoVE-H calls. Fails if the
# guest did not finish, or if its digest differs from the first run of this
# payload size (native and TVM must process the same plaintext).
record() {  # mode size run log
    local digest
    sed -i 's/\r$//' "$4"
    grep -q '^LIFECYCLE_OK' "$4" || return 1
    awk -F, -v row="$1,$2,$3" '$1 == "TIMELINE" { print row "," $2 "," $3 }' "$4" >>"$OUT/results.csv"
    awk -F, -v row="$2,$3" '$1 == "COVH" { print row "," $2 "," $3 "," $4 }' "$4" >>"$OUT/covh.csv"
    digest=$(awk -F, '$1 == "WORKLOAD_DIGEST" { print $2 }' "$4")
    [[ $digest == "${DIGEST:=$digest}" ]] || { echo "digest differs from earlier runs: $4" >&2; return 1; }
}

# The database entry for the TVM the verifier just rejected as unknown.
missing_entry() {  # size
    echo "[[measurements]]"
    echo "name = \"linux-tvm-lifecycle-$1MiB\""
    grep -E '^(platform|tsm|tvm) = ' "$OUT/verifier.log" | tail -3
    echo "secret = \"$(cat "$PAYLOAD_KEY")\""
    echo
}

echo 'mode,payload_mib,run,event,ticks' >"$OUT/results.csv"
echo 'payload_mib,run,call,count,ticks' >"$OUT/covh.csv"

"$ROOT/target/release/verifier" -s "$WORK/verifier.sock" -d "$DATABASE" \
    -u "$ROOT/shadowfax/keys/root_of_trust_pub.bin" 2>"$OUT/verifier.log" &
VERIFIER_PID=$!

for size in $PAYLOAD_MIB; do
    echo "Payload $size MiB: $RUNS TVM boots, then $RUNS native boots"
    "${PYTHON3:-python3}" "$ROOT/scripts/encrypt-payload.py" --size-mib "$size" \
        "$PAYLOAD_KEY" "$WORK/plain" "$WORK/encrypted"
    initramfs "$WORK/plain" "$WORK/native.cpio.gz"
    initramfs "$WORK/encrypted" "$WORK/tvm.cpio.gz"
    tvm_dtb "$WORK/tvm.cpio.gz" "$WORK/tvm.dtb"
    DIGEST=

    for run in $(seq "$RUNS"); do
        log="$OUT/tvm-${size}MiB-$run.log"
        tvm_boot "$WORK/tvm.cpio.gz" "$WORK/tvm.dtb" "$log"
        record tvm "$size" "$run" "$log" && continue
        if tail -1 "$OUT/verifier.log" | grep -q UnknownMeasurement; then
            missing_entry "$size" >>"$OUT/missing-measurements.toml"
            continue 2
        fi
        echo "TVM boot failed: $log" >&2
        exit 1
    done

    for run in $(seq "$RUNS"); do
        log="$OUT/native-${size}MiB-$run.log"
        native_boot "$WORK/native.cpio.gz" "$log"
        record native "$size" "$run" "$log" || { echo "native boot failed: $log" >&2; exit 1; }
    done
done

if [[ -f $OUT/missing-measurements.toml ]]; then
    echo "Unknown TVMs. Add these entries to $DATABASE and run again:"
    echo
    cat "$OUT/missing-measurements.toml"
    exit 1
fi
echo "Results: $OUT/results.csv"
