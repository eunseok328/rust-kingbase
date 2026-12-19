#![warn(rust_2018_idioms)]

use bytes::{Bytes, BytesMut};
use futures_channel::mpsc;
use futures_util::{FutureExt, SinkExt, StreamExt, TryStreamExt, join, stream, try_join};
use pin_project_lite::pin_project;
use std::fmt::Write;
use std::future::{self, Future};
use std::pin::{Pin, pin};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::time;
use tokio_kingbase::config::{ChannelBinding, Host};
use tokio_kingbase::error::SqlState;
use tokio_kingbase::tls::{NoTls, NoTlsStream};
use tokio_kingbase::types::{Kind, Type};
use tokio_kingbase::{
    AsyncMessage, Client, Config, Connection, Error, IsolationLevel, SimpleQueryMessage,
};

mod authentication;
mod binary_copy;
mod kingbase;
mod parse;
#[cfg(feature = "runtime")]
mod runtime;
mod types;

pin_project! {
    /// Polls `F` at most `polls_left` times returning `Some(F::Output)` if
    /// [`Future`] returned [`Poll::Ready`] or [`None`] otherwise.
    struct Cancellable<F> {
        #[pin]
        fut: F,
        polls_left: usize,
    }
}

impl<F: Future> Future for Cancellable<F> {
    type Output = Option<F::Output>;

    fn poll(self: Pin<&mut Self>, ctx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.project();
        match this.fut.poll(ctx) {
            Poll::Ready(r) => Poll::Ready(Some(r)),
            Poll::Pending => {
                *this.polls_left = this.polls_left.saturating_sub(1);
                if *this.polls_left == 0 {
                    Poll::Ready(None)
                } else {
                    Poll::Pending
                }
            }
        }
    }
}

fn test_config() -> Config {
    std::env::var("KINGBASE_TEST_URL")
        .expect("set KINGBASE_TEST_URL to a KingbaseES test database")
        .parse()
        .expect("invalid KINGBASE_TEST_URL")
}

async fn test_socket(config: &Config) -> TcpStream {
    let port = config.get_ports().first().copied().unwrap_or(54321);
    if let Some(addr) = config.get_hostaddrs().first() {
        TcpStream::connect((*addr, port)).await.unwrap()
    } else if let Some(Host::Tcp(host)) = config.get_hosts().first() {
        TcpStream::connect((host.as_str(), port)).await.unwrap()
    } else {
        panic!("the test URL must specify a TCP host or hostaddr");
    }
}

async fn connect_raw(
    config: &Config,
) -> Result<(Client, Connection<TcpStream, NoTlsStream>), Error> {
    config.connect_raw(test_socket(config).await, NoTls).await
}

async fn connect_config(config: &Config) -> Client {
    let (client, connection) = connect_raw(config).await.unwrap();
    let connection = connection.map(|r| r.unwrap());
    tokio::spawn(connection);
    client
}

async fn connect() -> Client {
    connect_config(&test_config()).await
}

async fn current_transaction_id(client: &Client) -> i64 {
    client
        .query("SELECT txid_current()", &[])
        .await
        .unwrap()
        .pop()
        .unwrap()
        .get::<_, i64>("txid_current")
}

async fn in_transaction(client: &Client) -> bool {
    current_transaction_id(client).await == current_transaction_id(client).await
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn sync() {
    let client = connect().await;
    client.check_connection().await.unwrap();
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn pipelined_prepare() {
    let client = connect().await;

    client
        .batch_execute("CREATE DOMAIN pg_temp.rk_pipelined_domain AS INT")
        .await
        .unwrap();
    let prepare1 = client.prepare("SELECT $1::pg_temp.rk_pipelined_domain[]");
    let prepare2 = client.prepare("SELECT $1::BIGINT");

    let (statement1, statement2) = try_join!(prepare1, prepare2).unwrap();

    assert_eq!(statement1.params()[0].name(), "_rk_pipelined_domain");
    assert_eq!(statement1.columns()[0].type_(), &statement1.params()[0]);

    assert_eq!(statement2.params()[0], Type::INT8);
    assert_eq!(statement2.columns()[0].type_(), &Type::INT8);
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn prepare_type_modifier() {
    let client = connect().await;

    let statement = client
        .prepare("SELECT $1::BIGINT, $2::VARCHAR(7), $3::VARCHAR(101)")
        .await
        .unwrap();

    let varlena_header_length = 4;
    assert_eq!(statement.columns()[0].type_(), &Type::INT8);
    assert_eq!(statement.columns()[0].type_modifier(), -1);
    assert_eq!(statement.columns()[1].type_(), &Type::VARCHAR);
    assert_eq!(
        statement.columns()[1].type_modifier(),
        7 + varlena_header_length
    );
    assert_eq!(statement.columns()[2].type_(), &Type::VARCHAR);
    assert_eq!(
        statement.columns()[2].type_modifier(),
        101 + varlena_header_length
    );
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn insert_select() {
    let client = connect().await;

    client
        .batch_execute("CREATE TEMPORARY TABLE foo (id SERIAL, name TEXT)")
        .await
        .unwrap();

    let insert = client.prepare("INSERT INTO foo (name) VALUES ($1), ($2)");
    let select = client.prepare("SELECT id, name FROM foo ORDER BY id");
    let (insert, select) = try_join!(insert, select).unwrap();

    let insert = client.execute(&insert, &[&"alice", &"bob"]);
    let select = client.query(&select, &[]);
    let (_, rows) = try_join!(insert, select).unwrap();

    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].get::<_, i32>(0), 1);
    assert_eq!(rows[0].get::<_, &str>(1), "alice");
    assert_eq!(rows[1].get::<_, i32>(0), 2);
    assert_eq!(rows[1].get::<_, &str>(1), "bob");
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn custom_enum() {
    let client = connect().await;

    client
        .batch_execute(
            "CREATE TYPE pg_temp.mood AS ENUM (
                'sad',
                'ok',
                'happy'
            )",
        )
        .await
        .unwrap();

    let select = client.prepare("SELECT $1::mood").await.unwrap();

    let ty = &select.params()[0];
    assert_eq!("mood", ty.name());
    assert_eq!(
        &Kind::Enum(vec![
            "sad".to_string(),
            "ok".to_string(),
            "happy".to_string(),
        ]),
        ty.kind(),
    );
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn custom_domain() {
    let client = connect().await;

    client
        .batch_execute("CREATE DOMAIN pg_temp.session_id AS bytea CHECK(octet_length(VALUE) = 16)")
        .await
        .unwrap();

    let select = client.prepare("SELECT $1::session_id").await.unwrap();

    let ty = &select.params()[0];
    assert_eq!("session_id", ty.name());
    assert_eq!(&Kind::Domain(Type::BYTEA), ty.kind());
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL and hstore"]
async fn extension_hstore_array_catalog_type() {
    let client = connect().await;

    let select = client.prepare("SELECT $1::HSTORE[]").await.unwrap();

    let ty = &select.params()[0];
    assert_eq!("_hstore", ty.name());
    match ty.kind() {
        Kind::Array(ty) => {
            assert_eq!("hstore", ty.name());
            assert_eq!(&Kind::Simple, ty.kind());
        }
        _ => panic!("unexpected kind"),
    }
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn custom_composite() {
    let client = connect().await;

    client
        .batch_execute(
            "CREATE TYPE pg_temp.inventory_item AS (
                name TEXT,
                supplier INTEGER,
                price NUMERIC
            )",
        )
        .await
        .unwrap();

    let select = client.prepare("SELECT $1::inventory_item").await.unwrap();

    let ty = &select.params()[0];
    assert_eq!(ty.name(), "inventory_item");
    match ty.kind() {
        Kind::Composite(fields) => {
            assert_eq!(fields[0].name(), "name");
            assert_eq!(fields[0].type_(), &Type::TEXT);
            assert_eq!(fields[1].name(), "supplier");
            assert_eq!(fields[1].type_(), &Type::INT4);
            assert_eq!(fields[2].name(), "price");
            assert_eq!(fields[2].type_(), &Type::NUMERIC);
        }
        _ => panic!("unexpected kind"),
    }
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn custom_range() {
    let client = connect().await;

    client
        .batch_execute(
            "CREATE TYPE pg_temp.floatrange AS RANGE (
                subtype = float8,
                subtype_diff = float8mi
            )",
        )
        .await
        .unwrap();

    let select = client.prepare("SELECT $1::floatrange").await.unwrap();

    let ty = &select.params()[0];
    assert_eq!("floatrange", ty.name());
    assert_eq!(&Kind::Range(Type::FLOAT8), ty.kind());
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
#[allow(clippy::get_first)]
async fn simple_query() {
    let client = connect().await;

    let messages = client
        .simple_query(
            "CREATE TEMPORARY TABLE foo (
                id SERIAL,
                name TEXT
            );
            INSERT INTO foo (name) VALUES ('steven'), ('joe');
            SELECT * FROM foo ORDER BY id;",
        )
        .await
        .unwrap();

    match messages[0] {
        SimpleQueryMessage::CommandComplete(0) => {}
        _ => panic!("unexpected message"),
    }
    match messages[1] {
        SimpleQueryMessage::CommandComplete(2) => {}
        _ => panic!("unexpected message"),
    }
    match &messages[2] {
        SimpleQueryMessage::RowDescription(columns) => {
            assert_eq!(columns.get(0).map(|c| c.name()), Some("id"));
            assert_eq!(columns.get(1).map(|c| c.name()), Some("name"));
        }
        _ => panic!("unexpected message"),
    }
    match &messages[3] {
        SimpleQueryMessage::Row(row) => {
            assert_eq!(row.columns().get(0).map(|c| c.name()), Some("id"));
            assert_eq!(row.columns().get(1).map(|c| c.name()), Some("name"));
            assert_eq!(row.get(0), Some("1"));
            assert_eq!(row.get(1), Some("steven"));
        }
        _ => panic!("unexpected message"),
    }
    match &messages[4] {
        SimpleQueryMessage::Row(row) => {
            assert_eq!(row.columns().get(0).map(|c| c.name()), Some("id"));
            assert_eq!(row.columns().get(1).map(|c| c.name()), Some("name"));
            assert_eq!(row.get(0), Some("2"));
            assert_eq!(row.get(1), Some("joe"));
        }
        _ => panic!("unexpected message"),
    }
    match messages[5] {
        SimpleQueryMessage::CommandComplete(2) => {}
        _ => panic!("unexpected message"),
    }
    assert_eq!(messages.len(), 6);
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn cancel_query_raw() {
    let client = connect().await;

    let socket = test_socket(&test_config()).await;
    let cancel_token = client.cancel_token();
    let cancel = cancel_token.cancel_query_raw(socket, NoTls);
    let cancel = time::sleep(Duration::from_millis(100)).then(|()| cancel);

    let sleep = client.batch_execute("SELECT pg_sleep(100)");

    match join!(sleep, cancel) {
        (Err(ref e), Ok(())) if e.code() == Some(&SqlState::QUERY_CANCELED) => {}
        t => panic!("unexpected return: {:?}", t),
    }
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn transaction_commit() {
    let mut client = connect().await;

    client
        .batch_execute(
            "CREATE TEMPORARY TABLE foo(
                id SERIAL,
                name TEXT
            )",
        )
        .await
        .unwrap();

    let transaction = client.transaction().await.unwrap();
    transaction
        .batch_execute("INSERT INTO foo (name) VALUES ('steven')")
        .await
        .unwrap();
    transaction.commit().await.unwrap();

    let stmt = client.prepare("SELECT name FROM foo").await.unwrap();
    let rows = client.query(&stmt, &[]).await.unwrap();

    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].get::<_, &str>(0), "steven");
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn execute_typed() {
    let client = connect().await;

    client
        .batch_execute(
            "
                CREATE TEMPORARY TABLE foo (
                    name TEXT,
                    age INT
                );
                INSERT INTO foo (name, age) VALUES ('alice', 20), ('bob', 30), ('carol', 40);
            ",
        )
        .await
        .unwrap();

    // one row is modified, hence expect 1
    let n = client
        .execute_typed(
            "INSERT INTO foo (name, age) VALUES ($1, $2)",
            &[(&"dave", Type::TEXT), (&39i32, Type::INT4)],
        )
        .await
        .unwrap();

    assert_eq!(n, 1);

    // confirming execution succeeded
    let row = client
        .query_typed_one(
            "SELECT age FROM foo WHERE name = $1",
            &[(&"dave", Type::TEXT)],
        )
        .await
        .unwrap();

    assert_eq!(row.get::<_, i32>(0), 39);

    // there are 4 rows in the table, that will be updated
    let n = client
        .execute_typed("UPDATE foo SET age = $1", &[(&100i32, Type::INT4)])
        .await
        .unwrap();

    assert_eq!(n, 4);
    // no rows are modified, hence expect 0
    let n = client
        .execute_typed("SELECT * FROM foo WHERE age < $1", &[(&50i32, Type::INT4)])
        .await
        .unwrap();
    assert_eq!(n, 0);

    // there are 4 rows in the table, that will be updated
    let n = client
        .execute_typed(
            "UPDATE foo SET age = $1 RETURNING name",
            &[(&200i32, Type::INT4)],
        )
        .await
        .unwrap();

    assert_eq!(n, 4);
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn transaction_rollback() {
    let mut client = connect().await;

    client
        .batch_execute(
            "CREATE TEMPORARY TABLE foo(
                id SERIAL,
                name TEXT
            )",
        )
        .await
        .unwrap();

    let transaction = client.transaction().await.unwrap();
    transaction
        .batch_execute("INSERT INTO foo (name) VALUES ('steven')")
        .await
        .unwrap();
    transaction.rollback().await.unwrap();

    let stmt = client.prepare("SELECT name FROM foo").await.unwrap();
    let rows = client.query(&stmt, &[]).await.unwrap();

    assert_eq!(rows.len(), 0);
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn transaction_future_cancellation() {
    let mut client = connect().await;

    for i in 0.. {
        let done = {
            let txn = client.transaction();
            let fut = Cancellable {
                fut: txn,
                polls_left: i,
            };
            fut.await
                .map(|res| res.expect("transaction failed"))
                .is_some()
        };

        assert!(!in_transaction(&client).await);

        if done {
            break;
        }
    }
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn transaction_commit_future_cancellation() {
    let mut client = connect().await;

    for i in 0.. {
        let done = {
            let txn = client.transaction().await.unwrap();
            let commit = txn.commit();
            let fut = Cancellable {
                fut: commit,
                polls_left: i,
            };
            fut.await
                .map(|res| res.expect("transaction failed"))
                .is_some()
        };

        assert!(!in_transaction(&client).await);

        if done {
            break;
        }
    }
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn transaction_rollback_future_cancellation() {
    let mut client = connect().await;

    for i in 0.. {
        let done = {
            let txn = client.transaction().await.unwrap();
            let rollback = txn.rollback();
            let fut = Cancellable {
                fut: rollback,
                polls_left: i,
            };
            fut.await
                .map(|res| res.expect("transaction failed"))
                .is_some()
        };

        assert!(!in_transaction(&client).await);

        if done {
            break;
        }
    }
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn transaction_rollback_drop() {
    let mut client = connect().await;

    client
        .batch_execute(
            "CREATE TEMPORARY TABLE foo(
                id SERIAL,
                name TEXT
            )",
        )
        .await
        .unwrap();

    let transaction = client.transaction().await.unwrap();
    transaction
        .batch_execute("INSERT INTO foo (name) VALUES ('steven')")
        .await
        .unwrap();
    drop(transaction);

    let stmt = client.prepare("SELECT name FROM foo").await.unwrap();
    let rows = client.query(&stmt, &[]).await.unwrap();

    assert_eq!(rows.len(), 0);
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn transaction_builder() {
    let mut client = connect().await;

    client
        .batch_execute(
            "CREATE TEMPORARY TABLE foo(
                id SERIAL,
                name TEXT
            )",
        )
        .await
        .unwrap();

    let transaction = client
        .build_transaction()
        .isolation_level(IsolationLevel::Serializable)
        .read_only(true)
        .deferrable(true)
        .start()
        .await
        .unwrap();
    transaction
        .batch_execute("INSERT INTO foo (name) VALUES ('steven')")
        .await
        .unwrap();
    transaction.commit().await.unwrap();

    let stmt = client.prepare("SELECT name FROM foo").await.unwrap();
    let rows = client.query(&stmt, &[]).await.unwrap();

    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].get::<_, &str>(0), "steven");
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn copy_in() {
    let client = connect().await;

    client
        .batch_execute(
            "CREATE TEMPORARY TABLE foo (
                id INTEGER,
                name TEXT
            )",
        )
        .await
        .unwrap();

    let mut stream = stream::iter(
        vec![
            Bytes::from_static(b"1\tjim\n"),
            Bytes::from_static(b"2\tjoe\n"),
        ]
        .into_iter()
        .map(Ok::<_, Error>),
    );
    let mut sink = pin!(client.copy_in("COPY foo FROM STDIN").await.unwrap());
    sink.send_all(&mut stream).await.unwrap();
    let rows = sink.finish().await.unwrap();
    assert_eq!(rows, 2);

    let rows = client
        .query("SELECT id, name FROM foo ORDER BY id", &[])
        .await
        .unwrap();

    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].get::<_, i32>(0), 1);
    assert_eq!(rows[0].get::<_, &str>(1), "jim");
    assert_eq!(rows[1].get::<_, i32>(0), 2);
    assert_eq!(rows[1].get::<_, &str>(1), "joe");
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn copy_in_large() {
    let client = connect().await;

    client
        .batch_execute(
            "CREATE TEMPORARY TABLE foo (
                id INTEGER,
                name TEXT
            )",
        )
        .await
        .unwrap();

    let a = Bytes::from_static(b"0\tname0\n");
    let mut b = BytesMut::new();
    for i in 1..5_000 {
        writeln!(b, "{i}\tname{i}").unwrap();
    }
    let mut c = BytesMut::new();
    for i in 5_000..10_000 {
        writeln!(c, "{i}\tname{i}").unwrap();
    }
    let mut stream = stream::iter(
        vec![a, b.freeze(), c.freeze()]
            .into_iter()
            .map(Ok::<_, Error>),
    );

    let mut sink = pin!(client.copy_in("COPY foo FROM STDIN").await.unwrap());
    sink.send_all(&mut stream).await.unwrap();
    let rows = sink.finish().await.unwrap();
    assert_eq!(rows, 10_000);
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn copy_in_error() {
    let client = connect().await;

    client
        .batch_execute(
            "CREATE TEMPORARY TABLE foo (
                id INTEGER,
                name TEXT
            )",
        )
        .await
        .unwrap();

    {
        let mut sink = pin!(client.copy_in("COPY foo FROM STDIN").await.unwrap());
        sink.send(Bytes::from_static(b"1\tsteven")).await.unwrap();
    }

    let rows = client
        .query("SELECT id, name FROM foo ORDER BY id", &[])
        .await
        .unwrap();
    assert_eq!(rows.len(), 0);
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn copy_out() {
    let client = connect().await;

    client
        .batch_execute(
            "CREATE TEMPORARY TABLE foo (
            id SERIAL,
            name TEXT
        );

        INSERT INTO foo (name) VALUES ('jim'), ('joe');",
        )
        .await
        .unwrap();

    let stmt = client.prepare("COPY foo TO STDOUT").await.unwrap();
    let data = client
        .copy_out(&stmt)
        .await
        .unwrap()
        .try_fold(BytesMut::new(), |mut buf, chunk| async move {
            buf.extend_from_slice(&chunk);
            Ok(buf)
        })
        .await
        .unwrap();
    assert_eq!(&data[..], b"1\tjim\n2\tjoe\n");
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn notices() {
    let long_name = "x".repeat(65);
    let (client, mut connection) = connect_raw(test_config().application_name(long_name))
        .await
        .unwrap();

    let (tx, rx) = mpsc::unbounded();
    let stream =
        stream::poll_fn(move |cx| connection.poll_message(cx)).map_err(|e| panic!("{}", e));
    let connection = stream.forward(tx).map(|r| r.unwrap());
    tokio::spawn(connection);

    client
        .batch_execute("DO $$ BEGIN RAISE NOTICE 'driver notice'; END $$")
        .await
        .unwrap();

    drop(client);

    let notices = rx
        .filter_map(|m| match m {
            AsyncMessage::Notice(n) => future::ready(Some(n)),
            _ => future::ready(None),
        })
        .collect::<Vec<_>>()
        .await;
    assert_eq!(notices.len(), 2);
    assert_eq!(
        notices[0].message(),
        "identifier \"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\" \
         will be truncated to \"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\""
    );
    assert_eq!(notices[1].message(), "driver notice");
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn notifications() {
    let (client, mut connection) = connect_raw(&test_config()).await.unwrap();

    let (tx, rx) = mpsc::unbounded();
    let stream =
        stream::poll_fn(move |cx| connection.poll_message(cx)).map_err(|e| panic!("{}", e));
    let connection = stream.forward(tx).map(|r| r.unwrap());
    tokio::spawn(connection);

    client
        .batch_execute(
            "LISTEN test_notifications;
             NOTIFY test_notifications, 'hello';
             NOTIFY test_notifications, 'world';",
        )
        .await
        .unwrap();

    drop(client);

    let notifications = rx
        .filter_map(|m| match m {
            AsyncMessage::Notification(n) => future::ready(Some(n)),
            _ => future::ready(None),
        })
        .collect::<Vec<_>>()
        .await;
    assert_eq!(notifications.len(), 2);
    assert_eq!(notifications[0].channel(), "test_notifications");
    assert_eq!(notifications[0].payload(), "hello");
    assert_eq!(notifications[1].channel(), "test_notifications");
    assert_eq!(notifications[1].payload(), "world");
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn query_portal() {
    let mut client = connect().await;

    client
        .batch_execute(
            "CREATE TEMPORARY TABLE foo (
                id SERIAL,
                name TEXT
            );

            INSERT INTO foo (name) VALUES ('alice'), ('bob'), ('charlie');",
        )
        .await
        .unwrap();

    let stmt = client
        .prepare("SELECT id, name FROM foo ORDER BY id")
        .await
        .unwrap();

    let transaction = client.transaction().await.unwrap();

    let portal = transaction.bind(&stmt, &[]).await.unwrap();
    let f1 = transaction.query_portal(&portal, 2);
    let f2 = transaction.query_portal(&portal, 2);
    let f3 = transaction.query_portal(&portal, 2);

    let (r1, r2, r3) = try_join!(f1, f2, f3).unwrap();

    assert_eq!(r1.len(), 2);
    assert_eq!(r1[0].get::<_, i32>(0), 1);
    assert_eq!(r1[0].get::<_, &str>(1), "alice");
    assert_eq!(r1[1].get::<_, i32>(0), 2);
    assert_eq!(r1[1].get::<_, &str>(1), "bob");

    assert_eq!(r2.len(), 1);
    assert_eq!(r2[0].get::<_, i32>(0), 3);
    assert_eq!(r2[0].get::<_, &str>(1), "charlie");

    assert_eq!(r3.len(), 0);
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn require_channel_binding() {
    connect_raw(test_config().channel_binding(ChannelBinding::Require))
        .await
        .err()
        .unwrap();
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn prefer_channel_binding() {
    connect_config(test_config().channel_binding(ChannelBinding::Prefer)).await;
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn disable_channel_binding() {
    connect_config(test_config().channel_binding(ChannelBinding::Disable)).await;
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn check_send() {
    fn is_send<T: Send>(_: &T) {}

    let f = connect();
    is_send(&f);
    let mut client = f.await;

    let f = client.prepare("SELECT $1::TEXT");
    is_send(&f);
    let stmt = f.await.unwrap();

    let f = client.query(&stmt, &[&"hello"]);
    is_send(&f);
    drop(f);

    let f = client.execute(&stmt, &[&"hello"]);
    is_send(&f);
    drop(f);

    let f = client.transaction();
    is_send(&f);
    let trans = f.await.unwrap();

    let f = trans.query(&stmt, &[&"hello"]);
    is_send(&f);
    drop(f);

    let f = trans.execute(&stmt, &[&"hello"]);
    is_send(&f);
    drop(f);
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn query_one() {
    let client = connect().await;

    client
        .batch_execute(
            "
                CREATE TEMPORARY TABLE foo (
                    name TEXT
                );
                INSERT INTO foo (name) VALUES ('alice'), ('bob'), ('carol');
            ",
        )
        .await
        .unwrap();

    client
        .query_one("SELECT * FROM foo WHERE name = 'dave'", &[])
        .await
        .err()
        .unwrap();
    client
        .query_one("SELECT * FROM foo WHERE name = 'alice'", &[])
        .await
        .unwrap();
    client
        .query_one("SELECT * FROM foo", &[])
        .await
        .err()
        .unwrap();
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn query_typed_one() {
    let client = connect().await;

    client
        .batch_execute(
            "
                CREATE TEMPORARY TABLE foo (
                    name TEXT,
                    age INT
                );
                INSERT INTO foo (name, age) VALUES ('alice', 20), ('bob', 30), ('carol', 40);
            ",
        )
        .await
        .unwrap();

    // should return exactly one row
    let row = client
        .query_typed_one(
            "SELECT name, age FROM foo WHERE name = $1 AND age = $2",
            &[(&"alice", Type::TEXT), (&20i32, Type::INT4)],
        )
        .await
        .unwrap();

    assert_eq!(row.get::<_, &str>(0), "alice");
    assert_eq!(row.get::<_, i32>(1), 20);

    // dave doesn't exist, hence should return no row
    client
        .query_typed_one(
            "SELECT * FROM foo WHERE name = $1",
            &[(&"dave", Type::TEXT)],
        )
        .await
        .err()
        .unwrap();

    // should return error if the number of rows returned is not exactly one
    client
        .query_typed_one("SELECT * FROM foo", &[])
        .await
        .err()
        .unwrap();

    // should be none because no row is returned
    client
        .query_typed_one(
            "INSERT INTO foo (name, age) VALUES ($1, $2)",
            &[(&"dave", Type::TEXT), (&45i32, Type::INT4)],
        )
        .await
        .err()
        .unwrap();
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn query_opt() {
    let client = connect().await;

    client
        .batch_execute(
            "
                CREATE TEMPORARY TABLE foo (
                    name TEXT
                );
                INSERT INTO foo (name) VALUES ('alice'), ('bob'), ('carol');
            ",
        )
        .await
        .unwrap();

    assert!(
        client
            .query_opt("SELECT * FROM foo WHERE name = 'dave'", &[])
            .await
            .unwrap()
            .is_none()
    );
    client
        .query_opt("SELECT * FROM foo WHERE name = 'alice'", &[])
        .await
        .unwrap()
        .unwrap();
    client
        .query_opt("SELECT * FROM foo", &[])
        .await
        .err()
        .unwrap();
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn query_typed_opt() {
    let client = connect().await;

    client
        .batch_execute(
            "
                CREATE TEMPORARY TABLE foo (
                    name TEXT,
                    age INT
                );
                INSERT INTO foo (name, age) VALUES ('alice', 20), ('bob', 30), ('carol', 40);
            ",
        )
        .await
        .unwrap();

    // should return exactly one row
    let row = client
        .query_typed_opt(
            "SELECT name, age FROM foo WHERE name = $1 AND age = $2",
            &[(&"alice", Type::TEXT), (&20i32, Type::INT4)],
        )
        .await
        .unwrap()
        .unwrap();

    assert_eq!(row.get::<_, &str>(0), "alice");
    assert_eq!(row.get::<_, i32>(1), 20);

    // dave doesn't exist, hence should return no row
    assert!(
        client
            .query_typed_opt(
                "SELECT * FROM foo WHERE name = $1",
                &[(&"dave", Type::TEXT)]
            )
            .await
            .unwrap()
            .is_none()
    );

    // should return error if the number of rows returned is not exactly one or zero
    client
        .query_typed_opt("SELECT * FROM foo", &[])
        .await
        .err()
        .unwrap();

    // should be none because no row is returned
    assert!(
        client
            .query_typed_opt(
                "INSERT INTO foo (name, age) VALUES ($1, $2)",
                &[(&"dave", Type::TEXT), (&45i32, Type::INT4)],
            )
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn deferred_constraint() {
    let client = connect().await;

    client
        .batch_execute(
            "
            CREATE TEMPORARY TABLE t (
                i INT,
                UNIQUE (i) DEFERRABLE INITIALLY DEFERRED
            );
        ",
        )
        .await
        .unwrap();

    client
        .execute("INSERT INTO t (i) VALUES (1)", &[])
        .await
        .unwrap();
    client
        .execute("INSERT INTO t (i) VALUES (1)", &[])
        .await
        .unwrap_err();
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn query_typed_no_transaction() {
    let client = connect().await;

    client
        .batch_execute(
            "
            CREATE TEMPORARY TABLE foo (
                name TEXT,
                age INT
            );
            INSERT INTO foo (name, age) VALUES ('alice', 20), ('bob', 30), ('carol', 40);
        ",
        )
        .await
        .unwrap();

    let rows: Vec<tokio_kingbase::Row> = client
        .query_typed(
            "SELECT name, age, 'literal', 5 FROM foo WHERE name <> $1 AND age < $2 ORDER BY age",
            &[(&"alice", Type::TEXT), (&50i32, Type::INT4)],
        )
        .await
        .unwrap();

    assert_eq!(rows.len(), 2);
    let first_row = &rows[0];
    assert_eq!(first_row.get::<_, &str>(0), "bob");
    assert_eq!(first_row.get::<_, i32>(1), 30);
    assert_eq!(first_row.get::<_, &str>(2), "literal");
    assert_eq!(first_row.get::<_, i32>(3), 5);

    let second_row = &rows[1];
    assert_eq!(second_row.get::<_, &str>(0), "carol");
    assert_eq!(second_row.get::<_, i32>(1), 40);
    assert_eq!(second_row.get::<_, &str>(2), "literal");
    assert_eq!(second_row.get::<_, i32>(3), 5);

    // Test for UPDATE that returns no data
    let updated_rows = client
        .query_typed("UPDATE foo set age = 33", &[])
        .await
        .unwrap();
    assert_eq!(updated_rows.len(), 0);
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn query_typed_with_transaction() {
    let mut client = connect().await;

    client
        .batch_execute(
            "
            CREATE TEMPORARY TABLE foo (
                name TEXT,
                age INT
            );
        ",
        )
        .await
        .unwrap();

    let transaction = client.transaction().await.unwrap();

    let rows: Vec<tokio_kingbase::Row> = transaction
        .query_typed(
            "INSERT INTO foo (name, age) VALUES ($1, $2), ($3, $4), ($5, $6) returning name, age",
            &[
                (&"alice", Type::TEXT),
                (&20i32, Type::INT4),
                (&"bob", Type::TEXT),
                (&30i32, Type::INT4),
                (&"carol", Type::TEXT),
                (&40i32, Type::INT4),
            ],
        )
        .await
        .unwrap();
    let inserted_values: Vec<(String, i32)> = rows
        .iter()
        .map(|row| (row.get::<_, String>(0), row.get::<_, i32>(1)))
        .collect();
    assert_eq!(
        inserted_values,
        [
            ("alice".to_string(), 20),
            ("bob".to_string(), 30),
            ("carol".to_string(), 40)
        ]
    );

    let rows: Vec<tokio_kingbase::Row> = transaction
        .query_typed(
            "SELECT name, age, 'literal', 5 FROM foo WHERE name <> $1 AND age < $2 ORDER BY age",
            &[(&"alice", Type::TEXT), (&50i32, Type::INT4)],
        )
        .await
        .unwrap();

    assert_eq!(rows.len(), 2);
    let first_row = &rows[0];
    assert_eq!(first_row.get::<_, &str>(0), "bob");
    assert_eq!(first_row.get::<_, i32>(1), 30);
    assert_eq!(first_row.get::<_, &str>(2), "literal");
    assert_eq!(first_row.get::<_, i32>(3), 5);

    let second_row = &rows[1];
    assert_eq!(second_row.get::<_, &str>(0), "carol");
    assert_eq!(second_row.get::<_, i32>(1), 40);
    assert_eq!(second_row.get::<_, &str>(2), "literal");
    assert_eq!(second_row.get::<_, i32>(3), 5);

    // Test for UPDATE that returns no data
    let updated_rows = transaction
        .query_typed("UPDATE foo set age = 33", &[])
        .await
        .unwrap();
    assert_eq!(updated_rows.len(), 0);
}

#[tokio::test]
#[ignore = "requires KINGBASE_TEST_URL"]
async fn query_scalar() {
    let client = connect().await;
    client
        .batch_execute(
            "
            CREATE TEMPORARY TABLE person (
                id serial,
                name text NOT NULL,
                age integer
            );
            INSERT INTO person (name, age) VALUES ('steven', 18);
            INSERT INTO person (name, age) VALUES ('fred', 20);
            INSERT INTO person (name, age) VALUES ('john', NULL);
            ",
        )
        .await
        .unwrap();

    let ages: Vec<i32> = client
        .query_scalar(
            "SELECT age FROM person WHERE name = ANY($1)",
            &[&vec!["steven", "fred"]],
        )
        .await
        .unwrap();
    assert_eq!(ages, vec![18, 20]);

    let error: Error = client
        .query_scalar::<Vec<i32>, _>("SELECT name, age FROM person", &[])
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("query returned an unexpected number of columns")
    );

    let ages: Vec<Option<i32>> = client
        .query_scalar("SELECT age FROM person", &[])
        .await
        .unwrap();
    assert_eq!(ages, vec![Some(18), Some(20), None]);

    let age: i32 = client
        .query_one_scalar("SELECT age FROM person WHERE name = $1", &[&"steven"])
        .await
        .unwrap();
    assert_eq!(age, 18);

    let age: Option<i32> = client
        .query_one_scalar("SELECT age FROM person WHERE name = $1", &[&"john"])
        .await
        .unwrap();
    assert_eq!(age, None);

    let age: Option<i32> = client
        .query_opt_scalar("SELECT age FROM person WHERE name = $1", &[&"bill"])
        .await
        .unwrap();
    assert_eq!(age, None);

    let age: Option<i32> = client
        .query_opt_scalar("SELECT age FROM person WHERE name = $1", &[&"fred"])
        .await
        .unwrap();
    assert_eq!(age, Some(20));
}
