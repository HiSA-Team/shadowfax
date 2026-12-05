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

```sh
scripts/run-linux-tvm-lifecycle.sh 10
```

The firmware and TSM are built with `PROFILE=release` by default. The verifier
reads `experiments/linux-tvm-lifecycle/database.toml`; on the first run the TVM
is unknown and `verifier.log` prints its measurements (see
[LINUX_TVM.md](../../LINUX_TVM.md#5-first-run-register-the-tvm)).

Each run directory holds `results.csv` (mode, run, phase, seconds),
`covh.csv` (CoVE-H call counts and time per run), `summary.csv` (mean and
sample standard deviation) and every console log.

All numbers come from QEMU TCG, which does not model timing: they show where
time goes relative to the native baseline, not what real hardware would take.
