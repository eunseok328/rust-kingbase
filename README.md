# Rust-Kingbase

Rust-Kingbase 是面向 KingbaseES（人大金仓数据库）的 Rust 驱动，提供同步和基于 Tokio 的异步客户端。本项目基于开源项目 `rust-postgres` 修改，针对 KingbaseES 适配了连接 URL、认证和 SQL 参数绑定。 [上游项目 rust-postgres](https://github.com/rust-postgres/rust-postgres)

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
git clone https://github.com/eunseok328/rust-kingbase.git
cd rust-kingbase
```

按需执行以下构建命令。`--locked` 使用仓库已有的 `Cargo.lock`。

| 构建目标 | 命令 |
| --- | --- |
| 同步驱动 | `cargo build --release --locked -p kingbase` |
| 异步驱动 | `cargo build --release --locked -p tokio-kingbase` |
| 全工作区 | `cargo build --release --locked --workspace` |

## 接入与部署

在应用的 `Cargo.toml` 中选择同步或异步驱动。Git 依赖示例使用固定提交，便于在各环境复现构建。

```toml
[dependencies]
kingbase = { git = "https://github.com/eunseok328/rust-kingbase.git", rev = "0001ffb86e242068f9ef859ba10bdffa4f4b5986" }
```

异步应用将依赖名改为 `tokio-kingbase`，并按应用需要配置 Tokio。采用源码交付时，可将依赖改为 `kingbase = { path = "../rust-kingbase/kingbase" }` 或 `tokio-kingbase = { path = "../rust-kingbase/tokio-kingbase" }`，路径相对于应用的 `Cargo.toml` 所在目录。添加 TLS 组件时，使用与驱动相同的 Git 提交或同一份本地源码。

驱动随应用一起编译。在应用目录执行 `cargo build --release`，提交应用的 `Cargo.lock` 后，后续交付构建可使用 `cargo build --release --locked`。部署时交付应用产物和所需的运行库。若应用动态链接 OpenSSL，运行环境也需要兼容的 OpenSSL 运行库。数据库地址、账号、密码和证书路径由应用在部署环境中配置。

## 连接与使用

- 同步应用通过 `kingbase::Client::connect` 或 `kingbase::Config::connect` 连接。异步应用通过 `tokio_kingbase::connect` 或 `tokio_kingbase::Config::connect` 获得 `Client` 和 `Connection`，并在 Tokio 任务中持续驱动 `Connection`。
- 连接配置支持 `host=… port=… user=… dbname=…` 键值对和 `kingbase://` URL。按实际 KingbaseES 实例显式填写 `port`，驱动省略端口时使用 `5432`。通过应用的配置或密钥管理机制提供密码。
- 服务端要求 TLS 时，设置 `sslmode=require`，使用 `kingbase-native-tls` 或 `kingbase-openssl` 提供的连接器，并配置用于校验服务端证书的信任链。仅在环境允许明文连接时使用 `NoTls`。
- 服务端使用 `kcert` 或 `kcert_scram` 时，在驱动依赖中加入 `features = ["with-kingbase-cert"]`。用 `kingbase_client_cert` 和 `kingbase_client_key` 指定客户端证书和私钥，也可通过 `kingbase_client_key` 指定含证书和私钥的 PKCS#12 文件。受密码保护的私钥或 PKCS#12 文件通过 `kingbase_client_key_password` 解锁。`kcert_scram` 还需要数据库用户的 `password`。这些参数用于数据库认证，TLS 由连接器单独配置。
- 参数化 SQL 支持 `$1`、`$2` 等占位符。KingbaseES 的 MySQL、Oracle 和 SQL Server 兼容模式还分别支持 `?`、`:name` 和 `@name`。绑定顺序及存储过程用法见 `Client::prepare` 的说明。 [异步客户端 API](tokio-kingbase/src/client.rs)

连接参数和 API 示例可查阅配置参考和上方的组件文档。 [同步连接配置](kingbase/src/config.rs) · [异步连接配置](tokio-kingbase/src/config.rs)

## 测试与验证

仓库的 Docker Compose 配置在 `5433` 端口启动 PostgreSQL 18，用于本地回归测试。安装 Docker 和 Compose 后，在仓库根目录启动测试服务，待数据库就绪后执行测试。 [Docker Compose 配置](docker-compose.yml)

```sh
docker compose up -d
cargo test --locked --workspace
docker compose stop
```

交付前，在目标 KingbaseES 实例上用应用实际采用的驱动、TLS 和认证配置建立连接，并执行 `SELECT 1` 检查查询结果。涉及证书认证或兼容模式时，用交付环境的证书格式和 SQL 参数写法验证。

## 许可证与上游来源

本项目采用 MIT 或 Apache-2.0 双许可证，保留上游 `rust-postgres` 的版权声明。 [MIT 许可证](LICENSE-MIT) · [Apache-2.0 许可证](LICENSE-APACHE) · [第三方声明](THIRD_PARTY)
