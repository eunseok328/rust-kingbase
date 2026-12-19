# Rust-Kingbase

Rust-Kingbase 是面向 KingbaseES（人大金仓数据库）的 Rust 驱动，提供同步和基于 Tokio 的异步客户端。驱动支持 KingbaseES 的连接 URL、认证和 SQL 参数绑定。

## 组件

| 组件 | 用途 |
| --- | --- |
| [`kingbase`](kingbase/src/lib.rs) | 同步客户端 |
| [`tokio-kingbase`](tokio-kingbase/src/lib.rs) | 基于 Tokio 的异步客户端 |
| [`kingbase-types`](kingbase-types/src/lib.rs) | Rust 与数据库类型之间的转换 |
| [`kingbase-native-tls`](kingbase-native-tls/src/lib.rs) | 通过 `native-tls` 提供 TLS 连接 |
| [`kingbase-openssl`](kingbase-openssl/src/lib.rs) | 通过 OpenSSL 提供 TLS 连接 |

## 从源码编译

各组件的 `Cargo.toml` 声明最低 Rust 版本为 `1.85`。建议使用稳定版 Rust 和 Cargo，并安装目标平台的 C 编译工具链。编译全工作区、使用 `kingbase-openssl` 或开启 `with-kingbase-cert` 时，需要 OpenSSL 开发库。Debian / Ubuntu 上可安装 `build-essential`、`pkg-config` 和 `libssl-dev`。在 Linux 上使用 `kingbase-native-tls` 时，也需要 OpenSSL 开发库。

```sh
git clone https://github.com/lifeng5210/rust-kingbase-prisma.git
cd rust-kingbase-prisma
```

按需执行以下构建命令。`--locked` 使用仓库已有的 `Cargo.lock`。

| 构建目标 | 命令 |
| --- | --- |
| 同步驱动 | `cargo build --release --locked -p kingbase` |
| 异步驱动 | `cargo build --release --locked -p tokio-kingbase` |
| 全工作区 | `cargo build --release --locked --workspace` |

## 接入与部署

在应用的 `Cargo.toml` 中选择同步或异步驱动。应用的 `Cargo.lock` 记录实际使用的 Git 提交。

```toml
[dependencies]
kingbase = { git = "https://github.com/lifeng5210/rust-kingbase-prisma.git" }
```

异步应用将依赖名改为 `tokio-kingbase`，并按应用需要配置 Tokio。采用源码交付时，可将依赖改为 `kingbase = { path = "../rust-kingbase-prisma/kingbase" }` 或 `tokio-kingbase = { path = "../rust-kingbase-prisma/tokio-kingbase" }`，路径相对于应用的 `Cargo.toml` 所在目录。添加 TLS 组件时，使用与驱动相同的 Git 提交或同一份本地源码。

驱动随应用一起编译。在应用目录执行 `cargo build --release`，提交应用的 `Cargo.lock` 后，后续交付构建可使用 `cargo build --release --locked`。部署时交付应用产物和所需的运行库。若应用动态链接 OpenSSL，运行环境也需要兼容的 OpenSSL 运行库。数据库地址、账号、密码和证书路径由应用在部署环境中配置。

## 连接与使用

- 同步应用通过 `kingbase::Client::connect` 或 `kingbase::Config::connect` 连接。异步应用通过 `tokio_kingbase::connect` 或 `tokio_kingbase::Config::connect` 获得 `Client` 和 `Connection`，并在 Tokio 任务中持续驱动 `Connection`。
- 连接配置支持 `host=… port=… user=… dbname=…` 键值对和 `kingbase://` URL。按实际 KingbaseES 实例显式填写 `port`，驱动省略端口时使用 `54321`。通过应用的配置或密钥管理机制提供密码。
- 服务端要求 TLS 时，设置 `sslmode=require`，使用 `kingbase-native-tls` 或 `kingbase-openssl` 提供的连接器，并配置用于校验服务端证书的信任链。仅在环境允许明文连接时使用 `NoTls`。
- 服务端使用 `kcert` 或 `kcert_scram` 时，在驱动依赖中加入 `features = ["with-kingbase-cert"]`。用 `kingbase_client_cert` 和 `kingbase_client_key` 指定客户端证书和私钥，也可通过 `kingbase_client_key` 指定含证书和私钥的 PKCS#12 文件。受密码保护的私钥或 PKCS#12 文件通过 `kingbase_client_key_password` 解锁。`kcert_scram` 还需要数据库用户的 `password`。这些参数用于数据库认证，TLS 由连接器单独配置。
- 参数化 SQL 支持 `$1`、`$2` 等占位符。KingbaseES 的 MySQL、Oracle 和 SQL Server 兼容模式还分别支持 `?`、`:name` 和 `@name`。绑定顺序及存储过程用法见 `Client::prepare` 的说明。 [异步客户端 API](tokio-kingbase/src/client.rs)
- SQL Server 模式下，同一批次里先用作绑定参数的 `@name`，如果后面又用 `DECLARE` 声明同名局部变量，驱动会返回错误。局部变量名按不区分大小写匹配，绑定参数应使用不同名称。
- MySQL 兼容模式的 `sys.timestamp` 以 UTC 时刻传输。启用相应的日期时间功能后，可用 `chrono::DateTime`、`time::OffsetDateTime` 或 `jiff::Timestamp` 读写。服务端转成文本时仍按会话时区显示。

连接参数和 API 示例可查阅配置参考和上方的组件文档。 [同步连接配置](kingbase/src/config.rs) · [异步连接配置](tokio-kingbase/src/config.rs)

### 类型映射

- MySQL 模式整数绑定按目标类型校验范围。整数绑定到 `sys.bit` 时按最小位宽编码，零使用一位。列要求固定宽度时，用 `MySqlBit::from_u64(n, value)` 显式指定列宽。
- MySQL `MySqlTime` 使用有符号微秒表示持续时间。闰秒进位到下一分钟，进位后仍校验总范围。转换回 `chrono::NaiveTime` 只接受一天内的非负值。
- 在 Oracle 模式下，`chrono` 的带时区 `DateTime` 使用 UTC 的日期和时间分量绑定到 `DATE` 或 `TIME`。Oracle `DATE` 保留时分秒，精度为秒。`RAW(n)` 和 `VARBINARY` 可通过字节切片或 `Vec<u8>` 读写。
- 保留 `TimeTz`、`Interval`、`Money` 和 `MySqlJsonPath` 作为兼容 API。`TimeTz` 支持服务端的 `24:00:00` 边界。`Interval` 分别保留月、日和微秒。`Money` 按固定 100 倍单位解释整数，适用于两位小数尺度。`MySqlJsonPath` 的目标为 PG 兼容 `JSONPATH`。

## 测试与验证

### 默认测试

默认工作区测试只运行单元测试、模拟协议测试和编译失败用例。已有依赖缓存时，可追加 `--offline`。

```sh
cargo test --locked --workspace
cargo test --locked -p tokio-kingbase --no-default-features
cargo test --locked -p tokio-kingbase --all-features
```

### Prisma 兼容性测试

本分支保留了 PgBouncer 模式、启动参数 `search_path`、预处理语句名称访问和分片认证支持。以下测试使用模拟服务或直接验证编解码，无需启动数据库。

```sh
cargo test --locked -p tokio-kingbase --test prisma-compat --test md5_sharding_auth
cargo test --locked --manifest-path test/Cargo.toml --test kingbase_codec_probe
```

### KingbaseES 联库测试

配置指向专用测试库的连接字符串，可使用 `kingbase://` URL 或键值对。通过环境变量提供连接凭据。同步、异步通用 SQL 和派生宏用例使用 `KINGBASE_TEST_URL`，建议连接 KES PG 兼容模式。异步原始 TCP 用例要求指定一个 TCP 地址。需要扩展的测试先在该测试库安装对应的 `hstore`、`citext` 和 `ltree` 扩展，例如 `CREATE EXTENSION IF NOT EXISTS hstore`。`ltree` 用例要求 `ltree`、`lquery` 和 `ltxtquery` 具备二进制收发函数。实例缺少这些能力时，可在第三条命令末尾加 `--skip extension_`，其余用例仍照常运行。

```sh
cargo test --locked -p kingbase --lib -- --ignored
cargo test --locked -p kingbase-derive-test -- --ignored
cargo test --locked -p tokio-kingbase --all-features --test test -- --ignored --skip unix_socket --skip authentication::
```

| 模式 | 对应连接变量 | 联库筛选前缀 |
| --- | --- | --- |
| PG | `KINGBASE_PG_URL` | `pg_live_` |
| Oracle | `KINGBASE_ORACLE_URL` | `oracle_live_` |
| MySQL | `KINGBASE_MYSQL_URL` | `mysql_live_` |
| SQL Server | `KINGBASE_SQLSERVER_URL` | `sqlserver_live_` |

按对应模式选择筛选前缀。例如配置 `KINGBASE_ORACLE_URL` 后执行：

```sh
cargo test --locked -p tokio-kingbase --all-features --test placeholder_compat oracle_live_ -- --ignored
```

TLS 用例使用 `KINGBASE_TEST_CA_CERT` 指定 CA 的 PEM 文件。各连接变量须提供一个与证书匹配的 TCP 主机名。用例通过 `pg_catalog.pg_stat_ssl` 核对当前连接确实用了 TLS。

| 连接变量 | 测试环境 |
| --- | --- |
| `KINGBASE_TEST_TLS_URL` | 支持常规 TLS 协商，覆盖 `require`、`prefer` 及同步和异步连接 |
| `KINGBASE_TEST_TLS_DIRECT_URL` | 支持 TLS 直连和 `postgresql` ALPN |
| `KINGBASE_TEST_TLS_SCRAM_URL` | 测试账号使用 SCRAM 密码认证，服务端同时支持普通 SCRAM 和 `SCRAM-SHA-256-PLUS` |
| `KINGBASE_TEST_TLS_PASSWORD_URL` | 测试账号可以通过 TLS 登录，认证方式不提供通道绑定，例如密码认证 |

两种 TLS 实现使用同一套配置。实例缺少某种能力时，可用测试名筛选已配置的场景，例如 `raw_tls_require` 或 `raw_tls_prefer`。Unix 套接字用例使用 `KINGBASE_TEST_SOCKET_URL`（`host` 指向实例的套接字目录）。

```sh
cargo test --locked -p kingbase-native-tls -p kingbase-openssl -- --ignored
cargo test --locked -p tokio-kingbase --test test unix_socket -- --ignored
```

普通密码、MD5 和 SCRAM 登录的独立用例分别使用 `KINGBASE_TEST_PASSWORD_URL`、`KINGBASE_TEST_MD5_URL` 和 `KINGBASE_TEST_SCRAM_URL`。这些用例在专用测试实例上通过 TCP 验证正确、缺失和错误密码。测试账号的认证方式由实例的访问规则配置。

```sh
cargo test --locked -p tokio-kingbase --test test authentication:: -- --ignored
```

两个 Criterion 基准只有配置 `KINGBASE_TEST_URL` 时才会连接。使用 `cargo bench --locked -p kingbase -p tokio-kingbase --bench bench` 运行。

### 发布包检查

```sh
cargo package --locked --workspace --exclude codegen --exclude kingbase-derive-test --list
```

## 许可证与上游来源

本项目采用 MIT 或 Apache-2.0 双许可证。 [MIT 许可证](LICENSE-MIT) · [Apache-2.0 许可证](LICENSE-APACHE) · [第三方声明](THIRD_PARTY)
