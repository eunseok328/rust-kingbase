#![cfg(all(feature = "runtime", not(target_arch = "wasm32")))]

use std::io::Read;
use tokio_kingbase::{Config, NoTls};

#[allow(dead_code)]
#[path = "support/mac_auth.rs"]
mod support;

fn config(port: u16) -> Config {
    let mut config = Config::new();
    config
        .host("127.0.0.1")
        .port(port)
        .user("test")
        .ssl_mode(tokio_kingbase::config::SslMode::Disable);
    config
}

fn challenge(stream: &mut std::net::TcpStream, payload: &[u8]) {
    let mut body = 14_i32.to_be_bytes().to_vec();
    body.extend_from_slice(payload);
    support::send(stream, b'R', &body);
}

#[test]
fn certificate_config_parsing_and_password_redaction() {
    let config: Config = "host=localhost kingbase_client_cert='/tmp/client cert.pem' kingbase_client_key=/tmp/client.key kingbase_client_key_password='private pin'".parse().unwrap();
    assert_eq!(
        config.get_kingbase_client_cert().unwrap(),
        std::path::Path::new("/tmp/client cert.pem")
    );
    assert_eq!(
        config.get_kingbase_client_key().unwrap(),
        std::path::Path::new("/tmp/client.key")
    );
    assert_eq!(
        config.get_kingbase_client_key_password(),
        Some(&b"private pin"[..])
    );
    assert!(!format!("{config:?}").contains("private pin"));
    let uri: Config = "kingbase://test@localhost/test?kingbase_client_key=%2Ftmp%2Fa%20b.p12&kingbase_client_key_password=pin%21".parse().unwrap();
    assert_eq!(
        uri.get_kingbase_client_key().unwrap(),
        std::path::Path::new("/tmp/a b.p12")
    );
    assert_eq!(uri.get_kingbase_client_key_password(), Some(&b"pin!"[..]));
}

#[cfg(not(feature = "with-kingbase-cert"))]
#[tokio::test]
async fn certificate_auth_reports_missing_feature() {
    let (port, task) = support::server(|stream| {
        challenge(stream, b"E6301");
        assert_eq!(stream.read(&mut [0]).unwrap(), 0);
    });
    let error = config(port).connect(NoTls).await.err().unwrap();
    assert!(
        std::error::Error::source(&error)
            .unwrap()
            .to_string()
            .contains("with-kingbase-cert")
    );
    task.join().unwrap();
}

#[cfg(feature = "with-kingbase-cert")]
mod rsa {
    use super::*;
    use openssl::asn1::Asn1Time;
    use openssl::hash::MessageDigest;
    use openssl::pkcs12::Pkcs12;
    use openssl::pkey::{PKey, Private};
    use openssl::rsa::Rsa;
    use openssl::sign::Verifier;
    use openssl::symm::Cipher;
    use openssl::x509::{X509, X509NameBuilder};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Credentials {
        dir: PathBuf,
        cert: X509,
        key: PKey<Private>,
    }

    impl Credentials {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "rk-kcert-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir(&dir).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
            }
            let key = PKey::from_rsa(Rsa::generate(2048).unwrap()).unwrap();
            let mut name = X509NameBuilder::new().unwrap();
            name.append_entry_by_text("CN", "test").unwrap();
            let name = name.build();
            let mut cert = X509::builder().unwrap();
            cert.set_version(2).unwrap();
            cert.set_subject_name(&name).unwrap();
            cert.set_issuer_name(&name).unwrap();
            cert.set_pubkey(&key).unwrap();
            cert.set_not_before(&Asn1Time::days_from_now(0).unwrap())
                .unwrap();
            cert.set_not_after(&Asn1Time::days_from_now(1).unwrap())
                .unwrap();
            cert.sign(&key, MessageDigest::sha256()).unwrap();
            let cert = cert.build();
            let this = Self { dir, cert, key };
            this.write("client.crt", &this.cert.to_pem().unwrap());
            this.write("client.key", &this.key.private_key_to_pem_pkcs8().unwrap());
            this
        }

        fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
            let path = self.dir.join(name);
            std::fs::write(&path, bytes).unwrap();
            path
        }

        fn config(&self, port: u16) -> Config {
            let mut config = super::config(port);
            config
                .kingbase_client_cert(self.dir.join("client.crt"))
                .kingbase_client_key(self.dir.join("client.key"));
            config
        }
    }

    impl Drop for Credentials {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.dir).unwrap();
        }
    }

    fn verify(stream: &mut std::net::TcpStream) -> X509 {
        challenge(stream, b"E6301");
        let body = support::receive(stream, b'c');
        assert!(body[..4].iter().all(|b| *b > 0 && *b < 128));
        let sig_len = u32::from_le_bytes(body[4..8].try_into().unwrap()) as usize;
        let cert_len = u32::from_le_bytes(body[8..12].try_into().unwrap()) as usize;
        assert_eq!(body.len(), 12 + sig_len + cert_len);
        let cert = X509::from_der(&body[12 + sig_len..]).unwrap();
        let key = cert.public_key().unwrap();
        let mut verifier = Verifier::new(MessageDigest::sha1(), &key).unwrap();
        verifier.update(b"E630").unwrap();
        assert!(verifier.verify(&body[12..12 + sig_len]).unwrap());
        cert
    }

    #[tokio::test]
    async fn reconnect_loads_updated_certificate_files() {
        let paths = Credentials::new();
        let updated = Credentials::new();
        for credentials in [&paths, &updated] {
            let expected = credentials.cert.to_der().unwrap();
            paths.write("client.crt", &credentials.cert.to_pem().unwrap());
            paths.write(
                "client.key",
                &credentials.key.private_key_to_pem_pkcs8().unwrap(),
            );
            let (port, task) = support::server(move |stream| {
                assert_eq!(verify(stream).to_der().unwrap(), expected);
                support::finish(stream);
            });
            connect_ok(&paths.config(port)).await;
            task.join().unwrap();
        }
    }

    async fn connect_ok(config: &Config) {
        let (client, connection) = config.connect(NoTls).await.unwrap();
        assert!(!client.is_closed());
        drop(client);
        drop(connection);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test(flavor = "current_thread")]
    async fn slow_private_key_read_keeps_the_handshake_runtime_responsive() {
        use std::ffi::CString;
        use std::fs::OpenOptions;
        use std::io::Write as _;
        use std::os::unix::{ffi::OsStrExt, fs::OpenOptionsExt};
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        let credentials = Credentials::new();
        let serve = || {
            support::server(|stream| {
                verify(stream);
                support::finish(stream);
            })
        };
        let (port, normal_server) = serve();
        let start = Instant::now();
        connect_ok(&credentials.config(port)).await;
        let normal = start.elapsed();
        normal_server.join().unwrap();

        let pipe = credentials.dir.join("delayed-key");
        let pipe_name = CString::new(pipe.as_os_str().as_bytes()).unwrap();
        // The name is terminated and lives through mkfifo. The directory is private to the test.
        assert_eq!(unsafe { libc::mkfifo(pipe_name.as_ptr(), 0o600) }, 0);
        let key = credentials.key.private_key_to_pem_pkcs8().unwrap();
        let (reader_opened, wait_for_reader) = futures_channel::oneshot::channel();
        let (timer_done, wait_for_timer) = mpsc::channel();
        let key_pipe = pipe.clone();
        let feeder = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut writer = loop {
                match OpenOptions::new()
                    .write(true)
                    .custom_flags(libc::O_NONBLOCK)
                    .open(&key_pipe)
                {
                    Ok(writer) => break writer,
                    Err(error)
                        if error.raw_os_error() == Some(libc::ENXIO)
                            && Instant::now() < deadline =>
                    {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => {
                        panic!("the certificate handshake did not open the private key: {error}")
                    }
                }
            };
            reader_opened.send(()).unwrap();
            // Even on regression, release the file reader so the test can fail without hanging.
            let timer_ran_while_blocked =
                wait_for_timer.recv_timeout(Duration::from_secs(3)).is_ok();
            writer.write_all(&key).unwrap();
            timer_ran_while_blocked
        });

        let (port, delayed_server) = serve();
        let mut config = credentials.config(port);
        config.kingbase_client_key(pipe);
        let start = Instant::now();
        let timer = async {
            wait_for_reader.await.unwrap();
            let mut ticker = tokio::time::interval(Duration::from_millis(10));
            let mut previous = ticker.tick().await;
            let mut max_gap = Duration::ZERO;
            for _ in 0..20 {
                ticker.tick().await;
                let now = tokio::time::Instant::now();
                max_gap = max_gap.max(now - previous);
                previous = now;
            }
            let _ = timer_done.send(());
            max_gap
        };
        let ((), max_gap) = tokio::join!(connect_ok(&config), timer);
        let delayed = start.elapsed();
        delayed_server.join().unwrap();
        assert!(
            feeder.join().unwrap(),
            "runtime timer did not complete before the delayed key was released"
        );
        eprintln!(
            "certificate login normal {normal:?}, delayed {delayed:?}, longest timer gap {max_gap:?}"
        );
    }

    #[tokio::test]
    async fn rsa_proof_formats_and_mac() {
        let credentials = Credentials::new();
        for format in ["pem", "encrypted-pem", "der", "encrypted-der", "p12"] {
            let (port, task) = support::server(|stream| {
                support::mac(stream);
                verify(stream);
                support::mac(stream);
                support::finish(stream);
            });
            let mut config = credentials.config(port);
            match format {
                "encrypted-pem" => {
                    config
                        .kingbase_client_key(
                            credentials.write(
                                "encrypted.key",
                                &credentials
                                    .key
                                    .private_key_to_pem_pkcs8_passphrase(
                                        Cipher::aes_256_cbc(),
                                        b"private pin",
                                    )
                                    .unwrap(),
                            ),
                        )
                        .kingbase_client_key_password("private pin");
                }
                "der" => {
                    config
                        .kingbase_client_cert(
                            credentials.write("client.der", &credentials.cert.to_der().unwrap()),
                        )
                        .kingbase_client_key(
                            credentials
                                .write("key.der", &credentials.key.private_key_to_der().unwrap()),
                        );
                }
                "encrypted-der" => {
                    config
                        .kingbase_client_key(
                            credentials.write(
                                "encrypted.der",
                                &credentials
                                    .key
                                    .private_key_to_pkcs8_passphrase(
                                        Cipher::aes_256_cbc(),
                                        b"private pin",
                                    )
                                    .unwrap(),
                            ),
                        )
                        .kingbase_client_key_password("private pin");
                }
                "p12" => {
                    let bundle = Pkcs12::builder()
                        .name("test")
                        .pkey(&credentials.key)
                        .cert(&credentials.cert)
                        .build2("private pin")
                        .unwrap();
                    config = super::config(port);
                    config
                        .kingbase_client_key(
                            credentials.write("bundle.p12", &bundle.to_der().unwrap()),
                        )
                        .kingbase_client_key_password("private pin");
                }
                _ => {}
            }
            connect_ok(&config).await;
            task.join().unwrap();
        }
    }

    #[tokio::test]
    async fn rsa_proof_accepts_pem_headers_and_pkcs12_without_a_required_suffix() {
        let credentials = Credentials::new();
        let bundle = Pkcs12::builder()
            .name("test")
            .pkey(&credentials.key)
            .cert(&credentials.cert)
            .build2("bundle pin")
            .unwrap()
            .to_der()
            .unwrap();

        for prefix in [
            b"\nBag Attributes\n    friendlyName: test\n".as_slice(),
            b"\xef\xbb\xbf",
        ] {
            let mut cert = prefix.to_vec();
            let mut key = prefix.to_vec();
            cert.extend_from_slice(&credentials.cert.to_pem().unwrap());
            key.extend_from_slice(&credentials.key.private_key_to_pem_pkcs8().unwrap());
            let (port, task) = support::server(|stream| {
                verify(stream);
                support::finish(stream);
            });
            let mut config = super::config(port);
            config
                .kingbase_client_cert(credentials.write("prefixed.crt", &cert))
                .kingbase_client_key(credentials.write("prefixed.key", &key));
            connect_ok(&config).await;
            task.join().unwrap();
        }

        for name in ["bundle", "bundle.pkcs12", "bundle.pfx"] {
            let (port, task) = support::server(|stream| {
                verify(stream);
                support::finish(stream);
            });
            let mut config = super::config(port);
            config
                .kingbase_client_key(credentials.write(name, &bundle))
                .kingbase_client_key_password("bundle pin");
            connect_ok(&config).await;
            task.join().unwrap();
        }
    }

    #[tokio::test]
    async fn invalid_credentials_and_algorithms_are_rejected_without_sending_proof() {
        let credentials = Credentials::new();
        let other = Credentials::new();
        let encrypted = credentials.write(
            "encrypted.key",
            &credentials
                .key
                .private_key_to_pem_pkcs8_passphrase(Cipher::aes_256_cbc(), b"private pin")
                .unwrap(),
        );
        for case in [
            "missing",
            "read-error",
            "mismatch",
            "missing-pin",
            "wrong-pin",
            "nul-pin",
            "sm2",
            "oversized-challenge",
        ] {
            let payload = match case {
                "sm2" => b"E6302".to_vec(),
                "oversized-challenge" => vec![b'1'; 1026],
                _ => b"E6301".to_vec(),
            };
            let (port, task) = support::server(move |stream| {
                challenge(stream, &payload);
                assert_eq!(stream.read(&mut [0]).unwrap(), 0);
            });
            let mut config = credentials.config(port);
            match case {
                "missing" => config = super::config(port),
                "read-error" => {
                    config.kingbase_client_key(credentials.dir.join("missing.key"));
                }
                "mismatch" => {
                    config.kingbase_client_key(other.dir.join("client.key"));
                }
                "missing-pin" => {
                    config.kingbase_client_key(&encrypted);
                }
                "wrong-pin" => {
                    config
                        .kingbase_client_key(&encrypted)
                        .kingbase_client_key_password("wrong private pin");
                }
                "nul-pin" => {
                    config.kingbase_client_key_password(b"private\0pin");
                }
                _ => {}
            }
            let error = config.connect(NoTls).await.err().unwrap();
            assert!(!format!("{error:?}").contains("private pin"));
            task.join().unwrap();
        }
    }

    #[tokio::test]
    async fn repeated_certificate_request_is_rejected() {
        let credentials = Credentials::new();
        let (port, task) = support::server(|stream| {
            verify(stream);
            challenge(stream, b"ABCD1");
            assert_eq!(stream.read(&mut [0]).unwrap(), 0);
        });
        let error = credentials.config(port).connect(NoTls).await.err().unwrap();
        assert!(
            std::error::Error::source(&error)
                .unwrap()
                .to_string()
                .contains("repeated")
        );
        task.join().unwrap();
    }

    #[tokio::test]
    async fn certificate_request_after_password_closes_without_proof() {
        let credentials = Credentials::new();
        let (port, task) = support::server(|stream| {
            support::request(stream, 3);
            assert_eq!(support::receive(stream, b'p'), b"secret\0");
            challenge(stream, b"E6301");
            assert_eq!(stream.read(&mut [0]).unwrap(), 0);
        });
        let error = credentials
            .config(port)
            .password("secret")
            .connect(NoTls)
            .await
            .err()
            .expect("a certificate request after password authentication must be rejected");
        assert_eq!(error.to_string(), "authentication error");
        assert!(
            std::error::Error::source(&error)
                .unwrap()
                .to_string()
                .contains("unexpected Kingbase certificate request while awaiting authentication completion")
        );
        task.join().unwrap();
    }

    #[tokio::test]
    async fn certificate_auth_does_not_bypass_required_channel_binding() {
        let credentials = Credentials::new();
        let (port, task) = support::server(|stream| {
            verify(stream);
            support::request(stream, 0);
            assert_eq!(stream.read(&mut [0]).unwrap(), 0);
        });
        let error = credentials
            .config(port)
            .channel_binding(tokio_kingbase::config::ChannelBinding::Require)
            .connect(NoTls)
            .await
            .err()
            .unwrap();
        assert!(
            std::error::Error::source(&error)
                .unwrap()
                .to_string()
                .contains("channel binding")
        );
        task.join().unwrap();
    }
}
