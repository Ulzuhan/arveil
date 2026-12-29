//! Outer envelope per recipient device (PROTOCOL §1–§2, THREAT_MODEL §3).
//!
//! One MLS ciphertext, one HPKE seal per receiving device. The envelope hides
//! MLS headers and cross-recipient equality from the relay; it does not hide
//! size, timing or destination. Sizes are blurred with bucketed padding.
//!
//! ```text
//! info = "arveil/envelope/v1"
//! aad  = canonical CBOR { version, realm_id, mailbox_id, delivery_id }
//! InnerPayload { version, kind, payload, padding }   (canonical CBOR, padded to a bucket)
//! ```
//!
//! Suite: DHKEM(X25519, HKDF-SHA256), HKDF-SHA256, AES-128-GCM (RFC 9180),
//! base mode. The recipient key is the device's `envelope_hpke_public_key`
//! from its credential; it is static, so no forward secrecy is claimed for
//! the outer layer (content confidentiality rests on MLS).

use hpke_rs::{Hpke, HpkePrivateKey, HpkePublicKey, Mode};
use hpke_rs_crypto::types::{AeadAlgorithm, KdfAlgorithm, KemAlgorithm};
use hpke_rs_rust_crypto::HpkeRustCrypto;
use serde::{Deserialize, Serialize};

use crate::signed::canonical;

pub const VERSION: u8 = 1;
const INFO: &[u8] = b"arveil/envelope/v1";

/// Inner payload kinds (PROTOCOL §2, `kind`).
pub const KIND_MLS: u8 = 1;
pub const KIND_DEVICE_LINK: u8 = 2;
pub const KIND_HISTORY: u8 = 3;

/// Padding buckets for the encoded inner payload, in bytes. The largest
/// bucket matches the relay's envelope limit (ARCHITECTURE §5).
pub const BUCKETS: [usize; 6] = [256, 1024, 4096, 16_384, 65_536, 262_144];

#[derive(Debug, thiserror::Error)]
pub enum EnvelopeError {
    #[error("envelope: payload too large for any bucket ({0} bytes)")]
    TooLarge(usize),
    #[error("envelope: encode: {0}")]
    Encode(String),
    #[error("envelope: decode: {0}")]
    Decode(String),
    #[error("envelope: hpke: {0:?}")]
    Hpke(hpke_rs::HpkeError),
    #[error("envelope: unsupported version {0}")]
    UnsupportedVersion(u8),
}

/// Authenticated context: the envelope is bound to one delivery.
#[derive(Clone, Debug, Serialize)]
pub struct EnvelopeContext<'a> {
    pub version: u8,
    #[serde(with = "serde_bytes")]
    pub realm_id: &'a [u8],
    #[serde(with = "serde_bytes")]
    pub mailbox_id: &'a [u8],
    #[serde(with = "serde_bytes")]
    pub delivery_id: &'a [u8],
}

impl<'a> EnvelopeContext<'a> {
    pub fn new(realm_id: &'a [u8], mailbox_id: &'a [u8], delivery_id: &'a [u8]) -> Self {
        Self {
            version: VERSION,
            realm_id,
            mailbox_id,
            delivery_id,
        }
    }

    fn aad(&self) -> Result<Vec<u8>, EnvelopeError> {
        canonical(self).map_err(|e| EnvelopeError::Encode(e.to_string()))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InnerPayload {
    pub version: u8,
    pub kind: u8,
    #[serde(with = "serde_bytes")]
    pub payload: Vec<u8>,
    #[serde(with = "serde_bytes")]
    pub padding: Vec<u8>,
}

/// What travels to the relay: the KEM encapsulation and the ciphertext.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sealed {
    pub enc: Vec<u8>,
    pub ciphertext: Vec<u8>,
}

fn suite() -> Hpke<HpkeRustCrypto> {
    Hpke::new(
        Mode::Base,
        KemAlgorithm::DhKem25519,
        KdfAlgorithm::HkdfSha256,
        AeadAlgorithm::Aes128Gcm,
    )
}

/// Encode `kind`/`payload` padded to the smallest bucket it can fill exactly.
///
/// The CBOR header of the padding grows with its length, so a few gaps have
/// no padding that fills them: 25 bytes, for example, are one too many for a
/// one-byte header and one too few for a two-byte one. Those payloads take
/// the next bucket, or are too large if there is none. The receiver never
/// checks which bucket was used.
pub fn pad(kind: u8, payload: &[u8]) -> Result<Vec<u8>, EnvelopeError> {
    let mut inner = InnerPayload {
        version: VERSION,
        kind,
        payload: payload.to_vec(),
        padding: Vec::new(),
    };
    let base = canonical(&inner)
        .map_err(|e| EnvelopeError::Encode(e.to_string()))?
        .len();
    let (bucket, padding) = BUCKETS
        .iter()
        .filter(|bucket| **bucket >= base)
        // The base already counts the one-byte header of an empty padding.
        .find_map(|bucket| Some((*bucket, padding_of(bucket - base + 1)?)))
        .ok_or(EnvelopeError::TooLarge(base))?;
    inner.padding = vec![0u8; padding];
    let encoded = canonical(&inner).map_err(|e| EnvelopeError::Encode(e.to_string()))?;
    if encoded.len() != bucket {
        return Err(EnvelopeError::Encode("padding missed its bucket".into()));
    }
    Ok(encoded)
}

/// The byte string whose CBOR encoding, header included, takes exactly
/// `encoded` bytes, if there is one.
fn padding_of(encoded: usize) -> Option<usize> {
    [
        (1, 0..=23),
        (2, 24..=255),
        (3, 256..=65_535),
        (5, 65_536..=usize::MAX),
    ]
    .into_iter()
    .find_map(|(header, lengths)| {
        let len = encoded.checked_sub(header)?;
        lengths.contains(&len).then_some(len)
    })
}

/// Seal `payload` for `recipient_public` (32-byte X25519) under `ctx`.
pub fn seal(
    recipient_public: &[u8],
    ctx: &EnvelopeContext<'_>,
    kind: u8,
    payload: &[u8],
) -> Result<Sealed, EnvelopeError> {
    let plaintext = pad(kind, payload)?;
    let pk = HpkePublicKey::new(recipient_public.to_vec());
    let (enc, ct) = suite()
        .seal(&pk, INFO, &ctx.aad()?, &plaintext, None, None, None)
        .map_err(EnvelopeError::Hpke)?;
    Ok(Sealed {
        enc: enc.as_slice().to_vec(),
        ciphertext: ct.as_slice().to_vec(),
    })
}

/// Whether anything can be sealed for a key: a few points are of no use.
pub fn can_seal_for(recipient_public: &[u8]) -> bool {
    let pk = HpkePublicKey::new(recipient_public.to_vec());
    let sender = suite().setup_sender(&pk, INFO, None, None, None);
    sender.is_ok()
}

/// Open a sealed envelope with the recipient's private key under `ctx`.
pub fn open(
    recipient_private: &[u8],
    ctx: &EnvelopeContext<'_>,
    sealed: &Sealed,
) -> Result<InnerPayload, EnvelopeError> {
    let sk = HpkePrivateKey::new(recipient_private.to_vec());
    let plaintext = suite()
        .open(
            &sealed.enc,
            &sk,
            INFO,
            &ctx.aad()?,
            &sealed.ciphertext,
            None,
            None,
            None,
        )
        .map_err(EnvelopeError::Hpke)?;
    let inner: InnerPayload = ciborium::from_reader(plaintext.as_slice())
        .map_err(|e| EnvelopeError::Decode(e.to_string()))?;
    if inner.version != VERSION {
        return Err(EnvelopeError::UnsupportedVersion(inner.version));
    }
    Ok(inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channel::StaticKeypair;

    #[test]
    fn some_points_are_no_key_to_seal_for() {
        let real = StaticKeypair::generate().unwrap().public;
        assert!(can_seal_for(&real));
        // Whatever they are multiplied by, the result is zero.
        let order_eight = "e0eb7a7c3b41b8ae1656e3faf19fc46ada098deb9c32b1fd866205165f49b800";
        let other = "5f9c95bca3508c24b1d0b1559c83ef5b04445cc4581c8e86d8224eddd09f1157";
        let mut points = vec![[0; 32], [0; 32], [255; 32], [255; 32], [255; 32]];
        points[1][0] = 1;
        for (point, last) in points[2..].iter_mut().zip([0xec, 0xed, 0xee]) {
            (point[0], point[31]) = (last, 0x7f);
        }
        let mut points: Vec<_> = points.into_iter().map(Vec::from).collect();
        points.extend([order_eight, other].map(|point| hex::decode(point).unwrap()));
        let ctx = EnvelopeContext::new(b"realm", b"mailbox-1", b"delivery-1");
        for point in points {
            assert!(!can_seal_for(&point), "{}", hex::encode(&point));
            assert!(seal(&point, &ctx, KIND_MLS, b"hello").is_err());
        }
    }

    #[test]
    fn seal_open_roundtrip_and_context_binding() {
        let kp = StaticKeypair::generate().unwrap();
        let ctx = EnvelopeContext::new(b"realm", b"mailbox-1", b"delivery-1");
        let sealed = seal(&kp.public, &ctx, KIND_MLS, b"hello").unwrap();
        let inner = open(&kp.private, &ctx, &sealed).unwrap();
        assert_eq!(inner.kind, KIND_MLS);
        assert_eq!(inner.payload, b"hello");

        // Same plaintext twice: different encapsulation and ciphertext.
        let again = seal(&kp.public, &ctx, KIND_MLS, b"hello").unwrap();
        assert_ne!(again, sealed);

        // Wrong delivery id or mailbox: AAD mismatch.
        let other = EnvelopeContext::new(b"realm", b"mailbox-1", b"delivery-2");
        assert!(open(&kp.private, &other, &sealed).is_err());
        let other = EnvelopeContext::new(b"realm", b"mailbox-2", b"delivery-1");
        assert!(open(&kp.private, &other, &sealed).is_err());

        // Wrong key.
        let stranger = StaticKeypair::generate().unwrap();
        assert!(open(&stranger.private, &ctx, &sealed).is_err());
    }

    #[test]
    fn padding_lands_exactly_on_buckets() {
        for (len, expect) in [
            (0, 256),
            (200, 256),
            (240, 1024),
            (900, 1024),
            (1000, 4096),
            (5000, 16_384),
        ] {
            let encoded = pad(KIND_MLS, &vec![7u8; len]).unwrap();
            assert_eq!(encoded.len(), expect, "payload of {len} bytes");
            let inner: InnerPayload = ciborium::from_reader(encoded.as_slice()).unwrap();
            assert_eq!(inner.payload.len(), len);
        }
        assert!(pad(KIND_MLS, &vec![0u8; 300_000]).is_err());
    }

    /// Every length has an envelope, also the ones whose exact padding does
    /// not exist, and always the smallest bucket that can hold it.
    #[test]
    fn every_length_up_to_the_limit_fills_a_bucket() {
        let around = |limit: usize| limit - 320..=limit;
        let (mut moved, mut refused) = (Vec::new(), Vec::new());
        for len in (0..=17_000)
            .chain(around(65_536))
            .chain(around(196_700))
            .chain(around(262_144))
        {
            let base = canonical(&InnerPayload {
                version: VERSION,
                kind: KIND_MLS,
                payload: vec![7u8; len],
                padding: Vec::new(),
            })
            .unwrap()
            .len();
            let fits = BUCKETS.iter().position(|bucket| *bucket >= base);
            match pad(KIND_MLS, &vec![7u8; len]) {
                Ok(encoded) => {
                    let used = BUCKETS.iter().position(|b| *b == encoded.len());
                    let used = used.unwrap_or_else(|| panic!("{len} bytes fill no bucket"));
                    if Some(used) != fits {
                        assert_eq!(Some(used - 1), fits, "{len} bytes skipped a bucket");
                        moved.push(len);
                    }
                    let inner: InnerPayload = ciborium::from_reader(encoded.as_slice()).unwrap();
                    assert_eq!(inner.payload, vec![7u8; len]);
                }
                Err(EnvelopeError::TooLarge(_)) => refused.push(len),
                Err(other) => panic!("{len} bytes: {other}"),
            }
        }
        // The only lengths that cost a larger envelope, and the only ones
        // without any: four inside the last bucket and those that exceed it.
        assert_eq!(
            moved,
            [197, 731, 964, 3803, 4036, 16_091, 16_324, 65_243, 65_476]
        );
        assert_eq!(refused[..4], [196_567, 196_568, 261_849, 262_082]);
        assert_eq!(
            refused[4..],
            (262_107..=262_144).collect::<Vec<usize>>()[..]
        );
    }

    #[test]
    fn a_payload_without_exact_padding_is_sealed_and_opened() {
        let kp = StaticKeypair::generate().unwrap();
        let ctx = EnvelopeContext::new(b"realm", b"mailbox", b"delivery");
        let payload = vec![9u8; 964];
        let sealed = seal(&kp.public, &ctx, KIND_MLS, &payload).unwrap();
        // AES-GCM adds its 16-byte tag.
        assert_eq!(sealed.ciphertext.len(), 4096 + 16);
        assert_eq!(open(&kp.private, &ctx, &sealed).unwrap().payload, payload);
    }

    #[test]
    fn ciphertext_size_reveals_only_the_bucket() {
        let kp = StaticKeypair::generate().unwrap();
        let ctx = EnvelopeContext::new(b"r", b"m", b"d");
        let a = seal(&kp.public, &ctx, KIND_MLS, b"x").unwrap();
        let b = seal(&kp.public, &ctx, KIND_MLS, &[1u8; 150]).unwrap();
        assert_eq!(a.ciphertext.len(), b.ciphertext.len());
    }
}
