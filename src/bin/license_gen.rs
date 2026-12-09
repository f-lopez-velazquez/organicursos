use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use chrono::Utc;
use ed25519_dalek::SigningKey;
use pkcs8::{EncodePrivateKey, EncodePublicKey, LineEnding};
use rand::rngs::OsRng;

use organicursos::license::{sign_license_token, LicenseClaims};

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args.iter().any(|a| a == "--help" || a == "-h") {
        println!("Generador de claves y tokens offline ATLAS1 en Rust puro");
        println!("  organicursos-license-gen keygen <dir_salida>");
        println!("  organicursos-license-gen sign --key <priv.pem> --to <Nombre> --email <correo> [--tier professional] [--expires <RFC3339>]");
        return Ok(());
    }

    match args[0].as_str() {
        "keygen" => {
            let out_dir = args
                .get(1)
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."));
            fs::create_dir_all(&out_dir)?;
            let signing_key = SigningKey::generate(&mut OsRng);
            let verifying_key = signing_key.verifying_key();

            let priv_pem = signing_key.to_pkcs8_pem(LineEnding::LF)?;
            let pub_pem = verifying_key.to_public_key_pem(LineEnding::LF)?;

            let priv_path = out_dir.join("license-private.pem");
            let pub_path = out_dir.join("license-public.pem");
            fs::write(&priv_path, priv_pem.as_bytes())?;
            fs::write(&pub_path, pub_pem.as_bytes())?;
            println!("Clave privada: {}", priv_path.display());
            println!("Clave publica: {}", pub_path.display());
            Ok(())
        }
        "sign" => {
            let mut key_path: Option<PathBuf> = None;
            let mut licensed_to = String::new();
            let mut email = String::new();
            let mut tier = "professional".to_string();
            let mut company = None;
            let mut expires_at = None;

            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--key" => {
                        i += 1;
                        key_path = args.get(i).map(PathBuf::from);
                    }
                    "--to" => {
                        i += 1;
                        licensed_to = args.get(i).cloned().unwrap_or_default();
                    }
                    "--email" => {
                        i += 1;
                        email = args.get(i).cloned().unwrap_or_default();
                    }
                    "--tier" => {
                        i += 1;
                        tier = args.get(i).cloned().unwrap_or_else(|| "professional".to_string());
                    }
                    "--company" => {
                        i += 1;
                        company = args.get(i).cloned();
                    }
                    "--expires" => {
                        i += 1;
                        expires_at = args.get(i).cloned();
                    }
                    _ => {}
                }
                i += 1;
            }

            let key_path = key_path.context("falta --key <ruta_clave_privada.pem>")?;
            let private_pem = fs::read_to_string(&key_path)?;
            let claims = LicenseClaims {
                iss: "OrganiCursos".to_string(),
                aud: "organicursos-desktop".to_string(),
                license_id: format!("OC-{}", uuid::Uuid::new_v4()),
                tier,
                licensed_to,
                email,
                company,
                issued_at: Utc::now().to_rfc3339(),
                expires_at,
                not_before: None,
                features: Vec::new(),
            };
            let token = sign_license_token(&claims, &private_pem)?;
            println!("{token}");
            Ok(())
        }
        other => anyhow::bail!("Subcomando desconocido: {other}"),
    }
}
