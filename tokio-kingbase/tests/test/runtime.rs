use futures_util::{FutureExt, join};
use std::time::Duration;
use tokio::time;
use tokio_kingbase::config::TargetSessionAttrs;
use tokio_kingbase::error::SqlState;
use tokio_kingbase::{Client, Config, NoTls};

use super::{test_config, test_socket};

async fn connect(config: &Config) -> Client {
    let (client, connection) = config.connect(NoTls).await.unwrap();
    tokio::spawn(connection.map(|e| e.unwrap()));
    client
}

async fn smoke_test(config: &Config) {
    let client = connect(config).await;
    let stmt = client.prepare("SELECT $1::INT").await.unwrap();
    let rows = client.query(&stmt, &[&1i32]).await.unwrap();
    assert_eq!(rows[0].get::<_, i32>(0), 1i32);
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "requires KINGBASE_TEST_SOCKET_URL"]
async fn unix_socket() {
    let config = std::env::var("KINGBASE_TEST_SOCKET_URL")
        .expect("set KINGBASE_TEST_SOCKET_URL to a connection with a Unix socket host")
        .parse()
        .unwrap();
    smoke_test(&config).await;
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn tcp() {
    smoke_test(&test_config()).await;
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn hostaddr_and_fallback() {
    let original = test_config();
    let peer = test_socket(&original).await.peer_addr().unwrap();
    let mut config = Config::new();
    if let Some(user) = original.get_user() {
        config.user(user);
    }
    if let Some(password) = original.get_password() {
        config.password(password);
    }
    if let Some(dbname) = original.get_dbname() {
        config.dbname(dbname);
    }
    config.connect_timeout(Duration::from_secs(4));

    let mut address_only = config.clone();
    smoke_test(address_only.hostaddr(peer.ip()).port(peer.port())).await;

    let mut host_and_address = config.clone();
    smoke_test(
        host_and_address
            .host("unused.invalid")
            .hostaddr(peer.ip())
            .port(peer.port()),
    )
    .await;

    let mut one_port = config.clone();
    smoke_test(
        one_port
            .host("unused.invalid")
            .host(peer.ip().to_string())
            .port(peer.port()),
    )
    .await;
    smoke_test(
        config
            .host("unused.invalid")
            .host(peer.ip().to_string())
            .port(1)
            .port(peer.port()),
    )
    .await;
}

#[tokio::test]
async fn wrong_port_count() {
    Config::new()
        .host("unused.invalid")
        .port(15432)
        .port(25432)
        .connect(NoTls)
        .await
        .err()
        .unwrap();
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn target_session_attrs_ok() {
    smoke_test(test_config().target_session_attrs(TargetSessionAttrs::ReadWrite)).await;
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn target_session_attrs_err() {
    test_config()
        .target_session_attrs(TargetSessionAttrs::ReadWrite)
        .options("-c default_transaction_read_only=on")
        .connect(NoTls)
        .await
        .err()
        .unwrap();
}

#[tokio::test]
async fn hostaddr_host_mismatch() {
    Config::new()
        .host("unused.invalid")
        .hostaddr("127.0.0.1".parse().unwrap())
        .hostaddr("127.0.0.2".parse().unwrap())
        .connect(NoTls)
        .await
        .err()
        .unwrap();
}

#[tokio::test]
async fn hostaddr_host_both_missing() {
    Config::new().connect(NoTls).await.err().unwrap();
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn cancel_query() {
    let client = connect(&test_config()).await;
    let cancel_token = client.cancel_token();
    let cancel = cancel_token.cancel_query(NoTls);
    let cancel = time::sleep(Duration::from_millis(100)).then(|()| cancel);
    let sleep = client.batch_execute("SELECT pg_sleep(100)");

    match join!(sleep, cancel) {
        (Err(ref e), Ok(())) if e.code() == Some(&SqlState::QUERY_CANCELED) => {}
        t => panic!("unexpected return: {:?}", t),
    }
}
