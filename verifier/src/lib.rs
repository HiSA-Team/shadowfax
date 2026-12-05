//! Attestation verifier: a TVM connects, proves what it runs, and gets a secret.
//!
//!   TVM -> Hello
//!   verifier -> Nonce
//!   TVM -> Evidence (CBOR from the TSM, binds the nonce and the TVM's X25519 key)
//!   verifier -> Result { verifier_pub, secret } | Error(Reject)
//!
//! The transport is any byte stream: a Unix socket wired to the TVM's second
//! UART in the real setup, a socket pair in `examples/attestation.rs`.

use std::{
    error::Error,
    io::{BufRead, Read, Write},
};

use common::{
    attestation::{self as att, Evidence, verify_cose_signature},
    coset::{CborSerializable, CoseKey, CoseSign1, Label, cbor::Value, iana},
    keys::{EphemeralSecret, PublicKey, xor_secret},
    protocol::{Message, receive, send},
};
use serde::{Deserialize, Deserializer};

/// What a TVM's evidence proves it runs. All values are hex in the database.
#[derive(Deserialize, PartialEq, Debug)]
pub struct Measurements {
    /// Firmware (tsm-driver) hash, from the platform token.
    #[serde(deserialize_with = "hex")]
    pub platform: Vec<u8>,
    /// TSM hash, from the TSM token.
    #[serde(deserialize_with = "hex")]
    pub tsm: Vec<u8>,
    /// TVM initial measurement, from the TVM token.
    #[serde(deserialize_with = "hex")]
    pub tvm: Vec<u8>,
}

#[derive(Deserialize)]
pub struct Entry {
    pub name: String,
    #[serde(flatten)]
    pub measurements: Measurements,
    #[serde(deserialize_with = "hex")]
    pub secret: Vec<u8>,
}

/// Reference values, in TOML:
///
/// ```toml
/// [[measurements]]
/// name = "linux-tvm"
/// platform = "13b6…"   # sha512 of target/artifacts/shadowfax.bin
/// tsm = "…"
/// tvm = "…"
/// secret = "746f7020736563726574"
/// ```
#[derive(Deserialize)]
pub struct Database {
    pub measurements: Vec<Entry>,
}

/// Sent back to the TVM as `Message::Error(code)`.
#[derive(Debug, Clone, Copy)]
pub enum Reject {
    MalformedEvidence = 1,
    BadSignature = 2,
    StaleNonce = 3,
    UnknownMeasurement = 4,
}

fn hex<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
    let s = String::deserialize(d)?;
    (0..s.len())
        .step_by(2)
        .map(|i| s.get(i..i + 2).and_then(|b| u8::from_str_radix(b, 16).ok()))
        .collect::<Option<_>>()
        .ok_or_else(|| serde::de::Error::custom(format!("invalid hex: {s}")))
}

/// Claim `label` of a token's payload. Read as a plain CBOR map rather than a
/// CWT ClaimsSet: the platform token (made by dice_tool.py) has a text claim
/// under label 265, which coset does not accept.
fn claim(token: &CoseSign1, label: i64) -> Option<Value> {
    let payload: Value = common::coset::cbor::from_reader(token.payload.as_deref()?).ok()?;
    payload
        .into_map()
        .ok()?
        .into_iter()
        .find(|(key, _)| *key == Value::from(label))
        .map(|(_, value)| value)
}

/// The 32-byte public key inside a COSE_Key claim (OKP `x` parameter).
fn public_key(claim: &Value) -> Option<[u8; 32]> {
    let key = CoseKey::from_slice(claim.as_bytes()?).ok()?;
    let x = Label::Int(iana::OkpKeyParameter::X as i64);
    let (_, value) = key.params.into_iter().find(|(label, _)| *label == x)?;
    value.into_bytes().ok()?.try_into().ok()
}

/// Hash of the software component named `name` in a token's sw-components.
fn component(token: &CoseSign1, name: &str) -> Option<Vec<u8>> {
    let components = claim(token, att::PLATFORM_SW_COMPONENTS_LABEL)?.into_array().ok()?;
    components.into_iter().find_map(|component| {
        let fields = component.into_map().ok()?;
        let field = |n: i64| fields.iter().find(|(k, _)| *k == Value::from(n)).map(|(_, v)| v);
        if field(1)?.as_text()? != name {
            return None;
        }
        field(2)?.as_bytes().cloned()
    })
}

/// Checks the evidence chain root key -> platform -> TSM -> TVM: each token is
/// verified with the key carried by the previous, already verified, token.
/// Returns what the TVM runs and its X25519 key.
fn appraise(
    evidence: &[u8],
    root_key: &[u8; 32],
    nonce: &[u8; 32],
) -> Result<(Measurements, [u8; 32]), Reject> {
    use Reject::*;
    let evidence = Evidence::from_cbor(evidence).map_err(|_| MalformedEvidence)?;

    verify_cose_signature(&evidence.platform, root_key).map_err(|_| BadSignature)?;
    let platform_key = claim(&evidence.platform, att::PLATFORM_PUBLIC_KEY_LABEL)
        .and_then(|k| public_key(&k))
        .ok_or(MalformedEvidence)?;

    verify_cose_signature(&evidence.tsm, &platform_key).map_err(|_| BadSignature)?;
    let tsm_key = claim(&evidence.tsm, att::TSM_PUBLIC_KEY_LABEL)
        .and_then(|k| public_key(&k))
        .ok_or(MalformedEvidence)?;

    verify_cose_signature(&evidence.tvm, &tsm_key).map_err(|_| BadSignature)?;
    let tvm = att::claims(&evidence.tvm).map_err(|_| MalformedEvidence)?;
    if att::nonce(&tvm).map(Vec::as_slice) != Some(nonce) {
        return Err(StaleNonce);
    }
    let tvm_key = att::private_claim(&tvm, att::TVM_PUBLIC_KEY_LABEL)
        .and_then(public_key)
        .ok_or(MalformedEvidence)?;

    let measurements = Measurements {
        platform: component(&evidence.platform, "tsm-driver").ok_or(MalformedEvidence)?,
        tsm: component(&evidence.tsm, "tsm").ok_or(MalformedEvidence)?,
        tvm: att::private_claim(&tvm, att::TVM_INITIAL_MEASUREMENT_LABEL)
            .and_then(Value::as_bytes)
            .ok_or(MalformedEvidence)?
            .clone(),
    };
    Ok((measurements, tvm_key))
}

/// Runs one attestation session over `rx`/`tx`. On success returns the
/// database entry whose secret was released.
pub fn handle_client<'db>(
    rx: &mut impl BufRead,
    tx: &mut impl Write,
    database: &'db Database,
    root_key: &[u8; 32],
) -> Result<&'db Entry, Box<dyn Error>> {
    let Message::Hello = receive(rx)? else {
        return Err("expected Hello".into());
    };

    let mut nonce = [0u8; 32];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut nonce)?;
    send(tx, &Message::Nonce(nonce))?;

    let Message::Evidence(evidence) = receive(rx)? else {
        return Err("expected Evidence".into());
    };

    let verdict = appraise(&evidence, root_key, &nonce).and_then(|(measured, tvm_key)| {
        let entry = database.measurements.iter().find(|e| e.measurements == measured);
        entry.map(|e| (e, tvm_key)).ok_or_else(|| {
            // Ready to paste into the database (plus name and secret).
            let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
            eprintln!("unknown TVM, measured:");
            eprintln!("platform = \"{}\"", hex(&measured.platform));
            eprintln!("tsm = \"{}\"", hex(&measured.tsm));
            eprintln!("tvm = \"{}\"", hex(&measured.tvm));
            Reject::UnknownMeasurement
        })
    });
    let (entry, tvm_key) = match verdict {
        Ok(accepted) => accepted,
        Err(reject) => {
            send(tx, &Message::Error(reject as u8))?;
            return Err(format!("rejected: {reject:?}").into());
        }
    };

    // Encrypt the secret to the key the TSM vouched for: only that TVM can
    // read it. Our key is ephemeral too: one per session, dropped after use.
    let verifier = EphemeralSecret::random();
    let verifier_pub = PublicKey::from(&verifier).to_bytes();
    let shared = verifier.diffie_hellman(&PublicKey::from(tvm_key));
    let mut secret = entry.secret.clone();
    xor_secret(&shared, &nonce, &mut secret)?;
    send(tx, &Message::Result { verifier_pub, secret })?;
    Ok(entry)
}
