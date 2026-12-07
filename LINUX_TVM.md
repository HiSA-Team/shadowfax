# Linux TVM and remote attestation

This guide boots Linux as a confidential TVM on the standalone TSM, attests it to the verifier and
releases a secret to it. Details live elsewhere:

- [`guest/linux/README.md`](guest/linux/README.md): kernel requirements, the CoVE guest driver
  patch, the shared init and the image size limits;
- [`verifier/README.md`](verifier/README.md): the protocol, the evidence chain and the database.

```
 host                                          QEMU virt
 ────                                          ─────────
 verifier ◀── target/verifier.sock ──▶ pci-serial ─▶ /dev/ttyS1 ┐
                                                                │
 terminal  ◀─────── stdio ──────────▶ debug UART ─▶ /dev/ttyS0 ─┤  Linux TVM
                                                                │  (attestation-client)
                                       standalone TSM ──────────┘  COVG GET_EVIDENCE
```

The TVM has no network. Its second UART is the only channel to the verifier: QEMU connects it to
the verifier's Unix socket.

## 1. Platform keys and DICE package

The standalone TSM signs evidence with the platform DICE chain, as Shadowfax would. Build it once
(see [SETUP.md](SETUP.md#keys-and-firmware-build)):

```sh
make generate-keys
make PLATFORM=generic firmware   # target/artifacts/shadowfax.dice.bin
```

`shadowfax/keys/root_of_trust_pub.bin` is the key the verifier trusts. Without the DICE package
the TSM still builds, but only the `tvm` token is signed and the verifier rejects the evidence.

## 2. Guest kernel

Linux 7.1 with the CoVE guest driver, which exposes `GET_EVIDENCE` through configfs-tsm:

```sh
cd /path/to/linux && git apply /path/to/shadowfax/guest/linux/riscv-cove-guest.patch
cd /path/to/shadowfax
make -C /path/to/linux O=$PWD/target/guest/linux ARCH=riscv \
    CROSS_COMPILE=riscv64-unknown-linux-gnu- KCONFIG_CONFIG=$PWD/guest/linux/kernel.config -j$(nproc)
```

`O` and `KCONFIG_CONFIG` must be absolute. The TSM embeds the ELF (`vmlinux`), not the `Image`.

## 3. Base initramfs

A static BusyBox is enough. `boot-linux-tvm.sh` adds the init scripts (`guest/linux/rootfs`) and
the attestation client on top:

```sh
mkdir -p target/busybox && cp guest/linux/busybox.config target/busybox/.config
make -C /path/to/busybox O=$PWD/target/busybox CROSS_COMPILE=riscv64-unknown-linux-gnu- -j$(nproc)
make -C /path/to/busybox O=$PWD/target/busybox CROSS_COMPILE=riscv64-unknown-linux-gnu- \
    CONFIG_PREFIX=$PWD/target/busybox/_install install
(cd target/busybox/_install && find . | cpio -o -H newc --quiet | gzip -9) \
    > target/linux-tvm-initramfs.cpio.gz
```

## 4. Boot and attest

In one terminal, start the verifier. It listens on `target/verifier.sock` by default, which is the
socket `boot-linux-tvm.sh` connects to:

```sh
cargo run -p verifier -- -d experiments/linux-tvm-lifecycle/database.toml \
    -u shadowfax/keys/root_of_trust_pub.bin
```

In another, build and boot the TVM. The kernel and initramfs default to the paths above
(`target/guest/linux/vmlinux`, `target/linux-tvm-initramfs.cpio.gz`); override them with
`KERNEL_ELF` and `BASE_INITRD`:

```sh
scripts/boot-linux-tvm.sh
```

The order doesn't matter: QEMU retries the socket every second, and reconnects after each
session. In the guest shell:

```sh
attestation-client attest              # X25519 session key; prints the secret
attestation-client attest -k mlkem     # ML-KEM-768 (post-quantum)
```

`attest` sends `Hello` and gets a nonce. It makes a fresh key pair and asks the TSM for evidence
bound to `nonce ‖ SHA-256(public key)`, then sends the evidence and the key. The verifier checks
the chain from the root of trust, looks up the measurements, and replies with the secret sealed with
AES-256-GCM under a key derived from the session key exchange. The TVM confirms with `Finish`, and
only then does the verifier close.

To test the TSM path without a verifier:

```sh
attestation-client request-evidence -o /tmp/evidence.cbor
attestation-client dump-evidence -i /tmp/evidence.cbor [--hexdump]
```

## 5. First run: register the TVM

The verifier releases a secret only to measurements in its database. On the first run, the TVM is
unknown. `attest` fails with code 4 (`UnknownMeasurement`), and the verifier prints the
measurements:

```text
unknown TVM, measured:
platform = "…"
tsm = "0000…"
tvm = "…"
```

Paste them into the database with a name and a hex secret, restart the verifier, and attest again:

```toml
[[measurements]]
name = "linux-tvm"
platform = "…"   # SHA-512 of target/artifacts/shadowfax.bin
tsm = "0000…"    # a standalone TSM is not measured
tvm = "…"        # kernel, DTB and initramfs as loaded
secret = "746f7020736563726574"
```

The `tvm` value changes whenever the kernel, the DTB, the initramfs or the client binary does,
including after a `git pull` that touches `attestation-client` or `guest/linux/rootfs`. Register
again after rebuilding. `platform` changes with `make firmware`.

## 6. Lifecycle experiment

`scripts/run-linux-tvm-lifecycle.sh` runs the same kernel, initramfs and workload natively on QEMU
and as a TVM under Shadowfax (firmware, signed TSM and the host launcher in `test/linux-tvm`). In
TVM mode the guest attests at boot before running the workload. Every phase is timed separately on
the shared `time` CSR: creation, boot, attestation, workload, termination, destruction and
reclamation. See
[`experiments/linux-tvm-lifecycle/README.md`](experiments/linux-tvm-lifecycle/README.md).

Under Shadowfax the `tsm` measurement is real (not zeros), so the lifecycle TVM needs its own
database entry, separate from the standalone one used in section 4.

## Troubleshooting

| symptom | cause |
| --- | --- |
| `TSM image overlaps its stack` | kernel + initramfs too big for the standalone TSM region; see [image size](guest/linux/README.md#image-size) |
| `mount: mounting proc on /proc failed` | an old `rcS`: the current one creates the mount points a bare BusyBox lacks |
| the verifier never sees the TVM | different socket paths: check `-s` and `NET_SOCK`, both default to `target/verifier.sock` |
| `attest` rejected with code 4 | unknown or changed measurements: register them (step 5) |
| `attest` rejected with code 2 | the verifier's `-u` key isn't the one that signed the DICE package |
| `attest` rejected with code 3 | a kernel built without the current `riscv-cove-guest.patch` (it must pass the 64-byte challenge) |
