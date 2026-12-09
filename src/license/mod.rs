use anyhow::{anyhow, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use chrono::{DateTime, Utc};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use pkcs8::{DecodePrivateKey, DecodePublicKey};
use rand::{rngs::OsRng, RngCore};
use serde::{Deserialize, Serialize};

const TOKEN_PREFIX: &str = "ATLAS1";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LicenseClaims {
    pub iss: String,
    pub aud: String,
    pub license_id: String,
    pub tier: String,
    pub licensed_to: String,
    pub email: String,
    pub company: Option<String>,
    pub issued_at: String,
    pub expires_at: Option<String>,
    pub not_before: Option<String>,
    pub features: Vec<String>,
}

/// A new random signing key, drawn from the operating system (used by the license generator).
pub fn generate_signing_key() -> SigningKey {
    let mut seed = [0u8; 32];
    OsRng.fill_bytes(&mut seed);
    SigningKey::from_bytes(&seed)
}

pub fn public_key_configured() -> bool {
    option_env!("ATLAS_LICENSE_PUBLIC_KEY_PEM").is_some()
}

pub fn verify_license_token(token: &str) -> Result<LicenseClaims> {
    let public_key_pem = option_env!("ATLAS_LICENSE_PUBLIC_KEY_PEM")
        .ok_or_else(|| anyhow!("No hay clave publica de licencias configurada en este build."))?;
    verify_license_token_with_key(token, public_key_pem)
}

pub fn verify_license_token_with_key(token: &str, public_key_pem: &str) -> Result<LicenseClaims> {
    let public_key = VerifyingKey::from_public_key_pem(public_key_pem)
        .context("La clave publica de licencias no tiene un formato valido.")?;

    let mut parts = token.trim().split('.');
    let prefix = parts.next().unwrap_or_default();
    let payload_segment = parts.next().unwrap_or_default();
    let signature_segment = parts.next().unwrap_or_default();

    if parts.next().is_some()
        || prefix != TOKEN_PREFIX
        || payload_segment.is_empty()
        || signature_segment.is_empty()
    {
        anyhow::bail!("El token de licencia no tiene el formato esperado.");
    }

    let payload_bytes = URL_SAFE_NO_PAD
        .decode(payload_segment)
        .context("No se pudo decodificar la carga del token de licencia.")?;
    let signature_bytes = URL_SAFE_NO_PAD
        .decode(signature_segment)
        .context("No se pudo decodificar la firma del token de licencia.")?;

    let signature = Signature::try_from(signature_bytes.as_slice())
        .context("La firma del token de licencia no es valida.")?;
    public_key
        .verify(&payload_bytes, &signature)
        .context("La firma del token de licencia no es valida.")?;

    let claims: LicenseClaims = serde_json::from_slice(&payload_bytes)
        .context("La carga del token de licencia no es un JSON valido.")?;
    validate_claims(&claims)?;
    Ok(claims)
}

pub fn sign_license_token(claims: &LicenseClaims, private_key_pem: &str) -> Result<String> {
    validate_claims(claims)?;
    let signing_key = SigningKey::from_pkcs8_pem(private_key_pem)
        .context("La clave privada PKCS8 PEM no tiene un formato valido.")?;
    let payload_bytes = serde_json::to_vec(claims)?;
    let signature = signing_key.sign(&payload_bytes);
    let payload_b64 = URL_SAFE_NO_PAD.encode(&payload_bytes);
    let sig_b64 = URL_SAFE_NO_PAD.encode(signature.to_bytes());
    Ok(format!("{TOKEN_PREFIX}.{payload_b64}.{sig_b64}"))
}

fn validate_claims(claims: &LicenseClaims) -> Result<()> {
    let iss = claims.iss.trim();
    if iss != "Atlas Courses" && iss != "OrganiCursos" {
        anyhow::bail!("El emisor del token de licencia no coincide.");
    }

    let aud = claims.aud.trim();
    if aud != "atlas-courses-desktop" && aud != "organicursos-desktop" {
        anyhow::bail!("La audiencia del token de licencia no coincide con OrganiCursos.");
    }

    if claims.license_id.trim().is_empty()
        || claims.licensed_to.trim().is_empty()
        || claims.email.trim().is_empty()
    {
        anyhow::bail!("El token de licencia no incluye los datos minimos requeridos.");
    }

    parse_timestamp(&claims.issued_at, "issuedAt")?;
    if let Some(expires_at) = &claims.expires_at {
        parse_timestamp(expires_at, "expiresAt")?;
    }
    if let Some(not_before) = &claims.not_before {
        parse_timestamp(not_before, "notBefore")?;
    }

    Ok(())
}

pub fn token_last4(token: &str) -> Option<String> {
    let compact = token.trim();
    if compact.is_empty() {
        return None;
    }
    let chars = compact.chars().rev().take(4).collect::<Vec<_>>();
    Some(chars.into_iter().rev().collect())
}

pub fn parse_timestamp(value: &str, field_name: &str) -> Result<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .with_context(|| format!("El campo {field_name} no tiene una fecha RFC3339 valida."))
        .map(|value| value.with_timezone(&Utc))
}

#[cfg(test)]
mod tests {
    use super::{
        generate_signing_key, sign_license_token, verify_license_token_with_key, LicenseClaims,
    };
    use chrono::Utc;
    use ed25519_dalek::SigningKey;
    use pkcs8::{EncodePrivateKey, EncodePublicKey, LineEnding};

    #[test]
    fn signs_verifies_and_rejects_tampered_license_tokens() {
        let sk = generate_signing_key();
        let priv_pem = sk.to_pkcs8_pem(LineEnding::LF).unwrap();
        let pub_pem = sk.verifying_key().to_public_key_pem(LineEnding::LF).unwrap();

        let claims = LicenseClaims {
            iss: "OrganiCursos".to_string(),
            aud: "organicursos-desktop".to_string(),
            license_id: "OC-TEST-001".to_string(),
            tier: "professional".to_string(),
            licensed_to: "Francisco".to_string(),
            email: "test@example.com".to_string(),
            company: None,
            issued_at: Utc::now().to_rfc3339(),
            expires_at: None,
            not_before: None,
            features: vec![],
        };

        let token = sign_license_token(&claims, &priv_pem).unwrap();
        let verified = verify_license_token_with_key(&token, &pub_pem).unwrap();
        assert_eq!(verified.license_id, "OC-TEST-001");

        let tampered = format!("{token}X");
        assert!(verify_license_token_with_key(&tampered, &pub_pem).is_err());
    }

    fn known_claims() -> LicenseClaims {
        LicenseClaims {
            iss: "OrganiCursos".to_string(),
            aud: "organicursos-desktop".to_string(),
            license_id: "OC-VECTOR-001".to_string(),
            tier: "professional".to_string(),
            licensed_to: "Vector de prueba".to_string(),
            email: "vector@example.com".to_string(),
            company: None,
            issued_at: "2026-01-02T03:04:05+00:00".to_string(),
            expires_at: None,
            not_before: None,
            features: vec![],
        }
    }

    // A license signed with ed25519-dalek 2.x, from a throwaway example key whose seed is the
    // bytes 0..32. Ed25519 signatures are deterministic, so any later version of the library
    // must verify it and reproduce it byte for byte; that keeps already-issued licenses valid.
    const VECTOR_PUBLIC_PEM: &str = "-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEAA6EHv/POEL4dcN0Y50vAmWfk1jCbpQ1fHdyGZBJVMbg=\n-----END PUBLIC KEY-----\n";
    const VECTOR_PAYLOAD: &str = "eyJpc3MiOiJPcmdhbmlDdXJzb3MiLCJhdWQiOiJvcmdhbmljdXJzb3MtZGVza3RvcCIsImxpY2Vuc2VJZCI6Ik9DLVZFQ1RPUi0wMDEiLCJ0aWVyIjoicHJvZmVzc2lvbmFsIiwibGljZW5zZWRUbyI6IlZlY3RvciBkZSBwcnVlYmEiLCJlbWFpbCI6InZlY3RvckBleGFtcGxlLmNvbSIsImNvbXBhbnkiOm51bGwsImlzc3VlZEF0IjoiMjAyNi0wMS0wMlQwMzowNDowNSswMDowMCIsImV4cGlyZXNBdCI6bnVsbCwibm90QmVmb3JlIjpudWxsLCJmZWF0dXJlcyI6W119";
    const VECTOR_SIGNATURE: &str = "2H2gp5ZHgPqmtefWl3WY9vhA2xOsxWJrfPl7IOAdCaS3dEsKLT2BiGGKHxl7HHHyZbC7sC-Q3MMhiDfmwTajCw";

    #[test]
    fn licenses_issued_with_earlier_library_versions_still_verify() {
        let seed: Vec<u8> = (0u8..32).collect();
        let key = SigningKey::from_bytes(seed.as_slice().try_into().unwrap());
        let private_pem = key.to_pkcs8_pem(LineEnding::LF).unwrap();
        let issued = format!("ATLAS1.{VECTOR_PAYLOAD}.{VECTOR_SIGNATURE}");

        let verified = verify_license_token_with_key(&issued, VECTOR_PUBLIC_PEM).unwrap();
        assert_eq!(verified.license_id, "OC-VECTOR-001");
        assert_eq!(sign_license_token(&known_claims(), &private_pem).unwrap(), issued);
        assert_eq!(
            key.verifying_key().to_public_key_pem(LineEnding::LF).unwrap(),
            VECTOR_PUBLIC_PEM
        );
    }
}
