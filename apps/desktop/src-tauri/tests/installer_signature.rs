//! Verify downloaded draft artifacts or an isolated rehearsal using only a public key.
use base64::{engine::general_purpose::STANDARD, Engine};
use minisign_verify::{PublicKey, Signature};

fn decode(text: &str) -> String {
    String::from_utf8(STANDARD.decode(text.trim()).unwrap()).unwrap()
}

#[test]
#[ignore = "requires a signed artifact and its detached signature"]
fn verify_smoke_installer() {
    let file = std::env::var("LINKVAULT_SMOKE_INSTALLER").unwrap();
    let public = match std::env::var("LINKVAULT_SMOKE_PUBLIC_KEY") {
        Ok(key) => key,
        Err(std::env::VarError::NotPresent) => {
            let config: serde_json::Value =
                serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
            config["plugins"]["updater"]["pubkey"]
                .as_str()
                .unwrap()
                .to_owned()
        }
        Err(error) => panic!("invalid rehearsal key: {error}"),
    };
    let key = PublicKey::decode(&decode(&public)).unwrap();
    let signature = std::fs::read_to_string(format!("{file}.sig")).unwrap();
    let signature = Signature::decode(&decode(&signature)).unwrap();
    let mut bytes = std::fs::read(file).unwrap();
    key.verify(&bytes, &signature, true).unwrap();
    bytes.push(0);
    assert!(key.verify(&bytes, &signature, true).is_err());
}
