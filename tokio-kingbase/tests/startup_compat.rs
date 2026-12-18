#![cfg(feature = "runtime")]

use bytes::{BufMut, BytesMut};
use std::error::Error as _;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::sync::oneshot;
use tokio_kingbase::config::SslMode;
use tokio_kingbase::types::{ToSql, Type};
use tokio_kingbase::{CallParameterDirection, CompatibleMode, Config, NoTls, Row};

async fn send(stream: &mut DuplexStream, tag: u8, body: &[u8]) {
    stream.write_u8(tag).await.unwrap();
    stream.write_u32(4 + body.len() as u32).await.unwrap();
    stream.write_all(body).await.unwrap();
}

async fn receive_body(stream: &mut DuplexStream) -> Vec<u8> {
    let length = stream.read_u32().await.unwrap();
    assert!((4..=65_536).contains(&length));
    let mut body = vec![0; length as usize - 4];
    stream.read_exact(&mut body).await.unwrap();
    body
}

async fn settings_row(stream: &mut DuplexStream, name: &str, value: &str) {
    send_data_row(stream, &[name.as_bytes(), value.as_bytes()]).await;
}

async fn send_data_row(stream: &mut DuplexStream, fields: &[&[u8]]) {
    send_nullable_data_row(stream, fields.iter().copied().map(Some)).await;
}

async fn send_nullable_data_row<'a>(
    stream: &mut DuplexStream,
    fields: impl ExactSizeIterator<Item = Option<&'a [u8]>>,
) {
    let mut row = BytesMut::new();
    row.put_u16(fields.len() as u16);
    for field in fields {
        if let Some(field) = field {
            row.put_u32(field.len() as u32);
            row.extend_from_slice(field);
        } else {
            row.put_i32(-1);
        }
    }
    send(stream, b'D', &row).await;
}

async fn describe_rows(stream: &mut DuplexStream, fields: &[(&str, u32)], format: u16) {
    let mut columns = BytesMut::new();
    columns.put_u16(fields.len() as u16);
    for (name, oid) in fields {
        columns.extend_from_slice(name.as_bytes());
        columns.put_u8(0);
        columns.put_u32(0); // table OID
        columns.put_u16(0); // column number
        columns.put_u32(*oid);
        columns.put_i16(-1); // variable length
        columns.put_i32(-1); // type modifier
        columns.put_u16(format);
    }
    send(stream, b'T', &columns).await;
}

async fn receive(stream: &mut DuplexStream, expected: u8) -> Vec<u8> {
    let mut tag = stream.read_u8().await.unwrap();
    while tag == b'C' {
        // The client closes temporary catalog statements as soon as it drops them.
        receive_body(stream).await;
        assert_eq!(stream.read_u8().await.unwrap(), b'S');
        receive_body(stream).await;
        send(stream, b'3', &[]).await;
        send(stream, b'Z', b"I").await;
        tag = stream.read_u8().await.unwrap();
    }
    assert_eq!(tag, expected);
    receive_body(stream).await
}

async fn startup_in_mode(server: &mut DuplexStream, mode: &str) {
    receive_body(server).await;
    send(server, b'R', &0_u32.to_be_bytes()).await;
    send(server, b'Z', b"I").await;
    receive(server, b'Q').await;
    let text = Type::TEXT.oid();
    describe_rows(server, &[("name", text), ("setting", text)], 0).await;
    settings_row(server, "database_mode", mode).await;
    send(server, b'C', b"SELECT 1\0").await;
    send(server, b'Z', b"I").await;
}

#[tokio::test]
async fn oracle_backquote_setting_is_available_with_or_without_parameter_status() {
    for (enabled, advertised) in [(true, false), (true, true), (false, false)] {
        tokio::time::timeout(
            Duration::from_secs(5),
            check_backquote_mode(enabled, advertised),
        )
        .await
        .unwrap();
    }
}

async fn check_backquote_mode(enabled: bool, advertised: bool) {
    let (client_stream, mut server) = tokio::io::duplex(4096);
    let (prepared, finished) = oneshot::channel();
    let (setting, expected_sql, parameter_count) = if enabled {
        ("on", "SELECT `a:b` FROM t WHERE id = $1;", 1)
    } else {
        ("off", "SELECT `a$1` FROM t WHERE id = $2;", 2)
    };
    let task = tokio::spawn(async move {
        receive_body(&mut server).await;
        send(&mut server, b'R', &0_u32.to_be_bytes()).await;
        if advertised {
            send(&mut server, b'S', b"enable_backquote\0on\0").await;
        }
        send(&mut server, b'Z', b"I").await;

        assert_eq!(server.read_u8().await.unwrap(), b'Q');
        let probe = receive_body(&mut server).await;
        let probe = std::str::from_utf8(&probe).unwrap();
        assert!(probe.contains("name = 'enable_backquote'"));

        let text = Type::TEXT.oid();
        describe_rows(&mut server, &[("name", text), ("setting", text)], 0).await;
        settings_row(&mut server, "database_mode", "oracle").await;
        settings_row(&mut server, "enable_backquote", setting).await;
        send(&mut server, b'C', b"SELECT 2\0").await;
        send(&mut server, b'Z', b"I").await;

        assert_eq!(server.read_u8().await.unwrap(), b'P');
        let body = receive_body(&mut server).await;
        let mut sections = body.splitn(3, |byte| *byte == 0);
        sections.next().unwrap(); // statement name
        let query = sections.next().unwrap();
        let types = sections.next().unwrap();
        assert_eq!(query, expected_sql.as_bytes());
        assert_eq!(
            u16::from_be_bytes(types[..2].try_into().unwrap()),
            parameter_count
        );

        send(&mut server, b'1', &[]).await;
        send(&mut server, b't', types).await;
        send(&mut server, b'n', &[]).await;
        send(&mut server, b'Z', b"I").await;
        finished.await.unwrap();
    });

    let mut config = Config::new();
    config.user("tester").ssl_mode(SslMode::Disable);
    let (client, connection) = config.connect_raw(client_stream, NoTls).await.unwrap();
    assert_eq!(client.compatible_mode(), CompatibleMode::Oracle);
    assert_eq!(
        client
            .kingbase_server_setting("enable_backquote")
            .as_deref(),
        Some(setting)
    );
    let connection = tokio::spawn(connection);
    let types = vec![Type::INT4; usize::from(parameter_count)];
    let statement = client
        .prepare_typed("SELECT `a:b` FROM t WHERE id = :id;", &types)
        .await
        .unwrap();
    assert_eq!(statement.params(), types);
    prepared.send(()).unwrap();
    task.await.unwrap();
    connection.abort();
}

async fn send_parameter_types(server: &mut DuplexStream, types: &[u32]) {
    let mut message = BytesMut::new();
    message.put_u16(types.len() as u16);
    for oid in types {
        message.put_u32(*oid);
    }
    send(server, b't', &message).await;
}

async fn prepare_type_catalog(server: &mut DuplexStream) {
    let body = receive(server, b'P').await;
    let (sql, oids) = parse_fields(&body);
    assert!(
        std::str::from_utf8(sql)
            .unwrap()
            .contains("pg_catalog.pg_type")
    );
    assert!(oids.is_empty());
    receive(server, b'D').await;
    receive(server, b'S').await;
    let text = Type::TEXT.oid();
    let oid = Type::OID.oid();
    send(server, b'1', &[]).await;
    send_parameter_types(server, &[oid]).await;
    describe_rows(
        server,
        &[
            ("typname", text),
            ("typtype", Type::CHAR.oid()),
            ("typelem", oid),
            ("rngsubtype", oid),
            ("typbasetype", oid),
            ("nspname", text),
            ("typrelid", oid),
        ],
        0,
    )
    .await;
    send(server, b'Z', b"I").await;
}

async fn send_catalog_type(server: &mut DuplexStream, name: &[u8], schema: &[u8]) {
    send(server, b'2', &[]).await;
    send_nullable_data_row(
        server,
        [
            Some(name),
            Some(b"b"),
            Some(&[0; 4]),
            None,
            Some(&[0; 4]),
            Some(schema),
            Some(&[0; 4]),
        ]
        .into_iter(),
    )
    .await;
    send(server, b'C', b"SELECT 1\0").await;
    send(server, b'Z', b"I").await;
}

fn parse_fields(body: &[u8]) -> (&[u8], Vec<u32>) {
    let mut sections = body.splitn(3, |byte| *byte == 0);
    sections.next().unwrap(); // statement name
    let sql = sections.next().unwrap();
    let types = sections.next().unwrap();
    let count = u16::from_be_bytes(types[..2].try_into().unwrap()) as usize;
    assert_eq!(types.len(), 2 + 4 * count);
    let oids = types[2..]
        .chunks_exact(4)
        .map(|oid| u32::from_be_bytes(oid.try_into().unwrap()))
        .collect();
    (sql, oids)
}

async fn serve_call_catalog(server: &mut DuplexStream) {
    start_call_catalog(server).await;
    finish_call_catalog(server, b"iob").await;
}

async fn start_call_catalog(server: &mut DuplexStream) {
    start_direction_catalog(server, "pg_catalog.pg_proc").await;
}

async fn start_direction_catalog(server: &mut DuplexStream, catalog: &str) {
    let body = receive(server, b'P').await;
    let (sql, oids) = parse_fields(&body);
    assert!(std::str::from_utf8(sql).unwrap().contains(catalog));
    assert_eq!(oids, [Type::TEXT.oid()]);
    receive(server, b'D').await;
    receive(server, b'S').await;
    send(server, b'1', &[]).await;
    send_parameter_types(server, &[Type::TEXT.oid()]).await;
    describe_rows(
        server,
        &[
            ("proallargtypes", Type::OID_ARRAY.oid()),
            ("proargmodes", Type::CHAR_ARRAY.oid()),
        ],
        0,
    )
    .await;
    send(server, b'Z', b"I").await;

    receive(server, b'B').await;
    receive(server, b'E').await;
    receive(server, b'S').await;
}

async fn finish_call_catalog(server: &mut DuplexStream, argument_modes: &[u8]) {
    send(server, b'2', &[]).await;
    send_call_signature(server, argument_modes).await;
    finish_query(server, b"SELECT 1\0").await;
}

async fn send_call_signature(server: &mut DuplexStream, argument_modes: &[u8]) {
    let mut types = BytesMut::new();
    let mut modes = BytesMut::new();
    vec![Type::INT4.oid(); argument_modes.len()]
        .as_slice()
        .to_sql_checked(&Type::OID_ARRAY, &mut types)
        .unwrap();
    argument_modes
        .iter()
        .map(|&mode| mode as i8)
        .collect::<Vec<_>>()
        .as_slice()
        .to_sql_checked(&Type::CHAR_ARRAY, &mut modes)
        .unwrap();
    send_data_row(server, &[&types, &modes]).await;
}

fn assert_call_outputs(row: &Row) {
    assert_eq!(
        row.columns()
            .iter()
            .map(|column| column.name())
            .collect::<Vec<_>>(),
        ["result", "acc"]
    );
    assert_eq!(row.get::<_, i32>("result"), 14);
    assert_eq!(row.get::<_, i32>("acc"), 17);
}

#[tokio::test]
async fn oracle_call_sends_direction_bits_and_reads_ordered_outputs() {
    for typed in [false, true] {
        tokio::time::timeout(Duration::from_secs(5), check_call_outputs(typed))
            .await
            .unwrap();
    }
}

async fn check_call_outputs(typed: bool) {
    let (client_stream, mut server) = tokio::io::duplex(4096);
    let (called, finished) = oneshot::channel();
    let task = tokio::spawn(async move {
        startup_in_mode(&mut server, "oracle").await;
        serve_call_catalog(&mut server).await;

        let body = receive(&mut server, b'P').await;
        let (sql, oids) = parse_fields(&body);
        let int = Type::INT4.oid();
        assert_eq!(sql, b"CALL p($1, $2, $3)");
        assert_eq!(oids, [int, int | (1 << 30), int | (3 << 29)]);
        let outputs = [("result", int), ("acc", int)];
        if typed {
            receive(&mut server, b'B').await;
            receive(&mut server, b'D').await;
        } else {
            receive(&mut server, b'D').await;
            receive(&mut server, b'S').await;
            send(&mut server, b'1', &[]).await;
            send_parameter_types(&mut server, &[int; 3]).await;
            describe_rows(&mut server, &outputs, 0).await;
            send(&mut server, b'Z', b"I").await;
            receive(&mut server, b'B').await;
        }
        receive(&mut server, b'E').await;
        receive(&mut server, b'S').await;
        if typed {
            send(&mut server, b'1', &[]).await;
        }
        send(&mut server, b'2', &[]).await;
        if typed {
            send_parameter_types(&mut server, &[int; 3]).await;
            describe_rows(&mut server, &outputs, 1).await;
        }
        send_data_row(&mut server, &[&14_i32.to_be_bytes(), &17_i32.to_be_bytes()]).await;
        send(&mut server, b'C', b"CALL\0").await;
        send(&mut server, b'Z', b"I").await;
        finished.await.unwrap();
    });

    let mut config = Config::new();
    config.user("tester").ssl_mode(SslMode::Disable);
    let (client, connection) = config.connect_raw(client_stream, NoTls).await.unwrap();
    let connection = tokio::spawn(connection);
    let out = None::<i32>;
    let sql = "CALL p($1, $2, $3)";
    let row = if typed {
        client
            .query_typed_one(
                sql,
                &[
                    (&7_i32, Type::INT4),
                    (&out, Type::INT4),
                    (&10_i32, Type::INT4),
                ],
            )
            .await
            .unwrap()
    } else {
        let statement = client.prepare_typed(sql, &[Type::INT4; 3]).await.unwrap();
        client
            .query_one(&statement, &[&7_i32, &out, &10_i32])
            .await
            .unwrap()
    };
    assert_call_outputs(&row);
    called.send(()).unwrap();
    task.await.unwrap();
    connection.abort();
}

#[tokio::test]
async fn failed_and_cancelled_prepares_close_their_named_statements() {
    tokio::time::timeout(Duration::from_secs(5), check_failed_prepares())
        .await
        .unwrap();
}

async fn check_failed_prepares() {
    let (client_stream, mut server) = tokio::io::duplex(4096);
    let (catalog_requested, request_seen) = oneshot::channel();
    let (tested, finished) = oneshot::channel();
    let task = tokio::spawn(async move {
        startup_in_mode(&mut server, "oracle").await;

        let mut catalog_requested = Some(catalog_requested);
        for attempt in 0..4 {
            let body = receive(&mut server, b'P').await;
            let name = body.split(|byte| *byte == 0).next().unwrap();
            assert!(!name.is_empty());
            assert_eq!(parse_fields(&body).0, b"SELECT note FROM orders");
            receive(&mut server, b'D').await;
            receive(&mut server, b'S').await;
            send(&mut server, b'1', &[]).await;
            send_parameter_types(&mut server, &[]).await;
            describe_rows(&mut server, &[("note", Type::ORACLE_SYS_DATE.oid())], 0).await;
            send(&mut server, b'Z', b"I").await;

            if attempt == 0 {
                prepare_type_catalog(&mut server).await;
            }
            receive(&mut server, b'B').await;
            receive(&mut server, b'E').await;
            receive(&mut server, b'S').await;

            if attempt == 3 {
                // Keep the result pending until the caller has cancelled preparation.
                catalog_requested.take().unwrap().send(()).unwrap();
            } else {
                send_catalog_type(&mut server, b"wrong_type", b"sys").await;
            }

            assert_eq!(server.read_u8().await.unwrap(), b'C');
            let close = receive_body(&mut server).await;
            assert_eq!(close[0], b'S');
            assert_eq!(&close[1..close.len() - 1], name);
            receive(&mut server, b'S').await;
            if attempt == 3 {
                send(&mut server, b'2', &[]).await;
                send(&mut server, b'C', b"SELECT 0\0").await;
                send(&mut server, b'Z', b"I").await;
            }
            send(&mut server, b'3', &[]).await;
            send(&mut server, b'Z', b"I").await;
        }
        finished.await.unwrap();
    });

    let mut config = Config::new();
    config.user("tester").ssl_mode(SslMode::Disable);
    let (client, connection) = config.connect_raw(client_stream, NoTls).await.unwrap();
    let connection = tokio::spawn(connection);
    let sql = "SELECT note FROM orders";
    for _ in 0..3 {
        let error = client.prepare(sql).await.unwrap_err();
        assert!(
            error
                .source()
                .unwrap()
                .to_string()
                .contains("catalog contains sys.wrong_type instead")
        );
    }
    {
        let prepare = client.prepare(sql);
        tokio::pin!(prepare);
        tokio::select! {
            result = &mut prepare => panic!("preparation completed before cancellation: {result:?}"),
            result = request_seen => result.unwrap(),
        }
    }
    tested.send(()).unwrap();
    task.await.unwrap();
    connection.abort();
}

#[tokio::test]
async fn sqlserver_resolves_a_colliding_dynamic_oid_from_pg_type() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let (client_stream, mut server) = tokio::io::duplex(4096);
        let (prepared, finished) = oneshot::channel();
        let task = tokio::spawn(async move {
            startup_in_mode(&mut server, "sqlserver").await;
            let body = receive(&mut server, b'P').await;
            assert_eq!(parse_fields(&body).0, b"SELECT custom_value FROM t");
            receive(&mut server, b'D').await;
            receive(&mut server, b'S').await;
            send(&mut server, b'1', &[]).await;
            send_parameter_types(&mut server, &[]).await;
            assert_eq!(Type::SQLSERVER_UNIQUEIDENTIFIER_ARRAY.oid(), 12974);
            describe_rows(&mut server, &[("custom_value", 12974)], 0).await;
            send(&mut server, b'Z', b"I").await;

            prepare_type_catalog(&mut server).await;
            receive(&mut server, b'B').await;
            receive(&mut server, b'E').await;
            receive(&mut server, b'S').await;
            send_catalog_type(&mut server, b"custom_type", b"public").await;
            finished.await.unwrap();
        });

        let mut config = Config::new();
        config.user("tester").ssl_mode(SslMode::Disable);
        let (client, connection) = config.connect_raw(client_stream, NoTls).await.unwrap();
        let connection = tokio::spawn(connection);
        let statement = client.prepare("SELECT custom_value FROM t").await.unwrap();
        let ty = statement.columns()[0].type_();
        assert_eq!(ty.oid(), 12974);
        assert_eq!(ty.name(), "custom_type");
        assert_eq!(ty.schema(), "public");
        assert!(matches!(ty.kind(), tokio_kingbase::types::Kind::Simple));
        prepared.send(()).unwrap();
        task.await.unwrap();
        connection.abort();
    })
    .await
    .unwrap();
}

async fn receive_typed_query(server: &mut DuplexStream, sql: &str, oids: &[u32]) {
    let body = receive(server, b'P').await;
    assert_eq!(parse_fields(&body), (sql.as_bytes(), oids.to_vec()));
    for tag in [b'B', b'D', b'E', b'S'] {
        receive(server, tag).await;
    }
}

async fn send_typed_result_header(server: &mut DuplexStream, columns: &[(&str, u32)]) {
    send(server, b'1', &[]).await;
    send(server, b'2', &[]).await;
    if columns.is_empty() {
        send(server, b'n', &[]).await;
    } else {
        describe_rows(server, columns, 1).await;
    }
}

async fn finish_query(server: &mut DuplexStream, command: &[u8]) {
    send(server, b'C', command).await;
    send(server, b'Z', b"I").await;
}

#[tokio::test]
async fn typed_query_reads_large_results_with_cold_and_warm_type_caches() {
    for batch_size in [1, 64] {
        tokio::time::timeout(
            Duration::from_secs(10),
            check_large_typed_result(batch_size),
        )
        .await
        .unwrap();
    }
}

async fn check_large_typed_result(batch_size: usize) {
    const ROWS: usize = 10_000;
    const TEXT_SQL: &str = "SELECT note FROM orders WHERE id BETWEEN 1 AND 10000";
    const INT_SQL: &str = "SELECT id FROM orders WHERE id BETWEEN 1 AND 10000";
    let (transport, mut server) = tokio::io::duplex(4096);
    let (done, finished) = oneshot::channel();
    let task = tokio::spawn(async move {
        startup_in_mode(&mut server, "sqlserver").await;
        let nvarchar = Type::SQLSERVER_NVARCHAR.oid();
        let int4 = Type::INT4.oid();
        let start = std::time::Instant::now();
        for (index, (sql, column, oid)) in [
            (TEXT_SQL, "note", nvarchar),
            (TEXT_SQL, "note", nvarchar),
            (INT_SQL, "id", int4),
            (TEXT_SQL, "note", nvarchar),
        ]
        .into_iter()
        .enumerate()
        {
            if index == 3 {
                let body = receive(&mut server, b'P').await;
                assert_eq!(parse_fields(&body).0, TEXT_SQL.as_bytes());
                receive(&mut server, b'D').await;
                receive(&mut server, b'S').await;
                send(&mut server, b'1', &[]).await;
                send_parameter_types(&mut server, &[]).await;
                describe_rows(&mut server, &[(column, oid)], 0).await;
                send(&mut server, b'Z', b"I").await;
                for tag in [b'B', b'E', b'S'] {
                    receive(&mut server, tag).await;
                }
                send_catalog_type(&mut server, b"nvarchar", b"sys").await;
                for tag in [b'B', b'E', b'S'] {
                    receive(&mut server, tag).await;
                }
                send(&mut server, b'2', &[]).await;
            } else {
                receive_typed_query(&mut server, sql, &[]).await;
                send_typed_result_header(&mut server, &[(column, oid)]).await;
            }
            if index == 0 {
                eprintln!("first typed row description at {:?}", start.elapsed());
            }

            for batch_start in (0..ROWS).step_by(batch_size) {
                let mut packet = BytesMut::new();
                for row in batch_start..ROWS.min(batch_start + batch_size) {
                    let number = (row as i32).to_be_bytes();
                    let text = row.to_string();
                    let raw = if oid == int4 {
                        &number[..]
                    } else {
                        text.as_bytes()
                    };
                    packet.put_u8(b'D');
                    packet.put_u32(10 + raw.len() as u32);
                    packet.put_u16(1);
                    packet.put_u32(raw.len() as u32);
                    packet.extend_from_slice(raw);
                }
                server.write_all(&packet).await.unwrap();
                tokio::task::yield_now().await;
            }
            finish_query(&mut server, b"SELECT 10000\0").await;
            if index == 0 {
                prepare_type_catalog(&mut server).await;
                eprintln!("catalog request read at {:?}", start.elapsed());
                for tag in [b'B', b'E', b'S'] {
                    receive(&mut server, tag).await;
                }
                send_catalog_type(&mut server, b"nvarchar", b"sys").await;
            }
        }
        finished.await.unwrap();
    });
    let mut config = Config::new();
    config.user("tester").ssl_mode(SslMode::Disable);
    let (client, connection) = config.connect_raw(transport, NoTls).await.unwrap();
    let connection = tokio::spawn(connection);

    let start = std::time::Instant::now();
    for mode in ["cold", "warm", "int4", "prepared"] {
        let rows = match mode {
            "int4" => client.query_typed(INT_SQL, &[]).await.unwrap(),
            "prepared" => {
                client.clear_type_cache();
                let stmt = client.prepare(TEXT_SQL).await.unwrap();
                client.query(&stmt, &[]).await.unwrap()
            }
            _ => client.query_typed(TEXT_SQL, &[]).await.unwrap(),
        };
        assert_eq!(rows.len(), ROWS, "{mode}, batch size {batch_size}");
        for (index, row) in rows.into_iter().enumerate() {
            if mode == "int4" {
                assert_eq!(row.get::<_, i32>(0), index as i32);
            } else {
                assert_eq!(row.get::<_, &str>(0), index.to_string());
            }
        }
        eprintln!("{mode} returned {ROWS} rows at {:?}", start.elapsed());
    }
    done.send(()).unwrap();
    task.await.unwrap();
    connection.abort();
}

#[tokio::test]
async fn typed_call_is_submitted_before_later_reads_while_probing_directions() {
    for concurrent in [true, false] {
        tokio::time::timeout(Duration::from_secs(5), check_typed_call_order(concurrent))
            .await
            .unwrap();
    }
}

async fn check_typed_call_order(concurrent: bool) {
    const WRITE: &str = "CALL mark_paid($1)";
    const READ: &str = "SELECT status FROM orders WHERE id = $1";
    let (transport, mut server) = tokio::io::duplex(4096);
    let (later_polled, read_polled) = oneshot::channel();
    let (done, finished) = oneshot::channel();
    let task = tokio::spawn(async move {
        startup_in_mode(&mut server, "oracle").await;
        start_call_catalog(&mut server).await;
        read_polled.await.unwrap();
        // The catalog response is deliberately held back until after the
        // application has polled both futures in the concurrent case.
        assert!(
            tokio::time::timeout(Duration::from_millis(20), server.read_u8())
                .await
                .is_err()
        );
        finish_call_catalog(&mut server, b"i").await;
        let oid = Type::INT4.oid();
        receive_typed_query(&mut server, WRITE, &[oid]).await;
        send_typed_result_header(&mut server, &[]).await;
        finish_query(&mut server, b"CALL\0").await;
        receive_typed_query(&mut server, READ, &[oid]).await;
        send_typed_result_header(&mut server, &[("status", Type::TEXT.oid())]).await;
        send_data_row(&mut server, &[b"paid"]).await;
        finish_query(&mut server, b"SELECT 1\0").await;
        finished.await.unwrap();
    });
    let mut config = Config::new();
    config.user("tester").ssl_mode(SslMode::Disable);
    let (client, connection) = config.connect_raw(transport, NoTls).await.unwrap();
    let connection = tokio::spawn(connection);
    let params: &[(&(dyn ToSql + Sync), Type)] = &[(&42_i32, Type::INT4)];
    let row = if concurrent {
        let write = client.query_typed(WRITE, params);
        let read = client.query_typed_one(READ, params);
        tokio::pin!(write, read);
        assert!(futures_util::poll!(&mut write).is_pending());
        assert!(futures_util::poll!(&mut read).is_pending());
        later_polled.send(()).unwrap();
        futures_util::future::try_join(write, read).await.unwrap().1
    } else {
        later_polled.send(()).unwrap();
        client.query_typed(WRITE, params).await.unwrap();
        client.query_typed_one(READ, params).await.unwrap()
    };
    assert_eq!(row.get::<_, &str>(0), "paid");
    done.send(()).unwrap();
    task.await.unwrap();
    connection.abort();
}

#[tokio::test]
async fn explicit_call_directions_bypass_catalog_and_cover_package_names() {
    tokio::time::timeout(Duration::from_secs(5), check_explicit_call_directions())
        .await
        .unwrap();
}

async fn check_explicit_call_directions() {
    const PLAIN: &str = "CALL record_id($1)";
    const PACKAGE: &str = "CALL app.order_pkg.record_id($1, $2, $3)";
    let (transport, mut server) = tokio::io::duplex(4096);
    let (done, finished) = oneshot::channel();
    let task = tokio::spawn(async move {
        startup_in_mode(&mut server, "oracle").await;
        let int = Type::INT4.oid();

        start_call_catalog(&mut server).await;
        send(&mut server, b'2', &[]).await;
        send(
            &mut server,
            b'E',
            b"SERROR\0C42501\0Mprocedure catalog permission denied\0\0",
        )
        .await;
        send(&mut server, b'Z', b"I").await;

        let parse = receive(&mut server, b'P').await;
        assert_eq!(parse_fields(&parse), (PLAIN.as_bytes(), vec![int]));
        receive(&mut server, b'D').await;
        receive(&mut server, b'S').await;
        send(&mut server, b'1', &[]).await;
        send_parameter_types(&mut server, &[int]).await;
        send(&mut server, b'n', &[]).await;
        send(&mut server, b'Z', b"I").await;

        // A missing or ambiguous catalog match leaves the parameter OID unchanged.
        start_call_catalog(&mut server).await;
        send(&mut server, b'2', &[]).await;
        finish_query(&mut server, b"SELECT 0\0").await;
        receive_typed_query(&mut server, PLAIN, &[int]).await;
        send_typed_result_header(&mut server, &[]).await;
        finish_query(&mut server, b"CALL\0").await;

        for probing in [true, false] {
            if probing {
                start_direction_catalog(&mut server, "pg_catalog.sys_get_package_function_detail")
                    .await;
                finish_call_catalog(&mut server, b"iob").await;
            } else {
                // The intermediate automatic call sees a longer overload with
                // the same input types. Only the explicit call may send Parse.
                start_direction_catalog(&mut server, "pg_catalog.sys_get_package_function_detail")
                    .await;
                send(&mut server, b'2', &[]).await;
                send_call_signature(&mut server, b"iob").await;
                send_call_signature(&mut server, b"iobi").await;
                finish_query(&mut server, b"SELECT 2\0").await;
            }
            receive_typed_query(
                &mut server,
                PACKAGE,
                &[int, int | (1 << 30), int | (3 << 29)],
            )
            .await;
            send_typed_result_header(&mut server, &[("result", int), ("acc", int)]).await;
            send_data_row(&mut server, &[&14_i32.to_be_bytes(), &17_i32.to_be_bytes()]).await;
            finish_query(&mut server, b"CALL\0").await;
        }

        finished.await.unwrap();
    });
    let mut config = Config::new();
    config.user("tester").ssl_mode(SslMode::Disable);
    let (client, connection) = config.connect_raw(transport, NoTls).await.unwrap();
    let connection = tokio::spawn(connection);
    let error = client
        .prepare_typed(PLAIN, &[Type::INT4])
        .await
        .unwrap_err();
    assert_eq!(
        error.code(),
        Some(&tokio_kingbase::error::SqlState::INSUFFICIENT_PRIVILEGE)
    );
    assert!(
        error
            .to_string()
            .contains("CALL parameter direction probe failed")
    );

    let input = CallParameterDirection::In;
    let stmt = client
        .prepare_typed_with_directions(PLAIN, &[Type::INT4], &[input])
        .await
        .unwrap();
    assert_eq!(stmt.params(), &[Type::INT4]);

    assert!(
        client
            .query_typed(PLAIN, &[(&7_i32, Type::INT4)])
            .await
            .unwrap()
            .is_empty()
    );
    let out = None::<i32>;
    let params: &[(&(dyn ToSql + Sync), Type)] = &[
        (&7_i32, Type::INT4),
        (&out, Type::INT4),
        (&10_i32, Type::INT4),
    ];
    let inferred = client.query_typed_one(PACKAGE, params).await.unwrap();
    assert_call_outputs(&inferred);
    let unresolved = client.query_typed_one(PACKAGE, params).await.unwrap_err();
    let detail = unresolved.source().unwrap().to_string();
    assert!(detail.contains("omitted arguments"), "{unresolved:?}");
    let rows = client
        .query_typed_with_directions(
            PACKAGE,
            params,
            &[
                input,
                CallParameterDirection::Out,
                CallParameterDirection::InOut,
            ],
        )
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_call_outputs(&rows[0]);
    done.send(()).unwrap();
    task.await.unwrap();
    connection.abort();
}
