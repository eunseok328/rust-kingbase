use bytes::BytesMut;
use jiff_02::{
    Span, SpanRound, Timestamp, Unit,
    civil::{Date, DateTime, Time},
};
use kingbase_protocol::types;
use std::error::Error;

use crate::kingbase::{SqlServerDateTime2, SqlServerTime};
use crate::{FromSql, IsNull, ToSql, Type};

const fn base() -> DateTime {
    DateTime::constant(2000, 1, 1, 0, 0, 0, 0)
}

/// The number of seconds from the Unix epoch to 2000-01-01 00:00:00 UTC.
const PG_EPOCH: i64 = 946684800;

fn base_ts() -> Timestamp {
    Timestamp::new(PG_EPOCH, 0).unwrap()
}

fn round_us<'a>() -> SpanRound<'a> {
    SpanRound::new().largest(Unit::Microsecond)
}

fn decode_err<E>(_e: E) -> Box<dyn Error + Sync + Send>
where
    E: Error,
{
    "value too large to decode".into()
}

fn transmit_err<E>(_e: E) -> Box<dyn Error + Sync + Send>
where
    E: Error,
{
    "value too large to transmit".into()
}

impl<'a> FromSql<'a> for DateTime {
    fn from_sql(ty: &Type, raw: &[u8]) -> Result<DateTime, Box<dyn Error + Sync + Send>> {
        if *ty == Type::SQLSERVER_DATETIME2 {
            let (days, time) = SqlServerDateTime2::from_sql(ty, raw)?.day_and_time()?;
            let date = base().date().checked_add(Span::new().try_days(days)?)?;
            return Ok(date.to_datetime(sqlserver_time(time)?));
        }
        let v = types::timestamp_from_sql(raw)?;
        Span::new()
            .try_microseconds(v)
            .and_then(|s| base().checked_add(s))
            .map_err(decode_err)
    }

    accepts!(
        TIMESTAMP,
        MYSQL_DATETIME,
        MYSQL_SYS_TIMESTAMP,
        ORACLE_SYS_DATE,
        SQLSERVER_DATETIME,
        SQLSERVER_DATETIME2,
        SQLSERVER_SMALLDATETIME
    );
}

impl ToSql for DateTime {
    fn to_sql(&self, ty: &Type, w: &mut BytesMut) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        if *ty == Type::SQLSERVER_DATETIME2 {
            let days = i64::from(self.date().since(base().date())?.get_days());
            let time = sqlserver_clock(self.time())?;
            return SqlServerDateTime2::from_day_and_time(days, time)?.to_sql(ty, w);
        }
        let v = self
            .since(base())
            .and_then(|s| s.round(round_us().relative(base())))
            .map_err(transmit_err)?
            .get_microseconds();
        types::timestamp_to_sql(v, w);
        Ok(IsNull::No)
    }

    accepts!(
        TIMESTAMP,
        MYSQL_DATETIME,
        MYSQL_SYS_TIMESTAMP,
        ORACLE_SYS_DATE,
        SQLSERVER_DATETIME,
        SQLSERVER_DATETIME2,
        SQLSERVER_SMALLDATETIME
    );
    to_sql_checked!();
}

impl<'a> FromSql<'a> for Timestamp {
    fn from_sql(_: &Type, raw: &[u8]) -> Result<Timestamp, Box<dyn Error + Sync + Send>> {
        let v = types::timestamp_from_sql(raw)?;
        Span::new()
            .try_microseconds(v)
            .and_then(|s| base_ts().checked_add(s))
            .map_err(decode_err)
    }

    accepts!(TIMESTAMPTZ, MYSQL_SYS_TIMESTAMP);
}

impl ToSql for Timestamp {
    fn to_sql(&self, _: &Type, w: &mut BytesMut) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        let v = self
            .since(base_ts())
            .and_then(|s| s.round(round_us()))
            .map_err(transmit_err)?
            .get_microseconds();
        types::timestamp_to_sql(v, w);
        Ok(IsNull::No)
    }

    accepts!(TIMESTAMPTZ, MYSQL_SYS_TIMESTAMP);
    to_sql_checked!();
}

impl<'a> FromSql<'a> for Date {
    fn from_sql(_: &Type, raw: &[u8]) -> Result<Date, Box<dyn Error + Sync + Send>> {
        let v = types::date_from_sql(raw)?;
        Span::new()
            .try_days(v)
            .and_then(|s| base().date().checked_add(s))
            .map_err(decode_err)
    }
    accepts!(DATE, MYSQL_SYS_DATE, SQLSERVER_SYS_DATE);
}

impl ToSql for Date {
    fn to_sql(&self, _: &Type, w: &mut BytesMut) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        let v = self.since(base().date()).map_err(transmit_err)?.get_days();
        types::date_to_sql(v, w);
        Ok(IsNull::No)
    }

    accepts!(DATE, MYSQL_SYS_DATE, SQLSERVER_SYS_DATE);
    to_sql_checked!();
}

impl<'a> FromSql<'a> for Time {
    fn from_sql(ty: &Type, raw: &[u8]) -> Result<Time, Box<dyn Error + Sync + Send>> {
        if *ty == Type::SQLSERVER_SYS_TIME {
            return sqlserver_time(SqlServerTime::from_sql(ty, raw)?);
        }
        let v = crate::kingbase::validate_time_of_day(ty, types::time_from_sql(raw)?)?;
        Span::new()
            .try_microseconds(v)
            .and_then(|s| Time::midnight().checked_add(s))
            .map_err(decode_err)
    }

    accepts!(TIME, MYSQL_SYS_TIME, SQLSERVER_SYS_TIME);
}

impl ToSql for Time {
    fn to_sql(&self, ty: &Type, w: &mut BytesMut) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        if *ty == Type::SQLSERVER_SYS_TIME {
            return sqlserver_clock(*self)?.to_sql(ty, w);
        }
        let v = self
            .since(Time::midnight())
            .and_then(|s| s.round(round_us()))
            .map_err(transmit_err)?
            .get_microseconds();
        types::time_to_sql(crate::kingbase::validate_time_of_day(ty, v)?, w);
        Ok(IsNull::No)
    }

    accepts!(TIME, MYSQL_SYS_TIME, SQLSERVER_SYS_TIME);
    to_sql_checked!();
}

fn sqlserver_time(time: SqlServerTime) -> Result<Time, Box<dyn Error + Sync + Send>> {
    let (hour, minute, second, nanos) = time.clock();
    Ok(Time::new(
        hour as i8,
        minute as i8,
        second as i8,
        nanos as i32,
    )?)
}

fn sqlserver_clock(time: Time) -> Result<SqlServerTime, &'static str> {
    SqlServerTime::from_clock(
        time.hour() as u8,
        time.minute() as u8,
        time.second() as u8,
        time.subsec_nanosecond() as u32,
    )
}
