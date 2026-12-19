use bytes::BytesMut;
use kingbase_protocol::types;
use std::error::Error;
use time_03::{Date, Duration, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset};

use crate::kingbase::{SqlServerDateTime2, SqlServerTime};
use crate::{FromSql, IsNull, ToSql, Type};

fn base() -> PrimitiveDateTime {
    PrimitiveDateTime::new(Date::from_ordinal_date(2000, 1).unwrap(), Time::MIDNIGHT)
}

impl<'a> FromSql<'a> for PrimitiveDateTime {
    fn from_sql(ty: &Type, raw: &[u8]) -> Result<PrimitiveDateTime, Box<dyn Error + Sync + Send>> {
        if *ty == Type::SQLSERVER_DATETIME2 {
            let (days, time) = SqlServerDateTime2::from_sql(ty, raw)?.day_and_time()?;
            let date = base().date() + Duration::days(days);
            return Ok(PrimitiveDateTime::new(date, sqlserver_time(time)?));
        }
        let t = types::timestamp_from_sql(raw)?;
        Ok(base()
            .checked_add(Duration::microseconds(t))
            .ok_or("value too large to decode")?)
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
        Ok(base()
            .date()
            .checked_add(Duration::days(i64::from(jd)))
            .ok_or("value too large to decode")?)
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
        Ok(Time::MIDNIGHT + Duration::microseconds(usec))
    }

    accepts!(TIME, MYSQL_SYS_TIME, SQLSERVER_SYS_TIME);
}

impl ToSql for Time {
    fn to_sql(&self, ty: &Type, w: &mut BytesMut) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        if *ty == Type::SQLSERVER_SYS_TIME {
            return sqlserver_clock(*self)?.to_sql(ty, w);
        }
        let delta = *self - Time::MIDNIGHT;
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
    Ok(Time::from_hms_nano(hour, minute, second, nanos)?)
}

fn sqlserver_clock(time: Time) -> Result<SqlServerTime, &'static str> {
    SqlServerTime::from_clock(time.hour(), time.minute(), time.second(), time.nanosecond())
}
