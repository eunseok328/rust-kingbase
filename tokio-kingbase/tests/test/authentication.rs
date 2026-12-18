use std::error::Error as _;
use tokio_kingbase::config::SslMode;
use tokio_kingbase::error::SqlState;
use tokio_kingbase::{Config, NoTls};

use super::{connect_config, connect_raw, test_socket};

async fn check_password_authentication(variable: &str) {
    let mut config: Config = std::env::var(variable)
        .unwrap_or_else(|_| panic!("set {variable} to a KingbaseES password test account"))
        .parse()
        .expect("invalid authentication test URL");
    config.ssl_mode(SslMode::Disable);
    let mut wrong_password = config
        .get_password()
        .filter(|password| !password.is_empty())
        .expect("the authentication test URL must supply a password")
        .to_vec();
    wrong_password.push(b'!');

    let client = connect_config(&config).await;
    let row = client.query_one("SELECT 1::INT4", &[]).await.unwrap();
    assert_eq!(row.get::<_, i32>(0), 1);

    let mut without_password = Config::new();
    without_password
        .user(
            config
                .get_user()
                .expect("the test URL must specify the user"),
        )
        .ssl_mode(SslMode::Disable);
    if let Some(dbname) = config.get_dbname() {
        without_password.dbname(dbname);
    }
    let error = without_password
        .connect_raw(test_socket(&config).await, NoTls)
        .await
        .err()
        .expect("a missing password must fail");
    assert_eq!(error.source().unwrap().to_string(), "password missing");

    let error = connect_raw(config.password(wrong_password))
        .await
        .err()
        .expect("an incorrect password must fail");
    assert_eq!(error.code(), Some(&SqlState::INVALID_PASSWORD));
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_PASSWORD_URL with password authentication"]
async fn password_login_success_missing_and_wrong_password() {
    check_password_authentication("KINGBASE_TEST_PASSWORD_URL").await;
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_MD5_URL with MD5 authentication"]
async fn md5_login_success_missing_and_wrong_password() {
    check_password_authentication("KINGBASE_TEST_MD5_URL").await;
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_SCRAM_URL with SCRAM authentication"]
async fn scram_login_success_missing_and_wrong_password() {
    check_password_authentication("KINGBASE_TEST_SCRAM_URL").await;
}
