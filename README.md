# Rust-Kingbase

Kingbase support for Rust.

## kingbase

[Documentation](kingbase/src/lib.rs)

A native, synchronous Kingbase client.

## tokio-kingbase

[Documentation](tokio-kingbase/src/lib.rs)

A native, asynchronous Kingbase client.

## kingbase-types

[Documentation](kingbase-types/src/lib.rs)

Conversions between Rust and Kingbase types.

## kingbase-native-tls

[Documentation](kingbase-native-tls/src/lib.rs)

TLS support for kingbase and tokio-kingbase via native-tls.

## kingbase-openssl

[Documentation](kingbase-openssl/src/lib.rs)

TLS support for kingbase and tokio-kingbase via openssl.

# Running tests

## Tests without a database

Run the protocol, codec, authentication and compatibility tests directly:

```sh
cargo test --locked -p kingbase-protocol --lib --test md5_sharding_auth
cargo test --locked -p kingbase-types --features with-chrono-0_4,with-uuid-1,with-bigdecimal-0_4,with-bit-vec-0_6,with-serde_json-1 --lib
cargo test --locked -p kingbase --test md5_sharding_auth
cargo test --locked -p tokio-kingbase --features with-chrono-0_4,with-uuid-1,with-bigdecimal-0_4,with-bit-vec-0_6,with-serde_json-1,with-kingbase-cert --test prisma-compat --test placeholder_compat --test md5_sharding_auth --test mac_auth --test kcert_auth
cargo test --locked --workspace --doc
```

CI runs these tests and compilation checks without a database service.

## Tests against an existing KingbaseES instance

Set `KINGBASE_MYSQL_URL` and `KINGBASE_ORACLE_URL` to your test-instance connection URLs, using the `kingbase://` scheme. Run each mode separately:

```sh
cargo test --locked -p tokio-kingbase --test placeholder_compat mysql_live -- --ignored
cargo test --locked -p tokio-kingbase --test placeholder_compat oracle_live -- --ignored
```

These tests connect directly to the configured instances. Some cases require permission to change session settings. Use dedicated test databases.

The standalone codec tests can also run without a database:

```sh
cargo test --locked --manifest-path test/Cargo.toml --test kingbase_codec_probe
```

Other legacy integration tests require their own server, authentication, TLS and extension fixtures. A blanket `cargo test --all` is therefore not equivalent to the database-free checks above.
