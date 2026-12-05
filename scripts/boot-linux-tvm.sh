#!/usr/bin/env bash
# Boot a Linux TVM on the standalone TSM (no Shadowfax firmware).
#
# Adds the shared TVM init (guest/linux/rootfs) and attestation-client to the
# user's base initramfs, compiles the guest device tree with the initramfs
# range, embeds kernel + DTB + initramfs into the standalone TSM and runs it in
# QEMU. The base initramfs only needs a static BusyBox. A second
# UART (QEMU pci-serial at 00:01.0, GPA 0x18001000) is exposed on a Unix socket:
#   socat - UNIX-CONNECT:target/boot-linux-tvm/net.sock
#
#   scripts/boot-linux-tvm.sh
#   KERNEL_ELF=/path/to/vmlinux BASE_INITRD=/path/to/initramfs.cpio.gz scripts/boot-linux-tvm.sh

set -euo pipefail

ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
BUILD_DIR=${BUILD_DIR:-$ROOT/target/boot-linux-tvm}

# User-provided Linux ELF and initramfs.
KERNEL_ELF=$(realpath "${KERNEL_ELF:-$ROOT/target/linux/guest/vmlinux}")
BASE_INITRD=$(realpath "${BASE_INITRD:-$ROOT/target/linux-tvm-initramfs.cpio.gz}")
DTS=${DTS:-$ROOT/guest/linux/linux-tvm.dts}
NET_SOCK=${NET_SOCK:-$BUILD_DIR/net.sock}
QEMU=${QEMU:-qemu-system-riscv64}
PROFILE=${PROFILE:-debug}
TARGET_TRIPLET=riscv64imac-unknown-none-elf
LINUX_TARGET=riscv64gc-unknown-linux-musl
case $PROFILE in
    debug) CARGO_PROFILE=() ;;
    release) CARGO_PROFILE=(--release) ;;
    *) echo "PROFILE must be debug or release, got: $PROFILE" >&2; exit 2 ;;
esac

# The TSM places the initramfs at this guest physical address.
INITRD_START=0x01000000

ROOTFS=$BUILD_DIR/rootfs
INITRD=$BUILD_DIR/initramfs.cpio.gz
DTB=$BUILD_DIR/linux-tvm.dtb
TSM=$ROOT/target/standalone/$TARGET_TRIPLET/$PROFILE/tsm

for file in "$KERNEL_ELF" "$BASE_INITRD" "$DTS"; do
    [[ -f $file ]] || { echo "missing: $file" >&2; exit 1; }
done
mkdir -p "$BUILD_DIR"

rm -rf "$ROOTFS"
mkdir -p "$ROOTFS"
(
    cd "$ROOTFS"
    gzip -dc "$BASE_INITRD" | cpio -idmu --quiet
)

# Shared TVM init (BusyBox init, rcS, motd) on top of the user's base rootfs.
cp -a "$ROOT/guest/linux/rootfs/." "$ROOTFS/"
mkdir -p "$ROOTFS/usr/bin"

# From the root, without RUSTFLAGS: .cargo/config.toml makes it a static binary.
(
    cd "$ROOT"
    env -u RUSTFLAGS cargo build -p attestation-client --target "$LINUX_TARGET" "${CARGO_PROFILE[@]}"
)
cp "$ROOT/target/$LINUX_TARGET/$PROFILE/attestation-client" "$ROOTFS/usr/bin/attestation-client"

(
    cd "$ROOTFS"
    find . -print0 | cpio --null -o --format=newc --quiet | gzip -9 >"$INITRD"
)

dtc -I dts -O dtb -o "$DTB" "$DTS"
fdtput -t x "$DTB" /chosen linux,initrd-start 0 "$INITRD_START"
fdtput -t x "$DTB" /chosen linux,initrd-end 0 \
    "$(printf '0x%x' $((INITRD_START + $(stat -c %s "$INITRD"))))"

make -C "$ROOT" tsm-standalone PROFILE="$PROFILE" \
    TSM_GUEST_ELF="$KERNEL_ELF" TSM_GUEST_DTB="$DTB" TSM_GUEST_INITRD="$INITRD"

exec "$QEMU" -M virt -m 1G -smp 1 -nographic -kernel "$TSM" \
    -device pci-serial,chardev=net0 \
    -chardev socket,id=net0,path="$NET_SOCK",server=on,wait=off
