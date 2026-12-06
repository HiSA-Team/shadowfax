# Linux TVM lifecycle

End-to-end cost of a confidential Linux TVM under Shadowfax, phase by phase,
against the same Linux and workload booted directly on QEMU:

| phase | tvm | native |
| --- | --- | --- |
| `create` | CONVERT_PAGES ... FINALIZE_TVM (host launcher) | - |
| `boot` | RUN_VCPU to the first userspace line | machine reset to the first userspace line |
| `attest` | `attestation-client attest`: nonce to secret | - |
| `workload` | `/etc/workload.sh` (`WORKLOAD=path`) | same |
| `terminate` | guest power-off to RUN_VCPU returning | - |
| `destroy` | DESTROY_TVM | - |
| `reclaim` | RECLAIM_PAGES (metadata and guest RAM) | - |
| `total` | create to reclaim | reset to power-off |

Times come from the RISC-V `time` CSR (10 MHz), which the TVM shares with its
host, so host and guest events are on one clock. Native `boot` includes OpenSBI.
Both modes use one CPU, the same kernel, the same reproducible initramfs
(stripped static `attestation-client`) and the same workload; QEMU is pinned to
host logical CPU 0.

Build the guest Linux artifacts described in
[LINUX_TVM.md](../../LINUX_TVM.md) (kernel and base initramfs), activate the
venv (`layout.py` needs libfdt), then run ten boots per mode:

```sh
scripts/run-linux-tvm-lifecycle.sh 10
```

The firmware and TSM are built with `PROFILE=release` by default. The verifier
reads `experiments/linux-tvm-lifecycle/database.toml` (override with
`DATABASE=`; not in git). On the first run the TVM is unknown: the script stops
and `verifier.log` prints its measurements. Add them as an entry with a hex
secret and run again:

```toml
[[measurements]]
name = "linux-tvm-lifecycle"
platform = "…"
tsm = "…"   # measured by Shadowfax: not zeros, unlike a standalone TSM
tvm = "…"
secret = "746f7020736563726574"
```

The `tvm` value changes with the kernel, the initramfs (including the workload)
and the client; `platform` and `tsm` change with `make firmware`. See also
[LINUX_TVM.md](../../LINUX_TVM.md#5-first-run-register-the-tvm).

Each run directory holds `results.csv` (mode, run, phase, seconds),
`covh.csv` (CoVE-H call counts and time per run), `summary.csv` (mean and
sample standard deviation) and every console log.

All numbers come from QEMU TCG, which does not model timing: they show where
time goes relative to the native baseline, not what real hardware would take.
