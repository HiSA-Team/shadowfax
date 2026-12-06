# dummy-workload

The workload of the Linux TVM lifecycle experiment
([`scripts/run-linux-tvm-lifecycle.sh`](../../../scripts/run-linux-tvm-lifecycle.sh)): it loads a
payload, decrypts it if given a key, compresses it with gzip and hashes the compressed bytes with
SHA-256. It stands in for "process confidential data once attestation has released the key": it is
CPU and memory bound, deterministic, needs no network, and checks its own result.

```text
dummy-workload [--key-path KEY] --blob-path PAYLOAD --result-path RESULT
```

| option | meaning |
| --- | --- |
| `-k`, `--key-path` | AES-256-GCM key, 32 raw bytes. Optional: without it the payload is plaintext |
| `-b`, `--blob-path` | the payload: plaintext, or `nonce (12 B) ‖ ciphertext ‖ tag (16 B)` with a key |
| `-r`, `--result-path` | where to write the SHA-256 of the compressed payload, in hex |

In a TVM the key is the secret `attestation-client attest` writes, i.e. the verifier's `secret`
for that TVM's measurements. A wrong key or a modified payload fails the GCM tag check and the
program exits with an error, before any compression.

## Output

On stdout, each step prints the RISC-V `time` counter, the clock that `attestation-client mark` and
the host launcher use, so the experiment script can split the workload into phases:

```text
TIMELINE,payload_loaded,<ticks>   payload read into memory
TIMELINE,decrypt_end,<ticks>      only with --key-path
TIMELINE,compress_end,<ticks>
TIMELINE,hash_end,<ticks>
WORKLOAD_DIGEST,<sha256 hex>
```

The digest depends only on the plaintext, so a TVM that decrypts the payload and a native run over
the plaintext must report the same value; the experiment checks this for every run.

## Payload

[`scripts/encrypt-payload.py`](../../../scripts/encrypt-payload.py) writes both forms of the payload:
a deterministic, compressible text corpus (about 3:1 with gzip) and its encryption under a key kept
in a file (hex, created on first use). The nonce is derived from the key and the plaintext, so
regenerating gives the same bytes and the TVM measurement keeps matching the verifier's database.

```sh
scripts/encrypt-payload.py [--size-mib 16] KEY_FILE PLAIN_OUT ENCRYPTED_OUT
```

## Build

A static musl binary for the guest, as the experiment script builds it:

```sh
env -u RUSTFLAGS CARGO_PROFILE_RELEASE_STRIP=true \
    cargo build --release -p dummy-workload --target riscv64gc-unknown-linux-musl
```

It reads `time` with `rdtime`, so it only builds for RISC-V. Under `qemu-riscv64` (user mode) it
runs on the host for testing; the ticks are then the host's.
