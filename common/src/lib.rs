// no_std for the firmware and TSM; the `std` feature adds helpers for Linux
// userspace (verifier, attestation-client).
#![cfg_attr(not(feature = "std"), no_std)]

// Callers use coset's types (CoseSign1, ClaimsSet, Value) directly.
pub use coset;

/// Session keys between the TVM and the verifier. The TVM makes a fresh key
/// pair; the verifier derives a shared secret from its public half (X25519
/// agreement or ML-KEM encapsulation) and seals the secret with AES-256-GCM.
#[cfg(feature = "keys")]
pub mod keys {
    extern crate alloc;
    use aes_gcm::{
        Aes256Gcm, KeyInit,
        aead::{Aead, Payload},
    };
    use alloc::vec::Vec;
    use ml_kem::{
        Decapsulate, DecapsulationKey, Encapsulate, EncapsulationKey, Kem, KeyExport, MlKem768,
        TryKeyInit,
    };
    use x25519_dalek::{EphemeralSecret, PublicKey};
    use zeroize::Zeroize;

    use crate::protocol::{KeyAlgorithm, challenge};

    /// The TVM's private half. `open` consumes it: it is dropped (and
    /// zeroized) after one use.
    pub enum TvmKey {
        X25519(EphemeralSecret),
        MlKem768(DecapsulationKey<MlKem768>),
    }

    impl TvmKey {
        /// A fresh key pair: the private half and the public bytes to attest.
        pub fn generate(algorithm: KeyAlgorithm) -> (Self, Vec<u8>) {
            match algorithm {
                KeyAlgorithm::X25519 => {
                    let secret = EphemeralSecret::random();
                    let public = PublicKey::from(&secret).to_bytes().to_vec();
                    (Self::X25519(secret), public)
                }
                KeyAlgorithm::MlKem768 => {
                    let (secret, public) = MlKem768::generate_keypair();
                    (Self::MlKem768(secret), public.to_bytes().to_vec())
                }
            }
        }

        /// Opens a `Message::Result`. `public_key` is this key's public half,
        /// as sent with the evidence.
        pub fn open(
            self,
            public_key: &[u8],
            nonce: &[u8; 32],
            key_share: &[u8],
            sealed: &[u8],
        ) -> Result<Vec<u8>, &'static str> {
            let cipher = match self {
                Self::X25519(secret) => {
                    let share: [u8; 32] = key_share.try_into().map_err(|_| "bad key share")?;
                    cipher(secret.diffie_hellman(&PublicKey::from(share)).as_bytes(), nonce)
                }
                Self::MlKem768(secret) => {
                    cipher(&secret.decapsulate_slice(key_share).map_err(|_| "bad key share")?, nonce)
                }
            };
            let aad = challenge(nonce, public_key);
            cipher
                .decrypt((&GCM_NONCE).into(), Payload { msg: sealed, aad: &aad })
                .map_err(|_| "the secret failed authentication")
        }
    }

    /// Verifier side: seals `secret` to the TVM's attested `public_key`.
    /// Returns the key share (our X25519 public key, or the ML-KEM ciphertext)
    /// and the sealed secret, for `Message::Result`.
    pub fn seal(
        algorithm: KeyAlgorithm,
        public_key: &[u8],
        nonce: &[u8; 32],
        secret: &[u8],
    ) -> Result<(Vec<u8>, Vec<u8>), &'static str> {
        let (key_share, cipher) = match algorithm {
            KeyAlgorithm::X25519 => {
                let tvm: [u8; 32] = public_key.try_into().map_err(|_| "bad public key")?;
                let ours = EphemeralSecret::random();
                let share = PublicKey::from(&ours).to_bytes().to_vec();
                (share, cipher(ours.diffie_hellman(&PublicKey::from(tvm)).as_bytes(), nonce))
            }
            KeyAlgorithm::MlKem768 => {
                let tvm = EncapsulationKey::<MlKem768>::new_from_slice(public_key)
                    .map_err(|_| "bad public key")?;
                let (ciphertext, shared) = tvm.encapsulate();
                (ciphertext.to_vec(), cipher(&shared, nonce))
            }
        };
        // The AAD ties the sealed secret to this session and this key.
        let aad = challenge(nonce, public_key);
        let sealed = cipher
            .encrypt((&GCM_NONCE).into(), Payload { msg: secret, aad: &aad })
            .map_err(|_| "secret too long")?;
        Ok((key_share, sealed))
    }

    /// Each session derives a fresh key and seals one message with it, so a
    /// fixed GCM nonce is never reused under the same key.
    const GCM_NONCE: [u8; 12] = [0; 12];

    /// AES-256-GCM keyed by HKDF-SHA512(shared secret, salt = attestation nonce).
    fn cipher(shared: &[u8], nonce: &[u8; 32]) -> Aes256Gcm {
        let mut key = [0u8; 32];
        hkdf::Hkdf::<sha2::Sha512>::new(Some(nonce), shared)
            .expand(b"shadowfax secret", &mut key)
            .expect("32 bytes is a valid HKDF-SHA512 output length");
        let cipher = Aes256Gcm::new((&key).into());
        key.zeroize();
        cipher
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn verifier_seals_and_tvm_opens() {
            let nonce = [3; 32];
            for algorithm in [KeyAlgorithm::X25519, KeyAlgorithm::MlKem768] {
                let sealed_for = |secret: &[u8]| {
                    let (tvm, public_key) = TvmKey::generate(algorithm);
                    let (share, sealed) = seal(algorithm, &public_key, &nonce, secret).unwrap();
                    (tvm, public_key, share, sealed)
                };

                let (tvm, public_key, share, sealed) = sealed_for(b"disk key");
                assert!(!sealed.windows(8).any(|w| w == b"disk key"));
                assert_eq!(tvm.open(&public_key, &nonce, &share, &sealed).unwrap(), b"disk key");

                // Another TVM key cannot open it.
                let (_, public_key, share, sealed) = sealed_for(b"disk key");
                let (other, _) = TvmKey::generate(algorithm);
                assert!(other.open(&public_key, &nonce, &share, &sealed).is_err());

                // Neither can the right key in another session (nonce).
                let (tvm, public_key, share, sealed) = sealed_for(b"disk key");
                assert!(tvm.open(&public_key, &[4; 32], &share, &sealed).is_err());

                // A flipped bit fails authentication.
                let (tvm, public_key, share, mut sealed) = sealed_for(b"disk key");
                sealed[0] ^= 1;
                assert!(tvm.open(&public_key, &nonce, &share, &sealed).is_err());
            }
        }
    }
}

/// Messages between the TVM and the verifier. Each frame is a postcard-encoded
/// `Message` in COBS: it ends with the only 0x00 byte, so a reader can resync.
#[cfg(feature = "protocol")]
pub mod protocol {
    extern crate alloc;
    use alloc::vec::Vec;

    /// The TVM's key algorithm. The label travels unsigned next to the key,
    /// but the key hash is signed and each algorithm has its own key size, so
    /// a relabelled key fails to parse.
    #[derive(serde::Deserialize, serde::Serialize, Debug, Clone, Copy, PartialEq, Eq)]
    pub enum KeyAlgorithm {
        X25519,
        MlKem768,
    }

    impl core::fmt::Display for KeyAlgorithm {
        fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
            f.write_str(match self {
                Self::X25519 => "x25519",
                Self::MlKem768 => "mlkem",
            })
        }
    }

    impl core::str::FromStr for KeyAlgorithm {
        type Err = &'static str;
        fn from_str(name: &str) -> Result<Self, Self::Err> {
            match name {
                "x25519" => Ok(Self::X25519),
                "mlkem" => Ok(Self::MlKem768),
                _ => Err("expected x25519 or mlkem"),
            }
        }
    }

    #[derive(serde::Serialize, serde::Deserialize, Debug)]
    pub enum Message {
        Hello,
        Nonce([u8; 32]),
        /// Raw CBOR from the TSM, untouched, and the TVM's public key: the
        /// evidence carries only its hash (see `challenge`).
        Evidence { evidence: Vec<u8>, public_key: Vec<u8>, key_algorithm: KeyAlgorithm },
        /// The secret, AES-256-GCM sealed, and what the TVM needs to derive
        /// the key: the verifier's X25519 public key or the ML-KEM ciphertext.
        Result { key_share: Vec<u8>, secret: Vec<u8> },
        Error(u8),
        /// TVM -> verifier, after Result or Error: the reply has arrived and
        /// the verifier may close. Closing earlier loses it: QEMU drops the
        /// bytes the guest has not yet read from the UART when the socket
        /// hangs up.
        Finish,
    }

    /// The 64-byte GET_EVIDENCE challenge: nonce || SHA-256(public key).
    /// configfs-tsm caps the inblob at 64 bytes, so the key is bound by hash
    /// and can have any size (X25519: 32 bytes, ML-KEM-768: 1184 bytes).
    pub fn challenge(nonce: &[u8; 32], public_key: &[u8]) -> [u8; 64] {
        use sha2::Digest;
        let mut challenge = [0; 64];
        challenge[..32].copy_from_slice(nonce);
        challenge[32..].copy_from_slice(&sha2::Sha256::digest(public_key));
        challenge
    }

    /// One frame, ready to write: COBS-encoded, terminated by 0x00.
    pub fn encode(message: &Message) -> Result<Vec<u8>, postcard::Error> {
        postcard::to_allocvec_cobs(message)
    }

    /// Decodes one frame read up to and including its 0x00 (decoded in place).
    pub fn decode(frame: &mut [u8]) -> Result<Message, postcard::Error> {
        postcard::from_bytes_cobs(frame)
    }

    /// Writes one frame to a socket or tty.
    #[cfg(feature = "std")]
    pub fn send(w: &mut impl std::io::Write, message: &Message) -> std::io::Result<()> {
        let frame = encode(message).map_err(std::io::Error::other)?;
        w.write_all(&frame)
    }

    /// Reads one frame (blocking) from a socket or tty.
    #[cfg(feature = "std")]
    pub fn receive(r: &mut impl std::io::BufRead) -> std::io::Result<Message> {
        let mut frame = Vec::new();
        r.read_until(0, &mut frame)?;
        if frame.is_empty() {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        decode(&mut frame).map_err(std::io::Error::other)
    }
    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn frame_round_trips_and_has_a_single_terminator() {
            let message = Message::Evidence {
                evidence: alloc::vec![0, 1, 0, 2],
                public_key: alloc::vec![0; 3],
                key_algorithm: KeyAlgorithm::MlKem768,
            };
            let mut frame = encode(&message).unwrap();
            assert_eq!(frame.iter().filter(|&&b| b == 0).count(), 1);
            assert_eq!(frame.last(), Some(&0));
            let Message::Evidence { evidence, public_key, key_algorithm } = decode(&mut frame).unwrap()
            else {
                panic!("wrong message");
            };
            assert_eq!(evidence, [0, 1, 0, 2]);
            assert_eq!(public_key, [0; 3]);
            assert_eq!(key_algorithm, KeyAlgorithm::MlKem768);
        }

        #[cfg(feature = "std")]
        #[test]
        fn send_then_receive_two_frames() {
            let mut wire = Vec::new();
            send(&mut wire, &Message::Hello).unwrap();
            send(&mut wire, &Message::Nonce([7; 32])).unwrap();

            let mut reader = std::io::Cursor::new(wire);
            assert!(matches!(receive(&mut reader).unwrap(), Message::Hello));
            assert!(matches!(receive(&mut reader).unwrap(), Message::Nonce([7, ..])));
            let eof = receive(&mut reader).unwrap_err();
            assert_eq!(eof.kind(), std::io::ErrorKind::UnexpectedEof);
        }
    }
}

pub mod sbi {
    // Standrd SBI constants
    pub const SBI_SYSTEM_RESET_EXT_ID: usize = 0x53525354;
    pub const SBI_SYSTEM_RESET_TYPE_SHUTDOWN: usize = 0;
    pub const SBI_SYSTEM_RESET_REASON_NO_REASON: usize = 0;

    pub const COVH_DEFAULT_PAGE_SIZE: usize = 4096;
    // CoVH constants
    pub const SBI_COVH_EXT_ID: usize = 0x434F5648;

    pub const SBI_COVH_GET_TSM_INFO: usize = 0;
    pub const SBI_COVH_CONVERT_PAGES: usize = 1;
    pub const SBI_COVH_RECLAIM_PAGES: usize = 2;
    pub const SBI_COVH_CREATE_TVM: usize = 5;
    pub const SBI_COVH_FINALIZE_TVM: usize = 6;
    pub const SBI_COVH_DESTROY_TVM: usize = 8;
    pub const SBI_COVH_ADD_TVM_MEMORY_REGION: usize = 9;
    pub const SBI_COVH_ADD_TVM_MEASURED_PAGES: usize = 11;
    pub const SBI_COVH_ADD_ZERO_PAGES: usize = 12;
    pub const SBI_COVH_CREATE_TVM_VCPU: usize = 14;
    pub const SBI_COVH_RUN_TVM_VCPU: usize = 15;

    // SBI Hart State Management extension
    pub const SBI_EXT_HSM: usize = 0x48534D;
    pub const SBI_HSM_HART_SUSPEND: usize = 3;

    // SUPD constants
    pub const SBI_SUPD_EXT_ID: usize = 0x53555044;
    pub const SBI_EXT_SUPD_GET_ACTIVE_DOMAINS: usize = 0;

    // CoVG constants
    pub const COVG_EXTENSION: usize = 0x434F5647;
    pub const COVG_GET_EVIDENCE: usize = 8;

    pub const PAGE_SIZE: usize = 4096;

    #[repr(C)]
    pub struct SbiRet {
        pub a0: isize,
        pub a1: isize,
    }

    #[cfg(target_arch = "riscv64")]
    pub fn sbi_call(extid: usize, fid: usize, args: &[usize; 6]) -> SbiRet {
        let (a0, a1);
        unsafe {
            core::arch::asm!(
                "ecall",
                in("a7") extid,
                in("a6") fid,
                inlateout("a0") args[0] => a0,
                inlateout("a1") args[1] => a1,
                in("a2") args[2],
                in("a3") args[3],
                in("a4") args[4],
                in("a5") args[5],
            );
        }
        SbiRet { a0, a1 }
    }
}

pub mod tsm_abi {
    pub const TSM_BOOT_MAGIC: u64 = 0x5348_4457_5453_4d31; // "SHDWTSM1"
    pub const TSM_BOOT_ABI_VERSION: u32 = 1;
    pub const TSM_MEASUREMENT_SIZE: usize = 64;
    pub const TSM_BOOT_BUFFER_SIZE: usize = 32 * 1024;

    // Project-private experimental SBI extension, used only during early boot.
    pub const SBI_SHADOWFAX_BOOT_EXT_ID: usize = 0x0800_0000;
    pub const SBI_SHADOWFAX_INIT_DONE: usize = 0;

    // a0 contains a standard SBI error; a1 contains one of these reason codes.
    pub const BOOT_ALREADY_INITIALIZED: isize = 1;
    pub const BOOT_INVALID_INFO: isize = 2;
    pub const BOOT_INVALID_CONTEXT: isize = 3;
    pub const BOOT_UNEXPECTED_TRAP: isize = 5;

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct TsmBootInfo {
        pub magic: u64,
        pub abi_version: u32,
        pub struct_size: u32,
        pub domain_id: u64,
        pub load_base: u64,
        pub measurement: [u8; TSM_MEASUREMENT_SIZE],
        pub dice_context_addr: u64,
        pub dice_context_size: u64,
    }
}

pub mod attestation {
    extern crate alloc;
    use alloc::vec::Vec;
    use coset::{
        AsCborValue, CborSerializable, CoseKeyBuilder, CoseSign1, CoseSign1Builder, HeaderBuilder,
        cbor::Value,
        cwt::{self, ClaimsSet, ClaimsSetBuilder},
        iana::{self, Algorithm},
    };
    use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
    use sha2::Sha512;

    const CDI_LENGTH: usize = 32;

    const ASYM_SALT: [u8; 64] = [
        0x63, 0xB6, 0xA0, 0x4D, 0x2C, 0x07, 0x7F, 0xC1, 0x0F, 0x63, 0x9F, 0x21, 0xDA, 0x79, 0x38,
        0x44, 0x35, 0x6C, 0xC2, 0xB0, 0xB4, 0x41, 0xB3, 0xA7, 0x71, 0x24, 0x03, 0x5C, 0x03, 0xF8,
        0xE1, 0xBE, 0x60, 0x35, 0xD3, 0x1F, 0x28, 0x28, 0x21, 0xA7, 0x45, 0x0A, 0x02, 0x22, 0x2A,
        0xB1, 0xB3, 0xCF, 0xF1, 0x67, 0x9B, 0x05, 0xAB, 0x1C, 0xA5, 0xD1, 0xAF, 0xFB, 0x78, 0x9C,
        0xCD, 0x2B, 0x0B, 0x3B,
    ];

    // Claim labels in the token payloads (see `claims` / `private_claim`).
    pub const PROFILE_LABEL: i64 = 265;
    pub const PLATFORM_PUBLIC_KEY_LABEL: i64 = -70_000;
    pub const MANUFACTURER_ID_LABEL: i64 = -70_001;
    pub const PLATFORM_STATE_LABEL: i64 = -70_002;
    pub const PLATFORM_SW_COMPONENTS_LABEL: i64 = -70_003;
    pub const TSM_PUBLIC_KEY_LABEL: i64 = -70_004;
    pub const TVM_PUBLIC_KEY_LABEL: i64 = -70_005;
    pub const TVM_INITIAL_MEASUREMENT_LABEL: i64 = -70_006;
    pub const EAT_SUBMODULE_LABEL: i64 = 266;

    #[derive(Debug)]
    pub enum AttestationError {
        InvalidPublicKey,
        MissingSignature,
        InvalidSignatureFormat,
        SignatureVerificationFailed,
        MalformedContext,
    }

    /// A Compound Device Identifier (CDI) wrapper.
    #[derive(Clone)]
    pub struct Cdi(Vec<u8>);

    impl Default for Cdi {
        fn default() -> Self {
            Self(Default::default())
        }
    }

    impl Cdi {
        /// Derive the next CDI given measurements (using HKDF).
        fn derive_next(&self, next_measurement: &[u8]) -> Self {
            let mut okm = [0u8; CDI_LENGTH];
            let next_measurement = if next_measurement.len() > 0 {
                Some(next_measurement)
            } else {
                None
            };
            // HKDF(salt=measurement, input_key_material=previous CDI)
            hkdf::Hkdf::<Sha512>::new(next_measurement, &self.0)
                .expand(b"CDI_Attest", &mut okm)
                .expect("HKDF output length");
            Cdi(okm.to_vec())
        }
        /// Derive an Ed25519 keypair from this CDI.
        fn derive_keys(&self) -> SigningKey {
            let mut seed = [0u8; CDI_LENGTH];
            // HKDF(salt=ASYM_SALT, input_key_material=this CDI)
            hkdf::Hkdf::<Sha512>::new(Some(&ASYM_SALT), &self.0)
                .expand(b"Key Pair", &mut seed)
                .expect("HKDF for key seed");
            SigningKey::from_bytes(&seed)
        }
    }

    /// Trait representing a DICE layer. Layers can compute the next layer and verify their token.
    pub trait DiceLayer {
        type NextLayer;

        /// Derive the next layer from this one using `measurement`.
        fn compute_next(&self, measurement: &[u8]) -> Self::NextLayer;
        /// Get a reference to this layer's CDI.
        fn cdi(&self) -> &Cdi;
        /// Get a reference to this layer's COSE_Sign1 token.
        fn token(&self) -> &CoseSign1;
        /// Verify *this* layer's COSE_Sign1 token against an external Ed25519 public key.
        fn verify_with_pubkey(&self, parent_pubkey: &[u8]) -> Result<(), AttestationError> {
            verify_cose_signature(self.token(), parent_pubkey)
        }
    }

    /// Platform layer (e.g. hardware RoT); holds its CDI and self-signed token.
    #[derive(Clone)]
    pub struct PlatformAttestationContext {
        cdi: Cdi,
        token: CoseSign1,
    }

    impl DiceLayer for PlatformAttestationContext {
        type NextLayer = TsmAttestationContext;
        fn compute_next(&self, measurement: &[u8]) -> Self::NextLayer {
            // Derive TSM CDI from Platform CDI and TSM measurement
            let next_cdi = self.cdi.derive_next(measurement);
            let tsm_public_key = {
                let pkey = next_cdi.derive_keys().verifying_key().to_bytes();
                CoseKeyBuilder::new_okp_key()
                    .algorithm(Algorithm::EdDSA)
                    .param(-2, coset::cbor::Value::Bytes(pkey.to_vec()))
                    .build()
            };

            // Add to the previous SW Components the TSM measurement
            let platform_claims = PlatformClaims::from_cbor(self.token.payload.as_ref().unwrap());
            let mut platform_sw_components = platform_claims.platform_sw_components.clone();

            platform_sw_components.push(RiscvCoveSwComponent {
                component_type: alloc::string::ToString::to_string(&"tsm"),
                measurement: measurement.to_vec(),
                svn: alloc::string::ToString::to_string(&"0"),
                manifest_hash: None,
                signer_pubkey_hash: Vec::new(),
                hash_alg_id: alloc::string::ToString::to_string(&"SHA512"),
            });

            let tsm_claims = TsmClaims {
                tsm_public_key: tsm_public_key.to_vec().unwrap(),
                platform_sw_components,
            };

            // Sign the TSM token payload with Platform's derived key
            let signing_key = self.cdi.derive_keys();

            let protected = HeaderBuilder::new()
                .algorithm(iana::Algorithm::EdDSA)
                .key_id(b"TSM".to_vec())
                .build();
            let tsm_token = CoseSign1Builder::new()
                .protected(protected)
                .payload(
                    tsm_claims
                        .to_claims_set()
                        .to_cbor_value()
                        .unwrap()
                        .to_vec()
                        .unwrap(),
                )
                .create_signature(b"", |data| signing_key.sign(data).to_bytes().to_vec())
                .build();

            TsmAttestationContext {
                platform_token: self.token.clone(),
                cdi: next_cdi,
                token: tsm_token,
            }
        }
        fn cdi(&self) -> &Cdi {
            &self.cdi
        }
        fn token(&self) -> &CoseSign1 {
            &self.token
        }
    }

    impl PlatformAttestationContext {
        pub fn init_from_addr(addr: usize) -> Self {
            let ptr = addr as *const u8;
            Self::from_raw_bytes(ptr)
        }

        /// Parses the Payload input formatted as follows:
        /// |--------|-----------------|--------|-----------------|
        /// | 4byte  |      CDILEN     | 4byte  |      EATLEN     |
        /// |--------|-----------------|--------|-----------------|
        /// | CDILEN |       CDI       | EATLEN |       EAT       |
        /// |--------|-----------------|--------|-----------------|
        fn from_raw_bytes(ptr: *const u8) -> Self {
            let mut offset = 0;

            let read_u32 = |offset: &mut usize| -> u32 {
                let mut buf = [0; 4];
                for i in 0..4 {
                    buf[i] = unsafe { core::ptr::read(ptr.add(*offset + i)) };
                }
                *offset += 4;
                u32::from_le_bytes(buf)
            };

            // Read CDI len and CDI
            let len = read_u32(&mut offset) as usize;

            // Read CDI
            let cdi = {
                let slice = unsafe { core::slice::from_raw_parts(ptr.add(offset), len) };
                offset += len;
                Cdi(Vec::from(slice))
            };

            let len = read_u32(&mut offset) as usize;

            // Read CoseSign1
            let token = {
                let slice = unsafe { core::slice::from_raw_parts(ptr.add(offset), len) };
                CoseSign1::from_slice(slice).unwrap()
            };

            Self { cdi, token }
        }
    }

    /// TSM layer: holds its CDI, its token (signed by Platform) and the Platform token for evidence composition
    #[derive(Clone)]
    pub struct TsmAttestationContext {
        cdi: Cdi,
        platform_token: CoseSign1,
        token: CoseSign1,
    }

    impl Default for TsmAttestationContext {
        fn default() -> Self {
            Self {
                cdi: Default::default(),
                platform_token: Default::default(),
                token: Default::default(),
            }
        }
    }

    impl TsmAttestationContext {
        pub fn to_raw_bytes(&self) -> Vec<u8> {
            let platform_token = self.platform_token.clone().to_vec().unwrap();
            let tsm_token = self.token.clone().to_vec().unwrap();
            let mut bytes = Vec::new();
            bytes.extend_from_slice(&(self.cdi.0.len() as u32).to_le_bytes());
            bytes.extend_from_slice(&self.cdi.0);
            bytes.extend_from_slice(&(platform_token.len() as u32).to_le_bytes());
            bytes.extend_from_slice(&platform_token);
            bytes.extend_from_slice(&(tsm_token.len() as u32).to_le_bytes());
            bytes.extend_from_slice(&tsm_token);
            bytes
        }

        pub fn from_slice(bytes: &[u8]) -> Result<Self, AttestationError> {
            fn take<'a>(bytes: &'a [u8], offset: &mut usize, len: usize) -> Option<&'a [u8]> {
                let end = offset.checked_add(len)?;
                let value = bytes.get(*offset..end)?;
                *offset = end;
                Some(value)
            }
            fn take_len(bytes: &[u8], offset: &mut usize) -> Option<usize> {
                let raw: [u8; 4] = take(bytes, offset, 4)?.try_into().ok()?;
                Some(u32::from_le_bytes(raw) as usize)
            }

            let mut offset = 0;
            let cdi_len = take_len(bytes, &mut offset).ok_or(AttestationError::MalformedContext)?;
            let cdi = Cdi(take(bytes, &mut offset, cdi_len)
                .ok_or(AttestationError::MalformedContext)?
                .to_vec());
            let platform_token = {
                let len = take_len(bytes, &mut offset).ok_or(AttestationError::MalformedContext)?;
                CoseSign1::from_slice(
                    take(bytes, &mut offset, len).ok_or(AttestationError::MalformedContext)?,
                )
                .map_err(|_| AttestationError::MalformedContext)?
            };
            let token = {
                let len = take_len(bytes, &mut offset).ok_or(AttestationError::MalformedContext)?;
                CoseSign1::from_slice(
                    take(bytes, &mut offset, len).ok_or(AttestationError::MalformedContext)?,
                )
                .map_err(|_| AttestationError::MalformedContext)?
            };
            if offset != bytes.len() || cdi.0.len() != CDI_LENGTH {
                return Err(AttestationError::MalformedContext);
            }
            Ok(Self {
                cdi,
                platform_token,
                token,
            })
        }
    }

    impl DiceLayer for TsmAttestationContext {
        type NextLayer = TvmAttestationContext;

        fn compute_next(&self, measurement: &[u8]) -> Self::NextLayer {
            // Derive TSM CDI from Platform CDI and TSM measurement
            let next_cdi = self.cdi.derive_next(measurement);

            TvmAttestationContext {
                platform_token: self.platform_token.clone(),
                cdi: next_cdi,
                tsm_cdi: self.cdi.clone(),
                tsm_token: self.token.clone(),
            }
        }

        fn cdi(&self) -> &Cdi {
            &self.cdi
        }

        fn token(&self) -> &CoseSign1 {
            &self.token
        }
    }

    /// TSM layer: holds its CDI, its token (signed by Platform) and the Platform token for evidence composition
    #[derive(Clone)]
    pub struct TvmAttestationContext {
        cdi: Cdi,
        tsm_cdi: Cdi,
        platform_token: CoseSign1,
        tsm_token: CoseSign1,
    }

    impl Default for TvmAttestationContext {
        fn default() -> Self {
            Self {
                cdi: Cdi::default(),
                tsm_cdi: Cdi::default(),
                platform_token: Default::default(),
                tsm_token: Default::default(),
            }
        }
    }

    impl TvmAttestationContext {
        pub fn cdi(&self) -> &Cdi {
            &self.cdi
        }

        /// Returns the platform, TSM, and TVM tokens packaged into an `Evidence`.
        pub fn get_evidence(
            &self,
            tvm_measurement: &[u8],
            challenge: &[u8],
            tvm_pubkey: &[u8],
        ) -> Evidence {
            // The TVM token carries the freshness challenge and the measurement
            // given to COVG GET_EVIDENCE, plus the guest's public key if it
            // passed one. The TSM does not know the key algorithm: the key is
            // opaque bytes. Linux passes none and binds its key by hash inside
            // the 64-byte challenge instead (configfs-tsm caps the input).
            let mut tvm_claims = ClaimsSetBuilder::new()
                .claim(iana::CwtClaimName::Nonce, Value::Bytes(challenge.to_vec()));
            if !tvm_pubkey.is_empty() {
                tvm_claims = tvm_claims
                    .private_claim(TVM_PUBLIC_KEY_LABEL, Value::Bytes(tvm_pubkey.to_vec()));
            }
            let tvm_claims = tvm_claims
                .private_claim(
                    TVM_INITIAL_MEASUREMENT_LABEL,
                    Value::Bytes(tvm_measurement.to_vec()),
                )
                .build();

            let tvm_payload = tvm_claims.to_cbor_value().unwrap().to_vec().unwrap();

            // The TSM attests the TVM: it signs the token with its own key.
            let tsm_key = self.tsm_cdi.derive_keys();
            let protected = HeaderBuilder::new()
                .algorithm(iana::Algorithm::EdDSA)
                .build();

            let tvm_token = CoseSign1Builder::new()
                .protected(protected)
                .payload(tvm_payload)
                .create_signature(&[], |m| tsm_key.sign(m).to_bytes().to_vec())
                .build();

            // Compose riscv-cove-token (submodule map) with platform/tsm/tvm tokens
            Evidence {
                platform: self.platform_token.clone(),
                tsm: self.tsm_token.clone(),
                tvm: tvm_token,
            }
        }
    }

    /// Evidence envelope struct matching the "riscv-cove-token" submodule form.
    pub struct Evidence {
        pub platform: CoseSign1,
        pub tsm: CoseSign1,
        pub tvm: CoseSign1,
    }

    impl Evidence {
        /// Serializes the Evidence into a CBOR byte vector.
        /// Format: CoVE EAT submodule map containing all three tokens.
        pub fn to_bytes(&self) -> Result<Vec<u8>, coset::CoseError> {
            let value = self.to_cbor_value()?;
            let mut bytes = Vec::new();
            // Serialize the CBOR Value to bytes
            coset::cbor::ser::into_writer(&value, &mut bytes)
                .map_err(|_| coset::CoseError::EncodeFailed)?;
            Ok(bytes)
        }

        /// Converts the Evidence struct into a generic CBOR Value.
        fn to_cbor_value(&self) -> Result<Value, coset::CoseError> {
            Ok(Value::Map(alloc::vec![(
                Value::Integer(EAT_SUBMODULE_LABEL.into()),
                Value::Map(alloc::vec![
                    (
                        Value::Text("platform".into()),
                        self.platform.clone().to_cbor_value()?,
                    ),
                    (Value::Text("tsm".into()), self.tsm.clone().to_cbor_value()?,),
                    (Value::Text("tvm".into()), self.tvm.clone().to_cbor_value()?,),
                ]),
            )]))
        }

        /// Parses the CBOR produced by [`Evidence::to_bytes`] (the COVG
        /// `GET_EVIDENCE` output): `{ 266: { "platform": .., "tsm": .., "tvm": .. } }`.
        pub fn from_cbor(buf: &[u8]) -> Result<Evidence, coset::CoseError> {
            use coset::CoseError::{ExtraneousData, UnexpectedItem};

            let mut rest = buf;
            let value: Value = coset::cbor::de::from_reader(&mut rest)?;
            if !rest.is_empty() {
                return Err(ExtraneousData);
            }

            // The envelope: a single-entry map keyed by the EAT submodule label.
            let Value::Map(envelope) = value else {
                return Err(UnexpectedItem("non-map", "evidence map"));
            };
            let [(label, submodules)] = <[_; 1]>::try_from(envelope)
                .map_err(|_| UnexpectedItem("map", "single-entry evidence map"))?;
            if label != Value::Integer(EAT_SUBMODULE_LABEL.into()) {
                return Err(UnexpectedItem("label", "EAT submodule label (266)"));
            }
            let Value::Map(submodules) = submodules else {
                return Err(UnexpectedItem("non-map", "submodule map"));
            };

            // One COSE_Sign1 token per layer, looked up by name.
            let (mut platform, mut tsm, mut tvm) = (None, None, None);
            for (name, token) in submodules {
                let slot = match name.as_text() {
                    Some("platform") => &mut platform,
                    Some("tsm") => &mut tsm,
                    Some("tvm") => &mut tvm,
                    _ => return Err(UnexpectedItem("submodule", "platform, tsm or tvm")),
                };
                *slot = Some(CoseSign1::from_cbor_value(token)?);
            }

            Ok(Evidence {
                platform: platform.ok_or(UnexpectedItem("nothing", "platform token"))?,
                tsm: tsm.ok_or(UnexpectedItem("nothing", "tsm token"))?,
                tvm: tvm.ok_or(UnexpectedItem("nothing", "tvm token"))?,
            })
        }
    }

    /// Decodes a token's payload into its claims. Verify the token's signature
    /// first: only then are the claims trustworthy.
    pub fn claims(token: &CoseSign1) -> Result<ClaimsSet, coset::CoseError> {
        let payload = token
            .payload
            .as_deref()
            .ok_or(coset::CoseError::UnexpectedItem("null", "token payload"))?;
        ClaimsSet::from_slice(payload)
    }

    /// The value of a private (negative-label) claim, e.g. `TVM_INITIAL_MEASUREMENT_LABEL`.
    pub fn private_claim(claims: &ClaimsSet, label: i64) -> Option<&Value> {
        claims
            .rest
            .iter()
            .find(|(name, _)| *name == cwt::ClaimName::PrivateUse(label))
            .map(|(_, value)| value)
    }

    /// The `nonce` claim (CWT label 10) of the tvm token: the challenge the
    /// guest passed to GET_EVIDENCE.
    pub fn nonce(claims: &ClaimsSet) -> Option<&Vec<u8>> {
        let label = cwt::ClaimName::Assigned(iana::CwtClaimName::Nonce);
        claims
            .rest
            .iter()
            .find(|(name, _)| *name == label)
            .and_then(|(_, value)| value.as_bytes())
    }

    /// Verify a COSE_Sign1 token using an external Ed25519 public key bytes.
    ///
    /// Uses `CoseSign1::verify_signature` to obtain (sig, data) and performs Ed25519 verification.
    pub fn verify_cose_signature(
        token: &CoseSign1,
        parent_pubkey: &[u8],
    ) -> Result<(), AttestationError> {
        // Convert public key
        let pk = parent_pubkey
            .try_into()
            .ok()
            .and_then(|bytes| VerifyingKey::from_bytes(bytes).ok())
            .ok_or(AttestationError::InvalidPublicKey)?;

        // Use coset's verify_signature helper which supplies the payload to be verified.
        // The closure must return Result<(), E> where E is the underlying verification error type.
        token.verify_signature(b"", |sig, data| {
            // Convert signature to ed25519 type
            let sig =
                Signature::from_slice(sig).map_err(|_| AttestationError::InvalidSignatureFormat)?;
            pk.verify_strict(data, &sig)
                .map_err(|_| AttestationError::SignatureVerificationFailed)
        })
    }

    impl core::fmt::Display for AttestationError {
        fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
            match self {
                Self::InvalidPublicKey => write!(f, "invalid public key"),
                Self::MissingSignature => write!(f, "missing signature"),
                Self::InvalidSignatureFormat => write!(f, "invalid signature format"),
                Self::SignatureVerificationFailed => write!(f, "signature verification failed"),
                Self::MalformedContext => write!(f, "malformed attestation context"),
            }
        }
    }
    impl core::error::Error for AttestationError {}

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn tvm_evidence_is_signed_by_the_tsm_and_uses_the_cove_map() {
            let tsm_cdi = Cdi(alloc::vec![0x5a; CDI_LENGTH]);
            let context = TsmAttestationContext {
                cdi: tsm_cdi.clone(),
                platform_token: CoseSign1::default(),
                token: CoseSign1::default(),
            }
            .compute_next(b"measured launch");
            let evidence = context.get_evidence(b"measurement", &[0xa5; 64], &[0x11; 32]);

            let tsm_public_key = tsm_cdi.derive_keys().verifying_key();
            assert!(verify_cose_signature(&evidence.tvm, tsm_public_key.as_ref()).is_ok());
            assert!(
                verify_cose_signature(&evidence.tvm, context.cdi.derive_keys().verifying_key().as_bytes())
                    .is_err()
            );

            // The tvm token carries the guest key as opaque bytes.
            let claims = claims(&evidence.tvm).unwrap();
            assert_eq!(nonce(&claims), Some(&alloc::vec![0xa5; 64]));
            assert_eq!(
                private_claim(&claims, TVM_INITIAL_MEASUREMENT_LABEL).and_then(Value::as_bytes),
                Some(&b"measurement".to_vec())
            );
            assert_eq!(
                private_claim(&claims, TVM_PUBLIC_KEY_LABEL).and_then(Value::as_bytes),
                Some(&alloc::vec![0x11; 32])
            );
            let keyless = context.get_evidence(b"measurement", &[0xa5; 64], &[]);
            let keyless = super::claims(&keyless.tvm).unwrap();
            assert_eq!(private_claim(&keyless, TVM_PUBLIC_KEY_LABEL), None);

            let encoded = evidence.to_bytes().unwrap();
            let decoded: Value = coset::cbor::from_reader(encoded.as_slice()).unwrap();
            let Value::Map(envelope) = decoded else {
                panic!("evidence is not a map");
            };
            assert_eq!(envelope.len(), 1);
            assert_eq!(envelope[0].0, Value::Integer(EAT_SUBMODULE_LABEL.into()));
            let Value::Map(submodules) = &envelope[0].1 else {
                panic!("submodules are not a map");
            };
            assert_eq!(submodules.len(), 3);
        }

        #[test]
        fn evidence_round_trips_through_cbor() {
            let context = TsmAttestationContext {
                cdi: Cdi(alloc::vec![0x5a; CDI_LENGTH]),
                platform_token: CoseSign1::default(),
                token: CoseSign1::default(),
            }
            .compute_next(b"measured launch");
            let encoded = context
                .get_evidence(b"measurement", &[0xa5; 64], &[0x11; 32])
                .to_bytes()
                .unwrap();

            let decoded = Evidence::from_cbor(&encoded).unwrap();
            assert_eq!(decoded.to_bytes().unwrap(), encoded);

            assert!(Evidence::from_cbor(&encoded[..encoded.len() - 1]).is_err());
            let mut trailing = encoded.clone();
            trailing.push(0);
            assert!(Evidence::from_cbor(&trailing).is_err());
        }
    }

    #[derive(Debug, Clone)]
    struct RiscvCoveSwComponent {
        component_type: alloc::string::String, // 1 => text
        measurement: Vec<u8>,                  // 2 => hash
        svn: alloc::string::String,            // 3 => text
        manifest_hash: Option<Vec<u8>>,        // 4 => hash
        signer_pubkey_hash: Vec<u8>,           // 5 => hash
        hash_alg_id: alloc::string::String,    // 6 => text
    }

    impl RiscvCoveSwComponent {
        fn to_cbor(&self) -> Value {
            let mut map = Vec::from([
                (
                    Value::Integer(1.into()),
                    Value::Text(self.component_type.clone()),
                ),
                (
                    Value::Integer(2.into()),
                    Value::Bytes(self.measurement.clone()),
                ),
                (Value::Integer(3.into()), Value::Text(self.svn.clone())),
                (
                    Value::Integer(5.into()),
                    Value::Bytes(self.signer_pubkey_hash.clone()),
                ),
                (
                    Value::Integer(6.into()),
                    Value::Text(self.hash_alg_id.clone()),
                ),
            ]);

            if let Some(h) = &self.manifest_hash {
                map.push((Value::Integer(4.into()), Value::Bytes(h.clone())));
            }

            Value::Map(map)
        }
    }

    #[derive(Debug, Clone)]
    struct TsmClaims {
        tsm_public_key: Vec<u8>,
        platform_sw_components: Vec<RiscvCoveSwComponent>,
    }

    impl TsmClaims {
        fn to_claims_set(&self) -> ClaimsSet {
            let sw_components_array = Value::Array(
                self.platform_sw_components
                    .iter()
                    .map(|c| c.to_cbor())
                    .collect(),
            );

            let mut builder = cwt::ClaimsSetBuilder::new();
            let key_bytes = Value::Bytes(self.tsm_public_key.clone());

            builder = builder.private_claim(TSM_PUBLIC_KEY_LABEL, key_bytes);
            builder = builder.private_claim(PLATFORM_SW_COMPONENTS_LABEL, sw_components_array);

            builder.build()
        }
    }

    #[derive(Debug, Clone)]
    enum PlatformState {
        NotConfigured,
        Secured,
        Debug,
        Recovery,
    }

    #[derive(Debug, Clone)]
    struct PlatformClaims {
        platform_public_key: Vec<u8>,
        manufacturer_id: [u8; 64],
        platform_state: PlatformState,
        platform_sw_components: Vec<RiscvCoveSwComponent>,
    }

    impl PlatformClaims {
        fn from_cbor(data: &[u8]) -> PlatformClaims {
            let value: Value = coset::cbor::from_reader(data).expect("invalid CBOR");

            let map = match value {
                Value::Tag(_, boxed) => match *boxed {
                    Value::Map(m) => m,
                    _ => panic!("platform token must contain a CBOR map"),
                },
                Value::Map(m) => m,
                _ => panic!("platform token must be a CBOR map"),
            };

            // Helper closures
            let get_bytes = |v: Value| match v {
                Value::Bytes(b) => b,
                _ => panic!("expected bytes"),
            };

            let get_text = |v: Value| match v {
                Value::Text(t) => t,
                _ => panic!("expected text"),
            };

            let get_i64 = |v: Value| match v {
                Value::Integer(n) => n,
                _ => panic!("expected integer"),
            };

            let mut platform_public_key = None;
            let mut manufacturer_id = None;
            let mut platform_state = None;
            let mut platform_sw_components = None;

            for (k, v) in map {
                let key = match k {
                    Value::Integer(n) => n,
                    _ => continue,
                };

                if key == PROFILE_LABEL.into() {
                    continue;
                }

                if key == PLATFORM_PUBLIC_KEY_LABEL.into() {
                    platform_public_key = Some(get_bytes(v));
                    continue;
                }

                if key == MANUFACTURER_ID_LABEL.into() {
                    let bytes = get_bytes(v);
                    if bytes.len() != 64 {
                        panic!("manufacturer-id must be 64 bytes");
                    }
                    let mut arr = [0u8; 64];
                    arr.copy_from_slice(&bytes);
                    manufacturer_id = Some(arr);
                    continue;
                }

                if key == PLATFORM_STATE_LABEL.into() {
                    let n = get_i64(v);
                    let state = match n.into() {
                        1 => PlatformState::NotConfigured,
                        2 => PlatformState::Secured,
                        3 => PlatformState::Debug,
                        4 => PlatformState::Recovery,
                        _ => panic!("invalid platform-state"),
                    };
                    platform_state = Some(state);
                    continue;
                }

                if key == PLATFORM_SW_COMPONENTS_LABEL.into() {
                    let arr = match v {
                        Value::Array(a) => a,
                        _ => panic!("platform-sw-components must be array"),
                    };

                    let mut comps = Vec::new();

                    for entry in arr {
                        let comp_map = match entry {
                            Value::Map(m) => m,
                            _ => panic!("component entry must be map"),
                        };

                        let mut component_type = None;
                        let mut measurement = None;
                        let mut svn = None;
                        let mut manifest_hash = None;
                        let mut signer_pubkey_hash = None;
                        let mut hash_alg_id = None;

                        for (ck, cv) in comp_map {
                            let ckey = match ck {
                                Value::Integer(n) => n,
                                _ => continue,
                            };

                            match ckey.into() {
                                1 => component_type = Some(get_text(cv)),
                                2 => measurement = Some(get_bytes(cv)),
                                3 => svn = Some(get_text(cv)),
                                4 => manifest_hash = Some(get_bytes(cv)),
                                5 => signer_pubkey_hash = Some(get_bytes(cv)),
                                6 => hash_alg_id = Some(get_text(cv)),
                                _ => {}
                            }
                        }

                        comps.push(RiscvCoveSwComponent {
                            component_type: component_type.expect("missing 1"),
                            measurement: measurement.expect("missing 2"),
                            svn: svn.expect("missing 3"),
                            manifest_hash,
                            signer_pubkey_hash: signer_pubkey_hash.expect("missing 5"),
                            hash_alg_id: hash_alg_id.expect("missing 6"),
                        });
                    }

                    platform_sw_components = Some(comps);
                    continue;
                }
            }

            PlatformClaims {
                platform_public_key: platform_public_key.expect("missing platform-public-key"),
                manufacturer_id: manufacturer_id.expect("missing manufacturer-id"),
                platform_state: platform_state.expect("missing platform-state"),
                platform_sw_components: platform_sw_components
                    .expect("missing platform-sw-components"),
            }
        }
    }
}
