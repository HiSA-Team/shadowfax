# Linux TVM lifecycle

End-to-end cost of a confidential Linux TVM under Shadowfax, phase by phase,
against the same Linux and workload booted directly on QEMU, swept over
payload sizes (1 to 16 MiB by default).

The workload ([`dummy-workload`](../../guest/linux/dummy-workload/README.md))
compresses a text corpus with gzip and hashes the result with SHA-256. Native
Linux reads the corpus in plaintext. The TVM's initramfs holds it only
AES-256-GCM encrypted: the TVM attests, receives the key as the verifier's
secret, and decrypts before compressing. Both modes must report the same
digest on every run, which also proves the TVM decrypted correctly.

| phase | tvm | native |
| --- | --- | --- |
| `create` | CONVERT_PAGES ... FINALIZE_TVM (host launcher) | - |
| `boot` | RUN_VCPU to the first userspace line | machine reset to the first userspace line |
| `attest` | `attestation-client attest`: nonce to secret | - |
| `workload` | `dummy-workload`, start to exit; the sum of the four rows below plus process exit | same |
| `load` | read the payload into memory | same |
| `decrypt` | AES-256-GCM decryption | - |
| `compress` | gzip | same |
| `hash` | SHA-256 of the compressed bytes | same |
| `terminate` | guest power-off to RUN_VCPU returning | - |
| `destroy` | DESTROY_TVM | - |
| `reclaim` | RECLAIM_PAGES (metadata and guest RAM) | - |
| `total` | create to reclaim | reset to power-off |

Times come from the RISC-V `time` CSR (10 MHz), which the TVM shares with its
host, so host and guest events are on one clock. Native `boot` includes OpenSBI.
Both modes use one CPU, the same kernel, the same reproducible initramfs
(stripped static `attestation-client` and `dummy-workload`) and the same
workload; the two archives differ only in `/data/payload`, plaintext or
encrypted, since the TVM's initramfs is built and measured by the untrusted
host. QEMU is pinned to host logical CPU 0.

Build the guest Linux artifacts described in
[LINUX_TVM.md](../../LINUX_TVM.md) (kernel and base initramfs), activate the
venv (`layout.py` needs libfdt, `encrypt-payload.py` needs cryptography), then
run ten boots per mode and payload size:

```sh
scripts/run-linux-tvm-lifecycle.sh 10
```

| variable | default | meaning |
| --- | --- | --- |
| `PROFILE` | `release` | firmware and TSM build profile |
| `PAYLOAD_MIB` | `1 2 4 8 16` | payload sizes to sweep, in MiB |
| `PAYLOAD_KEY` | `experiments/linux-tvm-lifecycle/payload.key` | AES-256 key in hex, created on first use (not in git) |
| `DATABASE` | `experiments/linux-tvm-lifecycle/database.toml` | verifier database (not in git) |

Every payload size is a different initramfs, so a different TVM measurement
with its own database entry. On the first run they are unknown: the script
boots each size once, then prints every missing entry (also saved to
`missing-measurements.toml` in the run directory) with the payload key as the
secret, and stops. Append them to the database and run again:

```toml
[[measurements]]
name = "linux-tvm-lifecycle-16MiB"
platform = "…"
tsm = "…"      # measured by Shadowfax: not zeros, unlike a standalone TSM
tvm = "…"
secret = "…"   # contents of payload.key
```

The `tvm` value changes with the kernel, the initramfs (client, workload,
payload key or `PAYLOAD_MIB`); `platform` and `tsm` change with
`make firmware`. See also
[LINUX_TVM.md](../../LINUX_TVM.md#5-first-run-register-the-tvm).

Each run directory holds `results.csv` (mode, payload_mib, run, event, ticks:
every `TIMELINE` event of every boot), `covh.csv` (payload_mib, run, call,
count, ticks: CoVE-H calls of each TVM boot), `verifier.log` and every console
log (`<mode>-<size>MiB-<run>.log`). The phases in the table above are computed
from the events by `experiments/analyze.py` (`LIFECYCLE_PHASES`), which adds
`lifecycle.pdf` (stacked phases of the 16 MiB payload), `lifecycle-latency.pdf`
(total time against payload size) and `lifecycle.tex` (median phases for
every size).

The guest's init script is the `lifecycle` heredoc in
[`scripts/run-linux-tvm-lifecycle.sh`](../../scripts/run-linux-tvm-lifecycle.sh).

All numbers come from QEMU TCG, which does not model timing: they show where
time goes relative to the native baseline, not what real hardware would take.
