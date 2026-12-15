//! A voice-sharing key has independent 32-byte seeds for each signature.
//! Bind both public keys into both transcripts to prevent key substitution.
use ed25519_dalek::SigningKey as EdKey;
use ml_dsa::{Keypair, MlDsa65, Seed, Signer, SigningKey};

/// Returns (Ed25519 || ML-DSA-65) public keys and signatures, in that order.
pub fn sign_voice_request(seed: Vec<u8>, request: Vec<u8>) -> Result<(Vec<u8>, Vec<u8>), String> {
    if seed.len() != 64 {
        return Err("Invalid voice identity".into());
    }
    let ed = EdKey::from_bytes(seed[..32].try_into().unwrap());
    let ml = SigningKey::<MlDsa65>::from_seed(&Seed::try_from(&seed[32..]).unwrap());
    let mut public = ed.verifying_key().to_bytes().to_vec();
    public.extend_from_slice(&ml.verifying_key().encode());
    let message = [
        b"cardinal.place/voice/auth/v1\0".as_slice(),
        &public,
        &request,
    ]
    .concat();
    let mut signatures = ed.sign(&message).to_bytes().to_vec();
    signatures.extend_from_slice(&ml.sign(&message).encode());
    Ok((public, signatures))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    #[test]
    fn matches_worker_vector() {
        let seed = [[1; 32], [2; 32]].concat();
        let request = [b"/api/voices/actions\n".as_slice(), &[0; 24]].concat();
        let (keys, signatures) = sign_voice_request(seed, request).unwrap();
        let digest = Sha256::digest([keys, signatures].concat());
        assert_eq!(
            digest
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>(),
            "b4e8b3dcf719ae8b8943a61d26e2d012a94e88a5cf38b3fcec883178cb094b58"
        );
    }
}
