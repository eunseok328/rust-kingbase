#![cfg(feature = "runtime")]

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio_kingbase::types::Type;
use tokio_kingbase::{CallParameterDirection, Client, CompatibleMode, NoTls};

// Exercise SQL adaptation without exposing a new public driver API.
mod client {
    pub use tokio_kingbase::CompatibleMode;
}
#[path = "../src/sql_compat.rs"]
mod sql_compat;

use sql_compat::{SqlParseSettings, rewrite_query};

fn rewrite(mode: CompatibleMode, sql: &str) -> String {
    rewrite_query(mode, SqlParseSettings::default(), sql, &[])
        .unwrap()
        .into_owned()
}

#[test]
fn mysql_protects_quotes_comments_and_explicit_slots() {
    let sql = "SELECT $1, ?, '?', \u{60}?\u{60}, $$?$$, $tag$?$tag$, ?? /* ? /* ? */ ? */ -- ?\n, ? # ?\n";
    assert_eq!(
        rewrite(CompatibleMode::Mysql, sql),
        "SELECT $1, $2, '?', \u{60}?\u{60}, $$?$$, $tag$?$tag$, ? /* ? /* ? */ ? */ -- ?\n, $3 # ?\n"
    );
    assert_eq!(
        rewrite(CompatibleMode::Mysql, "SELECT $2, ?"),
        "SELECT $2, $1"
    );
}

#[test]
fn mysql_hash_comments_can_start_with_operator_characters() {
    for comment in [
        "#=== is this ok? ===",
        "#+ don't bind ?",
        "#!= ?",
        "## ?",
        "#-- ?",
    ] {
        assert_eq!(
            rewrite(CompatibleMode::Mysql, &format!("{comment}\nSELECT ?")),
            format!("{comment}\nSELECT $1"),
        );
    }
    assert_eq!(
        rewrite(CompatibleMode::Mysql, "#=== header ===\nCALL my_proc(?, ?)"),
        "#=== header ===\nCALL my_proc($1, $2)",
    );
}

#[test]
fn mysql_hash_json_operators_leave_following_placeholders_visible() {
    assert_eq!(
        rewrite(CompatibleMode::Mysql, "SELECT doc#>?, doc#>>?, doc#-?"),
        "SELECT doc#>$1, doc#>>$2, doc#-$3",
    );
}

#[test]
fn mysql_double_quoted_strings_preserve_escaped_quotes_and_question_marks() {
    assert_eq!(
        rewrite(
            CompatibleMode::Mysql,
            r#"SELECT "foo\"bar?" FROM t WHERE id = ?"#,
        ),
        r#"SELECT "foo\"bar?" FROM t WHERE id = $1"#,
    );
    assert_eq!(
        rewrite(CompatibleMode::Mysql, r#"SELECT "foo""bar?", ?"#),
        r#"SELECT "foo""bar?", $1"#,
    );
}

#[test]
fn mysql_double_quotes_follow_sql_mode_at_startup_and_after_updates() {
    for mode in [
        "ANSI_QUOTES",
        "ANSI",
        "NO_BACKSLASH_ESCAPES",
        "strict_trans_tables, ansi_quotes , no_backslash_escapes",
    ] {
        let mut settings =
            SqlParseSettings::from_parameters(&HashMap::from([("sql_mode".into(), mode.into())]));
        assert_eq!(
            rewrite_query(
                CompatibleMode::Mysql,
                settings,
                r#"SELECT "foo?\" FROM t WHERE id = ?"#,
                &[],
            )
            .unwrap(),
            r#"SELECT "foo?\" FROM t WHERE id = $1"#,
            "{mode}",
        );

        settings.update("sql_mode", "STRICT_TRANS_TABLES");
        assert_eq!(
            rewrite_query(
                CompatibleMode::Mysql,
                settings,
                r#"SELECT "foo\"bar?" FROM t WHERE id = ?"#,
                &[],
            )
            .unwrap(),
            r#"SELECT "foo\"bar?" FROM t WHERE id = $1"#,
            "{mode}",
        );
    }
}

#[test]
fn strings_follow_startup_settings_and_explicit_escape_prefixes() {
    let settings = SqlParseSettings::from_parameters(&HashMap::from([(
        "standard_conforming_strings".to_string(),
        "off".to_string(),
    )]));
    assert_eq!(
        rewrite_query(CompatibleMode::Mysql, settings, r"SELECT 'a\'?b', ?", &[]).unwrap(),
        r"SELECT 'a\'?b', $1"
    );
    for (mode, parameter) in [
        (CompatibleMode::Mysql, "?"),
        (CompatibleMode::Oracle, ":id"),
        (CompatibleMode::SqlServer, "@id"),
    ] {
        let sql = format!(r"SELECT '\', {parameter}");
        assert_eq!(rewrite(mode, &sql), r"SELECT '\', $1");
        let sql = format!(r"SELECT E'a\'? :hidden @hidden', {parameter}");
        assert_eq!(rewrite(mode, &sql), r"SELECT E'a\'? :hidden @hidden', $1");
    }
}

#[test]
fn oracle_binds_every_occurrence_including_numeric_labels() {
    assert_eq!(
        rewrite(
            CompatibleMode::Oracle,
            "SELECT :id, :id, :2, :1, :0 FROM dual"
        ),
        "SELECT $1, $2, $3, $4, $5 FROM dual"
    );
    assert_eq!(
        rewrite(CompatibleMode::Oracle, "SELECT $2, :id, :id FROM dual"),
        "SELECT $2, $1, $3 FROM dual"
    );
}

#[test]
fn oracle_anonymous_blocks_and_calls_reuse_parameter_names() {
    for (sql, expected) in [
        (
            "BEGIN p(:x, :X, :y, :x); END;",
            "BEGIN p($1, $2, $3, $1); END;",
        ),
        (
            "DECLARE value INT := :2; BEGIN p(value, :1, :2); END;",
            "DECLARE value INT := $1; BEGIN p(value, $2, $1); END;",
        ),
        (
            "-- CALL :ignored\n /* :ignored */ cAlL p(:x, :X, :y, :x)",
            "-- CALL :ignored\n /* :ignored */ cAlL p($1, $2, $3, $1)",
        ),
        (
            "<<outer_block>> DECLARE value INT := :x; BEGIN p(value, :X); END;",
            "<<outer_block>> DECLARE value INT := $1; BEGIN p(value, $2); END;",
        ),
    ] {
        assert_eq!(rewrite(CompatibleMode::Oracle, sql), expected);
    }
}

#[test]
fn oracle_name_reuse_preserves_explicit_slots_and_dynamic_sql() {
    assert_eq!(
        rewrite(CompatibleMode::Oracle, "CALL p($2, :x, :X, :y, :2, :2)"),
        "CALL p($2, $1, $3, $4, $5, $5)"
    );
    let sql = "BEGIN EXECUTE IMMEDIATE nq'[BEGIN p(:x, :x, :y); END;]' USING :value, :VALUE; END;";
    assert_eq!(
        rewrite(CompatibleMode::Oracle, sql),
        "BEGIN EXECUTE IMMEDIATE nq'[BEGIN p(:x, :x, :y); END;]' USING $1, $2; END;"
    );
    assert_eq!(
        rewrite(CompatibleMode::Oracle, "CALL p(:Ä, :ä, :Ä)"),
        "CALL p($1, $2, $1)"
    );
}

#[test]
fn oracle_ordinary_sql_keeps_positional_binding() {
    for sql in [
        "/* BEGIN CALL */ SELECT :x, :x FROM dual",
        "SELECT 'CALL', q'[BEGIN :hidden]', :x, :X FROM dual",
        "DECLARE c CURSOR FOR SELECT :x, :x FROM dual",
    ] {
        let rewritten = rewrite(CompatibleMode::Oracle, sql);
        assert!(rewritten.contains("$1, $2"), "{rewritten}");
    }
}

#[test]
fn block_comments_follow_initial_setting() {
    let settings = SqlParseSettings::from_parameters(&HashMap::from([(
        "enable_unpaired_comment".to_string(),
        "on".to_string(),
    )]));
    for (mode, first, second) in [
        (CompatibleMode::Mysql, "?", "?"),
        (CompatibleMode::Oracle, ":alpha", ":beta"),
    ] {
        let sql = format!("SELECT {first}, /* outer /* hidden */ {second}");
        assert_eq!(
            rewrite_query(mode, settings, &sql, &[]).unwrap(),
            "SELECT $1, /* outer /* hidden */ $2"
        );
    }
}

#[test]
fn block_comments_follow_setting_updates() {
    let mut settings = SqlParseSettings::default();
    let sql = "SELECT /* outer /* hidden */ $1, ?";
    assert_eq!(
        rewrite_query(CompatibleMode::Mysql, settings, sql, &[]).unwrap(),
        sql
    );
    settings.update("enable_unpaired_comment", "ON");
    assert_eq!(
        rewrite_query(CompatibleMode::Mysql, settings, sql, &[]).unwrap(),
        "SELECT /* outer /* hidden */ $1, $2"
    );
    settings.update("enable_unpaired_comment", "off");
    assert_eq!(
        rewrite_query(CompatibleMode::Mysql, settings, sql, &[]).unwrap(),
        sql
    );
}

#[test]
fn block_comments_missing_setting_keep_nesting() {
    let settings = SqlParseSettings::from_parameters(&HashMap::new());
    let sql = "SELECT /* outer /* @hidden */ @hidden */ @value";
    assert_eq!(
        rewrite_query(CompatibleMode::SqlServer, settings, sql, &[]).unwrap(),
        "SELECT /* outer /* @hidden */ @hidden */ $1"
    );
}

#[test]
fn block_comments_non_nested_openers_match_kes_lexer() {
    let settings = SqlParseSettings::from_parameters(&HashMap::from([(
        "enable_unpaired_comment".to_string(),
        "on".to_string(),
    )]));
    for (mode, parameter) in [
        (CompatibleMode::Mysql, "?"),
        (CompatibleMode::Oracle, ":value"),
    ] {
        let sql = format!("SELECT /*/*/ {parameter} */ {parameter}");
        assert_eq!(
            rewrite_query(mode, settings, &sql, &[]).unwrap(),
            format!("SELECT /*/*/ {parameter} */ $1")
        );
    }
}

#[test]
fn oracle_protects_alternative_literals_identifiers_and_trigger_records() {
    let sql = "SELECT nq'[don't bind :hidden ?]', NQ'{:hidden}', q'界:fake界', col#x, col$id, :a$b, :c#d, :中文, :NEW.id, :OLD.id, :=, value::text /* :fake /* :fake */ :fake */ FROM dual -- :fake\n";
    assert_eq!(
        rewrite(CompatibleMode::Oracle, sql),
        "SELECT nq'[don't bind :hidden ?]', NQ'{:hidden}', q'界:fake界', col#x, col$id, $1, $2, $3, :NEW.id, :OLD.id, :=, value::text /* :fake /* :fake */ :fake */ FROM dual -- :fake\n"
    );
    assert_eq!(
        rewrite(CompatibleMode::Oracle, "SELECT :new, :old FROM dual"),
        "SELECT $1, $2 FROM dual"
    );
}

#[test]
fn oracle_and_sqlserver_do_not_rewrite_question_marks() {
    for mode in [CompatibleMode::Oracle, CompatibleMode::SqlServer] {
        let sql = "SELECT ?, ??, '?' /* ? */";
        assert_eq!(rewrite(mode, sql), sql);
    }
}

#[test]
fn sqlserver_names_are_complete_and_reuse_slots() {
    assert_eq!(
        rewrite(
            CompatibleMode::SqlServer,
            "SELECT @id, @ID, @id, @a$b, @a#b, @中文, $2"
        ),
        "SELECT $1, $3, $1, $4, $5, $6, $2"
    );
    assert_eq!(
        rewrite(
            CompatibleMode::SqlServer,
            "SELECT column@name FROM t WHERE id = @id"
        ),
        "SELECT column@name FROM t WHERE id = $1"
    );
}

#[test]
fn sqlserver_preserves_local_variables_procedure_labels_and_system_variables() {
    assert_eq!(
        rewrite(
            CompatibleMode::SqlServer,
            "DECLARE @Local INT = @seed, @other DECIMAL(10,2) = @seed; SELECT @local, @OTHER, @id"
        ),
        "DECLARE @Local INT = $1, @other DECIMAL(10,2) = $1; SELECT @local, @OTHER, $2"
    );
    let exec = "EXEC dbo.proc @arg = @value, @other = @VALUE";
    assert_eq!(
        rewrite_query(
            CompatibleMode::SqlServer,
            SqlParseSettings::default(),
            exec,
            &[Type::INT4, Type::INT4],
        )
        .unwrap(),
        "BEGIN\nDECLARE @__rust_kingbase_exec_1 \"pg_catalog\".\"int4\" = $1;\n\
         DECLARE @__rust_kingbase_exec_2 \"pg_catalog\".\"int4\" = $2;\n\
         EXEC dbo.proc @arg = @__rust_kingbase_exec_1, @other = @__rust_kingbase_exec_2\n; END\n"
    );
    assert_eq!(
        rewrite_query(
            CompatibleMode::SqlServer,
            SqlParseSettings::default(),
            exec,
            &[],
        )
        .unwrap_err()
        .kind(),
        std::io::ErrorKind::InvalidInput,
    );
    let sql = "SELECT '@id', [@id], [a]]@id], \"@id\", @@ROWCOUNT, @id /* @fake /* @fake */ @fake */ FROM #tmp";
    assert_eq!(
        rewrite(CompatibleMode::SqlServer, sql),
        "SELECT '@id', [@id], [a]]@id], \"@id\", @@ROWCOUNT, $1 /* @fake /* @fake */ @fake */ FROM #tmp"
    );
}

#[test]
fn sqlserver_numeric_exec_has_an_explicit_scale_control() {
    let ty = [Type::SQLSERVER_SYS_NUMERIC];
    let named = rewrite_query(
        CompatibleMode::SqlServer,
        SqlParseSettings::default(),
        "EXEC dbo.save_amount @amount = @value",
        &ty,
    )
    .unwrap();
    assert_eq!(
        named,
        concat!(
            "BEGIN\nDECLARE @__rust_kingbase_exec_1 \"sys\".\"numeric\"(38,18) = $1;\n",
            "IF CAST(@__rust_kingbase_exec_1 AS \"pg_catalog\".\"numeric\") <> CAST($1 AS \"pg_catalog\".\"numeric\")\n",
            "THROW 50000, 'Named EXEC numeric argument would lose precision; bind through an explicitly declared numeric variable', 1;\n",
            "EXEC dbo.save_amount @amount = @__rust_kingbase_exec_1\n; END\n",
        )
    );

    let control = rewrite_query(
        CompatibleMode::SqlServer,
        SqlParseSettings::default(),
        "BEGIN DECLARE @arg numeric(18,4) = @value; EXEC dbo.save_amount @amount = @arg; END",
        &ty,
    )
    .unwrap();
    assert_eq!(
        control,
        "BEGIN DECLARE @arg numeric(18,4) = $1; EXEC dbo.save_amount @amount = @arg; END"
    );
}

#[test]
fn sqlserver_declare_stops_before_throw_without_a_semicolon() {
    assert_eq!(
        rewrite(
            CompatibleMode::SqlServer,
            "DECLARE @a INT\nTHROW 50000, @msg, 1"
        ),
        "DECLARE @a INT\nTHROW 50000, $1, 1",
    );
}

#[test]
fn sqlserver_declare_preserves_locals_after_qualified_function_name() {
    let sql = "DECLARE @a INT = dbo.Print(@seed), @b INT = @seed\nSELECT @a, @b, @external";
    assert_eq!(
        rewrite(CompatibleMode::SqlServer, sql),
        "DECLARE @a INT = dbo.Print($1), @b INT = $1\nSELECT @a, @b, $2",
    );
}

const SQLSERVER_LATE_DECLARE: &str = "SELECT @id;\nDECLARE @id INT = 9;\nSELECT @id;";

#[test]
fn sqlserver_rejects_a_bind_name_reused_by_a_later_declaration() {
    for (sql, name, line) in [
        (SQLSERVER_LATE_DECLARE, "@id", 2),
        ("SELECT @ID;\nDECLARE @Id INT = 9; SELECT @id;", "@ID", 2),
        ("DECLARE @a INT = @b, @b INT = 9; SELECT @a, @b;", "@b", 1),
    ] {
        let error = rewrite_query(
            CompatibleMode::SqlServer,
            SqlParseSettings::default(),
            sql,
            &[],
        )
        .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
        assert_eq!(
            error.to_string(),
            format!(
                "ambiguous SQL Server variable {name}: used as a bind parameter before a local declaration on line {line}; use distinct names"
            ),
            "{sql}",
        );
    }
}

#[test]
fn sqlserver_keeps_local_variables_and_distinct_bind_names() {
    for (sql, expected) in [
        (
            "SELECT @input_id; DECLARE @id INT = 9; SELECT @id;",
            "SELECT $1; DECLARE @id INT = 9; SELECT @id;",
        ),
        (
            "DECLARE @id INT = @seed; SELECT @ID, @extra;",
            "DECLARE @id INT = $1; SELECT @ID, $2;",
        ),
        (
            "SELECT '@id'; /* @ID */ DECLARE @Id INT = 9; SELECT @ID, @id;",
            "SELECT '@id'; /* @ID */ DECLARE @Id INT = 9; SELECT @ID, @id;",
        ),
        (
            "EXEC dbo.p @id = 7; DECLARE @id INT = 9; SELECT @id;",
            "EXEC dbo.p @id = 7; DECLARE @id INT = 9; SELECT @id;",
        ),
        (
            "SELECT t.declare, @id FROM t;",
            "SELECT t.declare, $1 FROM t;",
        ),
    ] {
        assert_eq!(rewrite(CompatibleMode::SqlServer, sql), expected);
    }
}

#[test]
fn sqlserver_does_not_treat_exec_identifiers_as_procedure_calls() {
    for expression in ["t.exec", "t. /* column */ execute", "exec", "1 AS exec"] {
        let sql = format!("SELECT {expression} FROM t WHERE @id = id;");
        assert_eq!(
            rewrite(CompatibleMode::SqlServer, &sql),
            format!("SELECT {expression} FROM t WHERE $1 = id;")
        );
    }
}

#[test]
fn sqlserver_exec_ends_before_else_if_without_a_semicolon() {
    let sql = "IF @cond = 1\n    EXEC dbo.my_proc @p = @v\nELSE IF @other = 1\n    SELECT 1";
    assert_eq!(
        rewrite_query(
            CompatibleMode::SqlServer,
            SqlParseSettings::default(),
            sql,
            &[Type::INT4; 3],
        )
        .unwrap(),
        concat!(
            "IF $1 = 1\n    BEGIN\n",
            "DECLARE @__rust_kingbase_exec_1 \"pg_catalog\".\"int4\" = $2;\n",
            "EXEC dbo.my_proc @p = @__rust_kingbase_exec_1\n\n; END\n",
            "ELSE IF $3 = 1\n    SELECT 1",
        )
    );
}

#[test]
fn sqlserver_execute_recognizes_quoted_targets_after_control_flow() {
    let sql = "IF (@cond = 1) SELECT 1 ELSE EXECUTE [dbo].[my_proc] @p = @v\n\
               WHILE @other = 1 SELECT 2";
    assert_eq!(
        rewrite_query(
            CompatibleMode::SqlServer,
            SqlParseSettings::default(),
            sql,
            &[Type::INT4; 3],
        )
        .unwrap(),
        concat!(
            "IF ($1 = 1) SELECT 1 ELSE BEGIN\n",
            "DECLARE @__rust_kingbase_exec_1 \"pg_catalog\".\"int4\" = $2;\n",
            "EXECUTE [dbo].[my_proc] @p = @__rust_kingbase_exec_1\n\n; END\n",
            "WHILE $3 = 1 SELECT 2",
        )
    );
}

#[test]
fn sqlserver_insert_exec_wraps_the_entire_statement() {
    for insert in [
        "INSERT INTO tbl",
        "INSERT [dbo].[tbl] (id)",
        "WITH destination AS (SELECT id FROM tbl) INSERT INTO destination (id)",
    ] {
        let sql = format!("{insert} EXEC dbo.my_proc @p = @v");
        assert_eq!(
            rewrite_query(
                CompatibleMode::SqlServer,
                SqlParseSettings::default(),
                &sql,
                &[Type::INT4],
            )
            .unwrap(),
            format!(
                "BEGIN\nDECLARE @__rust_kingbase_exec_1 \"pg_catalog\".\"int4\" = $1;\n\
                 {insert} EXEC dbo.my_proc @p = @__rust_kingbase_exec_1\n; END\n"
            ),
        );
    }
}

#[test]
fn sqlserver_insert_exec_stays_inside_the_control_flow_branch() {
    let sql =
        "IF @cond = 1 INSERT TOP (@limit) INTO tbl EXECUTE dbo.my_proc @p = @v\nELSE SELECT 0";
    assert_eq!(
        rewrite_query(
            CompatibleMode::SqlServer,
            SqlParseSettings::default(),
            sql,
            &[Type::INT4; 3],
        )
        .unwrap(),
        concat!(
            "IF $1 = 1 BEGIN\n",
            "DECLARE @__rust_kingbase_exec_1 \"pg_catalog\".\"int4\" = $3;\n",
            "INSERT TOP ($2) INTO tbl EXECUTE dbo.my_proc @p = @__rust_kingbase_exec_1\n",
            "\n; END\nELSE SELECT 0",
        ),
    );
}

#[test]
fn sqlserver_completed_insert_stays_outside_the_next_exec_block() {
    for insert in [
        "INSERT INTO tbl VALUES (1)",
        "INSERT INTO tbl DEFAULT VALUES",
        "INSERT INTO tbl SELECT 1",
        "INSERT INTO tbl EXEC dbo.other_proc 1;",
    ] {
        let sql = format!("{insert}\nEXEC dbo.my_proc @p = @v");
        assert_eq!(
            rewrite_query(
                CompatibleMode::SqlServer,
                SqlParseSettings::default(),
                &sql,
                &[Type::INT4],
            )
            .unwrap(),
            format!(
                "{insert}\nBEGIN\nDECLARE @__rust_kingbase_exec_1 \"pg_catalog\".\"int4\" = $1;\n\
                 EXEC dbo.my_proc @p = @__rust_kingbase_exec_1\n; END\n"
            ),
        );
    }
}

#[test]
fn sqlserver_rewrites_parameters_in_comparisons() {
    for operator in ["!=", ">=", "<=", "<>", "!<", "!>"] {
        let sql = format!("SELECT @x {operator} 1;");
        assert_eq!(
            rewrite(CompatibleMode::SqlServer, &sql),
            format!("SELECT $1 {operator} 1;"),
            "{sql}"
        );
    }
    assert_eq!(
        rewrite(CompatibleMode::SqlServer, "SELECT -@x = 1"),
        "SELECT -$1 = 1"
    );
}

#[test]
fn sqlserver_rewrites_queries_with_module_keywords_in_expressions() {
    for expression in [
        "a.create.function",
        "a.create /* field separator */ .function",
        "create - proc",
        "alter + trigger",
    ] {
        let sql = format!("SELECT {expression} FROM t WHERE id = @id;");
        assert_eq!(
            rewrite(CompatibleMode::SqlServer, &sql),
            format!("SELECT {expression} FROM t WHERE id = $1;"),
            "{sql}"
        );
    }
}

#[test]
fn sqlserver_rejects_ambiguous_assignments() {
    for sql in [
        "SET @unknown = @value",
        "SELECT @unknown = @value",
        "SET @unknown += @value",
        "SELECT @unknown -= @value",
    ] {
        let error = rewrite_query(
            CompatibleMode::SqlServer,
            SqlParseSettings::default(),
            sql,
            &[],
        )
        .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput, "{sql}");
        assert!(
            error.to_string().contains("ambiguous SQL Server variable"),
            "{sql}"
        );
    }
}

#[test]
fn sqlserver_rejects_parameterized_module_definitions() {
    for sql in [
        "CREATE PROCEDURE p @arg INT AS SELECT @arg",
        "CREATE OR ALTER FUNCTION f(@arg INT) RETURNS INT AS SELECT @arg",
        "-- module DDL\nALTER /* definition */ PROC p @arg INT AS SELECT @arg",
        "SELECT 1; CREATE TRIGGER tr ON t AFTER INSERT AS SELECT @value",
    ] {
        let error = rewrite_query(
            CompatibleMode::SqlServer,
            SqlParseSettings::default(),
            sql,
            &[],
        )
        .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput, "{sql}");
        assert!(
            error
                .to_string()
                .contains("send the DDL with batch_execute"),
            "{sql}"
        );
    }
}

#[test]
fn pg_queries_are_borrowed_without_changes() {
    let sql = "SELECT $2, $1, ?, ??, :name, @name";
    assert!(matches!(
        rewrite_query(CompatibleMode::Pg, SqlParseSettings::default(), sql, &[]).unwrap(),
        std::borrow::Cow::Borrowed(s) if s == sql
    ));
}

fn test_config(variable: &str) -> tokio_kingbase::Config {
    std::env::var(variable)
        .unwrap_or_else(|_| panic!("set {variable} to run KingbaseES integration tests"))
        .parse()
        .unwrap_or_else(|_| panic!("invalid {variable}"))
}

async fn connect(variable: &str, mode: CompatibleMode) -> Client {
    let (client, connection) = test_config(variable).connect(NoTls).await.unwrap();
    tokio::spawn(async move {
        connection.await.unwrap();
    });
    assert_eq!(client.compatible_mode(), mode);
    client
        .batch_execute("SET statement_timeout = '5s'")
        .await
        .unwrap();
    client
}

#[tokio::test]
#[ignore = "requires KINGBASE_MYSQL_URL"]
#[cfg(feature = "with-chrono-0_4")]
async fn mysql_live_chrono_date_and_time_round_trip() {
    use chrono_04::{NaiveDate, NaiveTime};

    let client = connect("KINGBASE_MYSQL_URL", CompatibleMode::Mysql).await;
    let date = NaiveDate::from_ymd_opt(2026, 12, 16).unwrap();
    let time = NaiveTime::from_hms_micro_opt(23, 59, 59, 999_999).unwrap();
    let row = client
        .query_typed_one(
            "SELECT CAST(? AS DATE), CAST(? AS TIME(6))",
            &[(&date, Type::MYSQL_SYS_DATE), (&time, Type::MYSQL_SYS_TIME)],
        )
        .await
        .unwrap();
    assert_eq!(row.get::<_, NaiveDate>(0), date);
    assert_eq!(row.get::<_, NaiveTime>(1), time);
}

#[tokio::test]
#[ignore = "requires KINGBASE_MYSQL_URL"]
#[cfg(feature = "with-chrono-0_4")]
async fn mysql_live_chrono_timestamp_uses_utc_on_the_wire() {
    use chrono_04::{DateTime, Utc};

    let client = connect("KINGBASE_MYSQL_URL", CompatibleMode::Mysql).await;
    client
        .batch_execute(
            "SET TIME ZONE 'UTC'; CREATE TEMPORARY TABLE rk_timestamp_utc (id INT, ts TIMESTAMP);
        INSERT INTO rk_timestamp_utc VALUES (1, '2026-01-02 03:04:05')",
        )
        .await
        .unwrap();
    let instant = "2026-01-02T03:04:05Z".parse::<DateTime<Utc>>().unwrap();
    let read = "SELECT ts, ts::text FROM rk_timestamp_utc WHERE id = 1";
    let row = client.query_one(read, &[]).await.unwrap();
    assert_eq!(*row.columns()[0].type_(), Type::MYSQL_SYS_TIMESTAMP);
    assert_eq!(row.get::<_, DateTime<Utc>>(0), instant);
    assert!(row.get::<_, &str>(1).contains("03:04:05"));

    client
        .batch_execute("SET TIME ZONE 'Asia/Shanghai'")
        .await
        .unwrap();
    let row = client.query_one(read, &[]).await.unwrap();
    assert_eq!(row.get::<_, DateTime<Utc>>(0), instant);
    assert!(row.get::<_, &str>(1).contains("11:04:05"));

    let param = client
        .prepare_typed(
            "INSERT INTO rk_timestamp_utc VALUES (2, ?)",
            &[Type::MYSQL_SYS_TIMESTAMP],
        )
        .await
        .unwrap();
    client.execute(&param, &[&instant]).await.unwrap();
    client.batch_execute("SET TIME ZONE 'UTC'").await.unwrap();
    let row = client
        .query_one(
            "SELECT ts, ts::text FROM rk_timestamp_utc WHERE id = 2",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(row.get::<_, DateTime<Utc>>(0), instant);
    assert!(row.get::<_, &str>(1).contains("03:04:05"));
}

#[tokio::test]
#[ignore = "requires KINGBASE_MYSQL_URL"]
async fn mysql_live_unsigned_integers_and_tinyint_booleans_round_trip() {
    use tokio_kingbase::types::kingbase::MySqlUnsignedTinyInt;

    let client = connect("KINGBASE_MYSQL_URL", CompatibleMode::Mysql).await;
    client
        .batch_execute("CREATE TEMPORARY TABLE placeholder_smallints (s SMALLINT UNSIGNED, t TINYINT UNSIGNED, flag TINYINT(1))")
        .await
        .unwrap();
    let statement = client
        .prepare("INSERT INTO placeholder_smallints VALUES (?, ?, ?)")
        .await
        .unwrap();
    for (small, tiny, flag) in [(0_u16, 0, false), (u16::MAX, u8::MAX, true)] {
        client
            .execute(&statement, &[&small, &MySqlUnsignedTinyInt(tiny), &flag])
            .await
            .unwrap();
    }
    let rows = client
        .query(
            "SELECT s, t, flag FROM placeholder_smallints ORDER BY s",
            &[],
        )
        .await
        .unwrap();
    let values: Vec<_> = rows
        .iter()
        .map(|row| {
            (
                row.try_get::<_, u16>(0).unwrap(),
                row.try_get::<_, MySqlUnsignedTinyInt>(1).unwrap().0,
                row.try_get::<_, bool>(2).unwrap(),
            )
        })
        .collect();
    assert_eq!(values, [(0, 0, false), (u16::MAX, u8::MAX, true)]);

    let row = client
        .query_one(
            "SELECT CAST(2 AS TINYINT), CAST(-1 AS INT), CAST(65536 AS INT)",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(*row.columns()[0].type_(), Type::MYSQL_TINYINT);
    assert!(row.get::<_, bool>(0));
    for column in [1, 2] {
        let error = row.try_get::<_, u16>(column).unwrap_err();
        assert!(
            std::error::Error::source(&error)
                .unwrap()
                .is::<std::num::TryFromIntError>(),
            "{error:?}",
        );
    }
}

#[tokio::test]
#[ignore = "requires KINGBASE_MYSQL_URL"]
async fn mysql_live_year_round_trips_through_its_binary_type() {
    use tokio_kingbase::types::kingbase::MySqlYear;

    let client = connect("KINGBASE_MYSQL_URL", CompatibleMode::Mysql).await;
    client
        .batch_execute("CREATE TEMPORARY TABLE placeholder_year_values (y YEAR)")
        .await
        .unwrap();
    for year in [0, 1901, 2026, 2155] {
        let value = MySqlYear::new(year).unwrap();
        client
            .execute("INSERT INTO placeholder_year_values VALUES (?)", &[&value])
            .await
            .unwrap();
    }
    let rows = client
        .query("SELECT y FROM placeholder_year_values ORDER BY y", &[])
        .await
        .unwrap();
    let years: Vec<_> = rows
        .iter()
        .map(|row| row.get::<_, MySqlYear>(0).year())
        .collect();
    assert_eq!(years, [0, 1901, 2026, 2155]);
}

#[tokio::test]
#[ignore = "requires KINGBASE_MYSQL_URL"]
async fn mysql_live_quotes_comments_explicit_slots_and_statement_reuse() {
    let client = connect("KINGBASE_MYSQL_URL", CompatibleMode::Mysql).await;
    let statement = client
        .prepare("SELECT '?' AS literal, /* outer /* ? */ ? */ CAST(? AS INT) AS bound")
        .await
        .unwrap();
    assert_eq!(statement.params(), &[Type::INT4]);
    for value in [7_i32, 11] {
        let row = client.query_one(&statement, &[&value]).await.unwrap();
        assert_eq!(row.get::<_, String>(0), "?");
        assert_eq!(row.get::<_, i32>(1), value);
    }
    let row = client
        .query_one("SELECT CAST($1 AS INT), CAST(? AS INT)", &[&7_i32, &11_i32])
        .await
        .unwrap();
    assert_eq!((row.get::<_, i32>(0), row.get::<_, i32>(1)), (7, 11));
    let rows = client
        .query_typed(
            "SELECT '?' AS literal, CAST(? AS INT)",
            &[(&7_i32, Type::INT4)],
        )
        .await
        .unwrap();
    assert_eq!(rows[0].get::<_, i32>(1), 7);
}

#[tokio::test]
#[ignore = "requires KINGBASE_MYSQL_URL"]
async fn mysql_live_setting_changes_and_transaction_rollback_are_connection_local() {
    let mut client = connect("KINGBASE_MYSQL_URL", CompatibleMode::Mysql).await;
    let other = connect("KINGBASE_MYSQL_URL", CompatibleMode::Mysql).await;
    client
        .batch_execute("SET standard_conforming_strings = on")
        .await
        .unwrap();
    other
        .batch_execute("SET standard_conforming_strings = on")
        .await
        .unwrap();

    let transaction = client.transaction().await.unwrap();
    transaction
        .batch_execute("SET LOCAL standard_conforming_strings = off")
        .await
        .unwrap();
    let row = transaction
        .query_one(r"SELECT 'a\'?b' AS literal, CAST(? AS INT)", &[&7_i32])
        .await
        .unwrap();
    assert_eq!(row.get::<_, String>(0), "a'?b");
    assert_eq!(row.get::<_, i32>(1), 7);

    let row = other
        .query_one(r"SELECT '\' AS literal, CAST(? AS INT)", &[&11_i32])
        .await
        .unwrap();
    assert_eq!(row.get::<_, String>(0), "\\");
    assert_eq!(row.get::<_, i32>(1), 11);
    transaction.rollback().await.unwrap();

    let row = client
        .query_one(r"SELECT '\' AS literal, CAST(? AS INT)", &[&7_i32])
        .await
        .unwrap();
    assert_eq!(row.get::<_, String>(0), "\\");
    assert_eq!(row.get::<_, i32>(1), 7);
    let rows = client
        .query_typed(
            r"SELECT E'a\'?b' AS literal, CAST(? AS INT)",
            &[(&7_i32, Type::INT4)],
        )
        .await
        .unwrap();
    assert_eq!(rows[0].get::<_, String>(0), "a'?b");
    assert_eq!(rows[0].get::<_, i32>(1), 7);
}

#[tokio::test]
#[ignore = "requires KINGBASE_ORACLE_URL"]
async fn oracle_live_positions_alternative_literals_and_parameter_names() {
    let client = connect("KINGBASE_ORACLE_URL", CompatibleMode::Oracle).await;
    let row = client
        .query_one(
            "SELECT nq'[don't bind :hidden ?]' AS literal, col#x, CAST(:value AS INT), CAST(:value AS INT), CAST(:a$b AS INT), CAST(:c#d AS INT), CAST(:中文 AS INT) FROM (SELECT 1 AS col#x FROM dual) t",
            &[&7_i32, &11_i32, &13_i32, &17_i32, &19_i32],
        ).await.unwrap();
    assert_eq!(row.get::<_, String>(0), "don't bind :hidden ?");
    for (column, value) in [1, 7, 11, 13, 17, 19].into_iter().enumerate() {
        assert_eq!(row.get::<_, i32>(column + 1), value);
    }
    let row = client
        .query_one(
            "SELECT CAST(:2 AS INT), CAST(:1 AS INT) FROM dual",
            &[&7_i32, &11_i32],
        )
        .await
        .unwrap();
    assert_eq!((row.get::<_, i32>(0), row.get::<_, i32>(1)), (7, 11));
    let row = client
        .query_one(
            "SELECT CAST(:alpha AS INT), col#x, CAST(:beta AS INT) FROM (SELECT 1 AS col#x FROM dual) t /* outer /* :fake */ :fake */",
            &[&7_i32, &11_i32],
        ).await.unwrap();
    assert_eq!((row.get::<_, i32>(0), row.get::<_, i32>(2)), (7, 11));
}

#[tokio::test]
#[ignore = "requires KINGBASE_ORACLE_URL with enable_backquote support"]
async fn oracle_live_backquoted_identifiers_follow_the_startup_setting() {
    for (setting, identifier) in [("on", "`a:b`"), ("off", "\"a:b\"")] {
        let mut config = test_config("KINGBASE_ORACLE_URL");
        let options = format!(
            "{} -c enable_backquote={setting}",
            config.get_options().unwrap_or_default()
        );
        config
            .options(options)
            .expected_compatible_mode(CompatibleMode::Oracle);
        let (client, connection) = config.connect(NoTls).await.unwrap();
        let task = tokio::spawn(connection);
        assert_eq!(
            client
                .kingbase_server_setting("enable_backquote")
                .as_deref(),
            Some(setting)
        );
        let sql = format!(
            "SELECT {identifier} FROM (SELECT 9 AS {identifier} FROM dual) t WHERE 1 = CAST(:id AS INT)"
        );
        let statement = client.prepare(&sql).await.unwrap();
        assert_eq!(statement.params(), &[Type::INT4]);
        assert_eq!(statement.columns()[0].name(), "a:b");
        let row = client.query_one(&statement, &[&1_i32]).await.unwrap();
        assert_eq!(row.get::<_, i32>(0), 9);
        drop(row);
        drop(statement);
        drop(client);
        task.await.unwrap().unwrap();
    }
}

#[tokio::test]
#[ignore = "requires KINGBASE_ORACLE_URL"]
async fn oracle_live_typed_call_preserves_concurrent_request_order() {
    use tokio_kingbase::types::ToSql;

    let client = connect("KINGBASE_ORACLE_URL", CompatibleMode::Oracle).await;
    client
        .batch_execute(
            "CREATE TEMP TABLE rk_typed_order (id INT PRIMARY KEY, status VARCHAR(16));
         INSERT INTO rk_typed_order VALUES (42, 'pending');
         CREATE PROCEDURE pg_temp.rk_typed_mark_paid(IN p_id INT)
         AS BEGIN UPDATE pg_temp.rk_typed_order SET status = 'paid' WHERE id = p_id; END;",
        )
        .await
        .unwrap();

    let params: &[(&(dyn ToSql + Sync), Type)] = &[(&42_i32, Type::INT4)];
    let call = "CALL pg_temp.rk_typed_mark_paid($1)";
    let read = "SELECT status FROM pg_temp.rk_typed_order WHERE id = $1";
    client.query_typed(call, params).await.unwrap();
    let row = client.query_typed_one(read, params).await.unwrap();
    assert_eq!(row.get::<_, &str>(0), "paid");

    client
        .batch_execute("UPDATE pg_temp.rk_typed_order SET status = 'pending'")
        .await
        .unwrap();
    let row = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let write = client.query_typed(call, params);
        let query = client.query_typed_one(read, params);
        tokio::pin!(write, query);
        let pending_write = futures_util::poll!(&mut write);
        assert!(pending_write.is_pending());
        futures_util::future::try_join(write, query)
            .await
            .unwrap()
            .1
    })
    .await
    .unwrap();
    assert_eq!(row.get::<_, &str>(0), "paid");
}

#[tokio::test]
#[ignore = "requires KINGBASE_ORACLE_URL"]
async fn oracle_live_call_returns_ordered_out_and_inout_parameters() {
    let client = connect("KINGBASE_ORACLE_URL", CompatibleMode::Oracle).await;
    client
        .batch_execute(
            "CREATE PROCEDURE pg_temp.placeholder_call_outputs(IN x INT, OUT result INT, INOUT acc INT)
             AS BEGIN result := 2 * x; acc := acc + x; END;",
        )
        .await
        .unwrap();

    let sql = "CALL pg_temp.placeholder_call_outputs($1, $2, $3)";
    let out = None::<i32>;
    let statement = client.prepare_typed(sql, &[Type::INT4; 3]).await.unwrap();
    let prepared = client
        .query_one(&statement, &[&7_i32, &out, &10_i32])
        .await
        .unwrap();
    let typed = client
        .query_typed_one(
            sql,
            &[
                (&7_i32, Type::INT4),
                (&out, Type::INT4),
                (&10_i32, Type::INT4),
            ],
        )
        .await
        .unwrap();
    for row in [prepared, typed] {
        assert_eq!(
            row.columns()
                .iter()
                .map(|column| column.name())
                .collect::<Vec<_>>(),
            ["result", "acc"]
        );
        assert_eq!(row.get::<_, i32>("result"), 14);
        assert_eq!(row.get::<_, i32>("acc"), 17);
    }
}

#[tokio::test]
#[ignore = "requires an isolated KINGBASE_ORACLE_URL with schema and package DDL permissions"]
async fn oracle_live_inferred_and_explicit_directions_for_an_overloaded_package() {
    let mut client = connect("KINGBASE_ORACLE_URL", CompatibleMode::Oracle).await;
    let tx = client.transaction().await.unwrap();
    let suffix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let schema = format!("rk_call_directions_{suffix}");
    tx.batch_execute(&format!("CREATE SCHEMA {schema}"))
        .await
        .unwrap();
    tx.batch_execute(&format!(
        "CREATE PACKAGE {schema}.p AS
           PROCEDURE record_id(x IN INT);
           PROCEDURE adjust(x IN INT, result OUT INT, acc INOUT INT);
           PROCEDURE adjust(x IN VARCHAR2, result OUT INT, acc INOUT INT);
           PROCEDURE with_default(x IN INT, result OUT INT);
           PROCEDURE with_default(x IN INT, result INOUT INT, extra IN INT DEFAULT 7);
           PROCEDURE only_default(x IN INT, result OUT INT, extra IN INT DEFAULT 7);
         END;"
    ))
    .await
    .unwrap();
    tx.batch_execute(&format!(
        "CREATE PACKAGE BODY {schema}.p AS
           PROCEDURE record_id(x IN INT) AS BEGIN NULL; END;
           PROCEDURE adjust(x IN INT, result OUT INT, acc INOUT INT) AS
           BEGIN result := 2 * x; acc := acc + x; END;
           PROCEDURE adjust(x IN VARCHAR2, result OUT INT, acc INOUT INT) AS
           BEGIN result := -1; acc := -1; END;
           PROCEDURE with_default(x IN INT, result OUT INT) AS BEGIN result := x; END;
           PROCEDURE with_default(x IN INT, result INOUT INT, extra IN INT DEFAULT 7) AS
           BEGIN result := result + x + extra; END;
           PROCEDURE only_default(x IN INT, result OUT INT, extra IN INT DEFAULT 7) AS
           BEGIN result := x + extra; END;
         END;"
    ))
    .await
    .unwrap();
    let input = CallParameterDirection::In;
    let rows = tx
        .query_typed_with_directions(
            &format!("CALL {schema}.p.record_id($1)"),
            &[(&7_i32, Type::INT4)],
            &[input],
        )
        .await
        .unwrap();
    assert!(rows.is_empty());
    let inferred_input = tx
        .query_typed(
            &format!("CALL {schema}.p.record_id($1)"),
            &[(&7_i32, Type::INT4)],
        )
        .await
        .unwrap();
    assert!(inferred_input.is_empty());

    let sql = format!("CALL {schema}.p.adjust($1, $2, $3)");
    let directions = [
        input,
        CallParameterDirection::Out,
        CallParameterDirection::InOut,
    ];
    let out = None::<i32>;
    let stmt = tx
        .prepare_typed_with_directions(&sql, &[Type::INT4; 3], &directions)
        .await
        .unwrap();
    let prepared = tx.query_one(&stmt, &[&7_i32, &out, &10_i32]).await.unwrap();
    let inferred_stmt = tx
        .prepare_typed(&sql, &[Type::INT4, Type::UNKNOWN, Type::INT4])
        .await
        .unwrap();
    let inferred_prepared = tx
        .query_one(&inferred_stmt, &[&7_i32, &out, &10_i32])
        .await
        .unwrap();
    let inferred_typed = tx
        .query_typed_one(
            &sql,
            &[
                (&7_i32, Type::INT4),
                (&out, Type::INT4),
                (&10_i32, Type::INT4),
            ],
        )
        .await
        .unwrap();
    let typed = tx
        .query_typed_with_directions(
            &sql,
            &[
                (&7_i32, Type::INT4),
                (&out, Type::INT4),
                (&10_i32, Type::INT4),
            ],
            &directions,
        )
        .await
        .unwrap();
    assert_eq!(typed.len(), 1);
    for row in [&prepared, &typed[0], &inferred_prepared, &inferred_typed] {
        assert_eq!(
            row.columns()
                .iter()
                .map(|column| column.name())
                .collect::<Vec<_>>(),
            ["result", "acc"]
        );
        assert_eq!(row.get::<_, i32>("result"), 14);
        assert_eq!(row.get::<_, i32>("acc"), 17);
    }
    let other = tx
        .query_typed_one(
            &sql,
            &[
                (&"7", Type::VARCHAR),
                (&out, Type::INT4),
                (&10_i32, Type::INT4),
            ],
        )
        .await
        .unwrap();
    assert_eq!(other.get::<_, i32>("result"), -1);
    let ambiguous = tx
        .prepare_typed(&sql, &[Type::UNKNOWN, Type::INT4, Type::INT4])
        .await
        .unwrap_err();
    let detail = std::error::Error::source(&ambiguous).unwrap().to_string();
    assert!(
        detail.contains("more than one catalog signature"),
        "{ambiguous:?}"
    );
    let defaulted = format!("CALL {schema}.p.with_default($1, $2)");
    let error = tx
        .prepare_typed(&defaulted, &[Type::INT4; 2])
        .await
        .unwrap_err();
    let detail = std::error::Error::source(&error).unwrap().to_string();
    assert!(detail.contains("omitted arguments"), "{error:?}");
    assert!(error.code().is_none());
    let longer = format!("CALL {schema}.p.with_default($1, $2, $3)");
    let row = tx
        .query_typed_one(
            &longer,
            &[
                (&7_i32, Type::INT4),
                (&10_i32, Type::INT4),
                (&5_i32, Type::INT4),
            ],
        )
        .await
        .unwrap();
    assert_eq!(row.get::<_, i32>("result"), 22);
    let only_default = format!("CALL {schema}.p.only_default($1, $2)");
    let declared = tx
        .prepare_typed_with_directions(
            &only_default,
            &[Type::INT4; 2],
            &[input, CallParameterDirection::Out],
        )
        .await
        .unwrap();
    let row = tx.query_one(&declared, &[&7_i32, &out]).await.unwrap();
    assert_eq!(row.get::<_, i32>("result"), 14);
    tx.rollback().await.unwrap();
    let still_exists: bool = client
        .query_one(
            "SELECT EXISTS(SELECT 1 FROM pg_catalog.pg_namespace WHERE nspname::text = $1)",
            &[&schema],
        )
        .await
        .unwrap()
        .get(0);
    assert!(!still_exists);
}

#[tokio::test]
#[ignore = "requires KINGBASE_ORACLE_URL"]
async fn oracle_live_anonymous_blocks_and_calls_reuse_parameters() {
    let mut client = connect("KINGBASE_ORACLE_URL", CompatibleMode::Oracle).await;
    client
        .batch_execute(
            "CREATE TEMP TABLE placeholder_bind_results(a INT, b INT, c INT, d INT);
             CREATE PROCEDURE pg_temp.placeholder_bind_record(IN a INT, IN b INT, IN c INT, IN d INT)
             AS BEGIN INSERT INTO pg_temp.placeholder_bind_results VALUES (a, b, c, d); END;",
        )
        .await
        .unwrap();

    let call = "/* :ignored */ CALL pg_temp.placeholder_bind_record(:x, :X, :y, :x)";
    let types = [Type::INT4, Type::INT4, Type::INT4];
    let statement = client.prepare_typed(call, &types).await.unwrap();
    assert_eq!(statement.params(), &types);
    for (x, upper_x, y) in [(7_i32, 8_i32, 11_i32), (13, 14, 17)] {
        client
            .execute(&statement, &[&x, &upper_x, &y])
            .await
            .unwrap();
    }
    assert!(
        client
            .query_typed(
                call,
                &[
                    (&19_i32, Type::INT4),
                    (&20_i32, Type::INT4),
                    (&23_i32, Type::INT4)
                ],
            )
            .await
            .unwrap()
            .is_empty()
    );
    client
        .execute_typed(
            call,
            &[
                (&29_i32, Type::INT4),
                (&30_i32, Type::INT4),
                (&31_i32, Type::INT4),
            ],
        )
        .await
        .unwrap();

    let block = "DECLARE local_value INT := :x; BEGIN
        INSERT INTO pg_temp.placeholder_bind_results VALUES (local_value, :X, :y, :x);
        END;";
    let block_statement = client.prepare_typed(block, &types).await.unwrap();
    assert_eq!(block_statement.params(), &types);
    client
        .execute(&block_statement, &[&37_i32, &38_i32, &41_i32])
        .await
        .unwrap();
    client
        .execute_typed(
            "BEGIN
             INSERT INTO pg_temp.placeholder_bind_results VALUES (:2, :2, :1, :2);
             END;",
            &[(&43_i32, Type::INT4), (&47_i32, Type::INT4)],
        )
        .await
        .unwrap();
    client
        .execute_typed(
            "BEGIN INSERT INTO pg_temp.placeholder_bind_results VALUES ($2, :x, :X, :y); END;",
            &[
                (&53_i32, Type::INT4),
                (&59_i32, Type::INT4),
                (&61_i32, Type::INT4),
                (&63_i32, Type::INT4),
            ],
        )
        .await
        .unwrap();

    // The inner SQL string remains positional and is interpreted by the server;
    // only the outer USING arguments are rewritten and reuse bind slots.
    client
        .execute_typed(
            "DECLARE result_value INT; BEGIN
             EXECUTE IMMEDIATE 'SELECT CAST(:arg AS INT) + CAST(:arg AS INT) FROM dual'
                 INTO result_value USING :value, :VALUE;
             INSERT INTO pg_temp.placeholder_bind_results
                 VALUES (result_value, :value, :other, :OTHER);
             END;",
            &[
                (&67_i32, Type::INT4),
                (&69_i32, Type::INT4),
                (&73_i32, Type::INT4),
                (&75_i32, Type::INT4),
            ],
        )
        .await
        .unwrap();

    let transaction = client.transaction().await.unwrap();
    transaction
        .execute(&statement, &[&79_i32, &81_i32, &83_i32])
        .await
        .unwrap();
    transaction.rollback().await.unwrap();

    let rows = client
        .query(
            "SELECT a, b, c, d FROM pg_temp.placeholder_bind_results ORDER BY a",
            &[],
        )
        .await
        .unwrap();
    let values = rows
        .iter()
        .map(|row| {
            (
                row.get::<_, i32>(0),
                row.get::<_, i32>(1),
                row.get::<_, i32>(2),
                row.get::<_, i32>(3),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        values,
        vec![
            (7, 8, 11, 7),
            (13, 14, 17, 13),
            (19, 20, 23, 19),
            (29, 30, 31, 29),
            (37, 38, 41, 37),
            (43, 43, 47, 43),
            (59, 53, 61, 63),
            (136, 67, 73, 75),
        ]
    );
    client.check_connection().await.unwrap();
}

#[tokio::test]
#[ignore = "requires KINGBASE_ORACLE_URL"]
async fn oracle_live_prepared_typed_transaction_and_no_question_binds() {
    let mut client = connect("KINGBASE_ORACLE_URL", CompatibleMode::Oracle).await;
    let stmt = client
        .prepare_typed(
            "SELECT CAST(:id AS INT), CAST(:id AS INT) FROM dual",
            &[Type::INT4, Type::INT4],
        )
        .await
        .unwrap();
    assert_eq!(stmt.params().len(), 2);
    for (a, b) in [(7_i32, 11_i32), (13, 17)] {
        let row = client.query_one(&stmt, &[&a, &b]).await.unwrap();
        assert_eq!((row.get::<_, i32>(0), row.get::<_, i32>(1)), (a, b));
    }
    let rows = client
        .query_typed(
            "SELECT CAST(:id AS INT), CAST(:id AS INT) FROM dual",
            &[(&7_i32, Type::INT4), (&11_i32, Type::INT4)],
        )
        .await
        .unwrap();
    assert_eq!(
        (rows[0].get::<_, i32>(0), rows[0].get::<_, i32>(1)),
        (7, 11)
    );
    assert_eq!(
        client
            .execute_typed(
                "SELECT CAST(:value AS INT) FROM dual",
                &[(&7_i32, Type::INT4)]
            )
            .await
            .unwrap(),
        1
    );
    let tx = client.transaction().await.unwrap();
    let row = tx
        .query_one("SELECT CAST(:value AS INT) FROM dual", &[&7_i32])
        .await
        .unwrap();
    assert_eq!(row.get::<_, i32>(0), 7);
    tx.rollback().await.unwrap();
    let error = client
        .prepare("SELECT CAST(? AS INT) FROM dual")
        .await
        .unwrap_err();
    assert_eq!(error.code().unwrap().code(), "42601");
    client.check_connection().await.unwrap();
}

#[tokio::test]
#[ignore = "requires KINGBASE_SQLSERVER_URL"]
async fn sqlserver_live_typed_nvarchar_reads_large_results_on_cold_and_warm_connections() {
    let client = connect("KINGBASE_SQLSERVER_URL", CompatibleMode::SqlServer).await;
    let text =
        "SELECT CAST(s.n AS nvarchar(16)) AS note FROM generate_series(1,10000) s(n) ORDER BY s.n";
    let numbers = "SELECT s.n FROM generate_series(1,10000) s(n) ORDER BY s.n";
    let check = async {
        for run in ["cold", "warm", "prepared"] {
            let start = std::time::Instant::now();
            let rows = if run == "prepared" {
                client.clear_type_cache();
                let stmt = client.prepare(text).await.unwrap();
                client.query(&stmt, &[]).await.unwrap()
            } else {
                client.query_typed(text, &[]).await.unwrap()
            };
            eprintln!(
                "{run} NVARCHAR query returned {} rows in {:?}",
                rows.len(),
                start.elapsed()
            );
            assert_eq!(rows.len(), 10_000, "{run}");
            assert_eq!(*rows[0].columns()[0].type_(), Type::SQLSERVER_NVARCHAR);
            for (index, row) in rows.iter().enumerate() {
                assert_eq!(row.get::<_, &str>(0), (index + 1).to_string());
            }
        }
        let ints = client.query_typed(numbers, &[]).await.unwrap();
        assert_eq!(ints.len(), 10_000);
        assert_eq!(ints[9_999].get::<_, i32>(0), 10_000);
    };
    tokio::time::timeout(std::time::Duration::from_secs(15), check)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires KINGBASE_SQLSERVER_URL"]
async fn sqlserver_live_numeric_exec_matches_explicit_scale_control() {
    use bytes::{BufMut, BytesMut};
    use tokio_kingbase::types::{IsNull, ToSql};

    // Encode the three exact NUMERIC inputs independently of the SQL variable declaration.
    #[derive(Debug)]
    struct Amount {
        weight: i16,
        negative: bool,
        digits: &'static [i16],
        scale: i16,
    }

    impl ToSql for Amount {
        fn to_sql(
            &self,
            _: &Type,
            out: &mut BytesMut,
        ) -> Result<IsNull, Box<dyn std::error::Error + Sync + Send>> {
            out.put_i16(self.digits.len() as i16);
            out.put_i16(self.weight);
            out.put_u16(if self.negative { 0x4000 } else { 0 });
            out.put_i16(self.scale);
            for &digit in self.digits {
                out.put_i16(digit);
            }
            Ok(IsNull::No)
        }

        fn accepts(ty: &Type) -> bool {
            *ty == Type::SQLSERVER_SYS_NUMERIC
        }

        tokio_kingbase::types::to_sql_checked!();
    }

    let mut client = connect("KINGBASE_SQLSERVER_URL", CompatibleMode::SqlServer).await;
    let version: String = client
        .query_one("SELECT version()", &[])
        .await
        .unwrap()
        .get(0);
    eprintln!("SQL Server compatibility precision check on {version}");
    let tx = client.transaction().await.unwrap();
    let suffix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let procedure = format!("public.rk_exec_amount_{suffix}");
    let table = format!("public.rk_exec_amount_values_{suffix}");
    tx.batch_execute(&format!("CREATE TABLE {table} (amount numeric(18,4))"))
        .await
        .unwrap();
    tx.batch_execute(&format!(
        "CREATE PROCEDURE {procedure} @amount numeric(18,4) AS
        BEGIN INSERT INTO {table} VALUES (@amount); END"
    ))
    .await
    .unwrap();
    let typ = [Type::SQLSERVER_SYS_NUMERIC];
    let named = tx
        .prepare_typed(&format!("EXEC {procedure} @amount = @value"), &typ)
        .await
        .unwrap();
    let control = tx
        .prepare_typed(
            &format!(
                "BEGIN DECLARE @arg numeric(18,4) = @value; EXEC {procedure} @amount = @arg; END"
            ),
            &typ,
        )
        .await
        .unwrap();
    for (expected, input) in [
        (
            "12.3456",
            Amount {
                weight: 0,
                negative: false,
                digits: &[12, 3456],
                scale: 4,
            },
        ),
        (
            "-12.3456",
            Amount {
                weight: 0,
                negative: true,
                digits: &[12, 3456],
                scale: 4,
            },
        ),
        (
            "0.0001",
            Amount {
                weight: -1,
                negative: false,
                digits: &[1],
                scale: 4,
            },
        ),
    ] {
        let mut received = Vec::new();
        for statement in [&control, &named] {
            tx.batch_execute(&format!("DELETE FROM {table}"))
                .await
                .unwrap();
            tx.execute(statement, &[&input]).await.unwrap();
            let row = tx
                .query_one(
                    &format!("SELECT CAST(amount AS varchar(64)) FROM {table}"),
                    &[],
                )
                .await
                .unwrap();
            received.push(row.get::<_, String>(0));
        }
        assert_eq!(
            received,
            [expected, expected],
            "explicit scale then driver-generated variable"
        );
    }
    let input = Amount {
        weight: -5,
        negative: false,
        digits: &[10],
        scale: 19,
    };
    let error = tx.execute(&named, &[&input]).await.unwrap_err();
    assert!(
        error
            .as_db_error()
            .unwrap()
            .message()
            .contains("would lose precision"),
        "{error:?}"
    );
    tx.rollback().await.unwrap();
}

#[cfg(any(
    feature = "with-chrono-0_4",
    feature = "with-time-0_2",
    feature = "with-time-0_3",
    feature = "with-jiff-0_1",
    feature = "with-jiff-0_2"
))]
async fn check_sqlserver_civil_time<D, T>(client: &Client)
where
    D: tokio_kingbase::types::FromSqlOwned + tokio_kingbase::types::ToSql + Sync + PartialEq,
    T: tokio_kingbase::types::FromSqlOwned + tokio_kingbase::types::ToSql + Sync + PartialEq,
{
    let dt = Type::SQLSERVER_DATETIME2;
    let tm = Type::SQLSERVER_SYS_TIME;
    for ticks in [
        -630_822_816_000_000_000_i64,
        -1,
        0,
        2_524_556_159_999_999_999,
    ] {
        let raw = ticks.to_be_bytes();
        let expected_dt = D::from_sql(&dt, &raw).unwrap();
        let expected_time = T::from_sql(&tm, &863_999_999_999_i64.to_be_bytes()).unwrap();
        let row = client
            .query_typed_one(
                "SELECT CAST(@dt AS DATETIME2(7)), CAST(@t AS TIME(7))",
                &[(&expected_dt, dt.clone()), (&expected_time, tm.clone())],
            )
            .await
            .unwrap();
        assert_eq!(row.get::<_, D>(0), expected_dt);
        assert_eq!(row.get::<_, T>(1), expected_time);
    }
}

#[tokio::test]
#[ignore = "requires KINGBASE_SQLSERVER_URL"]
#[cfg(any(
    feature = "with-chrono-0_4",
    feature = "with-time-0_2",
    feature = "with-time-0_3",
    feature = "with-jiff-0_1",
    feature = "with-jiff-0_2"
))]
async fn sqlserver_live_datetime2_and_time_preserve_precision() {
    let client = connect("KINGBASE_SQLSERVER_URL", CompatibleMode::SqlServer).await;
    #[cfg(feature = "with-chrono-0_4")]
    {
        let finer = chrono_04::NaiveTime::from_hms_nano_opt(0, 0, 0, 1).unwrap();
        let error = client
            .query_typed_one(
                "SELECT CAST(@time AS TIME(7))",
                &[(&finer, Type::SQLSERVER_SYS_TIME)],
            )
            .await
            .unwrap_err();
        assert!(error.code().is_none());
        assert!(
            std::error::Error::source(&error)
                .unwrap()
                .to_string()
                .contains("100-nanosecond precision")
        );
        check_sqlserver_civil_time::<chrono_04::NaiveDateTime, chrono_04::NaiveTime>(&client).await;
    }
    #[cfg(feature = "with-time-0_2")]
    check_sqlserver_civil_time::<time_02::PrimitiveDateTime, time_02::Time>(&client).await;
    #[cfg(feature = "with-time-0_3")]
    check_sqlserver_civil_time::<time_03::PrimitiveDateTime, time_03::Time>(&client).await;
    #[cfg(feature = "with-jiff-0_1")]
    check_sqlserver_civil_time::<jiff_01::civil::DateTime, jiff_01::civil::Time>(&client).await;
    #[cfg(feature = "with-jiff-0_2")]
    check_sqlserver_civil_time::<jiff_02::civil::DateTime, jiff_02::civil::Time>(&client).await;
}

#[tokio::test]
#[ignore = "requires KINGBASE_SQLSERVER_URL"]
async fn sqlserver_live_names_case_literals_and_no_question_binds() {
    let client = connect("KINGBASE_SQLSERVER_URL", CompatibleMode::SqlServer).await;
    let stmt = client
        .prepare("SELECT '@id ?' AS literal, CAST(@id AS INT), CAST(@ID AS INT), CAST(@a$b AS INT), CAST(@a#b AS INT), CAST(@中文 AS INT)")
        .await.unwrap();
    assert_eq!(stmt.params().len(), 5);
    let row = client
        .query_one(&stmt, &[&7_i32, &9_i32, &11_i32, &13_i32, &17_i32])
        .await
        .unwrap();
    assert_eq!(row.get::<_, String>(0), "@id ?");
    for (column, value) in [7, 9, 11, 13, 17].into_iter().enumerate() {
        assert_eq!(row.get::<_, i32>(column + 1), value);
    }
    let rows = client
        .query_typed(
            "SELECT CAST(@id AS INT), CAST(@ID AS INT)",
            &[(&7_i32, Type::INT4), (&9_i32, Type::INT4)],
        )
        .await
        .unwrap();
    assert_eq!((rows[0].get::<_, i32>(0), rows[0].get::<_, i32>(1)), (7, 9));
    assert_eq!(
        client
            .execute_typed("SELECT CAST(@id AS INT)", &[(&7_i32, Type::INT4)])
            .await
            .unwrap(),
        1
    );
    let error = client.prepare("SELECT CAST(? AS INT)").await.unwrap_err();
    assert_eq!(error.code().unwrap().code(), "42601");
    client.check_connection().await.unwrap();
}

#[tokio::test]
#[ignore = "requires KINGBASE_SQLSERVER_URL"]
async fn sqlserver_live_insert_exec_binds_named_arguments() {
    let mut client = connect("KINGBASE_SQLSERVER_URL", CompatibleMode::SqlServer).await;
    let tx = client.transaction().await.unwrap();
    let suffix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let table = format!("public.rk_exec_output_{suffix}");
    let procedure = format!("public.rk_exec_source_{suffix}");
    tx.batch_execute(&format!("CREATE TABLE {table} (n INT)"))
        .await
        .unwrap();
    tx.batch_execute(&format!(
        "CREATE PROCEDURE {procedure} @p INT AS BEGIN SELECT @p; END"
    ))
    .await
    .unwrap();

    let stmt = tx
        .prepare_typed(
            &format!("INSERT INTO {table} EXEC {procedure} @p = @value"),
            &[Type::INT4],
        )
        .await
        .unwrap();
    tx.execute(&stmt, &[&7_i32]).await.unwrap();
    let row = tx
        .query_one(&format!("SELECT n FROM {table}"), &[])
        .await
        .unwrap();
    assert_eq!(row.get::<_, i32>(0), 7);
    tx.rollback().await.unwrap();
}

#[cfg(any(feature = "with-rust_decimal-1", feature = "with-bigdecimal-0_4"))]
async fn check_sqlserver_money_round_trip<T>(client: &Client)
where
    T: tokio_kingbase::types::FromSqlOwned
        + tokio_kingbase::types::ToSql
        + Sync
        + PartialEq
        + std::str::FromStr,
    T::Err: std::fmt::Debug,
{
    let money = "12.3456".parse::<T>().unwrap();
    let small = "-1.2345".parse::<T>().unwrap();
    let row = client
        .query_typed_one(
            "SELECT CAST(@money AS MONEY), CAST(@small AS SMALLMONEY)",
            &[
                (&money, Type::SQLSERVER_SYS_MONEY),
                (&small, Type::SQLSERVER_SMALLMONEY),
            ],
        )
        .await
        .unwrap();
    assert_eq!(*row.columns()[0].type_(), Type::SQLSERVER_SYS_MONEY);
    assert_eq!(*row.columns()[1].type_(), Type::SQLSERVER_SMALLMONEY);
    assert_eq!(row.get::<_, T>(0), money);
    assert_eq!(row.get::<_, T>(1), small);
}

#[tokio::test]
#[ignore = "requires KINGBASE_SQLSERVER_URL"]
async fn sqlserver_live_money_and_rowversion_round_trip() {
    use tokio_kingbase::types::ToSql;

    let client = connect("KINGBASE_SQLSERVER_URL", CompatibleMode::SqlServer).await;
    #[cfg(feature = "with-rust_decimal-1")]
    check_sqlserver_money_round_trip::<rust_decimal_1::Decimal>(&client).await;
    #[cfg(feature = "with-bigdecimal-0_4")]
    check_sqlserver_money_round_trip::<bigdecimal_04::BigDecimal>(&client).await;

    let borrowed: &[u8] = &[0, 1, 2, 3, 4, 5, 0xfe, 0xff];
    let owned = borrowed.to_vec();
    for value in [&borrowed as &(dyn ToSql + Sync), &owned] {
        let row = client
            .query_typed_one(
                "SELECT CAST(@version AS ROWVERSION)",
                &[(value, Type::SQLSERVER_ROWVERSION)],
            )
            .await
            .unwrap();
        assert_eq!(*row.columns()[0].type_(), Type::SQLSERVER_ROWVERSION);
        assert_eq!(row.get::<_, &[u8]>(0), borrowed);
        assert_eq!(row.get::<_, Vec<u8>>(0), owned);
    }
}

#[tokio::test]
#[ignore = "requires KINGBASE_SQLSERVER_URL"]
async fn sqlserver_live_late_declaration_reports_bind_name_conflict() {
    let client = connect("KINGBASE_SQLSERVER_URL", CompatibleMode::SqlServer).await;
    let prepared_error = client
        .prepare_typed(SQLSERVER_LATE_DECLARE, &[Type::INT4])
        .await
        .unwrap_err();
    let typed_error = client
        .query_typed(SQLSERVER_LATE_DECLARE, &[(&7_i32, Type::INT4)])
        .await
        .unwrap_err();
    for error in [prepared_error, typed_error] {
        assert!(error.as_db_error().is_none());
        assert!(
            error
                .to_string()
                .contains("ambiguous SQL Server variable @id: used as a bind parameter before a local declaration on line 2"),
            "{error}",
        );
    }

    let row = client
        .query_typed_one("SELECT CAST(@id AS INT)", &[(&7_i32, Type::INT4)])
        .await
        .unwrap();
    assert_eq!(row.get::<_, i32>(0), 7);
}

#[tokio::test]
#[ignore = "requires KINGBASE_PG_URL (PostgreSQL or KingbaseES PG mode)"]
async fn pg_live_explicit_slots_are_unchanged() {
    let client = connect("KINGBASE_PG_URL", CompatibleMode::Pg).await;
    let row = client
        .query_one(
            "SELECT CAST($2 AS INT), CAST($1 AS INT)",
            &[&7_i32, &11_i32],
        )
        .await
        .unwrap();
    assert_eq!((row.get::<_, i32>(0), row.get::<_, i32>(1)), (11, 7));
}

async fn verify_unpaired_comment_settings(variable: &str, mode: CompatibleMode, parameter: &str) {
    let mut config = std::env::var(variable)
        .unwrap_or_else(|_| panic!("set {variable} to run KingbaseES integration tests"))
        .parse::<tokio_kingbase::Config>()
        .unwrap();
    config.options("-c enable_unpaired_comment=on");
    let (mut client, connection) = config.connect(NoTls).await.unwrap();
    tokio::spawn(async move {
        connection.await.unwrap();
    });
    assert_eq!(client.compatible_mode(), mode);
    assert_eq!(
        client
            .kingbase_server_setting("enable_unpaired_comment")
            .as_deref(),
        Some("on")
    );
    let other = connect(variable, mode).await;
    other
        .batch_execute("SET enable_unpaired_comment = off")
        .await
        .unwrap();
    let suffix = if mode == CompatibleMode::Oracle {
        " FROM dual"
    } else {
        ""
    };
    let on_sql = format!(
        "SELECT CAST({parameter} AS INT) AS a, /* outer /* hidden */ CAST({parameter} AS INT) AS b{suffix}"
    );
    let off_sql = format!(
        "SELECT CAST({parameter} AS INT) AS a, /* outer /* hidden */ {parameter} */ CAST({parameter} AS INT) AS b{suffix}"
    );

    // The initial setting must apply to ordinary and explicitly typed paths.
    let statement = client.prepare(&on_sql).await.unwrap();
    assert_eq!(statement.params(), &[Type::INT4, Type::INT4]);
    let row = client
        .query_one(&statement, &[&7_i32, &11_i32])
        .await
        .unwrap();
    assert_eq!((row.get::<_, i32>(0), row.get::<_, i32>(1)), (7, 11));
    let rows = client
        .query_typed(&on_sql, &[(&7_i32, Type::INT4), (&11_i32, Type::INT4)])
        .await
        .unwrap();
    assert_eq!(
        (rows[0].get::<_, i32>(0), rows[0].get::<_, i32>(1)),
        (7, 11)
    );
    assert_eq!(
        client
            .execute_typed(&on_sql, &[(&7_i32, Type::INT4), (&11_i32, Type::INT4)])
            .await
            .unwrap(),
        1
    );
    let overlapping_sql = format!("SELECT /*/*/ {parameter} */ CAST({parameter} AS INT){suffix}");
    let row = client.query_one(&overlapping_sql, &[&7_i32]).await.unwrap();
    assert_eq!(row.get::<_, i32>(0), 7);

    // The second connection uses nested comments while the first uses flat ones.
    let row = other.query_one(&off_sql, &[&7_i32, &11_i32]).await.unwrap();
    assert_eq!((row.get::<_, i32>(0), row.get::<_, i32>(1)), (7, 11));
    client
        .batch_execute("SET enable_unpaired_comment = off")
        .await
        .unwrap();
    let row = client
        .query_one(&off_sql, &[&7_i32, &11_i32])
        .await
        .unwrap();
    assert_eq!((row.get::<_, i32>(0), row.get::<_, i32>(1)), (7, 11));
    // Existing statements retain their parsed SQL when the setting changes.
    let row = client
        .query_one(&statement, &[&13_i32, &17_i32])
        .await
        .unwrap();
    assert_eq!((row.get::<_, i32>(0), row.get::<_, i32>(1)), (13, 17));

    let transaction = client.transaction().await.unwrap();
    transaction
        .batch_execute("SET LOCAL enable_unpaired_comment = on")
        .await
        .unwrap();
    let row = transaction
        .query_one(&on_sql, &[&7_i32, &11_i32])
        .await
        .unwrap();
    assert_eq!((row.get::<_, i32>(0), row.get::<_, i32>(1)), (7, 11));
    transaction.rollback().await.unwrap();
    let row = client
        .query_one(&off_sql, &[&7_i32, &11_i32])
        .await
        .unwrap();
    assert_eq!((row.get::<_, i32>(0), row.get::<_, i32>(1)), (7, 11));
    client
        .batch_execute("SET enable_unpaired_comment = on")
        .await
        .unwrap();
    let row = client.query_one(&on_sql, &[&7_i32, &11_i32]).await.unwrap();
    assert_eq!((row.get::<_, i32>(0), row.get::<_, i32>(1)), (7, 11));
    client.check_connection().await.unwrap();
}

#[tokio::test]
#[ignore = "requires KINGBASE_MYSQL_URL with permission to set enable_unpaired_comment"]
async fn mysql_live_unpaired_comment_settings() {
    verify_unpaired_comment_settings("KINGBASE_MYSQL_URL", CompatibleMode::Mysql, "?").await;
}

#[tokio::test]
#[ignore = "requires KINGBASE_ORACLE_URL with permission to set enable_unpaired_comment"]
async fn oracle_live_unpaired_comment_settings() {
    verify_unpaired_comment_settings("KINGBASE_ORACLE_URL", CompatibleMode::Oracle, ":value").await;
}

#[tokio::test]
#[ignore = "requires KINGBASE_MYSQL_URL"]
async fn mysql_live_i64_narrow_integer_bool_and_bit_parameters() {
    use tokio_kingbase::types::kingbase::MySqlBit;

    let client = connect("KINGBASE_MYSQL_URL", CompatibleMode::Mysql).await;
    let row = client
        .query_typed_one(
            "SELECT CAST(? AS INT), CAST(? AS INT), ?, CAST(? AS BIT(3))",
            &[
                (&-128_i64, Type::MYSQL_TINYINT),
                (&8_388_607_i64, Type::MYSQL_MEDIUMINT),
                (&1_i64, Type::BOOL),
                (&5_i64, Type::MYSQL_SYS_BIT),
            ],
        )
        .await
        .unwrap();
    assert_eq!(row.get::<_, i32>(0), -128);
    assert_eq!(row.get::<_, i32>(1), 8_388_607);
    assert!(row.get::<_, bool>(2));
    assert_eq!(row.get::<_, MySqlBit>(3), MySqlBit::from_u64(3, 5).unwrap());

    for (value, ty) in [
        (128_i64, Type::MYSQL_TINYINT),
        (-8_388_609, Type::MYSQL_MEDIUMINT),
        (2, Type::BOOL),
        (-1, Type::MYSQL_SYS_BIT),
    ] {
        let err = client
            .query_typed_one("SELECT ?", &[(&value, ty)])
            .await
            .unwrap_err();
        assert!(err.as_db_error().is_none(), "{err:?}");
    }
    assert_eq!(
        client
            .query_one("SELECT 1", &[])
            .await
            .unwrap()
            .get::<_, i32>(0),
        1
    );
}

#[cfg(feature = "with-chrono-0_4")]
#[tokio::test]
#[ignore = "requires KINGBASE_MYSQL_URL"]
async fn mysql_live_time_leap_seconds_match_server_normalization() {
    use chrono_04::NaiveTime;
    use tokio_kingbase::types::kingbase::MySqlTime;

    let client = connect("KINGBASE_MYSQL_URL", CompatibleMode::Mysql).await;
    for (literal, time) in [
        (
            "12:34:60.500000",
            NaiveTime::from_hms_milli_opt(12, 34, 59, 1500).unwrap(),
        ),
        (
            "23:59:60.500000",
            NaiveTime::from_hms_milli_opt(23, 59, 59, 1500).unwrap(),
        ),
    ] {
        let row = client
            .query_typed_one(
                "SELECT CAST(? AS TIME(6)), CAST(? AS TIME(6))",
                &[(&time, Type::MYSQL_SYS_TIME), (&literal, Type::TEXT)],
            )
            .await
            .unwrap();
        assert_eq!(row.get::<_, MySqlTime>(0), row.get::<_, MySqlTime>(1));
        assert_eq!(
            row.get::<_, MySqlTime>(0),
            MySqlTime::try_from(time).unwrap()
        );
    }
}

#[cfg(feature = "with-chrono-0_4")]
#[tokio::test]
#[ignore = "requires KINGBASE_ORACLE_URL"]
async fn oracle_live_binary_date_time_and_jsonb_columns_round_trip() {
    use chrono_04::{DateTime, FixedOffset, NaiveDateTime, NaiveTime};

    let client = connect("KINGBASE_ORACLE_URL", CompatibleMode::Oracle).await;
    client
        .batch_execute(
            r#"CREATE TEMP TABLE rk_oracle_wire (
                id INTEGER, r RAW(16), v "sys"."varbinary", d DATE, t TIME(6), j JSONB
            )"#,
        )
        .await
        .unwrap();
    let insert = client
        .prepare("INSERT INTO rk_oracle_wire (id,r,v,d,t,j) VALUES (:i,:r,:v,:d,:t,:j)")
        .await
        .unwrap();
    assert_eq!(insert.params()[1].schema(), "sys");
    assert_eq!(insert.params()[1].name(), "raw");
    assert_eq!(insert.params()[2], Type::ORACLE_VARBINARY);
    assert_eq!(insert.params()[3], Type::ORACLE_SYS_DATE);
    assert_eq!(insert.params()[4], Type::TIME);
    assert_eq!(insert.params()[5], Type::JSONB);

    let bytes: &[u8] = &[0, 0x80, 0xff, 0, 0x0a];
    let owned = bytes.to_vec();
    let datetime = "2026-01-02T03:04:05.123456+08:00"
        .parse::<DateTime<FixedOffset>>()
        .unwrap();
    let utc = datetime.naive_utc();
    let json = r#"{"k":"中"}"#;
    client
        .execute(&insert, &[&1_i32, &bytes, &owned, &datetime, &utc, &json])
        .await
        .unwrap();
    client
        .execute(
            &insert,
            &[&2_i32, &owned, &bytes, &utc, &datetime, &json.to_owned()],
        )
        .await
        .unwrap();
    let rows = client
        .query(
            "SELECT r, v, d, t, j->>'k' AS json_value FROM rk_oracle_wire ORDER BY id",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(rows.len(), 2);
    let oracle_date = utc.date().and_hms_opt(19, 4, 5).unwrap();
    for row in rows {
        for idx in [0, 1] {
            assert_eq!(row.get::<_, &[u8]>(idx), bytes);
            assert_eq!(row.get::<_, Vec<u8>>(idx), owned);
        }
        assert_eq!(row.get::<_, NaiveDateTime>(2), oracle_date);
        assert_eq!(row.get::<_, NaiveTime>(3), utc.time());
        assert_eq!(row.get::<_, &str>(4), "中");
    }
}
