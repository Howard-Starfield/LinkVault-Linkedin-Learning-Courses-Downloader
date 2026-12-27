//! Opt-in on the disposable Windows upgrade runner. Never requires a release key.
use base64::{engine::general_purpose::STANDARD, Engine};
use minisign_verify::{PublicKey, Signature};

fn decode(text: &str) -> String {
    String::from_utf8(STANDARD.decode(text.trim()).unwrap()).unwrap()
}

#[test]
#[ignore = "requires an installer built with the runner's throwaway signing key"]
fn verify_smoke_installer() {
    let file = std::env::var("LINKVAULT_SMOKE_INSTALLER").unwrap();
    let public = std::env::var("LINKVAULT_SMOKE_PUBLIC_KEY").unwrap();
    let key = PublicKey::decode(&decode(&public)).unwrap();
    let signature = std::fs::read_to_string(format!("{file}.sig")).unwrap();
    let signature = Signature::decode(&decode(&signature)).unwrap();
    let bytes = std::fs::read(file).unwrap();
    key.verify(&bytes, &signature, true).unwrap();
}
