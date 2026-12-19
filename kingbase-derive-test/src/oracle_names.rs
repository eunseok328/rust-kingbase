use kingbase_types::private::BytesMut;
use kingbase_types::{Field, FromSql, Kind, ToSql, Type};

#[derive(Debug, PartialEq, ToSql, FromSql)]
#[kingbase(name = "record_type")]
struct Record {
    #[kingbase(name = "ID")]
    upper: i32,
    #[kingbase(name = "id")]
    lower: i32,
}

#[test]
fn rejects_ambiguous_oracle_composite_fields() {
    let value = Record {
        upper: 11,
        lower: 22,
    };
    for names in [["id", "ID"], ["ID", "ID"], ["ID", "other"]] {
        let fields = names
            .map(|name| Field::new_oracle(name.into(), Type::INT4))
            .to_vec();
        let ty = Type::new(
            "record_type".into(),
            50_000,
            Kind::Composite(fields),
            "public".into(),
        );

        assert!(!<Record as ToSql>::accepts(&ty), "{names:?}");
        assert!(!<Record as FromSql>::accepts(&ty), "{names:?}");

        let mut out = BytesMut::new();
        assert!(value.to_sql(&ty, &mut out).is_err(), "{names:?}");
        assert!(out.is_empty(), "{names:?}");
        assert!(value.to_sql_checked(&ty, &mut out).is_err(), "{names:?}");
        assert!(out.is_empty(), "{names:?}");
        let error = Record::from_sql(&ty, &[]).unwrap_err();
        assert_eq!(
            error.to_string(),
            "composite fields do not match one-to-one"
        );
    }
}

#[test]
fn postgres_composite_fields_match_case_exactly() {
    let fields = vec![
        Field::new("id".into(), Type::INT4),
        Field::new("ID".into(), Type::INT4),
    ];
    let ty = Type::new(
        "record_type".into(),
        50_000,
        Kind::Composite(fields),
        "public".into(),
    );
    let value = Record {
        upper: 11,
        lower: 22,
    };

    assert!(<Record as ToSql>::accepts(&ty));
    assert!(<Record as FromSql>::accepts(&ty));

    let mut out = BytesMut::new();
    value.to_sql_checked(&ty, &mut out).unwrap();
    assert_eq!(&out[12..16], &22_i32.to_be_bytes());
    assert_eq!(&out[24..28], &11_i32.to_be_bytes());
    assert_eq!(Record::from_sql(&ty, &out).unwrap(), value);
}

#[test]
fn oracle_composite_matches_folded_names_in_catalog_order() {
    #[derive(Debug, PartialEq, ToSql, FromSql)]
    #[kingbase(name = "MY_REC")]
    struct OracleRecord {
        #[kingbase(name = "ITEM_ID")]
        item_id: i32,
        #[kingbase(name = "Price")]
        price: i64,
    }

    let kind = Kind::Composite(vec![
        Field::new_oracle("Price".into(), Type::INT8),
        Field::new_oracle("item_id".into(), Type::INT4),
    ]);
    let ty = Type::new_oracle("my_rec".into(), 50_001, kind.clone(), "public".into());
    let exact = Type::new("my_rec".into(), 50_001, kind, "public".into());
    assert!(<OracleRecord as ToSql>::accepts(&ty));
    assert!(<OracleRecord as FromSql>::accepts(&ty));
    assert!(!<OracleRecord as ToSql>::accepts(&exact));
    assert!(!<OracleRecord as FromSql>::accepts(&exact));
    assert!(!ty.matches_name("My_Rec"));

    let value = OracleRecord {
        item_id: 11,
        price: 22,
    };
    let mut out = BytesMut::new();
    value.to_sql_checked(&ty, &mut out).unwrap();
    assert_eq!(&out[12..20], &22_i64.to_be_bytes());
    assert_eq!(&out[28..32], &11_i32.to_be_bytes());
    assert_eq!(OracleRecord::from_sql(&ty, &out).unwrap(), value);
}

#[test]
fn oracle_domain_matches_folded_type_name() {
    #[derive(Debug, ToSql, FromSql)]
    #[kingbase(name = "MY_ID")]
    struct MyId(i32);

    let oracle = Type::new_oracle(
        "my_id".into(),
        50_002,
        Kind::Domain(Type::INT4),
        "public".into(),
    );
    let exact = Type::new(
        "my_id".into(),
        50_002,
        Kind::Domain(Type::INT4),
        "public".into(),
    );
    assert!(<MyId as ToSql>::accepts(&oracle));
    assert!(<MyId as FromSql>::accepts(&oracle));
    assert!(!<MyId as ToSql>::accepts(&exact));
    assert!(!<MyId as FromSql>::accepts(&exact));
}

#[test]
fn oracle_enum_matches_folded_type_name() {
    #[derive(Debug, ToSql, FromSql)]
    #[kingbase(name = "MY_MOOD")]
    enum Mood {
        Happy,
    }

    #[derive(Debug, ToSql, FromSql)]
    #[kingbase(name = "MY_MOOD", allow_mismatch)]
    enum LooseMood {
        Happy,
    }

    let kind = Kind::Enum(vec!["Happy".into()]);
    let oracle = Type::new_oracle("my_mood".into(), 50_003, kind.clone(), "public".into());
    let exact = Type::new("my_mood".into(), 50_003, kind, "public".into());
    assert!(<Mood as ToSql>::accepts(&oracle));
    assert!(<Mood as FromSql>::accepts(&oracle));
    assert!(!<Mood as ToSql>::accepts(&exact));
    assert!(!<Mood as FromSql>::accepts(&exact));

    let oracle_extra = Type::new_oracle(
        "my_mood".into(),
        50_003,
        Kind::Enum(vec!["Happy".into(), "Sad".into()]),
        "public".into(),
    );
    assert!(<LooseMood as ToSql>::accepts(&oracle_extra));
    assert!(<LooseMood as FromSql>::accepts(&oracle_extra));
    assert!(!<LooseMood as ToSql>::accepts(&exact));
    assert!(!<LooseMood as FromSql>::accepts(&exact));
}
