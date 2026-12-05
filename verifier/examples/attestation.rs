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
    keys::{EphemeralSecret, PublicKey, xor_secret},
    protocol::{Message, receive, send},
};
use sha2::{Digest, Sha512};
use verifier::{Database, handle_client};

const FIRMWARE: &str = "target/artifacts/shadowfax.bin";
const DICE_PACKAGE: &str = "target/artifacts/shadowfax.dice.bin";
const ROOT_KEY: &str = "shadowfax/keys/root_of_trust_pub.bin";

// What the simulated TSM measures; a real TSM hashes the loaded images.
const TSM_MEASUREMENT: [u8; 64] = [0x11; 64];
const TVM_MEASUREMENT: &[u8] = b"example tvm";

/// Stands in for configfs-tsm: evidence binding the TVM's key and the nonce.
fn simulated_tsm(public_key: &[u8; 32], nonce: &[u8; 32]) -> std::io::Result<Vec<u8>> {
    let package = std::fs::read(DICE_PACKAGE)?;
    let tvm = PlatformAttestationContext::init_from_addr(package.as_ptr() as usize)
        .compute_next(&TSM_MEASUREMENT)
        .compute_next(TVM_MEASUREMENT);
    tvm.get_evidence(TVM_MEASUREMENT, nonce, public_key)
        .to_bytes()
        .map_err(|e| Error::other(format!("{e:?}")))
}

/// TVM side, the same steps as `attestation-client attest`.
fn tvm(port: UnixStream) -> std::io::Result<Vec<u8>> {
    let mut tx = port.try_clone()?;
    let mut rx = BufReader::new(port);

    send(&mut tx, &Message::Hello)?;
    let Message::Nonce(nonce) = receive(&mut rx)? else {
        return Err(Error::other("expected Nonce"));
    };

    let tvm_secret = EphemeralSecret::random();
    let tvm_public = PublicKey::from(&tvm_secret);
    send(&mut tx, &Message::Evidence(simulated_tsm(tvm_public.as_bytes(), &nonce)?))?;

    match receive(&mut rx)? {
        Message::Result { verifier_pub, mut secret } => {
            let shared = tvm_secret.diffie_hellman(&PublicKey::from(verifier_pub));
            xor_secret(&shared, &nonce, &mut secret).map_err(Error::other)?;
            Ok(secret)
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

    let (verifier_end, tvm_end) = UnixStream::pair()?;

    let verifier = thread::spawn(move || -> Result<String, String> {
        let mut tx = verifier_end.try_clone().map_err(|e| e.to_string())?;
        let entry = handle_client(&mut BufReader::new(verifier_end), &mut tx, &database, &root_key)
            .map_err(|e| e.to_string())?;
        Ok(entry.name.clone())
    });
    let tvm = thread::spawn(move || tvm(tvm_end));

    let attested = verifier.join().unwrap()?;
    let secret = tvm.join().unwrap()?;
    println!("verifier: attested '{attested}'");
    println!("tvm:      got secret {:?}", String::from_utf8_lossy(&secret));
    Ok(())
}
