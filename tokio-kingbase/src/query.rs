use crate::client::{CompatibleMode, InnerClient, Responses};
use crate::codec::FrontendMessage;
use crate::connection::RequestMessages;
use crate::prepare::get_type;
use crate::types::{BorrowToSql, IsNull};
use crate::{CallParameterDirection, Column, Error, Portal, Row, Statement};
use bytes::{Bytes, BytesMut};
use fallible_iterator::FallibleIterator;
use futures_util::Stream;
use futures_util::future::{Either, select};
use kingbase_protocol::message::backend::{CommandCompleteBody, Message, RowDescriptionBody};
use kingbase_protocol::message::frontend;
use kingbase_types::Type;
use log::{Level, debug, log_enabled};
use pin_project_lite::pin_project;
use std::borrow::Cow;
use std::collections::VecDeque;
use std::fmt;
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::task::{Context, Poll, ready};

struct BorrowToSqlParamsDebug<'a, T>(&'a [T]);

impl<T> fmt::Debug for BorrowToSqlParamsDebug<'_, T>
where
    T: BorrowToSql,
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.0.iter().map(|x| x.borrow_to_sql()))
            .finish()
    }
}

pub async fn query<P, I>(
    client: &InnerClient,
    statement: Statement,
    params: I,
) -> Result<RowStream, Error>
where
    P: BorrowToSql,
    I: IntoIterator<Item = P>,
    I::IntoIter: ExactSizeIterator,
{
    query_impl(client, statement, params, true).await
}

pub(crate) async fn catalog_query<P, I>(
    client: &InnerClient,
    statement: Statement,
    params: I,
) -> Result<RowStream, Error>
where
    P: BorrowToSql,
    I: IntoIterator<Item = P>,
    I::IntoIter: ExactSizeIterator,
{
    query_impl(client, statement, params, false).await
}

async fn query_impl<P, I>(
    client: &InnerClient,
    statement: Statement,
    params: I,
    ordered: bool,
) -> Result<RowStream, Error>
where
    P: BorrowToSql,
    I: IntoIterator<Item = P>,
    I::IntoIter: ExactSizeIterator,
{
    let buf = if log_enabled!(Level::Debug) {
        let params = params.into_iter().collect::<Vec<_>>();
        debug!(
            "executing statement {} with parameters: {:?}",
            statement.name(),
            BorrowToSqlParamsDebug(params.as_slice()),
        );
        encode(client, &statement, params)?
    } else {
        encode(client, &statement, params)?
    };
    let responses = start(client, buf, ordered).await?;
    Ok(RowStream {
        statement,
        responses,
        prefetched: VecDeque::new(),
        rows_affected: None,
    })
}

pub async fn query_typed<P, I>(
    client: &Arc<InnerClient>,
    query: &str,
    params: I,
) -> Result<RowStream, Error>
where
    P: BorrowToSql,
    I: IntoIterator<Item = (P, Type)>,
{
    query_typed_with_directions(client, query, params, None).await
}

pub(crate) async fn query_typed_with_directions<P, I>(
    client: &Arc<InnerClient>,
    query: &str,
    params: I,
    directions: Option<&[CallParameterDirection]>,
) -> Result<RowStream, Error>
where
    P: BorrowToSql,
    I: IntoIterator<Item = (P, Type)>,
{
    let mut responses = send_typed(client, query, params, directions).await?;

    loop {
        match responses.next().await? {
            Message::ParseComplete | Message::BindComplete | Message::ParameterDescription(_) => {}
            Message::NoData => {
                return Ok(RowStream {
                    statement: Statement::unnamed(vec![], vec![]),
                    responses,
                    prefetched: VecDeque::new(),
                    rows_affected: None,
                });
            }
            Message::RowDescription(row_description) => {
                let mut prefetched = VecDeque::new();
                let columns = {
                    // A cold type lookup is queued behind this query on the same connection.
                    // Keep draining its rows while the lookup waits for the connection.
                    let resolve = pin!(resolve_columns(client, row_description));
                    let drain = pin!(prefetch_rows(&mut responses, &mut prefetched));
                    match select(resolve, drain).await {
                        Either::Left((columns, _)) => columns?,
                        Either::Right((done, resolve)) => {
                            done?;
                            resolve.await?
                        }
                    }
                };
                return Ok(RowStream {
                    statement: Statement::unnamed(vec![], columns),
                    responses,
                    prefetched,
                    rows_affected: None,
                });
            }
            _ => return Err(Error::unexpected_message()),
        }
    }
}

async fn prefetch_rows(
    responses: &mut Responses,
    prefetched: &mut VecDeque<Message>,
) -> Result<(), Error> {
    loop {
        let message = responses.next().await?;
        let done = matches!(message, Message::ReadyForQuery(_));
        prefetched.push_back(message);
        if done {
            return Ok(());
        }
    }
}

async fn resolve_columns(
    client: &Arc<InnerClient>,
    description: RowDescriptionBody,
) -> Result<Vec<Column>, Error> {
    let mut columns = Vec::new();
    let mut fields = description.fields();
    while let Some(field) = fields.next().map_err(Error::parse)? {
        columns.push(Column {
            name: field.name().to_string(),
            table_oid: Some(field.table_oid()).filter(|n| *n != 0),
            column_id: Some(field.column_id()).filter(|n| *n != 0),
            type_modifier: field.type_modifier(),
            r#type: get_type(client, field.type_oid()).await?,
        });
    }
    Ok(columns)
}

pub async fn execute_typed<P, I>(
    client: &Arc<InnerClient>,
    query: &str,
    params: I,
) -> Result<u64, Error>
where
    P: BorrowToSql,
    I: IntoIterator<Item = (P, Type)>,
{
    let mut responses = send_typed(client, query, params, None).await?;

    let mut rows = 0;

    loop {
        match responses.next().await? {
            Message::ParseComplete
            | Message::BindComplete
            | Message::ParameterDescription(_)
            | Message::RowDescription(_) => {}
            Message::NoData => {
                rows = 0;
            }

            Message::DataRow(_) => {}
            Message::CommandComplete(body) => {
                rows = extract_row_affected(&body)?;
            }

            Message::EmptyQueryResponse => rows = 0,
            Message::ReadyForQuery(_) => return Ok(rows),
            _ => {
                return Err(Error::unexpected_message());
            }
        }
    }
}

async fn send_typed<P, I>(
    client: &Arc<InnerClient>,
    query: &str,
    params: I,
    directions: Option<&[CallParameterDirection]>,
) -> Result<Responses, Error>
where
    P: BorrowToSql,
    I: IntoIterator<Item = (P, Type)>,
{
    let _order = client.request_order().await;
    let (query, call, mut param_oids, bind_and_execute) = {
        let params = params.into_iter().collect::<Vec<_>>();
        let mut param_oids = params.iter().map(|(_, t)| t.oid()).collect::<Vec<_>>();
        let query = rewrite_typed_query(client, query, &params)?;
        let call = if let Some(directions) = directions {
            crate::call::encode_explicit_directions(
                client.compatible_mode(),
                directions,
                &mut param_oids,
            )?;
            None
        } else {
            crate::call::positional_call(client, &query)
                .map(|call| (call.name.to_owned(), call.slots, call.package))
        };
        let Some(call) = call else {
            let buf = client.with_buf(|buf| {
                frontend::parse("", &query, param_oids, buf).map_err(Error::parse)?;
                encode_typed_execution(params, buf)?;
                Ok::<_, Error>(buf.split().freeze())
            })?;
            return client.send_unordered(RequestMessages::Single(FrontendMessage::Raw(buf)));
        };
        // Serialize the user values before awaiting the catalog lookup.
        let mut buf = BytesMut::new();
        encode_typed_execution(params, &mut buf)?;
        (query, call, param_oids, buf)
    };
    let (name, slots, package) = call;
    crate::call::parameter_oids(client, &name, slots, package, &mut param_oids).await?;
    let buf = client.with_buf(|buf| {
        frontend::parse("", &query, param_oids, buf).map_err(Error::parse)?;
        buf.extend_from_slice(&bind_and_execute);
        Ok::<_, Error>(buf.split().freeze())
    })?;
    client.send_unordered(RequestMessages::Single(FrontendMessage::Raw(buf)))
}

fn encode_typed_execution<P: BorrowToSql>(
    params: Vec<(P, Type)>,
    buf: &mut BytesMut,
) -> Result<(), Error> {
    encode_bind_raw("", params, "", buf)?;
    frontend::describe(b'S', "", buf).map_err(Error::encode)?;
    frontend::execute("", 0, buf).map_err(Error::encode)?;
    frontend::sync(buf);
    Ok(())
}

fn rewrite_typed_query<'a, P>(
    client: &InnerClient,
    query: &'a str,
    params: &[(P, Type)],
) -> Result<Cow<'a, str>, Error> {
    let mode = client.compatible_mode();
    if mode == CompatibleMode::Pg {
        return Ok(Cow::Borrowed(query));
    }

    // Only SQL Server's named EXEC rewrite needs parameter types.
    let types = if mode == CompatibleMode::SqlServer {
        params.iter().map(|(_, ty)| ty.clone()).collect()
    } else {
        Vec::new()
    };
    crate::sql_compat::rewrite_query(mode, client.sql_parse_settings(), query, &types)
        .map_err(Error::sql_rewrite)
}

pub async fn query_portal(
    client: &InnerClient,
    portal: &Portal,
    max_rows: i32,
) -> Result<RowStream, Error> {
    let buf = client.with_buf(|buf| {
        frontend::execute(portal.name(), max_rows, buf).map_err(Error::encode)?;
        frontend::sync(buf);
        Ok(buf.split().freeze())
    })?;

    let responses = client
        .send(RequestMessages::Single(FrontendMessage::Raw(buf)))
        .await?;

    Ok(RowStream {
        statement: portal.statement().clone(),
        responses,
        prefetched: VecDeque::new(),
        rows_affected: None,
    })
}

/// Extract the number of rows affected from [`CommandCompleteBody`].
pub fn extract_row_affected(body: &CommandCompleteBody) -> Result<u64, Error> {
    let rows = body
        .tag()
        .map_err(Error::parse)?
        .rsplit(' ')
        .next()
        .unwrap()
        .parse()
        .unwrap_or(0);
    Ok(rows)
}

pub async fn execute<P, I>(
    client: &InnerClient,
    statement: Statement,
    params: I,
) -> Result<u64, Error>
where
    P: BorrowToSql,
    I: IntoIterator<Item = P>,
    I::IntoIter: ExactSizeIterator,
{
    let buf = if log_enabled!(Level::Debug) {
        let params = params.into_iter().collect::<Vec<_>>();
        debug!(
            "executing statement {} with parameters: {:?}",
            statement.name(),
            BorrowToSqlParamsDebug(params.as_slice()),
        );
        encode(client, &statement, params)?
    } else {
        encode(client, &statement, params)?
    };
    let mut responses = start(client, buf, true).await?;

    let mut rows = 0;
    loop {
        match responses.next().await? {
            Message::DataRow(_) => {}
            Message::CommandComplete(body) => {
                rows = extract_row_affected(&body)?;
            }
            Message::EmptyQueryResponse => rows = 0,
            Message::ReadyForQuery(_) => return Ok(rows),
            _ => return Err(Error::unexpected_message()),
        }
    }
}

async fn start(client: &InnerClient, buf: Bytes, ordered: bool) -> Result<Responses, Error> {
    let request = RequestMessages::Single(FrontendMessage::Raw(buf));
    let mut responses = if ordered {
        client.send(request).await?
    } else {
        client.send_unordered(request)?
    };

    match responses.next().await? {
        Message::BindComplete => {}
        _ => return Err(Error::unexpected_message()),
    }

    Ok(responses)
}

pub fn encode<P, I>(client: &InnerClient, statement: &Statement, params: I) -> Result<Bytes, Error>
where
    P: BorrowToSql,
    I: IntoIterator<Item = P>,
    I::IntoIter: ExactSizeIterator,
{
    client.with_buf(|buf| {
        encode_bind(statement, params, "", buf)?;
        frontend::execute("", 0, buf).map_err(Error::encode)?;
        frontend::sync(buf);
        Ok(buf.split().freeze())
    })
}

pub fn encode_bind<P, I>(
    statement: &Statement,
    params: I,
    portal: &str,
    buf: &mut BytesMut,
) -> Result<(), Error>
where
    P: BorrowToSql,
    I: IntoIterator<Item = P>,
    I::IntoIter: ExactSizeIterator,
{
    let params = params.into_iter();
    if params.len() != statement.params().len() {
        return Err(Error::parameters(params.len(), statement.params().len()));
    }

    encode_bind_raw(
        statement.name(),
        params.zip(statement.params().iter().cloned()),
        portal,
        buf,
    )
}

fn encode_bind_raw<P, I>(
    statement_name: &str,
    params: I,
    portal: &str,
    buf: &mut BytesMut,
) -> Result<(), Error>
where
    P: BorrowToSql,
    I: IntoIterator<Item = (P, Type)>,
    I::IntoIter: ExactSizeIterator,
{
    let (param_formats, params): (Vec<_>, Vec<_>) = params
        .into_iter()
        .map(|(p, ty)| (p.borrow_to_sql().encode_format(&ty) as i16, (p, ty)))
        .unzip();

    let mut error_idx = 0;
    let r = frontend::bind(
        portal,
        statement_name,
        param_formats,
        params.into_iter().enumerate(),
        |(idx, (param, ty)), buf| match param.borrow_to_sql().to_sql_checked(&ty, buf) {
            Ok(IsNull::No) => Ok(kingbase_protocol::IsNull::No),
            Ok(IsNull::Yes) => Ok(kingbase_protocol::IsNull::Yes),
            Err(e) => {
                error_idx = idx;
                Err(e)
            }
        },
        Some(1),
        buf,
    );
    match r {
        Ok(()) => Ok(()),
        Err(frontend::BindError::Conversion(e)) => Err(Error::to_sql(e, error_idx)),
        Err(frontend::BindError::Serialization(e)) => Err(Error::encode(e)),
    }
}

pin_project! {
    /// A stream of table rows.
    #[project(!Unpin)]
    pub struct RowStream {
        statement: Statement,
        responses: Responses,
        prefetched: VecDeque<Message>,
        rows_affected: Option<u64>,
    }
}

impl Stream for RowStream {
    type Item = Result<Row, Error>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.project();
        loop {
            let message = match this.prefetched.pop_front() {
                Some(message) => message,
                None => ready!(this.responses.poll_next(cx)?),
            };
            match message {
                Message::DataRow(body) => {
                    return Poll::Ready(Some(Ok(Row::new(this.statement.clone(), body)?)));
                }
                Message::CommandComplete(body) => {
                    *this.rows_affected = Some(extract_row_affected(&body)?);
                }
                Message::EmptyQueryResponse | Message::PortalSuspended => {}
                Message::ReadyForQuery(_) => return Poll::Ready(None),
                _ => return Poll::Ready(Some(Err(Error::unexpected_message()))),
            }
        }
    }
}

impl RowStream {
    /// Returns the number of rows affected by the query.
    ///
    /// This function will return `None` until the stream has been exhausted.
    pub fn rows_affected(&self) -> Option<u64> {
        self.rows_affected
    }
}

pub async fn sync(client: &InnerClient) -> Result<(), Error> {
    let buf = Bytes::from_static(b"S\0\0\0\x04");
    let mut responses = client
        .send(RequestMessages::Single(FrontendMessage::Raw(buf)))
        .await?;

    match responses.next().await? {
        Message::ReadyForQuery(_) => Ok(()),
        _ => Err(Error::unexpected_message()),
    }
}
