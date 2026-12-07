//! Attestation verifier: a TVM connects, proves what it runs, and gets a secret.
//!
//!   TVM -> Hello
//!   verifier -> Nonce
//!   TVM -> Evidence { evidence, public_key, key_algorithm }: CBOR from the
//!          TSM, whose challenge claim is nonce || SHA-256(public_key)
//!   verifier -> Result { key_share, secret } | Error(Reject)
//!   TVM -> Finish (the verifier closes only then)
//!
//! The secret is AES-256-GCM sealed under a key derived from X25519 or
//! ML-KEM-768 (`common::keys`), as the TVM chooses.
//!
//! The transport is any byte stream: a Unix socket wired to the TVM's second
//! UART in the real setup, a socket pair in `examples/attestation.rs`.

use std::{
    error::Error,
    io::{BufRead, Read, Write},
};

use common::{
    attestation::{self as att, verify_cose_signature, Evidence},
    coset::{cbor::Value, iana, CborSerializable, CoseKey, CoseSign1, Label},
    keys::seal,
    protocol::{Message, challenge, receive, send},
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
    /// Empty (or absent) until the first TVM is registered.
    #[serde(default)]
    pub measurements: Vec<Entry>,
}

/// Sent back to the TVM as `Message::Error(code)`.
#[derive(Debug, Clone, Copy)]
pub enum Reject {
    MalformedEvidence = 1,
    BadSignature = 2,
    /// The signed challenge is not nonce || SHA-256(key): a replayed
    /// evidence, or a key the TSM did not vouch for.
    BadChallenge = 3,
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
/// The TVM token must carry our nonce and the hash of `tvm_key`.
/// Returns what the TVM runs.
fn appraise(
    evidence: &[u8],
    root_key: &[u8; 32],
    nonce: &[u8; 32],
    tvm_key: &[u8],
) -> Result<Measurements, Reject> {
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
    let expected = challenge(nonce, tvm_key);
    if att::nonce(&tvm).map(Vec::as_slice) != Some(&expected) {
        let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
        log::debug!("challenge expected: {}", hex(&expected));
        log::debug!("challenge in token: {}", att::nonce(&tvm).map_or("<none>".into(), |n| hex(n)));
        return Err(BadChallenge);
    }

    let measurements = Measurements {
        platform: component(&evidence.platform, "tsm-driver").ok_or(MalformedEvidence)?,
        tsm: component(&evidence.tsm, "tsm").ok_or(MalformedEvidence)?,
        tvm: att::private_claim(&tvm, att::TVM_INITIAL_MEASUREMENT_LABEL)
            .and_then(Value::as_bytes)
            .ok_or(MalformedEvidence)?
            .clone(),
    };
    Ok(measurements)
}

/// The database entry for `measured`. An unknown TVM is printed ready to
/// paste into the database (plus name and secret).
fn lookup(database: &Database, measured: Measurements) -> Result<&Entry, Reject> {
    let entry = database.measurements.iter().find(|e| e.measurements == measured);
    entry.ok_or_else(|| {
        let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
        eprintln!("unknown TVM, measured:");
        eprintln!("platform = \"{}\"", hex(&measured.platform));
        eprintln!("tsm = \"{}\"", hex(&measured.tsm));
        eprintln!("tvm = \"{}\"", hex(&measured.tvm));
        Reject::UnknownMeasurement
    })
}

/// Runs one attestation session over `rx`/`tx`. The TVM chooses the key
/// algorithm. On success returns the database entry whose secret was released.
pub fn handle_client<'db>(
    rx: &mut impl BufRead,
    tx: &mut impl Write,
    database: &'db Database,
    root_key: &[u8; 32],
) -> Result<&'db Entry, Box<dyn Error>> {
    let Message::Hello = receive(rx)? else {
        return Err("expected Hello".into());
    };

    log::debug!("received hello");
    let mut nonce = [0u8; 32];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut nonce)?;
    send(tx, &Message::Nonce(nonce))?;
    log::debug!("sending nonce");

    let Message::Evidence { evidence, public_key, key_algorithm } = receive(rx)? else {
        return Err("expected Evidence".into());
    };
    log::debug!("received evidence");

    let verdict = appraise(&evidence, root_key, &nonce, &public_key)
        .and_then(|measured| lookup(database, measured))
        .and_then(|entry| {
            // Seal to the key the TSM vouched for (by hash): only that TVM can
            // open it. Our half is ephemeral too, one per session. A key that
            // does not parse as `key_algorithm` is malformed.
            let (key_share, secret) = seal(key_algorithm, &public_key, &nonce, &entry.secret)
                .map_err(|_| Reject::MalformedEvidence)?;
            Ok((entry, Message::Result { key_share, secret }))
        });
    let reply = match &verdict {
        Ok((_, result)) => result,
        Err(reject) => &Message::Error(*reject as u8),
    };
    send(tx, reply)?;
    // Close only once the TVM has the reply: QEMU drops what the guest has
    // not yet read from the UART when the socket hangs up.
    let Message::Finish = receive(rx)? else {
        return Err("expected Finish".into());
    };
    match verdict {
        Ok((entry, _)) => Ok(entry),
        Err(reject) => Err(format!("rejected: {reject:?}").into()),
    }
}
