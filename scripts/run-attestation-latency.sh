#!/usr/bin/env bash
# Attestation latency of a Linux TVM under Shadowfax, X25519 against ML-KEM-768
# session keys, split into protocol steps.
#
#   scripts/run-attestation-latency.sh [runs] [output-directory]
#
# The TVM boots, runs `attestation-client attest --timeline` once and powers
# off. The client prints TIMELINE,attest_<step>,<ticks> after each step
# (nonce, keygen, evidence, sent, reply, unsealed) and the message sizes; this
# script records them and experiments/analyze.py tabulates them. The two
# algorithms are booted alternately, so drift affects both alike.
#
# The algorithm is on the kernel command line, which the TVM measurement
# covers: each algorithm needs its own database entry. Unknown ones are
# printed at the end of the first pass: add them to DATABASE and run again.
set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
RUNS=${1:-30}
OUT=${2:-"$ROOT/experiments/attestation-latency/run-$(date -u +%Y%m%dT%H%M%SZ)"}
PROFILE=${PROFILE:-release}
ALGORITHMS=${ALGORITHMS:-"x25519 mlkem"}
DATABASE=${DATABASE:-"$ROOT/experiments/attestation-latency/database.toml"}
SECRET=${SECRET:-"6174746573746174696f6e2d6c6174656e6379"}  # "attestation-latency"
TIMEOUT=${TIMEOUT:-600}

BASE_INITRD="$ROOT/target/linux-tvm-initramfs.cpio.gz"
KERNEL_ELF="$ROOT/target/guest/linux/vmlinux"
GUEST_BIN="$ROOT/target/riscv64gc-unknown-linux-musl/release"

WORK=$(mktemp -d /tmp/shadowfax-attestation.XXXXXX)
VERIFIER_PID=
trap '[[ -z $VERIFIER_PID ]] || kill $VERIFIER_PID; rm -rf "$WORK"' EXIT
mkdir -p "$(dirname "$OUT")"
mkdir "$OUT"
[[ -f $DATABASE ]] || echo '# Verifier database: add the entries the script prints.' >"$DATABASE"

echo "Building firmware ($PROFILE), attestation-client and verifier"
make -C "$ROOT" --quiet PLATFORM=generic PROFILE="$PROFILE" firmware >"$WORK/build.log" 2>&1 ||
    { cat "$WORK/build.log" >&2; exit 1; }
(
    cd "$ROOT"
    export -n RUSTFLAGS
    CARGO_PROFILE_RELEASE_STRIP=true cargo build --quiet --release \
        -p attestation-client --target riscv64gc-unknown-linux-musl
    cargo build --quiet --release -p verifier
)

# Guest root filesystem: base BusyBox, shared rcS, the client and this init.
mkdir -p "$WORK/rootfs/usr/bin"
gzip -dc "$BASE_INITRD" | (cd "$WORK/rootfs" && cpio -idmu --quiet)
cp -a "$ROOT/guest/linux/rootfs/." "$WORK/rootfs/"
cp "$GUEST_BIN/attestation-client" "$WORK/rootfs/usr/bin/"

cat >"$WORK/rootfs/etc/inittab" <<'EOF'
::sysinit:/etc/init.d/rcS
::once:/etc/init.d/attestation
EOF

# attest.key on the kernel command line: x25519 or mlkem.
cat >"$WORK/rootfs/etc/init.d/attestation" <<'EOF'
#!/bin/sh
key=x25519
for arg in $(cat /proc/cmdline); do
    case $arg in attest.key=*) key=${arg#attest.key=} ;; esac
done

attestation-client mark attest_start
if attestation-client attest --timeline -k "$key" >/tmp/secret; then
    attestation-client mark attest_end
    echo ATTEST_OK
else
    echo ATTEST_FAILED
fi
poweroff -f
EOF
chmod +x "$WORK/rootfs/etc/init.d/attestation"

# Reproducible initramfs: the TVM measurement covers it.
(
    cd "$WORK/rootfs"
    find . -exec touch -h -d @0 {} +
    find . -print0 | LC_ALL=C sort -z |
        cpio --null -o --format=newc --reproducible --quiet | gzip -9n
) >"$WORK/initramfs.cpio.gz"

# One device tree per algorithm, differing only in the kernel command line.
for alg in $ALGORITHMS; do
    start=0x01000000
    dtb="$WORK/$alg.dtb"
    dtc -I dts -O dtb -o "$dtb" "$ROOT/guest/linux/linux-tvm.dts"
    fdtput -t s "$dtb" /chosen bootargs "console=ttyS0,115200 attest.key=$alg"
    fdtput -t x "$dtb" /chosen linux,initrd-start 0 "$start"
    fdtput -t x "$dtb" /chosen linux,initrd-end 0 \
        "$(printf '0x%x' $((start + $(stat -c %s "$WORK/initramfs.cpio.gz"))))"
done

tvm_boot() {  # algorithm log
    timeout "$TIMEOUT" taskset -c 0 make -C "$ROOT/test/linux-tvm" --no-print-directory run \
        PROFILE="$PROFILE" KERNEL_ELF="$KERNEL_ELF" INITRD="$WORK/initramfs.cpio.gz" \
        GUEST_DTB="$WORK/$1.dtb" \
        NET_CHARDEV="-chardev socket,id=net0,path=$WORK/verifier.sock,reconnect-ms=1000" \
        </dev/null >"$2" 2>&1 || true
}

# Records one finished boot: its TIMELINE events and, once per algorithm, the
# message sizes. Fails if the guest did not attest.
record() {  # algorithm run log
    sed -i 's/\r$//' "$3"
    grep -q '^ATTEST_OK' "$3" || return 1
    awk -F, -v row="$1,$2" '$1 == "TIMELINE" { print row "," $2 "," $3 }' "$3" >>"$OUT/results.csv"
    grep -q "^$1," "$OUT/sizes.csv" ||
        awk -F, -v alg="$1" '$1 == "ATTEST_SIZES" { print alg "," $2 "," $3 "," $4 "," $5 }' "$3" >>"$OUT/sizes.csv"
}

# The database entry for the TVM the verifier just rejected as unknown.
missing_entry() {  # algorithm
    echo "[[measurements]]"
    echo "name = \"attestation-latency-$1\""
    grep -E '^(platform|tsm|tvm) = ' "$OUT/verifier.log" | tail -3
    echo "secret = \"$SECRET\""
    echo
}

echo 'algorithm,run,event,ticks' >"$OUT/results.csv"
echo 'algorithm,evidence,public_key,key_share,sealed_secret' >"$OUT/sizes.csv"

"$ROOT/target/release/verifier" -s "$WORK/verifier.sock" -d "$DATABASE" \
    -u "$ROOT/shadowfax/keys/root_of_trust_pub.bin" 2>"$OUT/verifier.log" &
VERIFIER_PID=$!

for run in $(seq "$RUNS"); do
    echo "Run $run/$RUNS: $ALGORITHMS"
    for alg in $ALGORITHMS; do
        log="$OUT/$alg-$run.log"
        tvm_boot "$alg" "$log"
        record "$alg" "$run" "$log" && continue
        if [[ $run == 1 ]] && tail -1 "$OUT/verifier.log" | grep -q UnknownMeasurement; then
            missing_entry "$alg" >>"$OUT/missing-measurements.toml"
            continue
        fi
        echo "TVM boot failed: $log" >&2
        exit 1
    done
    if [[ -f $OUT/missing-measurements.toml ]]; then
        echo "Unknown TVMs. Add these entries to $DATABASE and run again:"
        echo
        cat "$OUT/missing-measurements.toml"
        exit 1
    fi
done
echo "Results: $OUT/results.csv"
