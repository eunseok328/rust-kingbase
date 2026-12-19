use kingbase_types::{FromSql, ToSql};

#[test]
#[ignore = "requires KINGBASE_TEST_URL"]
fn round_trip() {
    #[derive(FromSql, ToSql, Debug, PartialEq)]
    #[kingbase(transparent)]
    struct UserId(i32);

    assert_eq!(
        crate::connect()
            .query_one("SELECT $1::integer", &[&UserId(123)])
            .unwrap()
            .get::<_, UserId>(0),
        UserId(123)
    );
}
