# Attestation latency: X25519 against ML-KEM-768

How long a Linux TVM under Shadowfax takes to attest and receive its secret,
with a classical (X25519) or post-quantum (ML-KEM-768) session key, split into
the steps of the protocol. The TVM boots, attests once and powers off; the two
algorithms are booted alternately so that drift affects both alike.

```sh
scripts/run-attestation-latency.sh 30
```

`attestation-client attest --timeline` prints a `TIMELINE` mark after each
step; `experiments/analyze.py` (`ATTEST_STEPS`) turns them into:

| step | from | to | covers |
| --- | --- | --- | --- |
| `hello` | `attest_start` | `attest_nonce` | client start, Hello → Nonce round trip |
| `keygen` | `attest_nonce` | `attest_keygen` | the session key pair |
| `evidence` | `attest_keygen` | `attest_evidence` | evidence from the TSM through configfs-tsm |
| `send` | `attest_evidence` | `attest_sent` | evidence and public key to the verifier |
| `reply` | `attest_sent` | `attest_reply` | appraisal, sealing and the reply |
| `unseal` | `attest_reply` | `attest_unsealed` | opening the sealed secret |
| `total` | `attest_start` | `attest_end` | the whole `attest` command |

The algorithm is passed on the kernel command line (`attest.key=`), which the
TVM measurement covers, so each algorithm needs its own entry in
`experiments/attestation-latency/database.toml` (not in git). On the first
run the script prints the missing entries and stops: append them and run
again.

| variable | default | meaning |
| --- | --- | --- |
| `PROFILE` | `release` | firmware and TSM build profile |
| `ALGORITHMS` | `x25519 mlkem` | session key algorithms, booted in turn |
| `DATABASE` | `experiments/attestation-latency/database.toml` | verifier database |
| `SECRET` | hex of `attestation-latency` | secret in the printed entries |

Each run directory holds `results.csv` (algorithm, run, event, ticks),
`sizes.csv` (bytes of the evidence, TVM public key, verifier key share and
sealed secret per algorithm), `verifier.log` and every console log.

All numbers come from QEMU TCG, which does not model timing; the TVM's UARTs
have no interrupt and are polled by Linux, so transfer time grows with message
size more than it would on hardware.
