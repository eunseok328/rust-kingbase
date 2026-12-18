use native_tls::Certificate;
use std::{error::Error as StdError, future::Future};
use tokio::net::TcpStream;
use tokio_kingbase::config::{ChannelBinding, Host, SslMode, SslNegotiation};
use tokio_kingbase::{Client, Config, Connection, Error};

#[cfg(feature = "runtime")]
use crate::MakeTlsConnector;
use crate::{TlsConnector, TlsStream, set_postgresql_alpn};

const TLS_URL: &str = "KINGBASE_TEST_TLS_URL";
const DIRECT_URL: &str = "KINGBASE_TEST_TLS_DIRECT_URL";
const SCRAM_URL: &str = "KINGBASE_TEST_TLS_SCRAM_URL";
const PASSWORD_URL: &str = "KINGBASE_TEST_TLS_PASSWORD_URL";

fn test_url(variable: &str) -> String {
    std::env::var(variable).unwrap_or_else(|_| panic!("set {variable} to a TLS test database"))
}

fn tls_connector(negotiation: SslNegotiation) -> native_tls::TlsConnector {
    let ca = std::env::var_os("KINGBASE_TEST_CA_CERT").expect("set KINGBASE_TEST_CA_CERT");
    let ca = std::fs::read(ca).expect("could not read KINGBASE_TEST_CA_CERT");
    let mut builder = native_tls::TlsConnector::builder();
    builder.add_root_certificate(
        Certificate::from_pem(&ca)
            .or_else(|_| Certificate::from_der(&ca))
            .expect("invalid KINGBASE_TEST_CA_CERT"),
    );
    if negotiation == SslNegotiation::Direct {
        set_postgresql_alpn(&mut builder);
    }
    builder.build().unwrap()
}

async fn connect_raw(
    config: &Config,
) -> Result<(Client, Connection<TcpStream, TlsStream<TcpStream>>), Error> {
    let [Host::Tcp(host)] = config.get_hosts() else {
        panic!("the TLS test URL must specify a single hostname for certificate verification");
    };
    let port = config.get_ports().first().copied().unwrap_or(54321);
    let stream = if let Some(addr) = config.get_hostaddrs().first() {
        TcpStream::connect((*addr, port)).await.unwrap()
    } else {
        TcpStream::connect((host.as_str(), port)).await.unwrap()
    };
    let connector = tls_connector(config.get_ssl_negotiation());
    let connector = TlsConnector::new(connector, host);
    config.connect_raw(stream, connector).await
}

async fn assert_tls_query(
    client: Client,
    connection: impl Future<Output = Result<(), Error>> + Send + 'static,
) {
    let task = tokio::spawn(connection);
    let statement = client
        .prepare("SELECT $1::INT4, ssl FROM pg_catalog.pg_stat_ssl WHERE pid = pg_backend_pid()")
        .await
        .unwrap();
    let row = client.query_one(&statement, &[&1_i32]).await.unwrap();
    assert_eq!(row.get::<_, i32>(0), 1);
    assert!(row.get::<_, bool>(1), "the connection must use TLS");
    drop(client);
    task.await.unwrap().unwrap();
}

async fn raw_tls(
    url: &str,
    mode: SslMode,
    negotiation: SslNegotiation,
    channel_binding: ChannelBinding,
) {
    let mut config: Config = test_url(url).parse().expect("invalid TLS test URL");
    config
        .ssl_mode(mode)
        .ssl_negotiation(negotiation)
        .channel_binding(channel_binding);
    let (client, connection) = connect_raw(&config).await.unwrap();
    assert_tls_query(client, connection).await;
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_TLS_URL and KINGBASE_TEST_CA_CERT"]
async fn raw_tls_require() {
    raw_tls(
        TLS_URL,
        SslMode::Require,
        SslNegotiation::Postgres,
        ChannelBinding::Prefer,
    )
    .await;
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_TLS_URL and KINGBASE_TEST_CA_CERT"]
async fn raw_tls_prefer() {
    raw_tls(
        TLS_URL,
        SslMode::Prefer,
        SslNegotiation::Postgres,
        ChannelBinding::Prefer,
    )
    .await;
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_TLS_DIRECT_URL and KINGBASE_TEST_CA_CERT"]
async fn raw_tls_direct() {
    raw_tls(
        DIRECT_URL,
        SslMode::Require,
        SslNegotiation::Direct,
        ChannelBinding::Prefer,
    )
    .await;
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_TLS_SCRAM_URL and KINGBASE_TEST_CA_CERT"]
async fn raw_tls_scram() {
    raw_tls(
        SCRAM_URL,
        SslMode::Require,
        SslNegotiation::Postgres,
        ChannelBinding::Disable,
    )
    .await;
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_TLS_SCRAM_URL with SCRAM-SHA-256-PLUS and KINGBASE_TEST_CA_CERT"]
async fn raw_tls_requires_channel_binding() {
    raw_tls(
        SCRAM_URL,
        SslMode::Require,
        SslNegotiation::Postgres,
        ChannelBinding::Require,
    )
    .await;
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_TLS_PASSWORD_URL without channel binding and KINGBASE_TEST_CA_CERT"]
async fn raw_tls_rejects_missing_channel_binding() {
    let mut config: Config = test_url(PASSWORD_URL)
        .parse()
        .expect("invalid TLS test URL");
    config
        .ssl_mode(SslMode::Require)
        .ssl_negotiation(SslNegotiation::Postgres);
    let (client, connection) = connect_raw(config.channel_binding(ChannelBinding::Disable))
        .await
        .unwrap();
    assert_tls_query(client, connection).await;

    let error = connect_raw(config.channel_binding(ChannelBinding::Require))
        .await
        .err()
        .expect("authentication without channel binding must be rejected");
    assert!(error.as_db_error().is_none(), "{error:?}");
    assert_eq!(
        error.source().unwrap().to_string(),
        "server did not use channel binding"
    );
}

#[cfg(feature = "runtime")]
#[tokio::test]
#[ignore = "requires KINGBASE_TEST_TLS_URL and KINGBASE_TEST_CA_CERT"]
async fn async_tls() {
    let mut config: Config = test_url(TLS_URL).parse().expect("invalid TLS test URL");
    let (client, connection) = config
        .ssl_mode(SslMode::Require)
        .ssl_negotiation(SslNegotiation::Postgres)
        .connect(MakeTlsConnector::new(tls_connector(
            SslNegotiation::Postgres,
        )))
        .await
        .unwrap();
    assert_tls_query(client, connection).await;
}

#[cfg(feature = "runtime")]
#[test]
#[ignore = "requires KINGBASE_TEST_TLS_URL and KINGBASE_TEST_CA_CERT"]
fn sync_tls() {
    let mut config: kingbase::Config = test_url(TLS_URL).parse().expect("invalid TLS test URL");
    let mut client = config
        .ssl_mode(SslMode::Require)
        .ssl_negotiation(SslNegotiation::Postgres)
        .connect(MakeTlsConnector::new(tls_connector(
            SslNegotiation::Postgres,
        )))
        .unwrap();
    let row = client
        .query_one(
            "SELECT $1::INT4, ssl FROM pg_catalog.pg_stat_ssl WHERE pid = pg_backend_pid()",
            &[&1_i32],
        )
        .unwrap();
    assert_eq!(row.get::<_, i32>(0), 1);
    assert!(row.get::<_, bool>(1), "the connection must use TLS");
}
