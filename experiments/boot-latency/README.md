# Linux boot latency with attestation

This experiment measures how long a confidential Linux TVM takes to boot and obtain a secret through
remote attestation, against the same Linux booted directly on QEMU:

- `native`: the guest Linux `Image` runs directly on QEMU `virt` with OpenSBI. There is nothing to
  attest, so the workload is ready as soon as init has mounted its filesystems;
- `tvm`: the same kernel and initramfs run as a standalone confidential TVM. Init runs
  `attestation-client attest` over the TVM's second UART: the verifier (`verifier/`) checks the
  evidence chain (root of trust → platform → TSM → TVM), compares the measurements with its
  database and returns the secret sealed (AES-256-GCM) to the TVM's ephemeral X25519 key.

Times are taken on the host. Each serial line is stamped with `$EPOCHREALTIME` (µs) when it leaves
QEMU, relative to the instant QEMU is launched; a guest clock would miss everything before the
kernel. Init prints two markers:

| column | meaning |
| --- | --- |
| `userspace_s` | launch → `BOOT_USERSPACE`: kernel boot plus the shared `rcS` (mounts), as in rv8 |
| `ready_s` | launch → `BOOT_READY`: the workload can start (TVM: secret received) |
| `ready_minus_userspace_s` | the attestation round trip (TVM); ~0 for native |
| `kernel_uptime_s` | `/proc/uptime` at `BOOT_USERSPACE`: the kernel's own view of its boot |

Both modes use one CPU, the same kernel, the same reproducible initramfs (stripped static
`attestation-client`) and the same kernel command line. QEMU is pinned to host logical CPU 0. TVM
creation costs (measurement, page conversion) are part of `tvm` `userspace_s`; they are reported
separately by the `tvm-launch-latency` experiment.

The standalone TSM derives its attestation context from the platform DICE package
(`target/artifacts/shadowfax.dice.bin`) as Shadowfax would. Nothing measures a standalone TSM, so
its `tsm` measurement is all zeros.

Build the guest Linux artifacts described in `guest/linux/README.md` and run `make firmware` (DICE
package and root-of-trust key), then run ten boots per mode with:

```sh
scripts/run-linux-boot-latency.sh 10
```

The verifier reads `experiments/boot-latency/database.toml` (override with `DATABASE=`). On the
first run the TVM is unknown: the script stops and `verifier.log` prints its measurements as TOML.
Add them as an entry with a hex secret, and run again:

```toml
[[measurements]]
name = "linux-tvm"
platform = "…"
tsm = "000…"
tvm = "…"
secret = "746f7020736563726574"
```

Each run creates one directory here with `results.csv` (one row per boot), `summary.csv` (mean and
sample standard deviation per mode), every serial log with host timestamps and `verifier.log`.
Commit a run directory unchanged when retaining measurements.
