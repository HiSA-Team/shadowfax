# Linux TVM guest

This directory describes Linux running as a confidential TVM guest in VS-mode. It is distinct from
the untrusted Linux host documented in the repository's main `SETUP.md`.

You provide your own kernel and root filesystem. The standalone TSM embeds them at build time from
these default paths (override with `TSM_GUEST_ELF`, `TSM_GUEST_DTB` and `TSM_GUEST_INITRD`):

```text
target/guest/linux/vmlinux               Linux ELF (not Image)
target/linux-tvm.dtb                     guest device tree
target/linux-tvm-initramfs.cpio.gz       initramfs
```

The committed files are tested references:

- `kernel.config`: Linux 7.1 RISC-V configuration. Build with
  `ARCH=riscv CROSS_COMPILE=riscv64-unknown-linux-gnu-`; it is complete for 7.1, so
  `olddefconfig` asks nothing.
- `busybox.config`: BusyBox 1.38 configuration, static, using the toolchain's default ABI.
- `linux-tvm.dts`: minimal TVM device tree describing one CPU, 256 MiB of RAM and the UART mapping.
- `riscv-cove-guest.patch`: Linux 7.1 patch adding the CoVE attestation driver (see below).
- `attestation-client/`: Rust CLI for attestation in the guest (`dump-evidence` prints an evidence file).
- `rootfs/`: shared TVM init, copied on top of your initramfs: BusyBox init (`/init`, `etc/inittab`),
  `etc/init.d/rcS` (mounts proc, sysfs, devtmpfs and configfs) and `etc/motd`.

## Kernel requirements

- `CONFIG_FPU`: the TVM CPU exposes F/D and RV64GC userspace uses them.
- `CONFIG_SERIAL_8250`, `CONFIG_SERIAL_8250_CONSOLE`, `CONFIG_SERIAL_OF_PLATFORM`: the TVM UARTs.
- `CONFIG_BLK_DEV_INITRD` with the matching decompressor (e.g. `CONFIG_RD_GZIP`).
- `CONFIG_BINFMT_SCRIPT`: `etc/init.d/rcS` is a shell script.
- `CONFIG_DEVTMPFS` and `CONFIG_CONFIGFS_FS`: mounted by `rcS`.

## Run

`scripts/boot-linux-tvm.sh` unpacks your initramfs, copies `rootfs/` over it (so its `/init`
replaces the base one) and adds `/usr/bin/attestation-client`; the base initramfs only needs a static
BusyBox. The benchmark scripts (`run-rv8.sh`, `run-coremark.sh`, `run-riscv-tests.sh`) start from
the same `rootfs/`. The script then compiles `linux-tvm.dts` with the initramfs range, builds the standalone TSM and
boots it. Outputs go in `target/boot-linux-tvm/`.

The second UART (`/dev/ttyS1`) connects to the verifier: the verifier listens on the socket
(`NET_SOCK`, default `target/verifier.sock`) and QEMU is the client. QEMU retries
every second until the verifier is up, and reconnects after each session, so start them in either
order and run `attestation-client attest` as many times as you like:

```sh
# terminal 1
cargo run -p verifier -- \
    -d database.toml -u shadowfax/keys/root_of_trust_pub.bin
# terminal 2
KERNEL_ELF=/path/to/vmlinux BASE_INITRD=/path/to/initramfs.cpio.gz scripts/boot-linux-tvm.sh
```

The guest gets one vCPU, RAM at GPA `0x00200000` (256 MiB) and the initramfs at GPA `0x01000000`.
There is no PLIC, so the UARTs are polled.

The TSM maps two devices into every TVM when it is finalized (`tsm/src/devices.rs`), the same
under Shadowfax and standalone, in a GPA window above 1 GiB that guest RAM may not overlap:

| GPA | device | host |
| --- | --- | --- |
| `0x40000000` | debug console (`ttyS0`) | platform UART `0x10000000` |
| `0x40001000` | attestation channel (`ttyS1`) | QEMU `pci-serial` at 00:01.0, I/O BAR `0x03001000` |

The host cannot choose what is mapped there. Both devices are untrusted: the secret is sealed to the
TVM's attested key, not protected by the channel. The channel is mapped only when QEMU has a
`pci-serial`. Under Shadowfax, the platform device tree gives the trusted domain only that device's
config and I/O pages (`tpci-cfg`, `tpci-io`), marked `mmio`, so they can never become confidential
memory.

### Image size

The standalone TSM embeds the kernel, DTB and initramfs, so they must fit in its region. QEMU loads
the TSM ELF at its link address, and the layout is fixed in `tsm/memory.x`: 32 MiB at `0x90000000`,
of which 16 MiB is heap and ~3 MiB stack and boot record. That leaves ~13 MiB for TSM code and the
embedded guest. An oversized guest fails to link with `TSM image overlaps its stack`.
`scripts/layout.py` does not apply: it lays out the Shadowfax platform device tree, and a standalone
TSM is never placed by Shadowfax.

- `attestation-client` is always built as a stripped release binary (~1.7 MB), whatever
  `PROFILE` is (`PROFILE` applies to the TSM). A debug build is ~40 MB, ~9 MB gzipped, and does
  not fit.
- For a bigger kernel or rootfs, raise the standalone `_tsm_region_size` in `tsm/memory.x`. With
  `-m 1G`, QEMU `virt` RAM spans `0x80000000`–`0xC0000000`, so the region can grow up to 768 MiB.

## Attestation

`riscv-cove-guest.patch` adds a `tsm_reports` provider (`drivers/virt/coco/riscv-cove-guest`):
writing a 64-byte challenge to configfs and reading the report calls `COVG GET_EVIDENCE` in the TSM.
`kernel.config` already enables it (`CONFIG_RISCV_COVE_GUEST=y`, with `CONFIG_VIRT_DRIVERS` and
`CONFIG_CONFIGFS_FS`), so it needs the patched tree. Apply it to Linux 7.1:

```sh
cd /path/to/linux && git apply /path/to/shadowfax/guest/linux/riscv-cove-guest.patch
```

Build the kernel. `KCONFIG_CONFIG` and `O` must be absolute paths, because Kbuild resolves a
relative `KCONFIG_CONFIG` inside the `O` directory:

```sh
make -C /path/to/linux O=$PWD/target/guest/linux ARCH=riscv \
    CROSS_COMPILE=riscv64-unknown-linux-gnu- KCONFIG_CONFIG=$PWD/guest/linux/kernel.config -j$(nproc)
```

`attestation-client` is built for `riscv64gc-unknown-linux-musl` (static, linked by `rust-lld`, no gcc; see `.cargo/config.toml`);
`boot-linux-tvm.sh` installs it as `/usr/bin/attestation-client`.

In the guest shell (`rcS` has already mounted configfs; the motd repeats these commands):

```sh
mkdir /sys/kernel/config/tsm/report/r0
dd if=/dev/urandom of=/sys/kernel/config/tsm/report/r0/inblob bs=64 count=1   # the challenge
cat /sys/kernel/config/tsm/report/r0/provider                                 # riscv_cove_guest
attestation-client dump-evidence -i /sys/kernel/config/tsm/report/r0/outblob
```

Reading `outblob` requests the evidence; the challenge appears at the start of the `tvm` payload
(`A2 0A 58 40 <challenge>`). To request new evidence, write a new `inblob`. The driver passes no
public key to `GET_EVIDENCE`: configfs-tsm caps the inblob at 64 bytes, so `attestation-client attest`
writes `nonce || SHA-256(public key)` as the challenge and sends the key itself to the verifier,
which recomputes the hash. Any key size works: `attest --key-algorithm x25519` (default) or `mlkem`
(ML-KEM-768, 1184-byte key).

In standalone mode the TSM embeds the platform DICE package (`make firmware`) and signs the chain
as Shadowfax would; without it only the `tvm` layer is signed.
