//! Workload of the Linux TVM lifecycle experiment
//! (`scripts/run-linux-tvm-lifecycle.sh`): load a payload, decrypt it if a key
//! is given, gzip it and hash the compressed bytes with SHA-256.
//!
//! With `--key-path` the payload is `nonce (12 B) || ciphertext || tag (16 B)`,
//! AES-256-GCM under the 32-byte key, as `scripts/encrypt-payload.py` writes
//! it; in a TVM the key is the secret `attestation-client attest` released.
//! Without a key the payload is plaintext (the native baseline).
//!
//! Prints `TIMELINE,<event>,<ticks>` after each step on the RISC-V `time`
//! counter, the clock `attestation-client mark` uses, and finally
//! `WORKLOAD_DIGEST,<hex>`. The digest only depends on the plaintext, so a
//! TVM run and a native run over the same data must agree.

use std::path::PathBuf;

use aes_gcm::{Aes256Gcm, KeyInit, Nonce, aead::Aead};
use clap::Parser;
use flate2::{Compression, write::GzEncoder};
use sha2::{Digest, Sha256};
use std::io::Write;

const NONCE_SIZE: usize = 12;
const TAG_SIZE: usize = 16;

#[derive(Parser)]
#[command(about = "Decrypt (optional), gzip and SHA-256 a payload, timing each step")]
struct Args {
    /// AES-256-GCM key (32 raw bytes). Without it the payload is plaintext.
    #[arg(short, long)]
    key_path: Option<PathBuf>,

    /// Payload: plaintext, or nonce || ciphertext || tag with --key-path.
    #[arg(short, long)]
    blob_path: PathBuf,

    /// Where to write the SHA-256 of the compressed payload (hex).
    #[arg(short, long)]
    result_path: PathBuf,
}

/// The `time` CSR (10 MHz on QEMU virt), shared by a TVM and its host.
fn time() -> u64 {
    let ticks: u64;
    // SAFETY: rdtime only reads a counter.
    unsafe { core::arch::asm!("rdtime {}", out(reg) ticks) };
    ticks
}

fn mark(event: &str) {
    println!("TIMELINE,{event},{}", time());
}

fn decrypt(key: &[u8], blob: &[u8]) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    if blob.len() < NONCE_SIZE + TAG_SIZE {
        return Err("payload too short for nonce and tag".into());
    }
    let (nonce, ciphertext) = blob.split_at(NONCE_SIZE);
    let nonce = Nonce::try_from(nonce)?;
    Ok(Aes256Gcm::new_from_slice(key)?
        .decrypt(&nonce, ciphertext)
        .map_err(|_| "decryption failed: wrong key or tampered payload")?)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();

    let blob = std::fs::read(&args.blob_path)?;
    mark("payload_loaded");

    let plain = match &args.key_path {
        Some(key_path) => {
            let plain = decrypt(&std::fs::read(key_path)?, &blob)?;
            mark("decrypt_end");
            plain
        }
        None => blob,
    };

    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&plain)?;
    let compressed = encoder.finish()?;
    mark("compress_end");

    let digest: String = Sha256::digest(&compressed).iter().map(|b| format!("{b:02x}")).collect();
    mark("hash_end");

    std::fs::write(&args.result_path, format!("{digest}\n"))?;
    println!("WORKLOAD_DIGEST,{digest}");
    Ok(())
}
