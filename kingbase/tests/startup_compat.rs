#[allow(dead_code)]
#[path = "../../tokio-kingbase/tests/support/mac_auth.rs"]
mod wire;

use kingbase::error::SqlState;
use kingbase::types::{Type, TypeSystem};
use kingbase::{Client, CompatibleMode, CompatibleModeProbe, NoTls};
use std::error::Error;
use std::io::Read;
use std::thread::JoinHandle;

#[derive(Clone, Copy)]
enum ProbeResponse {
    Mode(Option<&'static str>),
    Rejected { after_row: bool },
}

fn server_with_mode(
    response: ProbeResponse,
    prepared_sql: Option<&'static str>,
) -> (u16, JoinHandle<()>) {
    wire::server(move |stream| {
        wire::request(stream, 0);
        wire::send(stream, b'Z', b"I");
        let probe = wire::receive(stream, b'Q');
        assert!(std::str::from_utf8(&probe).unwrap().contains("pg_settings"));

        let mode = match response {
            ProbeResponse::Mode(mode) => mode,
            ProbeResponse::Rejected { after_row: true } => Some("mysql"),
            ProbeResponse::Rejected { after_row: false } => None,
        };
        if !matches!(response, ProbeResponse::Rejected { after_row: false }) {
            let mut columns = 2_u16.to_be_bytes().to_vec();
            for name in [b"name\0".as_slice(), b"setting\0"] {
                columns.extend_from_slice(name);
                columns.extend_from_slice(&[0; 6]); // table OID and column number
                columns.extend_from_slice(&25_u32.to_be_bytes()); // text OID
                columns.extend_from_slice(&[0xff; 6]); // variable length and no modifier
                columns.extend_from_slice(&[0; 2]); // text format
            }
            wire::send(stream, b'T', &columns);
            if let Some(mode) = mode {
                let mut row = 2_u16.to_be_bytes().to_vec();
                for field in ["database_mode", mode] {
                    row.extend_from_slice(&(field.len() as u32).to_be_bytes());
                    row.extend_from_slice(field.as_bytes());
                }
                wire::send(stream, b'D', &row);
            }
        }
        match response {
            ProbeResponse::Mode(None) => wire::send(stream, b'C', b"SELECT 0\0"),
            ProbeResponse::Mode(Some(_)) => wire::send(stream, b'C', b"SELECT 1\0"),
            ProbeResponse::Rejected { .. } => {
                wire::send(
                    stream,
                    b'E',
                    b"SERROR\0C42501\0Mprobe permission denied\0\0",
                );
            }
        }
        wire::send(stream, b'Z', b"I");

        if let Some(expected) = prepared_sql {
            let body = wire::receive(stream, b'P');
            let mut sections = body.splitn(3, |byte| *byte == 0);
            sections.next().unwrap(); // statement name
            assert_eq!(sections.next().unwrap(), expected.as_bytes());
            let types = sections.next().unwrap();
            assert_eq!(types[..2], 1_u16.to_be_bytes());
            wire::receive(stream, b'D');
            wire::receive(stream, b'S');
            wire::send(stream, b'1', &[]);
            wire::send(stream, b't', types);
            wire::send(stream, b'n', &[]);
            wire::send(stream, b'Z', b"I");
        }
        let _ = stream.read(&mut [0; 1]).unwrap();
    })
}

fn connection_string(port: u16) -> String {
    format!("host=127.0.0.1 port={port} user=test sslmode=disable")
}

#[test]
fn sync_client_exposes_the_same_startup_snapshot_as_async() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    for (response, raw_mode, probe, mode, type_system) in [
        (
            ProbeResponse::Mode(Some("  MySQL  ")),
            Some("  MySQL  "),
            CompatibleModeProbe::Detected(CompatibleMode::Mysql),
            CompatibleMode::Mysql,
            TypeSystem::Mysql,
        ),
        (
            ProbeResponse::Mode(Some("pg")),
            Some("pg"),
            CompatibleModeProbe::Detected(CompatibleMode::Pg),
            CompatibleMode::Pg,
            TypeSystem::Pg,
        ),
        (
            ProbeResponse::Mode(Some("unknown_mode")),
            Some("unknown_mode"),
            CompatibleModeProbe::Unknown("unknown_mode".into()),
            CompatibleMode::Pg,
            TypeSystem::Pg,
        ),
        (
            ProbeResponse::Mode(Some(" ")),
            Some(" "),
            CompatibleModeProbe::Missing,
            CompatibleMode::Pg,
            TypeSystem::Pg,
        ),
        (
            ProbeResponse::Mode(None),
            None,
            CompatibleModeProbe::Missing,
            CompatibleMode::Pg,
            TypeSystem::Pg,
        ),
        (
            ProbeResponse::Rejected { after_row: false },
            None,
            CompatibleModeProbe::Failed(SqlState::INSUFFICIENT_PRIVILEGE),
            CompatibleMode::Pg,
            TypeSystem::Pg,
        ),
        (
            ProbeResponse::Rejected { after_row: true },
            None,
            CompatibleModeProbe::Failed(SqlState::INSUFFICIENT_PRIVILEGE),
            CompatibleMode::Pg,
            TypeSystem::Pg,
        ),
    ] {
        let (port, task) = server_with_mode(response, None);
        let sync = Client::connect(&connection_string(port), NoTls).unwrap();
        let sync_values = (
            sync.compatible_mode(),
            sync.type_system(),
            sync.kingbase_server_setting("database_mode"),
            sync.compatible_mode_probe(),
        );
        drop(sync);
        task.join().unwrap();

        let (port, task) = server_with_mode(response, None);
        let async_values = runtime.block_on(async {
            let (client, _connection) = tokio_kingbase::connect(&connection_string(port), NoTls)
                .await
                .unwrap();
            (
                client.compatible_mode(),
                client.type_system(),
                client.kingbase_server_setting("database_mode"),
                client.compatible_mode_probe(),
            )
        });
        task.join().unwrap();

        assert_eq!(sync_values, async_values);
        assert_eq!(
            sync_values,
            (mode, type_system, raw_mode.map(str::to_owned), probe)
        );
    }
}

#[test]
fn required_mode_rejects_incompatible_or_unverified_connections() {
    for (response, expected, detail) in [
        (
            ProbeResponse::Mode(Some("oracle")),
            "mysql",
            "server reported Oracle",
        ),
        (
            ProbeResponse::Mode(None),
            "mysql",
            "server reported no database_mode",
        ),
        (ProbeResponse::Mode(Some("other_mode")), "pg", "other_mode"),
        (
            ProbeResponse::Rejected { after_row: true },
            "mysql",
            "SQLSTATE 42501",
        ),
    ] {
        let (port, task) = server_with_mode(response, None);
        let params = format!(
            "{} expected_compatible_mode={expected}",
            connection_string(port)
        );
        let error = Client::connect(&params, NoTls)
            .err()
            .expect("connection must be rejected");
        assert!(
            error.source().unwrap().to_string().contains(detail),
            "{error:?}"
        );
        task.join().unwrap();
    }

    let (port, task) = server_with_mode(ProbeResponse::Mode(Some("mysql")), Some("SELECT $1"));
    let mut config: kingbase::Config = connection_string(port).parse().unwrap();
    config.expected_compatible_mode(CompatibleMode::Mysql);
    let mut client = config.connect(NoTls).unwrap();
    assert_eq!(
        client
            .prepare_typed("SELECT ?", &[Type::INT4])
            .unwrap()
            .params(),
        &[Type::INT4]
    );
    drop(client);
    task.join().unwrap();
}
