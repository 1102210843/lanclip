use chacha20poly1305::{
    aead::{Aead, Payload},
    ChaCha20Poly1305, KeyInit, Nonce,
};
use hkdf::Hkdf;
use rand::{rngs::OsRng, RngCore};
use sha2::{Digest, Sha256};
use snow::{params::NoiseParams, Builder, HandshakeState};
use spake2::{Ed25519Group, Identity, Password, Spake2};
use thiserror::Error;
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::model::DeviceId;

const PAIR_CONTEXT: &[u8] = b"lanclip-pairing-v1";
const PAIR_PSK_INFO: &[u8] = b"lanclip-pair-psk-v1";
const SESSION_PROLOGUE: &[u8] = b"lanclip-session-v1";
const NOISE_PARAMS: &str = "Noise_XXpsk3_25519_ChaChaPoly_BLAKE2s";

#[derive(Debug, Error)]
pub enum CryptoError {
    #[error("invalid pairing message")]
    InvalidPairing,
    #[error("pairing authentication failed")]
    PairingAuth,
    #[error("invalid key material")]
    InvalidKey,
    #[error("noise error: {0}")]
    Noise(#[from] snow::Error),
    #[error("invalid noise parameters")]
    NoiseParams,
    #[error("authenticated transport failed")]
    Transport,
}

/// Long-lived X25519 identity. The secret never leaves the keychain-backed store.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct DeviceIdentity {
    secret: [u8; 32],
    #[zeroize(skip)]
    public: [u8; 32],
}

impl std::fmt::Debug for DeviceIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceIdentity")
            .field("id", &self.id())
            .finish()
    }
}

impl DeviceIdentity {
    pub fn generate() -> Self {
        Self::from_secret(StaticSecret::random_from_rng(OsRng).to_bytes())
    }
    pub fn from_secret(secret: [u8; 32]) -> Self {
        let private = StaticSecret::from(secret);
        let public = PublicKey::from(&private).to_bytes();
        Self { secret, public }
    }
    pub fn secret_bytes(&self) -> &[u8; 32] {
        &self.secret
    }
    pub fn public_bytes(&self) -> &[u8; 32] {
        &self.public
    }
    pub fn public_hex(&self) -> String {
        hex::encode(self.public)
    }
    pub fn id(&self) -> DeviceId {
        DeviceId::derive(&self.public)
    }
    pub fn fingerprint(&self) -> String {
        fingerprint(&self.public)
    }
}

pub fn fingerprint(public_key: &[u8; 32]) -> String {
    let digest = Sha256::digest(public_key);
    let hex = hex::encode(&digest[..4]);
    format!("{} {}", &hex[..4], &hex[4..])
}

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    OsRng.fill_bytes(&mut bytes);
    bytes
}

/// A SPAKE2 exchange plus the long-term public key and per-pair nonce.
pub struct PairStart {
    state: Spake2<Ed25519Group>,
    pub spake_message: Vec<u8>,
    pub public_key: [u8; 32],
    pub nonce: [u8; 32],
}

pub fn start_pairing(code: &str, public_key: [u8; 32]) -> Result<PairStart, CryptoError> {
    if code.is_empty() {
        return Err(CryptoError::InvalidPairing);
    }
    let (state, spake_message) = Spake2::<Ed25519Group>::start_symmetric(
        &Password::new(code.as_bytes()),
        &Identity::new(PAIR_CONTEXT),
    );
    Ok(PairStart {
        state,
        spake_message,
        public_key,
        nonce: random_bytes(),
    })
}

pub struct PairTranscript {
    pub initiator_public: [u8; 32],
    pub responder_public: [u8; 32],
    pub initiator_nonce: [u8; 32],
    pub responder_nonce: [u8; 32],
    pub initiator_spake: Vec<u8>,
    pub responder_spake: Vec<u8>,
}

impl PairTranscript {
    fn ordered(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(PAIR_CONTEXT);
        out.extend_from_slice(&self.initiator_public);
        out.extend_from_slice(&self.responder_public);
        out.extend_from_slice(&self.initiator_nonce);
        out.extend_from_slice(&self.responder_nonce);
        put_blob(&mut out, &self.initiator_spake);
        put_blob(&mut out, &self.responder_spake);
        out
    }
    pub fn hash(&self) -> [u8; 32] {
        Sha256::digest(self.ordered()).into()
    }
}

fn put_blob(out: &mut Vec<u8>, blob: &[u8]) {
    out.extend_from_slice(&(blob.len() as u32).to_be_bytes());
    out.extend_from_slice(blob);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PairRole {
    Initiator,
    Responder,
}

/// Directional AEAD state used for the short pairing conversation.
pub struct PairChannel {
    initiator_to_responder: PairCipher,
    responder_to_initiator: PairCipher,
    pub psk: [u8; 32],
    transcript_hash: [u8; 32],
}

struct PairCipher {
    cipher: ChaCha20Poly1305,
    counter: u64,
}

impl PairCipher {
    fn new(key: [u8; 32]) -> Self {
        Self {
            cipher: ChaCha20Poly1305::new((&key).into()),
            counter: 0,
        }
    }
    fn seal(&mut self, plaintext: &[u8], aad: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let nonce = nonce_for(self.counter);
        self.counter = self
            .counter
            .checked_add(1)
            .ok_or(CryptoError::InvalidPairing)?;
        self.cipher
            .encrypt(
                &nonce,
                Payload {
                    msg: plaintext,
                    aad,
                },
            )
            .map_err(|_| CryptoError::InvalidPairing)
    }
    fn open(&mut self, ciphertext: &[u8], aad: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let nonce = nonce_for(self.counter);
        self.counter = self
            .counter
            .checked_add(1)
            .ok_or(CryptoError::InvalidPairing)?;
        self.cipher
            .decrypt(
                &nonce,
                Payload {
                    msg: ciphertext,
                    aad,
                },
            )
            .map_err(|_| CryptoError::PairingAuth)
    }
}

fn nonce_for(counter: u64) -> Nonce {
    let mut nonce = [0u8; 12];
    nonce[4..].copy_from_slice(&counter.to_be_bytes());
    *Nonce::from_slice(&nonce)
}

pub fn finish_pairing(
    start: PairStart,
    peer_spake: &[u8],
    initiator: bool,
    transcript_without_spake: PairTranscript,
) -> Result<(PairChannel, PairTranscript), CryptoError> {
    let shared = start
        .state
        .finish(peer_spake)
        .map_err(|_| CryptoError::InvalidPairing)?;
    let mut transcript = transcript_without_spake;
    if initiator {
        transcript.initiator_public = start.public_key;
        transcript.initiator_nonce = start.nonce;
        transcript.initiator_spake = start.spake_message;
    } else {
        transcript.responder_public = start.public_key;
        transcript.responder_nonce = start.nonce;
        transcript.responder_spake = start.spake_message;
    }
    let hash = transcript.hash();
    let hk = Hkdf::<Sha256>::new(Some(&hash), &shared);
    let mut i2r = [0u8; 32];
    let mut r2i = [0u8; 32];
    let mut psk = [0u8; 32];
    hk.expand(b"lanclip-pair-i2r-v1", &mut i2r)
        .map_err(|_| CryptoError::InvalidKey)?;
    hk.expand(b"lanclip-pair-r2i-v1", &mut r2i)
        .map_err(|_| CryptoError::InvalidKey)?;
    hk.expand(PAIR_PSK_INFO, &mut psk)
        .map_err(|_| CryptoError::InvalidKey)?;
    let channel = PairChannel {
        initiator_to_responder: PairCipher::new(i2r),
        responder_to_initiator: PairCipher::new(r2i),
        psk,
        transcript_hash: hash,
    };
    Ok((channel, transcript))
}

impl PairChannel {
    pub fn seal(&mut self, role: PairRole, plaintext: &[u8]) -> Result<Vec<u8>, CryptoError> {
        match role {
            PairRole::Initiator => self
                .initiator_to_responder
                .seal(plaintext, &self.transcript_hash),
            PairRole::Responder => self
                .responder_to_initiator
                .seal(plaintext, &self.transcript_hash),
        }
    }
    pub fn open(&mut self, sender: PairRole, ciphertext: &[u8]) -> Result<Vec<u8>, CryptoError> {
        match sender {
            PairRole::Initiator => self
                .initiator_to_responder
                .open(ciphertext, &self.transcript_hash),
            PairRole::Responder => self
                .responder_to_initiator
                .open(ciphertext, &self.transcript_hash),
        }
    }
}

pub fn pairing_params() -> NoiseParams {
    NOISE_PARAMS
        .parse()
        .expect("compiled-in Noise parameters are valid")
}

pub fn build_noise_initiator(
    local_private: &[u8; 32],
    remote_public: &[u8; 32],
    psk: &[u8; 32],
) -> Result<HandshakeState, CryptoError> {
    let params = NOISE_PARAMS
        .parse::<NoiseParams>()
        .map_err(|_| CryptoError::NoiseParams)?;
    Builder::new(params)
        .local_private_key(local_private)
        .remote_public_key(remote_public)
        .psk(3, psk)
        .build_initiator()
        .map_err(CryptoError::Noise)
}

pub fn build_noise_responder(
    local_private: &[u8; 32],
    remote_public: &[u8; 32],
    psk: &[u8; 32],
) -> Result<HandshakeState, CryptoError> {
    let params = NOISE_PARAMS
        .parse::<NoiseParams>()
        .map_err(|_| CryptoError::NoiseParams)?;
    Builder::new(params)
        .local_private_key(local_private)
        .remote_public_key(remote_public)
        .psk(3, psk)
        .build_responder()
        .map_err(CryptoError::Noise)
}

pub fn handshake_prologue() -> &'static [u8] {
    SESSION_PROLOGUE
}

pub fn sha256_hex(value: &[u8]) -> String {
    hex::encode(Sha256::digest(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(initiator: DeviceIdentity, responder: DeviceIdentity) -> (PairChannel, PairChannel) {
        let a = start_pairing("ABCD-EFGH", *initiator.public_bytes()).unwrap();
        let b = start_pairing("ABCD-EFGH", *responder.public_bytes()).unwrap();
        let a_msg = a.spake_message.clone();
        let b_msg = b.spake_message.clone();
        let for_a = PairTranscript {
            initiator_public: [0; 32],
            responder_public: *responder.public_bytes(),
            initiator_nonce: [0; 32],
            responder_nonce: b.nonce,
            initiator_spake: vec![],
            responder_spake: b_msg.clone(),
        };
        let for_b = PairTranscript {
            initiator_public: *initiator.public_bytes(),
            responder_public: [0; 32],
            initiator_nonce: a.nonce,
            responder_nonce: [0; 32],
            initiator_spake: a_msg.clone(),
            responder_spake: vec![],
        };
        let (ca, ta) = finish_pairing(a, &b_msg, true, for_a).unwrap();
        let (cb, tb) = finish_pairing(b, &a_msg, false, for_b).unwrap();
        assert_eq!(ta.hash(), tb.hash());
        assert_eq!(ca.psk, cb.psk);
        (ca, cb)
    }

    #[test]
    fn pairing_authenticates_and_derives_the_same_psk() {
        let a = DeviceIdentity::generate();
        let b = DeviceIdentity::generate();
        let (mut ca, mut cb) = pair(a, b);
        let encrypted = ca.seal(PairRole::Initiator, b"hello").unwrap();
        assert_eq!(cb.open(PairRole::Initiator, &encrypted).unwrap(), b"hello");
        let encrypted = cb.seal(PairRole::Responder, b"confirmed").unwrap();
        assert_eq!(
            ca.open(PairRole::Responder, &encrypted).unwrap(),
            b"confirmed"
        );
        let mut tampered = encrypted.clone();
        tampered[0] ^= 1;
        assert!(ca.open(PairRole::Responder, &tampered).is_err());
    }

    #[test]
    fn noise_session_pins_and_exchanges_a_message() {
        let a = DeviceIdentity::generate();
        let b = DeviceIdentity::generate();
        let psk = random_bytes::<32>();
        let mut ai = build_noise_initiator(a.secret_bytes(), b.public_bytes(), &psk).unwrap();
        let mut br = build_noise_responder(b.secret_bytes(), a.public_bytes(), &psk).unwrap();
        let mut buf = [0u8; 1024];
        let m1 = ai.write_message(&[], &mut buf).unwrap();
        let m1 = buf[..m1].to_vec();
        br.read_message(&m1, &mut buf).unwrap();
        let m2 = br.write_message(&[], &mut buf).unwrap();
        let m2 = buf[..m2].to_vec();
        ai.read_message(&m2, &mut buf).unwrap();
        let m3 = ai.write_message(&[], &mut buf).unwrap();
        let m3 = buf[..m3].to_vec();
        br.read_message(&m3, &mut buf).unwrap();
        assert_eq!(br.get_remote_static(), Some(a.public_bytes().as_slice()));
        assert_eq!(ai.get_remote_static(), Some(b.public_bytes().as_slice()));
        let mut at = ai.into_transport_mode().unwrap();
        let mut bt = br.into_transport_mode().unwrap();
        let n = at.write_message(b"secret", &mut buf).unwrap();
        let ciphertext = buf[..n].to_vec();
        let n2 = bt.read_message(&ciphertext, &mut buf).unwrap();
        assert_eq!(&buf[..n2], b"secret");
    }
}
