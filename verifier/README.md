# verifier

Remote attestation verifier for Shadowfax TVMs. A TVM connects, proves what it runs and gets a
secret that only that TVM can read. The TVM has no network: QEMU wires its second UART
(`pci-serial`, `/dev/ttyS1` in the guest) to the Unix socket the verifier listens on. The guest side
is `guest/linux/attestation-client`; the shared protocol is `common::protocol`.

```sh
cargo run --release -p verifier -- \
    -d experiments/linux-tvm-lifecycle/database.toml \
    -u shadowfax/keys/root_of_trust_pub.bin
```

| option | meaning |
| --- | --- |
| `-s`, `--socket-path` | Unix socket QEMU connects the TVM's second UART to (default `target/verifier.sock`, as `scripts/boot-linux-tvm.sh`) |
| `-d`, `--database-path` | TOML reference measurements and their secrets |
| `-u`, `--uds-public-key` | raw 32-byte Ed25519 root-of-trust key that signs the platform token |

Sessions are served one at a time. A rejected or broken session is logged on stderr and does not
stop the verifier. The verifier closes a connection only after the TVM's `Finish`: QEMU drops the
bytes the guest has not yet read from its UART when the socket hangs up. QEMU then reconnects and
waits idle, so quitting QEMU logs one `session failed: unexpected end of file`; that's harmless.

## Attestation

```
  TVM (attestation-client)          TSM            verifier
  ────────────────────────          ───            ────────
          │                                            │
          │──────────────── Hello ────────────────────▶│
          │◀─────────────── Nonce (32 B, fresh) ───────│
          │                                            │
   ephemeral key pair (sk, pk)                         │
   (--key-algorithm x25519|mlkem)                      │
   challenge = nonce ‖ SHA-256(pk)                     │
          │                                            │
          │── configfs-tsm inblob ─▶│                  │
          │   (64 B challenge)      │ COVG GET_EVIDENCE│
          │                         │ signs tvm token: │
          │                         │ challenge +      │
          │                         │ measurement      │
          │◀─ outblob (evidence) ───│                  │
          │                                            │
          │──── Evidence { evidence, pk, algorithm } ─▶│
          │                                            │  appraise (below)
          │                                            │  look up measurements
          │                                            │  shared secret ss, key share:
          │                                            │    x25519: X25519(vsk, pk), share = vpk
          │                                            │    mlkem:  (ct, ss) = Encaps(pk), share = ct
          │                                            │  k = HKDF-SHA512(ss, salt = nonce)
          │◀──── Result { share, AES-GCM_k(secret) } ──│
          │          or Error(code)                    │  (AAD = challenge)
          │──────────────── Finish ───────────────────▶│  only now: close
   ss = X25519(sk, vpk) or Decaps(sk, ct)
   k = HKDF-SHA512(ss, salt = nonce)
   secret = open AES-GCM_k (fails if tampered)
```

The challenge binds the public key by hash because configfs-tsm caps the inblob at 64 bytes; the
key itself travels next to the evidence, so its size is free:

| `--key-algorithm` | TVM public key | key share | post-quantum |
| --- | --- | --- | --- |
| `x25519` (default) | 32 B | verifier's X25519 public key, 32 B | no |
| `mlkem` | ML-KEM-768 encapsulation key, 1184 B | ML-KEM ciphertext, 1088 B | yes |

The TVM picks the algorithm and the verifier follows it. The label itself isn't signed, but the key
hash is, and each algorithm has its own key size, so a relabelled key fails to parse
(`MalformedEvidence`).

## Verification

The evidence is a CBOR map `{266: {"platform", "tsm", "tvm"}}` of three COSE_Sign1 tokens. Each
token is verified with the key carried by the previous, already verified, one. The chain starts at
the root-of-trust key, which is the only key the verifier knows in advance:

```
 root_of_trust_pub.bin (-u)
        │ verifies
        ▼
 ┌─ platform token ─────────────┐
 │ sw component "tsm-driver"  ──┼──▶ measurements.platform
 │ platform key (COSE_Key)      │
 └──────────────┬───────────────┘
                │ verifies
                ▼
 ┌─ tsm token ──────────────────┐
 │ sw component "tsm"         ──┼──▶ measurements.tsm
 │ TSM key (-70004)             │
 └──────────────┬───────────────┘
                │ verifies
                ▼
 ┌─ tvm token ──────────────────┐
 │ nonce (10) == nonce ‖ SHA-256(pk) ?  ── else BadChallenge
 │ initial measurement (-70006) ┼──▶ measurements.tvm
 └──────────────────────────────┘
                │
                ▼
   (platform, tsm, tvm) in the database ?  ── else UnknownMeasurement
                │
                ▼
   release that entry's secret, encrypted to pk
```

The root of trust is what turns signatures into proof. Without it, anyone could build a valid-looking
chain from keys of their own. Each later key is trusted only because a key above it signed it.

A rejected TVM gets `Message::Error(code)`:

| code | reject | cause |
| --- | --- | --- |
| 1 | `MalformedEvidence` | not CBOR, a missing claim, a key that doesn't parse as its algorithm |
| 2 | `BadSignature` | a token is not signed by the key above it |
| 3 | `BadChallenge` | replayed evidence (old nonce), or a key the TSM did not vouch for |
| 4 | `UnknownMeasurement` | valid chain, but the measurements are not in the database |

## Database

All values are hex. `platform` is the SHA-512 of `target/artifacts/shadowfax.bin`. A standalone TSM
is not measured, so its `tsm` is all zeros.

```toml
[[measurements]]
name = "linux-tvm"
platform = "…"
tsm = "…"
tvm = "…"
secret = "746f7020736563726574"   # "top secret"
```

For a TVM that isn't in the database yet, the verifier prints its measurements to stderr in this
format. On a good first run, paste them in, add a `name` and a `secret`, and restart the verifier.

## Security notes

- Both key pairs are ephemeral, one per session, so the keystream never repeats.
- The secret is sealed with AES-256-GCM, so the host relaying the UART can neither read nor alter
  it. The AAD is the challenge, so a sealed secret opens only for this session's nonce and the
  attested key. Each session derives a fresh key, so a fixed GCM nonce is never reused.
- With `mlkem` the key exchange resists harvest-now-decrypt-later. The evidence signatures (DICE
  chain) are still Ed25519.
- The verifier trusts whatever the database lists. It checks measurements for exact equality and
  has no policy beyond that.

## Example

`examples/attestation.rs` runs both sides in one process: one thread is the verifier
(`handle_client`), the other is a TVM whose TSM is simulated from the platform DICE package. It
runs one session per key algorithm and needs `make firmware`:

```sh
cargo run -p verifier --example attestation
```
