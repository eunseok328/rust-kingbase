use bytes::BytesMut;
use kingbase_protocol::types;
use std::error::Error;
use time_02::{Date, Duration, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset, date, time};

use crate::kingbase::{SqlServerDateTime2, SqlServerTime};
use crate::{FromSql, IsNull, ToSql, Type};

#[rustfmt::skip]
const fn base() -> PrimitiveDateTime {
    PrimitiveDateTime::new(date!(2000-01-01), time!(00:00:00))
}

// `time` 0.2 represents years in the range -100_000..=100_000 and its `Add`
// implementations panic (rather than returning an error) when the result falls
// outside that range. Unlike `time` 0.3 it has no `checked_add`, so the
// resulting Julian day is validated against the representable range before the
// add is performed.
fn date_in_range(julian_day: i64) -> bool {
    let min = Date::try_from_ymd(-100_000, 1, 1)
        .expect("year is in range")
        .julian_day();
    let max = Date::try_from_ymd(100_000, 12, 31)
        .expect("year is in range")
        .julian_day();
    (min..=max).contains(&julian_day)
}

impl<'a> FromSql<'a> for PrimitiveDateTime {
    fn from_sql(ty: &Type, raw: &[u8]) -> Result<PrimitiveDateTime, Box<dyn Error + Sync + Send>> {
        if *ty == Type::SQLSERVER_DATETIME2 {
            let (days, time) = SqlServerDateTime2::from_sql(ty, raw)?.day_and_time()?;
            let date = base().date() + Duration::days(days);
            return Ok(PrimitiveDateTime::new(date, sqlserver_time(time)?));
        }
        let t = types::timestamp_from_sql(raw)?;
        // adding the sub-day remainder can shift the date by at most one day, so
        // a one-day margin guarantees the add below cannot overflow the range.
        let julian_day = base().date().julian_day() + Duration::microseconds(t).whole_days();
        if !date_in_range(julian_day - 1) || !date_in_range(julian_day + 1) {
            return Err("value too large to decode".into());
        }
        Ok(base() + Duration::microseconds(t))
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

impl ToSql for PrimitiveDateTime {
    fn to_sql(&self, ty: &Type, w: &mut BytesMut) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        if *ty == Type::SQLSERVER_DATETIME2 {
            let days = (self.date() - base().date()).whole_days();
            let time = sqlserver_clock(self.time())?;
            return SqlServerDateTime2::from_day_and_time(days, time)?.to_sql(ty, w);
        }
        let time = match i64::try_from((*self - base()).whole_microseconds()) {
            Ok(time) => time,
            Err(_) => return Err("value too large to transmit".into()),
        };
        types::timestamp_to_sql(time, w);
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

impl<'a> FromSql<'a> for OffsetDateTime {
    fn from_sql(type_: &Type, raw: &[u8]) -> Result<OffsetDateTime, Box<dyn Error + Sync + Send>> {
        let primitive = PrimitiveDateTime::from_sql(type_, raw)?;
        Ok(primitive.assume_utc())
    }

    accepts!(TIMESTAMPTZ, MYSQL_SYS_TIMESTAMP);
}

impl ToSql for OffsetDateTime {
    fn to_sql(
        &self,
        type_: &Type,
        w: &mut BytesMut,
    ) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        let utc_datetime = self.to_offset(UtcOffset::UTC);
        let date = utc_datetime.date();
        let time = utc_datetime.time();
        let primitive = PrimitiveDateTime::new(date, time);
        primitive.to_sql(type_, w)
    }

    accepts!(TIMESTAMPTZ, MYSQL_SYS_TIMESTAMP);
    to_sql_checked!();
}

impl<'a> FromSql<'a> for Date {
    fn from_sql(_: &Type, raw: &[u8]) -> Result<Date, Box<dyn Error + Sync + Send>> {
        let jd = types::date_from_sql(raw)?;
        let julian_day = base().date().julian_day() + i64::from(jd);
        if !date_in_range(julian_day) {
            return Err("value too large to decode".into());
        }
        Ok(base().date() + Duration::days(i64::from(jd)))
    }

    accepts!(DATE, MYSQL_SYS_DATE, SQLSERVER_SYS_DATE);
}

impl ToSql for Date {
    fn to_sql(&self, _: &Type, w: &mut BytesMut) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        let jd = (*self - base().date()).whole_days();
        let jd = i32::try_from(jd).map_err(|_| "value too large to transmit")?;

        types::date_to_sql(jd, w);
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
        let usec = crate::kingbase::validate_time_of_day(ty, types::time_from_sql(raw)?)?;
        Ok(time!(00:00:00) + Duration::microseconds(usec))
    }

    accepts!(TIME, MYSQL_SYS_TIME, SQLSERVER_SYS_TIME);
}

impl ToSql for Time {
    fn to_sql(&self, ty: &Type, w: &mut BytesMut) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        if *ty == Type::SQLSERVER_SYS_TIME {
            return sqlserver_clock(*self)?.to_sql(ty, w);
        }
        let delta = *self - time!(00:00:00);
        let time = match i64::try_from(delta.whole_microseconds()) {
            Ok(time) => time,
            Err(_) => return Err("value too large to transmit".into()),
        };
        types::time_to_sql(crate::kingbase::validate_time_of_day(ty, time)?, w);
        Ok(IsNull::No)
    }

    accepts!(TIME, MYSQL_SYS_TIME, SQLSERVER_SYS_TIME);
    to_sql_checked!();
}

fn sqlserver_time(time: SqlServerTime) -> Result<Time, Box<dyn Error + Sync + Send>> {
    let (hour, minute, second, nanos) = time.clock();
    Ok(Time::try_from_hms_nano(hour, minute, second, nanos)?)
}

fn sqlserver_clock(time: Time) -> Result<SqlServerTime, &'static str> {
    SqlServerTime::from_clock(time.hour(), time.minute(), time.second(), time.nanosecond())
}
