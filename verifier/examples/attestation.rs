//! Reference run of the attestation protocol: two threads over a socket pair.
//!
//! - The "verifier" thread runs `verifier::handle_client`, exactly as the
//!   binary does for a TVM.
//! - The "tvm" thread does what `attestation-client attest` does, but the TSM
//!   is simulated: evidence comes from `common`'s DICE code applied to the
//!   real platform package, so the signature chain is the genuine one.
//!
//! Needs `make firmware` (shadowfax.bin, shadowfax.dice.bin, root key), then:
//!
//!   cargo run -p verifier --example attestation

use std::{
    io::{BufReader, Error},
    os::unix::net::UnixStream,
    thread,
};

use common::{
    attestation::{DiceLayer, PlatformAttestationContext},
    keys::TvmKey,
    protocol::{KeyAlgorithm, Message, challenge, receive, send},
};
use sha2::{Digest, Sha512};
use verifier::{Database, handle_client};

const FIRMWARE: &str = "target/artifacts/shadowfax.bin";
const DICE_PACKAGE: &str = "target/artifacts/shadowfax.dice.bin";
const ROOT_KEY: &str = "shadowfax/keys/root_of_trust_pub.bin";

// What the simulated TSM measures; a real TSM hashes the loaded images.
const TSM_MEASUREMENT: [u8; 64] = [0x11; 64];
const TVM_MEASUREMENT: &[u8] = b"example tvm";

/// Stands in for configfs-tsm: evidence for a 64-byte challenge, no key.
fn simulated_tsm(challenge: &[u8; 64]) -> std::io::Result<Vec<u8>> {
    let package = std::fs::read(DICE_PACKAGE)?;
    let tvm = PlatformAttestationContext::init_from_addr(package.as_ptr() as usize)
        .compute_next(&TSM_MEASUREMENT)
        .compute_next(TVM_MEASUREMENT);
    tvm.get_evidence(TVM_MEASUREMENT, challenge, &[])
        .to_bytes()
        .map_err(|e| Error::other(format!("{e:?}")))
}

/// TVM side, the same steps as `attestation-client attest`.
fn tvm(port: UnixStream, key_algorithm: KeyAlgorithm) -> std::io::Result<Vec<u8>> {
    let mut tx = port.try_clone()?;
    let mut rx = BufReader::new(port);

    send(&mut tx, &Message::Hello)?;
    let Message::Nonce(nonce) = receive(&mut rx)? else {
        return Err(Error::other("expected Nonce"));
    };

    let (tvm_key, public_key) = TvmKey::generate(key_algorithm);
    let evidence = simulated_tsm(&challenge(&nonce, &public_key))?;
    send(&mut tx, &Message::Evidence { evidence, public_key: public_key.clone(), key_algorithm })?;

    // Let the verifier close only once the reply is in.
    let reply = receive(&mut rx)?;
    send(&mut tx, &Message::Finish)?;
    match reply {
        Message::Result { key_share, secret } => {
            tvm_key.open(&public_key, &nonce, &key_share, &secret).map_err(Error::other)
        }
        Message::Error(code) => Err(Error::other(format!("verifier rejected us (code {code})"))),
        other => Err(Error::other(format!("expected Result, got {other:?}"))),
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // The examples run from verifier/; artifacts live at the workspace root.
    std::env::set_current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/.."))?;

    // Reference values, written the way a database file is.
    let database: Database = toml::from_str(&format!(
        r#"
        [[measurements]]
        name = "example"
        platform = "{}"
        tsm = "{}"
        tvm = "{}"
        secret = "{}"
        "#,
        hex(&Sha512::digest(std::fs::read(FIRMWARE)?)),
        hex(&TSM_MEASUREMENT),
        hex(TVM_MEASUREMENT),
        hex(b"open sesame"),
    ))?;
    let root_key: [u8; 32] = std::fs::read(ROOT_KEY)?
        .try_into()
        .map_err(|_| "root key must be 32 raw bytes")?;

    // One session per key algorithm; the TVM chooses, the verifier follows.
    for key_algorithm in [KeyAlgorithm::X25519, KeyAlgorithm::MlKem768] {
        let (verifier_end, tvm_end) = UnixStream::pair()?;

        let attested = thread::scope(|scope| -> Result<_, Box<dyn std::error::Error>> {
            let verifier = scope.spawn(|| -> Result<String, String> {
                let mut tx = verifier_end.try_clone().map_err(|e| e.to_string())?;
                let entry =
                    handle_client(&mut BufReader::new(&verifier_end), &mut tx, &database, &root_key)
                        .map_err(|e| e.to_string())?;
                Ok(entry.name.clone())
            });
            let tvm = scope.spawn(|| tvm(tvm_end, key_algorithm));
            Ok((verifier.join().unwrap()?, tvm.join().unwrap()?))
        })?;
        let (name, secret) = attested;
        println!("{key_algorithm}: verifier attested '{name}', tvm got {:?}", String::from_utf8_lossy(&secret));
    }
    Ok(())
}
