#[cfg(feature = "runtime")]
use crate::Socket;
use crate::codec::{BackendMessages, FrontendMessage};
use crate::config::{SslMode, SslNegotiation};
use crate::connection::{Request, RequestMessages};
use crate::copy_out::CopyOutStream;
use crate::error::SqlState;
#[cfg(feature = "runtime")]
use crate::keepalive::KeepaliveConfig;
use crate::query::RowStream;
use crate::simple_query::SimpleQueryStream;
use crate::sql_compat::SqlParseSettings;
#[cfg(feature = "runtime")]
use crate::tls::MakeTlsConnect;
use crate::tls::TlsConnect;
use crate::types::{Oid, ToSql, Type, TypeSystem};
use crate::{
    CallParameterDirection, CancelToken, CopyInSink, Error, Row, SimpleQueryMessage, Statement,
    ToStatement, Transaction, TransactionBuilder, copy_in, copy_out, prepare, query, simple_query,
    slice_iter,
};
use bytes::{Buf, BytesMut};
use fallible_iterator::FallibleIterator;
use futures_channel::mpsc;
use futures_util::{StreamExt, TryStreamExt};
use kingbase_protocol::message::backend::Message;
use kingbase_protocol::message::frontend;
use kingbase_types::{BorrowToSql, FromSqlOwned};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::fmt;
use std::future;
#[cfg(feature = "runtime")]
use std::net::IpAddr;
#[cfg(feature = "runtime")]
use std::path::PathBuf;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, ready};
#[cfg(feature = "runtime")]
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};

pub struct Responses {
    receiver: mpsc::Receiver<BackendMessages>,
    cur: BackendMessages,
}

impl Responses {
    pub fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Result<Message, Error>> {
        loop {
            match self.cur.next().map_err(Error::parse)? {
                Some(Message::ErrorResponse(body)) => return Poll::Ready(Err(Error::db(body))),
                Some(message) => return Poll::Ready(Ok(message)),
                None => {}
            }

            match ready!(self.receiver.poll_next_unpin(cx)) {
                Some(messages) => self.cur = messages,
                None => return Poll::Ready(Err(Error::closed())),
            }
        }
    }

    pub async fn next(&mut self) -> Result<Message, Error> {
        future::poll_fn(|cx| self.poll_next(cx)).await
    }
}

/// A cache of type info and prepared statements for fetching type info
/// (corresponding to the queries in the [prepare](prepare) module).
#[derive(Default)]
struct CachedTypeInfo {
    /// A statement for basic information for a type from its
    /// OID. Corresponds to [TYPEINFO_QUERY](prepare::TYPEINFO_QUERY) (or its
    /// fallback).
    typeinfo: Option<Statement>,
    /// A statement for getting information for a composite type from its OID.
    /// Corresponds to [TYPEINFO_QUERY](prepare::TYPEINFO_COMPOSITE_QUERY).
    typeinfo_composite: Option<Statement>,
    /// A statement for getting information for a composite type from its OID.
    /// Corresponds to [TYPEINFO_QUERY](prepare::TYPEINFO_COMPOSITE_QUERY) (or
    /// its fallback).
    typeinfo_enum: Option<Statement>,

    /// Cache of types already looked up.
    types: HashMap<(TypeSystem, Oid), Type>,
}

/// KingbaseES database compatibility mode detected for a live connection.
///
/// Connection startup reads `pg_settings.database_mode` and stores the detected
/// mode on the client. Type metadata and SQL parameter handling use this
/// connection-level state to select the appropriate compatibility behavior.
/// Keeping the mode with the client makes it available to request processing
/// and type lookup throughout the connection's lifetime.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum CompatibleMode {
    /// KingbaseES/PostgreSQL native behavior. Empty or missing `database_mode`
    /// is treated as this mode.
    Pg,
    /// Oracle compatibility mode.
    Oracle,
    /// MySQL compatibility mode.
    Mysql,
    /// SQL Server compatibility mode.
    SqlServer,
}

impl CompatibleMode {
    pub(crate) fn from_database_mode(mode: &str) -> Option<CompatibleMode> {
        let mode = mode.trim();
        if mode.eq_ignore_ascii_case("oracle") {
            Some(CompatibleMode::Oracle)
        } else if mode.eq_ignore_ascii_case("mysql") {
            Some(CompatibleMode::Mysql)
        } else if mode.eq_ignore_ascii_case("sqlserver") {
            Some(CompatibleMode::SqlServer)
        } else if mode.eq_ignore_ascii_case("pg") {
            Some(CompatibleMode::Pg)
        } else {
            None
        }
    }

    pub(crate) fn type_system(self) -> TypeSystem {
        match self {
            CompatibleMode::Mysql => TypeSystem::Mysql,
            CompatibleMode::Oracle => TypeSystem::Oracle,
            CompatibleMode::SqlServer => TypeSystem::SqlServer,
            CompatibleMode::Pg => TypeSystem::Pg,
        }
    }
}

/// The result of checking the compatibility mode during connection startup.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum CompatibleModeProbe {
    /// The server reported a recognized mode.
    Detected(CompatibleMode),
    /// The server reported no mode or a blank value. Native Pg behavior is selected.
    Missing,
    /// The server reported an unrecognized value, preserved as received. Pg behavior is selected.
    Unknown(String),
    /// The server rejected the probe with this SQLSTATE. Pg behavior is selected.
    Failed(SqlState),
}

pub struct InnerClient {
    sender: mpsc::UnboundedSender<Request>,
    pgbouncer_mode: bool,
    request_order: tokio::sync::Mutex<()>,
    cached_typeinfo: Mutex<CachedTypeInfo>,

    /// A buffer to use when writing out postgres commands.
    buffer: Mutex<BytesMut>,

    /// Compatibility mode and related settings detected after startup.
    ///
    /// These values are connection scoped, so they live beside the request
    /// sender and type cache rather than on `Connection`, which later type
    /// lookup code cannot conveniently access.
    compatible_mode_probe: Mutex<CompatibleModeProbe>,
    kingbase_server_settings: Mutex<HashMap<String, String>>,
    sql_parse_settings: Arc<Mutex<SqlParseSettings>>,
}

impl InnerClient {
    pub(crate) async fn request_order(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.request_order.lock().await
    }

    pub async fn send(&self, messages: RequestMessages) -> Result<Responses, Error> {
        let _order = self.request_order().await;
        self.send_unordered(messages)
    }

    // Catalog and cleanup requests must be able to run while a CALL holds its
    // submission place. A caller holding the guard may also submit that CALL.
    pub(crate) fn send_unordered(&self, messages: RequestMessages) -> Result<Responses, Error> {
        let (sender, receiver) = mpsc::channel(1);
        let request = Request { messages, sender };
        self.sender
            .unbounded_send(request)
            .map_err(|_| Error::closed())?;

        Ok(Responses {
            receiver,
            cur: BackendMessages::empty(),
        })
    }

    pub fn typeinfo(&self) -> Option<Statement> {
        if self.pgbouncer_mode {
            None
        } else {
            self.cached_typeinfo.lock().typeinfo.clone()
        }
    }

    pub fn set_typeinfo(&self, statement: &Statement) {
        if !self.pgbouncer_mode {
            self.cached_typeinfo.lock().typeinfo = Some(statement.clone());
        }
    }

    pub fn typeinfo_composite(&self) -> Option<Statement> {
        if self.pgbouncer_mode {
            None
        } else {
            self.cached_typeinfo.lock().typeinfo_composite.clone()
        }
    }

    pub fn set_typeinfo_composite(&self, statement: &Statement) {
        if !self.pgbouncer_mode {
            self.cached_typeinfo.lock().typeinfo_composite = Some(statement.clone());
        }
    }

    pub fn typeinfo_enum(&self) -> Option<Statement> {
        if self.pgbouncer_mode {
            None
        } else {
            self.cached_typeinfo.lock().typeinfo_enum.clone()
        }
    }

    pub fn set_typeinfo_enum(&self, statement: &Statement) {
        if !self.pgbouncer_mode {
            self.cached_typeinfo.lock().typeinfo_enum = Some(statement.clone());
        }
    }

    pub fn type_(&self, type_system: TypeSystem, oid: Oid) -> Option<Type> {
        if self.pgbouncer_mode {
            None
        } else {
            self.cached_typeinfo
                .lock()
                .types
                .get(&(type_system, oid))
                .cloned()
        }
    }

    pub fn set_type(&self, type_system: TypeSystem, oid: Oid, type_: &Type) {
        if !self.pgbouncer_mode {
            self.cached_typeinfo
                .lock()
                .types
                .insert((type_system, oid), type_.clone());
        }
    }

    pub fn clear_type_cache(&self) {
        self.cached_typeinfo.lock().types.clear();
    }

    pub fn compatible_mode(&self) -> CompatibleMode {
        match *self.compatible_mode_probe.lock() {
            CompatibleModeProbe::Detected(mode) => mode,
            _ => CompatibleMode::Pg,
        }
    }

    pub(crate) fn set_compatible_mode_probe_failure(&self, code: SqlState) {
        *self.compatible_mode_probe.lock() = CompatibleModeProbe::Failed(code);
    }

    pub fn type_system(&self) -> TypeSystem {
        self.compatible_mode().type_system()
    }

    pub fn kingbase_server_setting(&self, name: &str) -> Option<String> {
        self.kingbase_server_settings.lock().get(name).cloned()
    }

    pub(crate) fn sql_parse_settings(&self) -> SqlParseSettings {
        *self.sql_parse_settings.lock()
    }

    pub(crate) fn set_kingbase_server_settings(&self, settings: HashMap<String, String>) {
        let probe = match settings
            .get("database_mode")
            .filter(|mode| !mode.trim().is_empty())
        {
            Some(mode) => match CompatibleMode::from_database_mode(mode) {
                Some(mode) => CompatibleModeProbe::Detected(mode),
                None => CompatibleModeProbe::Unknown(mode.clone()),
            },
            None => CompatibleModeProbe::Missing,
        };
        *self.compatible_mode_probe.lock() = probe;
        {
            let mut parse_settings = self.sql_parse_settings.lock();
            for (name, value) in &settings {
                parse_settings.update(name, value);
            }
        }
        *self.kingbase_server_settings.lock() = settings;
    }

    /// Call the given function with a buffer to be used when writing out
    /// postgres commands.
    pub fn with_buf<F, R>(&self, f: F) -> R
    where
        F: FnOnce(&mut BytesMut) -> R,
    {
        let mut buffer = self.buffer.lock();
        let r = f(&mut buffer);
        buffer.clear();
        r
    }
}

#[cfg(feature = "runtime")]
#[derive(Clone)]
pub(crate) struct SocketConfig {
    pub addr: Addr,
    pub hostname: Option<String>,
    pub port: u16,
    pub connect_timeout: Option<Duration>,
    pub tcp_user_timeout: Option<Duration>,
    pub keepalive: Option<KeepaliveConfig>,
}

#[cfg(feature = "runtime")]
#[derive(Clone)]
pub(crate) enum Addr {
    Tcp(IpAddr),
    #[cfg(unix)]
    Unix(PathBuf),
}

/// An asynchronous PostgreSQL client.
///
/// The client is one half of what is returned when a connection is established. Users interact with the database
/// through this client object.
pub struct Client {
    inner: Arc<InnerClient>,
    #[cfg(feature = "runtime")]
    socket_config: Option<SocketConfig>,
    ssl_mode: SslMode,
    ssl_negotiation: SslNegotiation,
    process_id: i32,
    secret_key: i32,
}

impl Client {
    pub(crate) fn new(
        sender: mpsc::UnboundedSender<Request>,
        ssl_mode: SslMode,
        ssl_negotiation: SslNegotiation,
        process_id: i32,
        secret_key: i32,
        sql_parse_settings: Arc<Mutex<SqlParseSettings>>,
        pgbouncer_mode: bool,
    ) -> Client {
        Client {
            inner: Arc::new(InnerClient {
                sender,
                pgbouncer_mode,
                request_order: Default::default(),
                cached_typeinfo: Default::default(),
                buffer: Default::default(),
                compatible_mode_probe: Mutex::new(CompatibleModeProbe::Missing),
                kingbase_server_settings: Default::default(),
                sql_parse_settings,
            }),
            #[cfg(feature = "runtime")]
            socket_config: None,
            ssl_mode,
            ssl_negotiation,
            process_id,
            secret_key,
        }
    }

    pub(crate) fn inner(&self) -> &Arc<InnerClient> {
        &self.inner
    }

    /// Returns the KingbaseES compatibility mode detected for this connection.
    pub fn compatible_mode(&self) -> CompatibleMode {
        self.inner.compatible_mode()
    }

    /// Returns the startup probe result, including the reason for a fallback to Pg.
    pub fn compatible_mode_probe(&self) -> CompatibleModeProbe {
        self.inner.compatible_mode_probe.lock().clone()
    }

    /// Returns the type system selected for this connection.
    pub fn type_system(&self) -> TypeSystem {
        self.inner.type_system()
    }

    /// Returns a KingbaseES server setting captured during compatibility probing.
    ///
    /// The first probe stores values such as `database_mode`, `sql_mode`, and
    /// `ora_input_emptystr_isnull`. Mode-specific handling can read these
    /// settings without querying the server again.
    pub fn kingbase_server_setting(&self, name: &str) -> Option<String> {
        self.inner.kingbase_server_setting(name)
    }

    #[cfg(feature = "runtime")]
    pub(crate) fn set_socket_config(&mut self, socket_config: SocketConfig) {
        self.socket_config = Some(socket_config);
    }

    /// Creates a new prepared statement.
    ///
    /// Prepared statements can be executed repeatedly, and may contain query parameters (indicated by `$1`, `$2`, etc),
    /// which are set when executed. Prepared statements can only be used with the connection that created them.
    ///
    /// # KingbaseES parameter syntax
    ///
    /// MySQL mode also accepts question-mark parameters, bound in occurrence order.
    /// Oracle mode accepts colon-prefixed names and numeric labels. Ordinary SQL
    /// binds every occurrence separately: both `:id, :id` and `:2, :1` consume two
    /// input parameters in their textual order. Anonymous PL/SQL blocks and CALL
    /// statements compare names case-sensitively and reuse a slot for identical
    /// names. Slots are assigned in first-occurrence order, including for numeric
    /// labels. The server interprets SQL string literals inside a block. Use
    /// `prepare_typed`, `query_typed`, or `execute_typed` when the server requires
    /// explicit bind types for a block or CALL statement.
    ///
    /// SQL Server mode accepts case-sensitive named `@name` parameters. Identical
    /// names reuse a slot, and values follow the first occurrence of each distinct
    /// name. Declared local variables, system variables, and procedure argument
    /// labels are preserved.
    /// Local variable names match case-insensitively from their declaration onward.
    /// An external parameter with the same name as a later local declaration in
    /// the same batch is ambiguous and returns an error. Use distinct names.
    /// Named EXEC input arguments use generated local variables because KES
    /// does not accept protocol slots directly after an argument label. Supply
    /// their types with `prepare_typed`, `query_typed`, or `execute_typed`.
    /// Generated `sys.numeric` variables use precision 38 and scale 18. A value
    /// that would lose precision is rejected before the call. For other numeric
    /// ranges, use a local variable declared with the required precision and scale.
    /// OUTPUT arguments must use declared server-side variables.
    ///
    /// Automatic CALL direction probing applies in KingbaseES compatibility modes
    /// to a standalone CALL with one placeholder per argument and a unique catalog
    /// match for an unqualified or schema-qualified procedure. An unmatched or
    /// ambiguous ordinary name or a different argument shape is sent without
    /// inferred direction flags. For Oracle `schema.package.procedure` calls,
    /// the driver looks up the public package signatures and requires a unique
    /// match by argument count and known input type OIDs. A longer overload
    /// with the same input prefix may accept defaults, so automatic probing
    /// requires enough arguments to distinguish it. Use
    /// [`Self::prepare_typed_with_directions`] to skip this lookup or supply
    /// directions when the signature cannot be resolved automatically.
    ///
    /// Oracle and SQL Server modes leave question marks unchanged; they do not
    /// accept them as an additional driver parameter syntax. MySQL mode alone
    /// supports `??` to emit a literal question-mark operator.
    ///
    /// Existing `$n` slots are preserved in every mode. When mixed with mode
    /// parameters, the latter take the first available slots without collisions.
    /// Strings, quoted identifiers, and comments are not parameterized.
    /// After changing string settings, await completion of that command before
    /// issuing SQL that relies on the new settings.
    pub async fn prepare(&self, query: &str) -> Result<Statement, Error> {
        self.prepare_typed(query, &[]).await
    }

    /// Like `prepare`, but allows the types of query parameters to be explicitly specified.
    ///
    /// The list of types may be smaller than the number of parameters - the types of the remaining parameters will be
    /// inferred. For example, `client.prepare_typed(query, &[])` is equivalent to `client.prepare(query)`.
    pub async fn prepare_typed(
        &self,
        query: &str,
        parameter_types: &[Type],
    ) -> Result<Statement, Error> {
        prepare::prepare(&self.inner, query, parameter_types).await
    }

    /// Prepares a KingbaseES call with explicit parameter directions and without
    /// looking up its signature in `pg_proc`.
    ///
    /// Supply one direction per typed binding slot (`$1`, `$2`, and so on),
    /// including `In` for input-only slots. Bind a typed null for each `Out` slot.
    /// This also allows the caller to supply flags for Oracle package procedures.
    pub async fn prepare_typed_with_directions(
        &self,
        query: &str,
        parameter_types: &[Type],
        directions: &[CallParameterDirection],
    ) -> Result<Statement, Error> {
        prepare::prepare_with_directions(&self.inner, query, parameter_types, Some(directions))
            .await
    }

    /// Executes a statement, returning a vector of the resulting rows.
    ///
    /// A statement may contain parameters, specified by `$n`, where `n` is the index of the parameter of the list
    /// provided, 1-indexed.
    ///
    /// The `statement` argument can either be a `Statement`, or a raw query string. If the same statement will be
    /// repeatedly executed (perhaps with different query parameters), consider preparing the statement up front
    /// with the `prepare` method.
    pub async fn query<T>(
        &self,
        statement: &T,
        params: &[&(dyn ToSql + Sync)],
    ) -> Result<Vec<Row>, Error>
    where
        T: ?Sized + ToStatement,
    {
        self.query_raw(statement, slice_iter(params))
            .await?
            .try_collect()
            .await
    }

    /// Returns a vector of scalars.
    pub async fn query_scalar<R: FromSqlOwned, T>(
        &self,
        statement: &T,
        params: &[&(dyn ToSql + Sync)],
    ) -> Result<Vec<R>, Error>
    where
        T: ?Sized + ToStatement + fmt::Debug,
    {
        let rows: Vec<Row> = self
            .query_raw(statement, slice_iter(params))
            .await?
            .try_collect()
            .await?;

        if let Some(row) = rows.first() {
            if row.len() != 1 {
                return Err(Error::column_count());
            }
        };

        rows.into_iter().map(|r| r.try_get(0)).collect()
    }

    /// Executes a statement which returns a single row, returning it.
    ///
    /// Returns an error if the query does not return exactly one row.
    ///
    /// A statement may contain parameters, specified by `$n`, where `n` is the index of the parameter of the list
    /// provided, 1-indexed.
    ///
    /// The `statement` argument can either be a `Statement`, or a raw query string. If the same statement will be
    /// repeatedly executed (perhaps with different query parameters), consider preparing the statement up front
    /// with the `prepare` method.
    pub async fn query_one<T>(
        &self,
        statement: &T,
        params: &[&(dyn ToSql + Sync)],
    ) -> Result<Row, Error>
    where
        T: ?Sized + ToStatement,
    {
        self.query_opt(statement, params)
            .await
            .and_then(|res| res.ok_or_else(Error::row_count))
    }

    /// Like [`Client::query_one`] but returns one scalar.
    pub async fn query_one_scalar<R: FromSqlOwned, T>(
        &self,
        statement: &T,
        params: &[&(dyn ToSql + Sync)],
    ) -> Result<R, Error>
    where
        T: ?Sized + ToStatement + fmt::Debug,
    {
        let row = self.query_one(statement, params).await?;

        if row.len() != 1 {
            return Err(Error::column_count());
        }

        row.try_get(0)
    }

    /// Executes a statements which returns zero or one rows, returning it.
    ///
    /// Returns an error if the query returns more than one row.
    ///
    /// A statement may contain parameters, specified by `$n`, where `n` is the index of the parameter of the list
    /// provided, 1-indexed.
    ///
    /// The `statement` argument can either be a `Statement`, or a raw query string. If the same statement will be
    /// repeatedly executed (perhaps with different query parameters), consider preparing the statement up front
    /// with the `prepare` method.
    pub async fn query_opt<T>(
        &self,
        statement: &T,
        params: &[&(dyn ToSql + Sync)],
    ) -> Result<Option<Row>, Error>
    where
        T: ?Sized + ToStatement,
    {
        let mut stream = pin!(self.query_raw(statement, slice_iter(params)).await?);

        let mut first = None;

        // Originally this was two calls to `try_next().await?`,
        // once for the first element, and second to error if more than one.
        //
        // However, this new form with only one .await in a loop generates
        // slightly smaller codegen/stack usage for the resulting future.
        while let Some(row) = stream.try_next().await? {
            if first.is_some() {
                return Err(Error::row_count());
            }

            first = Some(row);
        }

        Ok(first)
    }

    /// Like [`Client::query_opt`] but returns an optional scalar.
    pub async fn query_opt_scalar<R: FromSqlOwned, T>(
        &self,
        statement: &T,
        params: &[&(dyn ToSql + Sync)],
    ) -> Result<Option<R>, Error>
    where
        T: ?Sized + ToStatement + fmt::Debug,
    {
        let row = self.query_opt(statement, params).await?;

        if let Some(row) = &row {
            if row.len() != 1 {
                return Err(Error::column_count());
            }
        }

        row.map(|x| x.try_get::<_, R>(0)).transpose()
    }

    /// The maximally flexible version of [`query`].
    ///
    /// A statement may contain parameters, specified by `$n`, where `n` is the index of the parameter of the list
    /// provided, 1-indexed.
    ///
    /// The `statement` argument can either be a `Statement`, or a raw query string. If the same statement will be
    /// repeatedly executed (perhaps with different query parameters), consider preparing the statement up front
    /// with the `prepare` method.
    ///
    /// [`query`]: #method.query
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # async fn async_main(client: &tokio_kingbase::Client) -> Result<(), tokio_kingbase::Error> {
    /// use std::pin::pin;
    /// use futures_util::TryStreamExt;
    ///
    /// let params: Vec<String> = vec![
    ///     "first param".into(),
    ///     "second param".into(),
    /// ];
    /// let mut it = pin!(client.query_raw(
    ///     "SELECT foo FROM bar WHERE biz = $1 AND baz = $2",
    ///     params,
    /// ).await?);
    ///
    /// while let Some(row) = it.try_next().await? {
    ///     let foo: i32 = row.get("foo");
    ///     println!("foo: {}", foo);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub async fn query_raw<T, P, I>(&self, statement: &T, params: I) -> Result<RowStream, Error>
    where
        T: ?Sized + ToStatement,
        P: BorrowToSql,
        I: IntoIterator<Item = P>,
        I::IntoIter: ExactSizeIterator,
    {
        let statement = statement.__convert().into_statement(&self.inner).await?;
        query::query(&self.inner, statement, params).await
    }

    /// Like `query`, but requires the types of query parameters to be explicitly specified.
    ///
    /// Compared to `query`, this method allows performing queries without three round trips (for
    /// prepare, execute, and close) by requiring the caller to specify parameter values along with
    /// their Kingbase type. Thus, this is suitable in environments where prepared statements aren't
    /// supported (such as Cloudflare Workers with Hyperdrive).
    ///
    /// A statement may contain parameters, specified by `$n`, where `n` is the index of the
    /// parameter of the list provided, 1-indexed.
    pub async fn query_typed(
        &self,
        query: &str,
        params: &[(&(dyn ToSql + Sync), Type)],
    ) -> Result<Vec<Row>, Error> {
        self.query_typed_raw(query, params.iter().map(|(v, t)| (*v, t.clone())))
            .await?
            .try_collect()
            .await
    }

    /// Executes a typed KingbaseES call without probing `pg_proc`.
    ///
    /// Directions are specified per binding slot, as in
    /// [`Self::prepare_typed_with_directions`]. The server determines the output columns.
    pub async fn query_typed_with_directions(
        &self,
        query: &str,
        params: &[(&(dyn ToSql + Sync), Type)],
        directions: &[CallParameterDirection],
    ) -> Result<Vec<Row>, Error> {
        query::query_typed_with_directions(
            &self.inner,
            query,
            params.iter().map(|(value, ty)| (*value, ty.clone())),
            Some(directions),
        )
        .await?
        .try_collect()
        .await
    }

    /// Like `query_one`, but requires the types of query parameters to be explicitly specified.
    ///
    /// Compared to `query_one`, this method allows performing queries without three round trips (for
    /// prepare, execute, and close) by requiring the caller to specify parameter values along with
    /// their Kingbase type. Thus, this is suitable in environments where prepared statements aren't
    /// supported (such as Cloudflare Workers with Hyperdrive).
    ///
    /// Executes a statement which returns a single row, returning it.
    ///
    /// Returns an error if the query does not return exactly one row.
    ///
    /// A statement may contain parameters, specified by `$n`, where `n` is the index of the parameter of the list
    /// provided, 1-indexed.
    ///
    pub async fn query_typed_one(
        &self,
        statement: &str,
        params: &[(&(dyn ToSql + Sync), Type)],
    ) -> Result<Row, Error> {
        self.query_typed_opt(statement, params)
            .await
            .and_then(|res| res.ok_or_else(Error::row_count))
    }

    /// Like `query_one`, but requires the types of query parameters to be explicitly specified.
    ///
    /// Compared to `query_one`, this method allows performing queries without three round trips (for
    /// prepare, execute, and close) by requiring the caller to specify parameter values along with
    /// their Kingbase type. Thus, this is suitable in environments where prepared statements aren't
    /// supported (such as Cloudflare Workers with Hyperdrive).
    ///
    /// A statement may contain parameters, specified by `$n`, where `n` is the index of the
    /// parameter of the list provided, 1-indexed.
    /// Executes a statements which returns zero or one rows, returning it.
    ///
    /// Returns an error if the query returns more than one row.
    pub async fn query_typed_opt(
        &self,
        statement: &str,
        params: &[(&(dyn ToSql + Sync), Type)],
    ) -> Result<Option<Row>, Error> {
        let mut stream = pin!(
            self.query_typed_raw(statement, params.iter().map(|(v, t)| (*v, t.clone())))
                .await?
        );

        let mut first = None;

        // Originally this was two calls to `try_next().await?`,
        // once for the first element, and second to error if more than one.
        //
        // However, this new form with only one .await in a loop generates
        // slightly smaller codegen/stack usage for the resulting future.
        while let Some(row) = stream.try_next().await? {
            if first.is_some() {
                return Err(Error::row_count());
            }

            first = Some(row);
        }

        Ok(first)
    }

    /// The maximally flexible version of [`query_typed`].
    ///
    /// Compared to `query`, this method allows performing queries without three round trips (for
    /// prepare, execute, and close) by requiring the caller to specify parameter values along with
    /// their Kingbase type. Thus, this is suitable in environments where prepared statements aren't
    /// supported (such as Cloudflare Workers with Hyperdrive).
    ///
    /// A statement may contain parameters, specified by `$n`, where `n` is the index of the
    /// parameter of the list provided, 1-indexed.
    ///
    /// [`query_typed`]: #method.query_typed
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # async fn async_main(client: &tokio_kingbase::Client) -> Result<(), tokio_kingbase::Error> {
    /// use std::pin::pin;
    /// use futures_util::{TryStreamExt};
    /// use tokio_kingbase::types::Type;
    ///
    /// let params: Vec<(String, Type)> = vec![
    ///     ("first param".into(), Type::TEXT),
    ///     ("second param".into(), Type::TEXT),
    /// ];
    /// let mut it = pin!(client.query_typed_raw(
    ///     "SELECT foo FROM bar WHERE biz = $1 AND baz = $2",
    ///     params,
    /// ).await?);
    ///
    /// while let Some(row) = it.try_next().await? {
    ///     let foo: i32 = row.get("foo");
    ///     println!("foo: {}", foo);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    /// Rows may be buffered while the driver looks up previously unseen result types.
    pub async fn query_typed_raw<P, I>(&self, query: &str, params: I) -> Result<RowStream, Error>
    where
        P: BorrowToSql,
        I: IntoIterator<Item = (P, Type)>,
    {
        query::query_typed(&self.inner, query, params).await
    }

    /// Executes a statement, returning the number of rows modified.
    ///
    /// A statement may contain parameters, specified by `$n`, where `n` is the index of the parameter of the list
    /// provided, 1-indexed.
    ///
    /// The `statement` argument can either be a `Statement`, or a raw query string. If the same statement will be
    /// repeatedly executed (perhaps with different query parameters), consider preparing the statement up front
    /// with the `prepare` method.
    ///
    /// If the statement does not modify any rows (e.g. `SELECT`), 0 is returned.
    pub async fn execute<T>(
        &self,
        statement: &T,
        params: &[&(dyn ToSql + Sync)],
    ) -> Result<u64, Error>
    where
        T: ?Sized + ToStatement,
    {
        self.execute_raw(statement, slice_iter(params)).await
    }

    /// Executes a statement, returning the number of rows modified.
    ///
    /// A statement may contain parameters, specified by `$n`, where `n` is the index of the parameter of the list
    /// provided, 1-indexed.
    ///
    /// The `statement` argument can either be a `Statement`, or a raw query string. If the same statement will be
    /// repeatedly executed (perhaps with different query parameters), consider preparing the statement up front
    /// with the `prepare` method.
    ///
    /// If the statement does not modify any rows (e.g. `SELECT`), 0 is returned.
    pub async fn execute_typed(
        &self,
        statement: &str,
        params: &[(&(dyn ToSql + Sync), Type)],
    ) -> Result<u64, Error> {
        query::execute_typed(
            &self.inner,
            statement,
            params.iter().map(|(v, t)| (*v, t.clone())),
        )
        .await
    }

    /// The maximally flexible version of [`execute`].
    ///
    /// A statement may contain parameters, specified by `$n`, where `n` is the index of the parameter of the list
    /// provided, 1-indexed.
    ///
    /// The `statement` argument can either be a `Statement`, or a raw query string. If the same statement will be
    /// repeatedly executed (perhaps with different query parameters), consider preparing the statement up front
    /// with the `prepare` method.
    ///
    /// [`execute`]: #method.execute
    pub async fn execute_raw<T, P, I>(&self, statement: &T, params: I) -> Result<u64, Error>
    where
        T: ?Sized + ToStatement,
        P: BorrowToSql,
        I: IntoIterator<Item = P>,
        I::IntoIter: ExactSizeIterator,
    {
        let statement = statement.__convert().into_statement(&self.inner).await?;
        query::execute(self.inner(), statement, params).await
    }

    /// Executes a `COPY FROM STDIN` statement, returning a sink used to write the copy data.
    ///
    /// PostgreSQL does not support parameters in `COPY` statements, so this method does not take any. The copy *must*
    /// be explicitly completed via the `Sink::close` or `finish` methods. If it is not, the copy will be aborted.
    pub async fn copy_in<T, U>(&self, statement: &T) -> Result<CopyInSink<U>, Error>
    where
        T: ?Sized + ToStatement,
        U: Buf + 'static + Send,
    {
        let statement = statement.__convert().into_statement(&self.inner).await?;
        copy_in::copy_in(self.inner(), statement).await
    }

    /// Executes a `COPY TO STDOUT` statement, returning a stream of the resulting data.
    ///
    /// PostgreSQL does not support parameters in `COPY` statements, so this method does not take any.
    pub async fn copy_out<T>(&self, statement: &T) -> Result<CopyOutStream, Error>
    where
        T: ?Sized + ToStatement,
    {
        let statement = statement.__convert().into_statement(&self.inner).await?;
        copy_out::copy_out(self.inner(), statement).await
    }

    /// Executes a sequence of SQL statements using the simple query protocol, returning the resulting rows.
    ///
    /// Statements should be separated by semicolons. If an error occurs, execution of the sequence will stop at that
    /// point. The simple query protocol returns the values in rows as strings rather than in their binary encodings,
    /// so the associated row type doesn't work with the `FromSql` trait. Rather than simply returning a list of the
    /// rows, this method returns a list of an enum which indicates either the completion of one of the commands,
    /// or a row of data. This preserves the framing between the separate statements in the request.
    ///
    /// # Warning
    ///
    /// Prepared statements should be use for any query which contains user-specified data, as they provided the
    /// functionality to safely embed that data in the request. Do not form statements via string concatenation and pass
    /// them to this method!
    pub async fn simple_query(&self, query: &str) -> Result<Vec<SimpleQueryMessage>, Error> {
        self.simple_query_raw(query).await?.try_collect().await
    }

    /// Executes a sequence of SQL statements using the simple query protocol, returning the resulting rows as a stream.
    ///
    /// Statements should be separated by semicolons. If an error occurs, execution of the sequence will stop at that
    /// point. The simple query protocol returns the values in rows as strings rather than in their binary encodings,
    /// so the associated row type doesn't work with the `FromSql` trait. Rather than simply returning a list of the
    /// rows, this method returns a list of an enum which indicates either the completion of one of the commands,
    /// or a row of data. This preserves the framing between the separate statements in the request.
    ///
    /// # Warning
    ///
    /// Prepared statements should be use for any query which contains user-specified data, as they provided the
    /// functionality to safely embed that data in the request. Do not form statements via string concatenation and pass
    /// them to this method!
    pub async fn simple_query_raw(&self, query: &str) -> Result<SimpleQueryStream, Error> {
        simple_query::simple_query(self.inner(), query).await
    }

    /// Executes a sequence of SQL statements using the simple query protocol.
    ///
    /// Statements should be separated by semicolons. If an error occurs, execution of the sequence will stop at that
    /// point. This is intended for use when, for example, initializing a database schema.
    ///
    /// # Warning
    ///
    /// Prepared statements should be use for any query which contains user-specified data, as they provided the
    /// functionality to safely embed that data in the request. Do not form statements via string concatenation and pass
    /// them to this method!
    pub async fn batch_execute(&self, query: &str) -> Result<(), Error> {
        simple_query::batch_execute(self.inner(), query).await
    }

    /// Check that the connection is alive and wait for the confirmation.
    pub async fn check_connection(&self) -> Result<(), Error> {
        // sync is a very quick message to test the connection health.
        query::sync(self.inner()).await
    }

    /// Begins a new database transaction.
    ///
    /// The transaction will roll back by default - use the `commit` method to commit it.
    pub async fn transaction(&mut self) -> Result<Transaction<'_>, Error> {
        self.build_transaction().start().await
    }

    /// Returns a builder for a transaction with custom settings.
    ///
    /// Unlike the `transaction` method, the builder can be used to control the transaction's isolation level and other
    /// attributes.
    pub fn build_transaction(&mut self) -> TransactionBuilder<'_> {
        TransactionBuilder::new(self)
    }

    /// Constructs a cancellation token that can later be used to request cancellation of a query running on the
    /// connection associated with this client.
    pub fn cancel_token(&self) -> CancelToken {
        CancelToken {
            #[cfg(feature = "runtime")]
            socket_config: self.socket_config.clone(),
            ssl_mode: self.ssl_mode,
            ssl_negotiation: self.ssl_negotiation,
            process_id: self.process_id,
            secret_key: self.secret_key,
        }
    }

    /// Attempts to cancel an in-progress query.
    ///
    /// The server provides no information about whether a cancellation attempt was successful or not. An error will
    /// only be returned if the client was unable to connect to the database.
    ///
    /// Requires the `runtime` Cargo feature (enabled by default).
    #[cfg(feature = "runtime")]
    #[deprecated(since = "0.6.0", note = "use Client::cancel_token() instead")]
    pub async fn cancel_query<T>(&self, tls: T) -> Result<(), Error>
    where
        T: MakeTlsConnect<Socket>,
    {
        self.cancel_token().cancel_query(tls).await
    }

    /// Like `cancel_query`, but uses a stream which is already connected to the server rather than opening a new
    /// connection itself.
    #[deprecated(since = "0.6.0", note = "use Client::cancel_token() instead")]
    pub async fn cancel_query_raw<S, T>(&self, stream: S, tls: T) -> Result<(), Error>
    where
        S: AsyncRead + AsyncWrite + Unpin,
        T: TlsConnect<S>,
    {
        self.cancel_token().cancel_query_raw(stream, tls).await
    }

    /// Clears the client's type information cache.
    ///
    /// When user-defined types are used in a query, the client loads their definitions from the database and caches
    /// them for the lifetime of the client. If those definitions are changed in the database, this method can be used
    /// to flush the local cache and allow the new, updated definitions to be loaded.
    pub fn clear_type_cache(&self) {
        self.inner().clear_type_cache();
    }

    /// Determines if the connection to the server has already closed.
    ///
    /// In that case, all future queries will fail.
    pub fn is_closed(&self) -> bool {
        self.inner.sender.is_closed()
    }

    #[doc(hidden)]
    pub fn __private_api_rollback(&self, name: Option<&str>) {
        let buf = self.inner().with_buf(|buf| {
            if let Some(name) = name {
                frontend::query(&format!("ROLLBACK TO {}", name), buf).unwrap();
            } else {
                frontend::query("ROLLBACK", buf).unwrap();
            }
            buf.split().freeze()
        });
        let _ = self
            .inner()
            .send_unordered(RequestMessages::Single(FrontendMessage::Raw(buf)));
    }

    #[doc(hidden)]
    pub fn __private_api_close(&mut self) {
        self.inner.sender.close_channel()
    }
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client").finish()
    }
}
