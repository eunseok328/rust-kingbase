use bytes::BytesMut;
use chrono_04::{
    DateTime, Duration, FixedOffset, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone,
    Timelike, Utc,
};
use kingbase_protocol::types;
use std::error::Error;

use crate::kingbase::{
    MySqlTime, MySqlTimeError, SqlServerDateTime2, SqlServerTime, validate_time_of_day,
};
use crate::{FromSql, IsNull, ToSql, Type};

fn base() -> NaiveDateTime {
    NaiveDate::from_ymd_opt(2000, 1, 1)
        .unwrap()
        .and_hms_opt(0, 0, 0)
        .unwrap()
}

impl<'a> FromSql<'a> for NaiveDateTime {
    fn from_sql(ty: &Type, raw: &[u8]) -> Result<NaiveDateTime, Box<dyn Error + Sync + Send>> {
        if *ty == Type::SQLSERVER_DATETIME2 {
            let (days, time) = SqlServerDateTime2::from_sql(ty, raw)?.day_and_time()?;
            let date = base().date() + Duration::days(days);
            return Ok(date.and_time(sqlserver_time(time)?));
        }
        let t = types::timestamp_from_sql(raw)?;
        base()
            .checked_add_signed(Duration::microseconds(t))
            .ok_or_else(|| "value too large to decode".into())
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

impl ToSql for NaiveDateTime {
    fn to_sql(&self, ty: &Type, w: &mut BytesMut) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        if *ty == Type::DATE {
            return self.date().to_sql(ty, w);
        }
        if *ty == Type::TIME {
            return self.time().to_sql(ty, w);
        }
        if *ty == Type::SQLSERVER_DATETIME2 {
            let days = self.date().signed_duration_since(base().date()).num_days();
            let time = sqlserver_clock(self.time())?;
            return SqlServerDateTime2::from_day_and_time(days, time)?.to_sql(ty, w);
        }
        // Oracle DATE has time-of-day fields, with whole-second precision.
        let datetime = if *ty == Type::ORACLE_SYS_DATE {
            self.with_nanosecond(0).unwrap()
        } else {
            *self
        };
        let time = match datetime.signed_duration_since(base()).num_microseconds() {
            Some(time) => time,
            None => return Err("value too large to transmit".into()),
        };
        types::timestamp_to_sql(time, w);
        Ok(IsNull::No)
    }

    accepts!(
        TIMESTAMP,
        DATE,
        TIME,
        MYSQL_DATETIME,
        MYSQL_SYS_TIMESTAMP,
        ORACLE_SYS_DATE,
        SQLSERVER_DATETIME,
        SQLSERVER_DATETIME2,
        SQLSERVER_SMALLDATETIME
    );
    to_sql_checked!();
}

impl<'a> FromSql<'a> for DateTime<Utc> {
    fn from_sql(type_: &Type, raw: &[u8]) -> Result<DateTime<Utc>, Box<dyn Error + Sync + Send>> {
        let naive = NaiveDateTime::from_sql(type_, raw)?;
        Ok(Utc.from_utc_datetime(&naive))
    }

    accepts!(TIMESTAMPTZ, MYSQL_SYS_TIMESTAMP);
}

impl ToSql for DateTime<Utc> {
    fn to_sql(
        &self,
        type_: &Type,
        w: &mut BytesMut,
    ) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        self.naive_utc().to_sql(type_, w)
    }

    accepts!(
        TIMESTAMPTZ,
        MYSQL_SYS_TIMESTAMP,
        ORACLE_SYS_DATE,
        DATE,
        TIME
    );
    to_sql_checked!();
}

impl<'a> FromSql<'a> for DateTime<Local> {
    fn from_sql(type_: &Type, raw: &[u8]) -> Result<DateTime<Local>, Box<dyn Error + Sync + Send>> {
        let utc = DateTime::<Utc>::from_sql(type_, raw)?;
        Ok(utc.with_timezone(&Local))
    }

    accepts!(TIMESTAMPTZ, MYSQL_SYS_TIMESTAMP);
}

impl ToSql for DateTime<Local> {
    fn to_sql(
        &self,
        type_: &Type,
        w: &mut BytesMut,
    ) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        self.with_timezone(&Utc).to_sql(type_, w)
    }

    accepts!(
        TIMESTAMPTZ,
        MYSQL_SYS_TIMESTAMP,
        ORACLE_SYS_DATE,
        DATE,
        TIME
    );
    to_sql_checked!();
}

impl<'a> FromSql<'a> for DateTime<FixedOffset> {
    fn from_sql(
        type_: &Type,
        raw: &[u8],
    ) -> Result<DateTime<FixedOffset>, Box<dyn Error + Sync + Send>> {
        let utc = DateTime::<Utc>::from_sql(type_, raw)?;
        Ok(utc.with_timezone(&FixedOffset::east_opt(0).unwrap()))
    }

    accepts!(TIMESTAMPTZ, MYSQL_SYS_TIMESTAMP);
}

impl ToSql for DateTime<FixedOffset> {
    fn to_sql(
        &self,
        type_: &Type,
        w: &mut BytesMut,
    ) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        self.with_timezone(&Utc).to_sql(type_, w)
    }

    accepts!(
        TIMESTAMPTZ,
        MYSQL_SYS_TIMESTAMP,
        ORACLE_SYS_DATE,
        DATE,
        TIME
    );
    to_sql_checked!();
}

impl<'a> FromSql<'a> for NaiveDate {
    fn from_sql(_: &Type, raw: &[u8]) -> Result<NaiveDate, Box<dyn Error + Sync + Send>> {
        let jd = types::date_from_sql(raw)?;
        base()
            .date()
            .checked_add_signed(Duration::days(i64::from(jd)))
            .ok_or_else(|| "value too large to decode".into())
    }

    accepts!(DATE, MYSQL_SYS_DATE, SQLSERVER_SYS_DATE);
}

impl ToSql for NaiveDate {
    fn to_sql(&self, _: &Type, w: &mut BytesMut) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        let jd = self.signed_duration_since(base().date()).num_days();
        let jd = i32::try_from(jd).map_err(|_| "value too large to transmit")?;

        types::date_to_sql(jd, w);
        Ok(IsNull::No)
    }

    accepts!(DATE, MYSQL_SYS_DATE, SQLSERVER_SYS_DATE);
    to_sql_checked!();
}

impl<'a> FromSql<'a> for NaiveTime {
    fn from_sql(ty: &Type, raw: &[u8]) -> Result<NaiveTime, Box<dyn Error + Sync + Send>> {
        if *ty == Type::SQLSERVER_SYS_TIME {
            return sqlserver_time(SqlServerTime::from_sql(ty, raw)?);
        }
        if *ty == Type::MYSQL_SYS_TIME {
            return MySqlTime::from_sql(ty, raw)?.try_into().map_err(Into::into);
        }
        let usec = validate_time_of_day(ty, types::time_from_sql(raw)?)?;
        Ok(NaiveTime::from_hms_opt(0, 0, 0).unwrap() + Duration::microseconds(usec))
    }

    accepts!(TIME, MYSQL_SYS_TIME, SQLSERVER_SYS_TIME);
}

impl ToSql for NaiveTime {
    fn to_sql(&self, ty: &Type, w: &mut BytesMut) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        if *ty == Type::SQLSERVER_SYS_TIME {
            return sqlserver_clock(*self)?.to_sql(ty, w);
        }
        if *ty == Type::MYSQL_SYS_TIME {
            return MySqlTime::try_from(*self)?.to_sql(ty, w);
        }
        let delta = self.signed_duration_since(NaiveTime::from_hms_opt(0, 0, 0).unwrap());
        let time = match delta.num_microseconds() {
            Some(time) => time,
            None => return Err("value too large to transmit".into()),
        };
        types::time_to_sql(validate_time_of_day(ty, time)?, w);
        Ok(IsNull::No)
    }

    accepts!(TIME, MYSQL_SYS_TIME, SQLSERVER_SYS_TIME);
    to_sql_checked!();
}

impl TryFrom<NaiveTime> for MySqlTime {
    type Error = MySqlTimeError;

    fn try_from(time: NaiveTime) -> Result<Self, Self::Error> {
        // Chrono represents a leap second as second 59 with extra nanoseconds.
        let nanos = time.nanosecond();
        Self::from_parts(
            false,
            time.hour(),
            time.minute() as u8,
            (time.second() + nanos / 1_000_000_000) as u8,
            (nanos % 1_000_000_000) / 1_000,
        )
    }
}

impl TryFrom<MySqlTime> for NaiveTime {
    type Error = &'static str;

    fn try_from(time: MySqlTime) -> Result<Self, Self::Error> {
        if !time.is_valid_time_of_day() {
            return Err("MySQL TIME is outside the range of a time of day; use MySqlTime");
        }
        NaiveTime::from_hms_micro_opt(
            time.hours(),
            u32::from(time.minutes()),
            u32::from(time.seconds()),
            time.microseconds(),
        )
        .ok_or("invalid MySQL TIME")
    }
}

fn sqlserver_time(time: SqlServerTime) -> Result<NaiveTime, Box<dyn Error + Sync + Send>> {
    let (hour, minute, second, nanos) = time.clock();
    NaiveTime::from_hms_nano_opt(hour.into(), minute.into(), second.into(), nanos)
        .ok_or_else(|| "invalid SQL Server time".into())
}

fn sqlserver_clock(time: NaiveTime) -> Result<SqlServerTime, &'static str> {
    SqlServerTime::from_clock(
        time.hour() as u8,
        time.minute() as u8,
        time.second() as u8,
        time.nanosecond(),
    )
}
