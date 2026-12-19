use bytes::{BufMut, BytesMut};
use kingbase_types::kingbase::{
    MySqlTime, MySqlTimeErrorKind, MySqlUnsignedTinyInt, MySqlYear, OracleDsInterval, OracleRowId,
    OracleXmlType, SqlServerTinyInt, TimeTz,
};
use kingbase_types::{Field, FromSql, Kind, Timestamp, ToSql, Type};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[cfg(any(
    feature = "with-chrono-0_4",
    feature = "with-time-0_2",
    feature = "with-time-0_3",
    feature = "with-jiff-0_1",
    feature = "with-jiff-0_2"
))]
fn check_mysql_date_and_time<D, T>()
where
    D: ToSql + for<'a> FromSql<'a>,
    T: ToSql + for<'a> FromSql<'a>,
{
    let date = Type::MYSQL_SYS_DATE;
    let time = Type::MYSQL_SYS_TIME;
    let mut out = BytesMut::new();
    assert!(<D as FromSql>::accepts(&date));
    for days in [-1_i32, 0, 1] {
        let raw = days.to_be_bytes();
        D::from_sql(&date, &raw)
            .unwrap()
            .to_sql_checked(&date, &mut out)
            .unwrap();
        assert_eq!(out.as_ref(), &raw);
        out.clear();
    }

    assert!(<T as FromSql>::accepts(&time));
    for micros in [0_i64, TimeTz::MICROSECONDS_PER_DAY - 1] {
        let raw = micros.to_be_bytes();
        T::from_sql(&time, &raw)
            .unwrap()
            .to_sql_checked(&time, &mut out)
            .unwrap();
        assert_eq!(out.as_ref(), &raw);
        out.clear();
    }
    for micros in [-1_i64, TimeTz::MICROSECONDS_PER_DAY] {
        let error = T::from_sql(&time, &micros.to_be_bytes()).unwrap_err();
        assert!(error.to_string().contains("use MySqlTime"));
    }
}

#[cfg(any(
    feature = "with-chrono-0_4",
    feature = "with-time-0_2",
    feature = "with-time-0_3",
    feature = "with-jiff-0_1",
    feature = "with-jiff-0_2"
))]
#[test]
fn mysql_civil_date_and_time_map_to_rust_date_types() {
    #[cfg(feature = "with-chrono-0_4")]
    check_mysql_date_and_time::<chrono_04::NaiveDate, chrono_04::NaiveTime>();
    #[cfg(feature = "with-time-0_2")]
    check_mysql_date_and_time::<time_02::Date, time_02::Time>();
    #[cfg(feature = "with-time-0_3")]
    check_mysql_date_and_time::<time_03::Date, time_03::Time>();
    #[cfg(feature = "with-jiff-0_1")]
    check_mysql_date_and_time::<jiff_01::civil::Date, jiff_01::civil::Time>();
    #[cfg(feature = "with-jiff-0_2")]
    check_mysql_date_and_time::<jiff_02::civil::Date, jiff_02::civil::Time>();
}

#[cfg(any(
    feature = "with-chrono-0_4",
    feature = "with-time-0_2",
    feature = "with-time-0_3",
    feature = "with-jiff-0_1",
    feature = "with-jiff-0_2"
))]
fn check_mysql_timestamp<T: ToSql + for<'a> FromSql<'a>>() {
    let ty = Type::MYSQL_SYS_TIMESTAMP;
    assert!(<T as FromSql>::accepts(&ty));
    // KingbaseES R3 sent these bytes for 2026-01-02 03:04:05 UTC in both
    // UTC and Asia/Shanghai sessions.
    let raw = 0x0002_ea5d_bb15_1340_i64.to_be_bytes();
    let value = T::from_sql(&ty, &raw).unwrap();
    let mut out = BytesMut::new();
    value.to_sql_checked(&ty, &mut out).unwrap();
    assert_eq!(out.as_ref(), &raw);
}

#[cfg(any(
    feature = "with-chrono-0_4",
    feature = "with-time-0_2",
    feature = "with-time-0_3",
    feature = "with-jiff-0_1",
    feature = "with-jiff-0_2"
))]
#[test]
fn mysql_timestamp_binds_and_decodes_absolute_instants() {
    #[cfg(feature = "with-chrono-0_4")]
    {
        check_mysql_timestamp::<chrono_04::DateTime<chrono_04::Utc>>();
        check_mysql_timestamp::<chrono_04::DateTime<chrono_04::Local>>();
        check_mysql_timestamp::<chrono_04::DateTime<chrono_04::FixedOffset>>();
    }
    #[cfg(feature = "with-time-0_2")]
    check_mysql_timestamp::<time_02::OffsetDateTime>();
    #[cfg(feature = "with-time-0_3")]
    check_mysql_timestamp::<time_03::OffsetDateTime>();
    #[cfg(feature = "with-jiff-0_1")]
    check_mysql_timestamp::<jiff_01::Timestamp>();
    #[cfg(feature = "with-jiff-0_2")]
    check_mysql_timestamp::<jiff_02::Timestamp>();
}

#[cfg(any(
    feature = "with-chrono-0_4",
    feature = "with-time-0_2",
    feature = "with-time-0_3",
    feature = "with-jiff-0_1",
    feature = "with-jiff-0_2"
))]
fn check_sqlserver_civil_time<D, T>(
    datetime_at: impl Fn(i32, u8, u8, T) -> D,
    time_at: impl Fn(u8, u8, u8, u32) -> T,
) where
    D: ToSql + for<'a> FromSql<'a> + PartialEq,
    T: ToSql + for<'a> FromSql<'a> + PartialEq,
{
    let datetime = Type::SQLSERVER_DATETIME2;
    let time = Type::SQLSERVER_SYS_TIME;
    let mut out = BytesMut::new();
    for (value, ticks) in [
        (
            datetime_at(1, 1, 1, time_at(0, 0, 0, 0)),
            -630_822_816_000_000_000_i64,
        ),
        (
            datetime_at(1999, 12, 31, time_at(23, 59, 59, 999_999_900)),
            -1,
        ),
        (datetime_at(2000, 1, 1, time_at(0, 0, 0, 0)), 0),
        (
            datetime_at(9999, 12, 31, time_at(23, 59, 59, 999_999_900)),
            2_524_556_159_999_999_999,
        ),
    ] {
        assert!(<D as FromSql>::accepts(&datetime));
        value.to_sql_checked(&datetime, &mut out).unwrap();
        assert_eq!(out.as_ref(), &ticks.to_be_bytes());
        assert_eq!(D::from_sql(&datetime, &out).unwrap(), value);
        out.clear();
    }
    for (value, ticks) in [
        (time_at(0, 0, 0, 0), 0_i64),
        (time_at(0, 0, 0, 100), 1),
        (time_at(23, 59, 59, 999_999_900), 863_999_999_999),
    ] {
        assert!(<T as FromSql>::accepts(&time));
        value.to_sql_checked(&time, &mut out).unwrap();
        assert_eq!(out.as_ref(), &ticks.to_be_bytes());
        assert_eq!(T::from_sql(&time, &out).unwrap(), value);
        out.clear();
    }
    assert!(T::from_sql(&time, &(-1_i64).to_be_bytes()).is_err());
    assert!(T::from_sql(&time, &864_000_000_000_i64.to_be_bytes()).is_err());
    for ticks in [
        i64::MIN,
        -630_822_816_000_000_001,
        2_524_556_160_000_000_000,
        i64::MAX,
    ] {
        let error = D::from_sql(&datetime, &ticks.to_be_bytes()).unwrap_err();
        assert!(error.to_string().contains("0001 through 9999"));
    }
    assert!(time_at(0, 0, 0, 1).to_sql_checked(&time, &mut out).is_err());
    assert!(
        datetime_at(2000, 1, 1, time_at(0, 0, 0, 1))
            .to_sql_checked(&datetime, &mut out)
            .is_err()
    );
    assert!(
        datetime_at(0, 12, 31, time_at(0, 0, 0, 0))
            .to_sql_checked(&datetime, &mut out)
            .is_err()
    );
    assert!(out.is_empty());
}

#[cfg(any(
    feature = "with-chrono-0_4",
    feature = "with-time-0_2",
    feature = "with-time-0_3",
    feature = "with-jiff-0_1",
    feature = "with-jiff-0_2"
))]
#[test]
fn sqlserver_datetime2_and_time_preserve_100_nanosecond_ticks() {
    #[cfg(feature = "with-chrono-0_4")]
    check_sqlserver_civil_time(
        |y, m, d, t| {
            chrono_04::NaiveDate::from_ymd_opt(y, m.into(), d.into())
                .unwrap()
                .and_time(t)
        },
        |h, m, s, ns| {
            chrono_04::NaiveTime::from_hms_nano_opt(h.into(), m.into(), s.into(), ns).unwrap()
        },
    );
    #[cfg(feature = "with-time-0_2")]
    check_sqlserver_civil_time(
        |y, m, d, t| {
            time_02::PrimitiveDateTime::new(time_02::Date::try_from_ymd(y, m, d).unwrap(), t)
        },
        |h, m, s, ns| time_02::Time::try_from_hms_nano(h, m, s, ns).unwrap(),
    );
    #[cfg(feature = "with-time-0_3")]
    check_sqlserver_civil_time(
        |y, m, d, t| {
            time_03::Date::from_calendar_date(y, m.try_into().unwrap(), d)
                .unwrap()
                .with_time(t)
        },
        |h, m, s, ns| time_03::Time::from_hms_nano(h, m, s, ns).unwrap(),
    );
    #[cfg(feature = "with-jiff-0_1")]
    check_sqlserver_civil_time(
        |y, m, d, t| {
            jiff_01::civil::Date::new(y as i16, m as i8, d as i8)
                .unwrap()
                .to_datetime(t)
        },
        |h, m, s, ns| jiff_01::civil::Time::new(h as i8, m as i8, s as i8, ns as i32).unwrap(),
    );
    #[cfg(feature = "with-jiff-0_2")]
    check_sqlserver_civil_time(
        |y, m, d, t| {
            jiff_02::civil::Date::new(y as i16, m as i8, d as i8)
                .unwrap()
                .to_datetime(t)
        },
        |h, m, s, ns| jiff_02::civil::Time::new(h as i8, m as i8, s as i8, ns as i32).unwrap(),
    );
}

#[test]
fn sqlserver_rowversion_bytes_validate_the_fixed_length() {
    let ty = Type::SQLSERVER_ROWVERSION;
    let version = [0_u8, 1, 2, 3, 4, 5, 6, 7];
    assert!(<&[u8] as FromSql>::accepts(&ty));
    assert!(<Vec<u8> as FromSql>::accepts(&ty));
    assert_eq!(<&[u8]>::from_sql(&ty, &version).unwrap(), version);
    assert_eq!(Vec::<u8>::from_sql(&ty, &version).unwrap(), version);
    let mut out = BytesMut::new();
    version.as_slice().to_sql_checked(&ty, &mut out).unwrap();
    assert_eq!(out.as_ref(), &version);
    out.clear();
    version.to_vec().to_sql_checked(&ty, &mut out).unwrap();
    assert_eq!(out.as_ref(), &version);

    for bad in [&[0_u8; 7][..], &[0_u8; 9][..]] {
        assert!(<&[u8]>::from_sql(&ty, bad).is_err());
        assert!(Vec::<u8>::from_sql(&ty, bad).is_err());
        out.clear();
        assert!(bad.to_sql_checked(&ty, &mut out).is_err());
        assert!(bad.to_vec().to_sql_checked(&ty, &mut out).is_err());
        assert!(out.is_empty());
    }
    assert!(<&[u8]>::from_sql(&Type::BYTEA, &[0; 7]).is_ok());
}

#[cfg(any(feature = "with-rust_decimal-1", feature = "with-bigdecimal-0_4"))]
fn check_sqlserver_money<T>()
where
    T: ToSql + for<'a> FromSql<'a> + PartialEq + std::str::FromStr,
    T::Err: std::fmt::Debug,
{
    let money = Type::SQLSERVER_SYS_MONEY;
    let small = Type::SQLSERVER_SMALLMONEY;
    for (ty, decimal, bytes) in [
        (
            &money,
            "-922337203685477.5808",
            i64::MIN.to_be_bytes().to_vec(),
        ),
        (
            &money,
            "922337203685477.5807",
            i64::MAX.to_be_bytes().to_vec(),
        ),
        (&small, "-214748.3648", i32::MIN.to_be_bytes().to_vec()),
        (&small, "214748.3647", i32::MAX.to_be_bytes().to_vec()),
        (&small, "0.12000", 1200_i32.to_be_bytes().to_vec()),
        (&money, "12", 120_000_i64.to_be_bytes().to_vec()),
    ] {
        let value = decimal.parse::<T>().unwrap();
        assert!(<T as FromSql>::accepts(ty));
        let mut out = BytesMut::new();
        value.to_sql_checked(ty, &mut out).unwrap();
        assert_eq!(out.as_ref(), bytes);
        assert_eq!(T::from_sql(ty, &out).unwrap(), value);
    }

    for (ty, decimal, error_prefix) in [
        (
            &money,
            "922337203685477.5808",
            "SQL Server MONEY value out of range",
        ),
        (
            &money,
            "-922337203685477.5809",
            "SQL Server MONEY value out of range",
        ),
        (
            &small,
            "214748.3648",
            "SQL Server SMALLMONEY value out of range",
        ),
        (
            &small,
            "-214748.3649",
            "SQL Server SMALLMONEY value out of range",
        ),
        (
            &small,
            "0.12345",
            "SQL Server money supports at most four fractional digits",
        ),
        (
            &money,
            "0.00001",
            "SQL Server money supports at most four fractional digits",
        ),
    ] {
        let value = decimal.parse::<T>().unwrap();
        let mut out = BytesMut::new();
        let error = value
            .to_sql_checked(ty, &mut out)
            .err()
            .expect("expected an encoding error");
        assert_eq!(error.to_string(), error_prefix);
        assert!(out.is_empty());
    }
    assert!(T::from_sql(&money, &[0; 4]).is_err());
    assert!(T::from_sql(&small, &[0; 8]).is_err());
}

#[cfg(feature = "with-rust_decimal-1")]
#[test]
fn rust_decimal_supports_sqlserver_money_exactly() {
    check_sqlserver_money::<rust_decimal_1::Decimal>();
}

#[cfg(feature = "with-bigdecimal-0_4")]
#[test]
fn bigdecimal_supports_sqlserver_money_exactly() {
    check_sqlserver_money::<bigdecimal_04::BigDecimal>();
}

#[test]
fn mysql_unsigned_small_integers_check_narrowing_and_write_int4() {
    let small = Type::MYSQL_UNSIGNED_SMALLINT;
    let tiny = Type::MYSQL_UNSIGNED_TINYINT;
    for value in [0_u16, u16::MAX] {
        let mut out = BytesMut::new();
        value.to_sql_checked(&small, &mut out).unwrap();
        assert_eq!(out.as_ref(), &i32::from(value).to_be_bytes());
        assert_eq!(u16::from_sql(&small, &out).unwrap(), value);
    }
    for invalid in [-1_i32, 65_536] {
        assert!(u16::from_sql(&small, &invalid.to_be_bytes()).is_err());
    }
    for value in [0_u8, u8::MAX] {
        let value = MySqlUnsignedTinyInt(value);
        let mut out = BytesMut::new();
        value.to_sql_checked(&tiny, &mut out).unwrap();
        assert_eq!(out.as_ref(), &i32::from(value.0).to_be_bytes());
        assert_eq!(MySqlUnsignedTinyInt::from_sql(&tiny, &out).unwrap(), value);
    }
    for invalid in [-1_i32, 256] {
        assert!(MySqlUnsignedTinyInt::from_sql(&tiny, &invalid.to_be_bytes()).is_err());
    }
    let base = Type::INT4;
    assert!(<u16 as FromSql>::accepts(&base));
    assert!(<MySqlUnsignedTinyInt as FromSql>::accepts(&base));
    assert_eq!(
        u16::from_sql(&base, &65_535_i32.to_be_bytes()).unwrap(),
        u16::MAX
    );
    assert_eq!(
        MySqlUnsignedTinyInt::from_sql(&base, &255_i32.to_be_bytes())
            .unwrap()
            .0,
        u8::MAX
    );
    assert!(u16::from_sql(&base, &(-1_i32).to_be_bytes()).is_err());
    assert!(MySqlUnsignedTinyInt::from_sql(&base, &256_i32.to_be_bytes()).is_err());
    let mut out = BytesMut::new();
    SqlServerTinyInt(255)
        .to_sql_checked(&Type::SQLSERVER_TINYINT, &mut out)
        .unwrap();
    assert_eq!(out.as_ref(), &[255]);
}

#[test]
fn mysql_tinyint_supports_boolean_conversions() {
    let ty = Type::MYSQL_TINYINT;
    assert!(<bool as FromSql>::accepts(&ty));
    for (raw, expected) in [(0, false), (1, true), (2, true), (255, true)] {
        assert_eq!(bool::from_sql(&ty, &[raw]).unwrap(), expected);
    }
    for expected in [false, true] {
        let mut out = BytesMut::new();
        expected.to_sql_checked(&ty, &mut out).unwrap();
        assert_eq!(out.as_ref(), &[u8::from(expected)]);
        assert_eq!(bool::from_sql(&ty, &out).unwrap(), expected);
    }
}

#[test]
fn mysql_year_round_trips_as_a_validated_four_byte_integer() {
    assert!(
        matches!(Type::MYSQL_YEAR.kind(), kingbase_types::Kind::Domain(base) if *base == Type::INT4)
    );
    for ty in [Type::MYSQL_YEAR, Type::INT4] {
        for year in [0_i32, 1901, 2026, 2155] {
            let value = MySqlYear::new(year).unwrap();
            let mut out = BytesMut::new();
            value.to_sql_checked(&ty, &mut out).unwrap();
            assert_eq!(out.as_ref(), &year.to_be_bytes());
            assert_eq!(MySqlYear::from_sql(&ty, &out).unwrap(), value);
        }
        for year in [-1_i32, 1, 1900, 2156] {
            assert!(MySqlYear::new(year).is_err());
            assert!(MySqlYear::from_sql(&ty, &year.to_be_bytes()).is_err());
        }
        assert!(MySqlYear::from_sql(&ty, &2026_i16.to_be_bytes()).is_err());
    }
}

#[test]
fn oracle_interval_splits_minimum_nanoseconds_without_overflow() {
    let interval = OracleDsInterval::new(0, i64::MIN);
    let mut raw = BytesMut::new();
    interval
        .to_sql_checked(&Type::ORACLE_DSINTERVAL, &mut raw)
        .unwrap();
    let decoded = OracleDsInterval::from_sql(&Type::ORACLE_DSINTERVAL, &raw).unwrap();
    assert_eq!(decoded, interval);
    for interval in [interval, decoded] {
        assert_eq!(interval.minutes(), -47);
        assert_eq!(interval.seconds(), -16);
        assert_eq!(interval.subsecond_nanoseconds(), -854_775_808);
    }

    let ordinary = OracleDsInterval::from_parts(-2, -3, -4, -5, -6).unwrap();
    assert_eq!(ordinary.minutes(), -4);
    assert_eq!(ordinary.seconds(), -5);
    assert_eq!(ordinary.subsecond_nanoseconds(), -6);
}

#[test]
fn timetz_round_trips_end_of_day_and_rejects_out_of_range_times() {
    let day = TimeTz::MICROSECONDS_PER_DAY;
    for micros in [0, day - 1, day] {
        let value = TimeTz::new(micros, 3600).unwrap();
        let mut raw = BytesMut::new();
        value.to_sql_checked(&Type::TIMETZ, &mut raw).unwrap();
        assert_eq!(raw[..8], micros.to_be_bytes());
        assert_eq!(raw[8..], (-3600_i32).to_be_bytes());
        assert_eq!(TimeTz::from_sql(&Type::TIMETZ, &raw).unwrap(), value);
    }

    for micros in [-1, day + 1] {
        let mut raw = BytesMut::new();
        raw.put_i64(micros);
        raw.put_i32(0);
        assert!(TimeTz::new(micros, 0).is_err());
        assert!(TimeTz::from_sql(&Type::TIMETZ, &raw).is_err());
    }
}

#[test]
fn oracle_rowid_formats_invalid_bytes_without_panicking() {
    for (bytes, expected) in [(vec![], "0x"), (vec![0x01, 0xa0, 0xff], "0x01a0ff")] {
        let invalid = OracleRowId::new(bytes);
        assert!(invalid.to_text().is_err());
        assert_eq!(format!("{invalid}"), expected);
        assert_eq!(invalid.to_string(), expected);
    }
    let valid = OracleRowId::try_from_bytes(vec![3, 0, 1, 1]).unwrap();
    assert_eq!(valid.to_string(), valid.to_text().unwrap());
}

#[test]
fn historical_dates_respect_the_platform_system_time_range() {
    let dates = [
        (Type::ORACLE_SYS_DATE, -15_778_454_400_000_000_i64), // 1500-01-01
        (Type::MYSQL_DATETIME, -31_556_908_800_000_000_i64),  // 1000-01-01
    ];
    let epoch = UNIX_EPOCH + Duration::from_secs(946_684_800);
    for (ty, micros) in dates {
        let result = SystemTime::from_sql(&ty, &micros.to_be_bytes());
        let expected = if cfg!(windows) {
            None
        } else {
            epoch.checked_sub(Duration::from_micros(micros.unsigned_abs()))
        };
        if let Some(expected) = expected {
            assert_eq!(result.unwrap(), expected);
        } else {
            assert!(
                result
                    .unwrap_err()
                    .to_string()
                    .contains("outside the range of SystemTime")
            );
        }
    }
    assert_eq!(
        SystemTime::from_sql(&Type::TIMESTAMP, &0_i64.to_be_bytes()).unwrap(),
        epoch
    );
}

#[cfg(windows)]
#[test]
fn windows_system_time_checks_filetime_epoch_and_upper_overflow() {
    let filetime_epoch = UNIX_EPOCH
        .checked_sub(Duration::from_secs(11_644_473_600))
        .unwrap();
    let epoch_micros = -12_591_158_400_000_000_i64;
    for ty in [Type::ORACLE_SYS_DATE, Type::MYSQL_DATETIME] {
        assert_eq!(
            SystemTime::from_sql(&ty, &epoch_micros.to_be_bytes()).unwrap(),
            filetime_epoch,
        );
        for micros in [epoch_micros - 1, i64::MIN, i64::MAX] {
            let error = SystemTime::from_sql(&ty, &micros.to_be_bytes()).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("outside the range of SystemTime"),
                "{ty}: {micros}: {error}"
            );
        }
    }
}

#[test]
fn mysql_time_distinguishes_invalid_components_and_range_errors() {
    for (minutes, seconds, microseconds) in [(60, 0, 0), (0, 61, 0), (0, 0, 1_000_000)] {
        assert_eq!(
            MySqlTime::from_parts(false, 1, minutes, seconds, microseconds)
                .unwrap_err()
                .kind(),
            MySqlTimeErrorKind::InvalidComponents {
                minutes,
                seconds,
                microseconds
            }
        );
    }
    assert_eq!(
        MySqlTime::from_parts(false, 839, 0, 0, 0)
            .unwrap_err()
            .kind(),
        MySqlTimeErrorKind::OutOfRange {
            micros: 3_020_400_000_000
        }
    );
    assert_eq!(
        MySqlTime::from_parts(true, 0, 0, 0, 0).unwrap_err().kind(),
        MySqlTimeErrorKind::NegativeZero
    );
    assert_eq!(
        MySqlTime::from_parts(false, u32::MAX, 0, 0, 0)
            .unwrap_err()
            .kind(),
        MySqlTimeErrorKind::Overflow
    );
}

#[test]
fn oracle_xmltype_checks_shape_in_supported_schemas() {
    let kind = Kind::Composite(vec![Field::new("xml_data".into(), Type::XML)]);
    let value = OracleXmlType::new("<a/>");
    for schema in ["public", "sys", "pg_catalog"] {
        let ty = Type::new("xmltype".into(), 50_000, kind.clone(), schema.into());
        let mut out = BytesMut::new();
        value.to_sql_checked(&ty, &mut out).unwrap();
        assert_eq!(OracleXmlType::from_sql(&ty, &out).unwrap(), value);
    }
    let wrong_schema = Type::new("xmltype".into(), 50_000, kind, "unknown".into());
    let wrong_shape = Type::new("xmltype".into(), 50_000, Kind::Simple, "sys".into());
    assert!(!<OracleXmlType as FromSql>::accepts(&wrong_schema));
    assert!(!<OracleXmlType as ToSql>::accepts(&wrong_shape));
}

#[test]
fn oracle_date_supports_timestamp_infinity_wrapper() {
    let ty = Type::ORACLE_SYS_DATE;
    for value in [
        Timestamp::Value(UNIX_EPOCH),
        Timestamp::PosInfinity,
        Timestamp::NegInfinity,
    ] {
        let mut out = BytesMut::new();
        value.to_sql_checked(&ty, &mut out).unwrap();
        assert_eq!(Timestamp::<SystemTime>::from_sql(&ty, &out).unwrap(), value);
    }
}

#[cfg(feature = "with-uuid-0_8")]
#[test]
fn uuid_08_round_trips_sqlserver_uniqueidentifier() {
    let value = uuid_08::Uuid::from_bytes([0xc2; 16]);
    let ty = Type::SQLSERVER_UNIQUEIDENTIFIER;
    assert!(<uuid_08::Uuid as FromSql>::accepts(&ty));
    let mut out = BytesMut::new();
    value.to_sql_checked(&ty, &mut out).unwrap();
    assert_eq!(uuid_08::Uuid::from_sql(&ty, &out).unwrap(), value);
}

#[cfg(feature = "with-serde_json-1")]
#[test]
fn oracle_lax_json_decodes_escaped_apostrophes() {
    use serde_json_1::{Value, json};

    let object = Value::from_sql(&Type::JSON, br#"{'msg': 'it\'s ok'}"#).unwrap();
    assert_eq!(object, json!({"msg": "it's ok"}));

    let mixed_quotes = Value::from_sql(&Type::JSON, br#"'a\'b"c'"#).unwrap();
    assert_eq!(mixed_quotes, json!("a'b\"c"));
    assert!(Value::from_sql(&Type::JSON, br#""it\'s""#).is_err());
}

#[test]
fn mysql_integer_bindings_use_the_target_wire_type_and_range() {
    use kingbase_types::kingbase::MySqlBit;

    for (ty, min, max, width) in [
        (Type::MYSQL_TINYINT, -128_i32, 127_i32, 1),
        (Type::BOOL, 0, 1, 1),
        (Type::MYSQL_INT1, -128, 127, 4),
        (Type::MYSQL_INT3, -8_388_608, 8_388_607, 4),
        (Type::MYSQL_MEDIUMINT, -8_388_608, 8_388_607, 4),
        (Type::MYSQL_MIDDLEINT, -8_388_608, 8_388_607, 4),
        (Type::MYSQL_UNSIGNED_TINYINT, 0, 255, 4),
        (Type::MYSQL_UNSIGNED_SMALLINT, 0, 65_535, 4),
        (Type::MYSQL_UNSIGNED_MEDIUMINT, 0, 16_777_215, 4),
        (Type::INT4, i32::MIN, i32::MAX, 4),
    ] {
        for value in [min, max] {
            for parameter in [&value as &dyn ToSql, &i64::from(value)] {
                let mut out = BytesMut::new();
                parameter.to_sql_checked(&ty, &mut out).unwrap();
                assert_eq!(out.as_ref(), &value.to_be_bytes()[4 - width..], "{ty}");
            }
        }
        for value in [i64::from(min) - 1, i64::from(max) + 1] {
            let mut out = BytesMut::new();
            assert!(value.to_sql_checked(&ty, &mut out).is_err(), "{ty}");
            if let Ok(value) = i32::try_from(value) {
                assert!(value.to_sql_checked(&ty, &mut out).is_err(), "{ty}");
            }
            assert!(out.is_empty());
        }
    }

    for (value, width) in [(0_i64, 1), (1, 1), (5, 3), (256, 9), (i64::MAX, 63)] {
        let mut out = BytesMut::new();
        value
            .to_sql_checked(&Type::MYSQL_SYS_BIT, &mut out)
            .unwrap();
        let bit = MySqlBit::from_u64(width, value as u64).unwrap();
        assert_eq!(MySqlBit::from_sql(&Type::MYSQL_SYS_BIT, &out).unwrap(), bit);
        if value == 5 {
            assert_eq!(&out[..], &[0, 0, 0, 0, 0, 0, 0, 3, 0xa0]);
        }
    }
    let mut out = BytesMut::new();
    assert!(
        (-1_i64)
            .to_sql_checked(&Type::MYSQL_SYS_BIT, &mut out)
            .is_err()
    );
    assert!(
        1900_i64
            .to_sql_checked(&Type::MYSQL_YEAR, &mut out)
            .is_err()
    );
    assert!(out.is_empty());
    2155_i64
        .to_sql_checked(&Type::MYSQL_YEAR, &mut out)
        .unwrap();
    assert_eq!(
        MySqlYear::from_sql(&Type::MYSQL_YEAR, &out).unwrap().year(),
        2155
    );
}

#[cfg(feature = "with-chrono-0_4")]
#[test]
fn mysql_time_normalizes_chrono_leap_seconds_without_wrapping() {
    use chrono_04::NaiveTime;

    let ty = Type::MYSQL_SYS_TIME;
    let leap = NaiveTime::from_hms_nano_opt(12, 34, 59, 1_500_000_000).unwrap();
    let time = MySqlTime::try_from(leap).unwrap();
    assert_eq!(
        time,
        MySqlTime::from_parts(false, 12, 34, 60, 500_000).unwrap()
    );
    assert_eq!(
        NaiveTime::try_from(time).unwrap(),
        NaiveTime::from_hms_micro_opt(12, 35, 0, 500_000).unwrap()
    );
    let mut out = BytesMut::new();
    leap.to_sql_checked(&ty, &mut out).unwrap();
    assert_eq!(MySqlTime::from_sql(&ty, &out).unwrap(), time);
    assert_eq!(
        NaiveTime::from_sql(&ty, &out).unwrap(),
        NaiveTime::try_from(time).unwrap()
    );

    let midnight = NaiveTime::from_hms_milli_opt(23, 59, 59, 1_500).unwrap();
    let time = MySqlTime::try_from(midnight).unwrap();
    assert_eq!(time.micros(), TimeTz::MICROSECONDS_PER_DAY + 500_000);
    assert!(NaiveTime::try_from(time).is_err());
    assert_eq!(
        MySqlTime::from_parts(true, 23, 59, 60, 500_000)
            .unwrap()
            .micros(),
        -time.micros()
    );
    assert!(MySqlTime::from_parts(false, 838, 59, 60, 0).is_err());
}

#[test]
fn oracle_bytes_and_json_strings_use_the_database_wire_formats() {
    let raw_type = Type::new("raw".into(), 40_001, Kind::Simple, "sys".into());
    let other_raw = Type::new("raw".into(), 40_002, Kind::Simple, "public".into());
    let bytes: &[u8] = &[0x00, 0x80, 0xff];
    let mut out = BytesMut::new();
    for ty in [Type::ORACLE_VARBINARY, raw_type] {
        for parameter in [&bytes as &dyn ToSql, &bytes.to_vec()] {
            out.clear();
            parameter.to_sql_checked(&ty, &mut out).unwrap();
            assert_eq!(<&[u8]>::from_sql(&ty, &out).unwrap(), bytes);
            assert_eq!(Vec::<u8>::from_sql(&ty, &out).unwrap(), bytes);
        }
    }
    assert!(!<&[u8] as FromSql>::accepts(&other_raw));
    assert!(!<Vec<u8> as ToSql>::accepts(&other_raw));

    let json = r#"{"k":"中"}"#;
    for ty in [
        Type::JSONB,
        Type::MYSQL_SYS_JSON,
        Type::MYSQL_JSON,
        Type::JSON,
    ] {
        for parameter in [&json as &dyn ToSql, &json.to_owned()] {
            out.clear();
            parameter.to_sql_checked(&ty, &mut out).unwrap();
            if ty == Type::JSON {
                assert_eq!(out.as_ref(), json.as_bytes());
            } else {
                assert_eq!(out.first(), Some(&1));
                assert_eq!(&out[1..], json.as_bytes());
            }
        }
    }
}

#[cfg(feature = "with-chrono-0_4")]
#[test]
fn chrono_datetime_binds_oracle_date_and_components_at_the_correct_width() {
    use chrono_04::{DateTime, FixedOffset, NaiveDateTime, Utc};

    let instant = "2000-01-01T00:59:59.654321+01:00"
        .parse::<DateTime<FixedOffset>>()
        .unwrap();
    let utc = instant.with_timezone(&Utc);
    let naive = utc.naive_utc();
    let mut out = BytesMut::new();
    for value in [&instant as &dyn ToSql, &utc, &naive] {
        for (ty, raw) in [
            (
                Type::ORACLE_SYS_DATE,
                (-1_000_000_i64).to_be_bytes().to_vec(),
            ),
            (Type::DATE, (-1_i32).to_be_bytes().to_vec()),
            (Type::TIME, 86_399_654_321_i64.to_be_bytes().to_vec()),
        ] {
            out.clear();
            value.to_sql_checked(&ty, &mut out).unwrap();
            assert_eq!(out.as_ref(), raw);
            if ty == Type::ORACLE_SYS_DATE {
                assert_eq!(
                    NaiveDateTime::from_sql(&ty, &out).unwrap().to_string(),
                    "1999-12-31 23:59:59"
                );
            }
        }
    }
}
