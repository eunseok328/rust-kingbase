//! RSA proof for KingbaseES certificate authentication, independent of TLS.

use crate::config::Config;
use kingbase_protocol::message::{backend::AuthenticationKingbaseCertificateBody, frontend};
use openssl::hash::MessageDigest;
use openssl::pkcs12::Pkcs12;
use openssl::pkey::{Id, PKey, Private};
use openssl::rsa::Padding;
use openssl::sign::Signer;
use openssl::x509::X509;
use std::error::Error;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

type AuthError = Box<dyn Error + Send + Sync>;
const MAX_CREDENTIAL_SIZE: usize = 2 * 1024 * 1024;

fn invalid(message: &'static str) -> AuthError {
    io::Error::new(io::ErrorKind::InvalidInput, message).into()
}

fn read_credential(path: &Path) -> Result<Vec<u8>, AuthError> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take((MAX_CREDENTIAL_SIZE + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_CREDENTIAL_SIZE {
        return Err(invalid("Kingbase credential file exceeds 2 MiB"));
    }
    Ok(bytes)
}

fn pem_payload(bytes: &[u8]) -> Option<&[u8]> {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let mut offset = 0;
    for line in bytes.split_inclusive(|&byte| byte == b'\n') {
        let text = line.trim_ascii_start();
        if text.starts_with(b"-----BEGIN ") {
            return Some(&bytes[offset + line.len() - text.len()..]);
        }
        offset += line.len();
    }
    None
}

fn load_key(
    bytes: &[u8],
    password: Option<&[u8]>,
) -> Result<(PKey<Private>, Option<X509>), AuthError> {
    if let Some(pem) = pem_payload(bytes) {
        let key = match password {
            Some(password) => PKey::private_key_from_pem_passphrase(pem, password)?,
            // An encrypted key must never prompt on stdin.
            None => PKey::private_key_from_pem_callback(pem, |_| Ok(0))?,
        };
        return Ok((key, None));
    }

    let der_key = match password {
        Some(password) => PKey::private_key_from_pkcs8_passphrase(bytes, password),
        None => PKey::private_key_from_der(bytes),
    };
    let der_error = match der_key {
        Ok(key) => return Ok((key, None)),
        Err(error) => error,
    };
    let bundle = Pkcs12::from_der(bytes).map_err(|_| der_error)?;
    let password = std::str::from_utf8(password.unwrap_or_default())?;
    let bundle = bundle.parse2(password)?;
    let key = bundle
        .pkey
        .ok_or_else(|| invalid("PKCS#12 bundle has no private key"))?;
    Ok((key, bundle.cert))
}

fn load(config: &Config) -> Result<(X509, PKey<Private>), AuthError> {
    let path = config
        .get_kingbase_client_key()
        .ok_or_else(|| invalid("kingbase_client_key is required for kcert authentication"))?;
    let bytes = read_credential(path)?;
    let password = config.get_kingbase_client_key_password();
    // OpenSSL's PEM/PKCS#8/PKCS#12 helpers panic on embedded NULs.
    if password.is_some_and(|password| password.contains(&0)) {
        return Err(invalid(
            "Kingbase private key password must not contain NUL bytes",
        ));
    }
    let (key, bundled_cert) = load_key(&bytes, password)?;

    if key.id() != Id::RSA {
        return Err(invalid(
            "Kingbase kcert currently requires an RSA private key",
        ));
    }
    let cert = match config.get_kingbase_client_cert() {
        Some(path) => {
            let bytes = read_credential(path)?;
            if let Some(pem) = pem_payload(&bytes) {
                X509::from_pem(pem)?
            } else {
                X509::from_der(&bytes)?
            }
        }
        None => bundled_cert.ok_or_else(|| {
            invalid("kingbase_client_cert is required unless a PKCS#12 bundle supplies it")
        })?,
    };
    if !cert.public_key()?.public_eq(&key) {
        return Err(invalid(
            "Kingbase client certificate and private key do not match",
        ));
    }
    Ok((cert, key))
}

pub(crate) async fn response(
    config: &Config,
    challenge: AuthenticationKingbaseCertificateBody,
) -> Result<bytes::Bytes, AuthError> {
    if challenge.algorithm() != b'1' {
        return Err(invalid(
            "unsupported Kingbase certificate algorithm; only RSA is enabled",
        ));
    }
    if challenge.challenge().len() > 1024 {
        return Err(invalid("Kingbase certificate challenge exceeds 1024 bytes"));
    }
    let config = config.clone();
    run_blocking(move || build_response(&config, challenge.challenge())).await
}

async fn run_blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, AuthError> + Send + 'static,
) -> Result<T, AuthError> {
    if let Ok(runtime) = tokio::runtime::Handle::try_current() {
        return runtime.spawn_blocking(work).await?;
    }
    // Raw connections may run on executors other than Tokio.
    let (sender, receiver) = futures_channel::oneshot::channel();
    std::thread::Builder::new()
        .name("kingbase-kcert".into())
        .spawn(move || {
            let _ = sender.send(work());
        })?;
    receiver.await?
}

fn build_response(config: &Config, challenge: &[u8]) -> Result<bytes::Bytes, AuthError> {
    let (cert, key) = load(config)?;
    // KingbaseES RSA certificate proofs use SHA1WithRSA (PKCS#1 v1.5).
    let mut signer = Signer::new(MessageDigest::sha1(), &key)?;
    signer.set_rsa_padding(Padding::PKCS1)?;
    signer.update(challenge)?;
    let signature = signer.sign_to_vec()?;
    let certificate = cert.to_der()?;
    let mut nonce = [0; 4];
    openssl::rand::rand_bytes(&mut nonce)?;
    // The wire field is four bytes; use non-NUL ASCII as the vendor client does.
    for byte in &mut nonce {
        *byte = 1 + *byte % 127;
    }
    let mut bytes = bytes::BytesMut::new();
    frontend::kingbase_certificate_response(&nonce, &signature, &certificate, &mut bytes)?;
    Ok(bytes.freeze())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(all(target_os = "linux", feature = "runtime")))]
    #[tokio::test(flavor = "current_thread")]
    async fn blocked_certificate_work_does_not_stall_the_async_runtime() {
        use std::sync::mpsc;
        use std::time::Duration;

        let (started, start) = futures_channel::oneshot::channel();
        let (resume, wait) = mpsc::channel();
        let work = run_blocking(move || {
            started.send(()).unwrap();
            wait.recv_timeout(Duration::from_secs(2))?;
            Ok(())
        });
        let unrelated = async {
            start.await.unwrap();
            tokio::time::sleep(Duration::from_millis(20)).await;
            resume.send(()).unwrap();
        };
        let (result, ()) = tokio::join!(work, unrelated);
        result.unwrap();
    }

    #[test]
    fn certificate_work_also_completes_without_a_tokio_runtime() {
        let caller = std::thread::current().id();
        let worker =
            futures_executor::block_on(run_blocking(|| Ok(std::thread::current().id()))).unwrap();
        assert_ne!(worker, caller);
    }
}
