#!/usr/bin/env python3
"""Payload of the Linux TVM lifecycle experiment, in plaintext and encrypted.

    scripts/encrypt-payload.py KEY_FILE PLAIN_OUT ENCRYPTED_OUT [--size-mib N]

The plaintext is a deterministic, compressible text corpus (pseudo-words with a
Zipf-like frequency), so gzip has real work to do. The encrypted copy is
`nonce (12 B) || ciphertext || tag (16 B)`, AES-256-GCM, the format
guest/linux/dummy-workload decrypts.

KEY_FILE holds the 32-byte key in hex and is created on first use. It is the
secret the verifier releases: put its contents in the database entry as
`secret`. The nonce is derived from the key and the plaintext, so the same key
and size always give the same bytes, and the TVM measurement (which covers the
initramfs) stays the same across invocations.
"""

import argparse
import hashlib
import os
import random
from pathlib import Path

from cryptography.hazmat.primitives.ciphers.aead import AESGCM

KEY_SIZE = 32
NONCE_SIZE = 12


def corpus(size, seed=0):
    """`size` bytes of space-separated pseudo-words, 12 per line."""
    rng = random.Random(seed)
    letters = "abcdefghijklmnopqrstuvwxyz"
    vocabulary = ["".join(rng.choices(letters, k=rng.randint(2, 10))) for _ in range(4096)]
    weights = [1 / rank for rank in range(1, len(vocabulary) + 1)]
    cumulative = [sum(weights[: i + 1]) for i in range(len(weights))]

    out, length = [], 0
    while length < size:
        words = rng.choices(vocabulary, cum_weights=cumulative, k=120_000)
        lines = (" ".join(words[i : i + 12]) for i in range(0, len(words), 12))
        block = ("\n".join(lines) + "\n").encode()
        out.append(block)
        length += len(block)
    return b"".join(out)[:size]


def load_key(path):
    if not path.exists():
        path.parent.mkdir(parents=True, exist_ok=True)
        with open(path, "w") as f:
            f.write(os.urandom(KEY_SIZE).hex() + "\n")
    with open(path) as f:
        key = bytes.fromhex(f.read().strip())
    if len(key) != KEY_SIZE:
        raise SystemExit(f"{path}: expected a {KEY_SIZE}-byte hex key")
    return key


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("key_file", type=Path)
    parser.add_argument("plain_out", type=Path)
    parser.add_argument("encrypted_out", type=Path)
    parser.add_argument("--size-mib", type=int, default=16)
    args = parser.parse_args()

    key = load_key(args.key_file)
    plain = corpus(args.size_mib * 2**20)
    nonce = hashlib.sha256(key + plain).digest()[:NONCE_SIZE]

    with open(args.plain_out, "wb") as f:
        f.write(plain)
    with open(args.encrypted_out, "wb") as f:
        f.write(nonce + AESGCM(key).encrypt(nonce, plain, None))


if __name__ == "__main__":
    main()
