use crate::client::{CompatibleMode, InnerClient};
use crate::sql_compat::{self, SqlParseSettings};
use crate::types::{Oid, Type};
use crate::{Error, prepare, query};
use futures_util::TryStreamExt;
use std::borrow::Cow;
use std::io;
use std::sync::Arc;

const ARGUMENTS: &str = "
SELECT p.proallargtypes, p.proargmodes
FROM pg_catalog.pg_proc p
WHERE p.oid = pg_catalog.to_regproc($1)
  AND p.prokind = 'p'
  AND p.provariadic = 0
  AND p.proargmodes IS NOT NULL";

// Kingbase's ALL_ARGUMENTS view obtains public package members from this
// function rather than pg_proc. The package's owner is not its schema name.
const PACKAGE_ARGUMENTS: &str = "
SELECT f.proargtypes::oid[], f.proargmodes
FROM (SELECT pg_catalog.parse_ident($1) AS parts) AS call_name
JOIN pg_catalog.pg_namespace n ON n.nspname = call_name.parts[1]::name
JOIN pg_catalog.sys_package p ON p.pkgnamespace = n.oid AND p.pkgname = call_name.parts[2]::name
CROSS JOIN LATERAL pg_catalog.sys_get_package_function_detail(n.nspname, p.pkgname) f
WHERE f.pkgoid = p.oid
  AND f.proname = call_name.parts[3]::name
  AND f.prokind = 'p'
  AND pg_catalog.has_package_privilege(p.oid, 'execute')";

// Kingbase attaches parameter direction to the type OID sent in Parse.
const OUT: Oid = 1 << 30;
const INOUT: Oid = (1 << 29) | OUT;

/// The direction of an explicitly typed KingbaseES procedure parameter.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CallParameterDirection {
    /// Input only, including when bypassing automatic direction probing.
    In,
    /// Output only. Bind a typed null for this slot.
    Out,
    /// Both input and output.
    InOut,
}

pub(crate) fn encode_explicit_directions(
    mode: CompatibleMode,
    directions: &[CallParameterDirection],
    oids: &mut [Oid],
) -> Result<(), Error> {
    if directions.len() != oids.len() {
        return Err(Error::encode(io::Error::new(
            io::ErrorKind::InvalidInput,
            "explicit CALL directions require one direction per typed parameter slot",
        )));
    }
    for (index, (oid, direction)) in oids.iter_mut().zip(directions).enumerate() {
        let bits = match direction {
            CallParameterDirection::In => continue,
            CallParameterDirection::Out => OUT,
            CallParameterDirection::InOut => INOUT,
        };
        if mode == CompatibleMode::Pg || *oid == 0 || *oid == Type::UNKNOWN.oid() {
            return Err(Error::encode(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "CALL output slot ${} requires a concrete type in a KingbaseES compatibility mode",
                    index + 1
                ),
            )));
        }
        *oid |= bits;
    }
    Ok(())
}

pub(crate) async fn parameter_oids(
    client: &Arc<InnerClient>,
    name: &str,
    slots: Vec<usize>,
    package: bool,
    oids: &mut Vec<Oid>,
) -> Result<(), Error> {
    let catalog_sql = if package {
        PACKAGE_ARGUMENTS
    } else {
        ARGUMENTS
    };
    let statement = prepare::prepare_raw(client, catalog_sql, &[Type::TEXT.oid()])
        .await
        .map_err(Error::call_direction_probe)?;
    let name = catalog_routine_name(name);
    let name = name.as_ref();
    let params: [&(dyn crate::types::ToSql + Sync); 1] = [&name];
    let mut rows = std::pin::pin!(
        query::catalog_query(client, statement, params)
            .await
            .map_err(Error::call_direction_probe)?
    );
    let mut signature = None;
    while let Some(row) = rows.try_next().await.map_err(Error::call_direction_probe)? {
        let types: Vec<Oid> = row.try_get(0).map_err(Error::call_direction_probe)?;
        let modes: Option<Vec<i8>> = row.try_get(1).map_err(Error::call_direction_probe)?;
        let modes = modes.unwrap_or_else(|| vec![b'i' as i8; types.len()]);
        if package {
            if types.len() < slots.len() {
                continue;
            }
            if modes.len() != types.len()
                || modes
                    .iter()
                    .any(|&mode| !matches!(mode as u8, b'i' | b'o' | b'b'))
            {
                return Err(package_direction_error(
                    name,
                    "the catalog returned unsupported argument modes",
                ));
            }
            if !slots
                .iter()
                .zip(&types)
                .zip(&modes)
                .all(|((&slot, &ty), &mode)| {
                    mode as u8 == b'o' || matches_supplied_oid(oids, slot, ty)
                })
            {
                continue;
            }
            // R2 does not expose package defaults in this signature result.
            // A longer signature can still accept the same positional call.
            if types.len() > slots.len() {
                return Err(package_direction_error(
                    name,
                    "a longer catalog signature matches the supplied arguments and may accept omitted arguments; supply the remaining arguments to disambiguate",
                ));
            }
        }
        if signature.is_some() {
            return Err(package_direction_error(
                name,
                "more than one catalog signature matches",
            ));
        }
        signature = Some((types, modes));
        if !package {
            break;
        }
    }
    match signature {
        Some((types, modes)) => {
            if package
                && !slots
                    .iter()
                    .zip(&types)
                    .all(|(&slot, &ty)| matches_supplied_oid(oids, slot, ty))
            {
                return Err(package_direction_error(
                    name,
                    "an explicit output type differs from the matching signature",
                ));
            }
            apply_parameter_directions(&slots, &types, &modes, oids).map_err(Error::encode)
        }
        None if package => Err(package_direction_error(
            name,
            "no catalog signature matches the supplied slots and types",
        )),
        None => Ok(()),
    }
}

fn matches_supplied_oid(supplied: &[Oid], slot: usize, ty: Oid) -> bool {
    let oid = supplied.get(slot).copied().unwrap_or(0);
    oid == 0 || oid == Type::UNKNOWN.oid() || oid == ty
}

fn package_direction_error(name: &str, reason: &str) -> Error {
    Error::encode(io::Error::new(io::ErrorKind::InvalidInput, format!(
        "Oracle package procedure {name}: {reason}; use prepare_typed_with_directions or query_typed_with_directions to supply the directions explicitly"
    ))).call_direction_probe()
}

fn apply_parameter_directions(
    slots: &[usize],
    types: &[Oid],
    modes: &[i8],
    oids: &mut Vec<Oid>,
) -> io::Result<()> {
    if slots.len() != types.len() || modes.len() != types.len() {
        return Ok(());
    }
    let Some(&last_slot) = slots.iter().max() else {
        return Ok(());
    };
    // Parse encodes the number of parameter OIDs in a 16-bit field.
    if last_slot >= usize::from(u16::MAX) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "CALL parameter slot exceeds the Parse parameter count limit",
        ));
    }

    let mut bindings = vec![None; last_slot + 1];
    for (argument, ((&slot, &oid), &mode)) in slots.iter().zip(types).zip(modes).enumerate() {
        let direction = match mode as u8 {
            b'i' => 0,
            b'o' => OUT,
            b'b' => INOUT,
            _ => return Ok(()),
        };
        let binding = &mut bindings[slot];
        if let Some((previous_oid, previous_direction, previous_argument)) = *binding {
            if (previous_oid, previous_direction) != (oid, direction) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "CALL parameter slot ${} has conflicting types or directions for arguments {} and {}",
                        slot + 1,
                        previous_argument + 1,
                        argument + 1,
                    ),
                ));
            }
        } else {
            *binding = Some((oid, direction, argument));
        }
    }

    for (slot, binding) in bindings.into_iter().enumerate() {
        if let Some((oid, direction, _)) = binding.filter(|&(_, direction, _)| direction != 0) {
            if slot >= oids.len() {
                oids.resize(slot + 1, 0);
            }
            if oids[slot] == 0 || oids[slot] == Type::UNKNOWN.oid() {
                oids[slot] = oid;
            }
            oids[slot] |= direction;
        }
    }
    Ok(())
}

// Only a standalone CALL with one placeholder per argument is eligible.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct PositionalCall<'a> {
    pub(crate) name: &'a str,
    pub(crate) slots: Vec<usize>,
    pub(crate) package: bool,
}

pub(crate) fn positional_call<'a>(
    client: &InnerClient,
    sql: &'a str,
) -> Option<PositionalCall<'a>> {
    let mode = client.compatible_mode();
    if mode == CompatibleMode::Pg {
        return None;
    }
    parse_positional_call(sql, mode, client.sql_parse_settings())
}

fn parse_positional_call(
    sql: &str,
    mode: CompatibleMode,
    settings: SqlParseSettings,
) -> Option<PositionalCall<'_>> {
    let bytes = sql.as_bytes();
    let skip = |start| skip_layout(bytes, start, mode, settings);
    let start = skip(0);
    let end = sql_compat::identifier_end(sql, start, mode);
    if !sql[start..end].eq_ignore_ascii_case("CALL") {
        return None;
    }

    let start = skip(end);
    let mut end = routine_name_end(sql, start, mode, settings)?;
    let mut parts = 1;
    let max_parts = if mode == CompatibleMode::Oracle { 3 } else { 2 };
    while bytes.get(skip(end)) == Some(&b'.') {
        if parts == max_parts {
            return None;
        }
        let dot = skip(end);
        let part = skip(dot + 1);
        if !sql[end..dot].trim().is_empty() || !sql[dot + 1..part].trim().is_empty() {
            return None;
        }
        end = routine_name_end(sql, part, mode, settings)?;
        parts += 1;
    }
    let name = &sql[start..end];
    let open = skip(end);
    if bytes.get(open) != Some(&b'(') {
        return None;
    }

    let mut position = skip(open + 1);
    let mut slots = Vec::new();
    loop {
        if bytes.get(position) != Some(&b'$') {
            return None;
        }
        let start = position + 1;
        position = start;
        while bytes.get(position).is_some_and(u8::is_ascii_digit) {
            position += 1;
        }
        slots.push(sql[start..position].parse::<usize>().ok()?.checked_sub(1)?);
        position = skip(position);
        match bytes.get(position)? {
            b',' => position = skip(position + 1),
            b')' => break,
            _ => return None,
        }
    }
    position = skip(position + 1);
    if bytes.get(position) == Some(&b';') {
        position = skip(position + 1);
    }
    (position == bytes.len()).then_some(PositionalCall {
        name,
        slots,
        package: parts == 3,
    })
}

fn routine_name_end(
    sql: &str,
    start: usize,
    mode: CompatibleMode,
    settings: SqlParseSettings,
) -> Option<usize> {
    let &first = sql.as_bytes().get(start)?;
    if first == b'"' || (first == b'`' && settings.backquote_identifiers(mode)) {
        let end = sql_compat::skip_quoted_identifier(sql.as_bytes(), start, first);
        return (end < sql.len()).then_some(end);
    }
    let first = sql[start..].chars().next()?;
    (first == '_' || first.is_alphabetic()).then(|| sql_compat::identifier_end(sql, start, mode))
}

fn catalog_routine_name(name: &str) -> Cow<'_, str> {
    if !name.contains('`') {
        return Cow::Borrowed(name);
    }

    // to_regproc accepts SQL double-quoted identifiers in its text argument.
    let mut normalized = String::with_capacity(name.len());
    let mut position = 0;
    while let Some(offset) = name[position..].find(['"', '`']) {
        let start = position + offset;
        let quote = name.as_bytes()[start];
        let end = sql_compat::skip_quoted_identifier(name.as_bytes(), start, quote);
        normalized.push_str(&name[position..start]);
        if quote == b'`' {
            normalized.push('"');
            normalized.push_str(
                &name[start + 1..end - 1]
                    .replace("``", "`")
                    .replace('"', "\"\""),
            );
            normalized.push('"');
        } else {
            normalized.push_str(&name[start..end]);
        }
        position = end;
    }
    normalized.push_str(&name[position..]);
    Cow::Owned(normalized)
}

fn skip_layout(
    bytes: &[u8],
    mut i: usize,
    mode: CompatibleMode,
    settings: SqlParseSettings,
) -> usize {
    while let Some(&ch) = bytes.get(i) {
        i = match ch {
            ch if ch.is_ascii_whitespace() => i + 1,
            b'-' if bytes[i..].starts_with(b"--") => sql_compat::skip_line_comment(bytes, i),
            b'/' if bytes[i..].starts_with(b"/*") => {
                sql_compat::skip_block_comment(bytes, i, settings.unpaired_comments(mode))
            }
            b'#' if mode == CompatibleMode::Mysql
                && sql_compat::mysql_hash_operator_end(bytes, i).is_none() =>
            {
                sql_compat::skip_line_comment(bytes, i)
            }
            _ => break,
        };
    }
    i
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_output_directions_require_compatible_mode_and_concrete_types() {
        let mut known = [Type::INT4.oid()];
        let mut unknown = [Type::UNKNOWN.oid()];
        let out = [CallParameterDirection::Out];
        assert!(encode_explicit_directions(CompatibleMode::Pg, &out, &mut known).is_err());
        assert!(encode_explicit_directions(CompatibleMode::Oracle, &out, &mut unknown).is_err());
        assert!(encode_explicit_directions(CompatibleMode::Oracle, &[], &mut known).is_err());
        assert_eq!(known, [Type::INT4.oid()]);
        assert_eq!(unknown, [Type::UNKNOWN.oid()]);
    }

    #[test]
    fn mysql_call_keeps_parameter_direction_probe_after_hash_comment() {
        let mode = CompatibleMode::Mysql;
        let settings = SqlParseSettings::default();
        let sql =
            sql_compat::rewrite_query(mode, settings, "#=== header ===\nCALL my_proc(?, ?)", &[])
                .unwrap();

        assert_eq!(
            parse_positional_call(&sql, mode, settings),
            Some(PositionalCall {
                name: "my_proc",
                slots: vec![0, 1],
                package: false
            }),
        );
    }

    #[test]
    fn backquoted_call_names_follow_compatibility_mode_and_settings() {
        let mut settings = SqlParseSettings::default();
        let mysql = CompatibleMode::Mysql;
        let sql = sql_compat::rewrite_query(mysql, settings, "CALL `my_proc`(?, ?)", &[]).unwrap();
        assert_eq!(
            parse_positional_call(&sql, mysql, settings),
            Some(PositionalCall {
                name: "`my_proc`",
                slots: vec![0, 1],
                package: false
            }),
        );

        let oracle = CompatibleMode::Oracle;
        let qualified = r#"CALL "my`schema".`my``proc"`($1, $2)"#;
        assert_eq!(parse_positional_call(qualified, oracle, settings), None);
        settings.update("enable_backquote", "on");
        let PositionalCall {
            name,
            slots,
            package,
        } = parse_positional_call(qualified, oracle, settings).unwrap();
        assert_eq!(slots, [0, 1]);
        assert!(!package);
        assert_eq!(catalog_routine_name(name), "\"my`schema\".\"my`proc\"\"\"");
        assert_eq!(
            catalog_routine_name("`MySchema`.`my_proc`"),
            r#""MySchema"."my_proc""#
        );
    }

    #[test]
    fn oracle_package_qualifiers_are_recognized_outside_identifier_quotes() {
        let sql = r#"CALL "my.schema" . "my.package" . record($2, $1)"#;
        let settings = SqlParseSettings::default();
        let call = parse_positional_call(sql, CompatibleMode::Oracle, settings).unwrap();
        assert_eq!(call.name, r#""my.schema" . "my.package" . record"#);
        assert_eq!(call.slots, [1, 0]);
        assert!(call.package);
        assert!(parse_positional_call(sql, CompatibleMode::Mysql, settings).is_none());
    }

    #[test]
    fn sparse_out_slots_receive_catalog_types_and_directions() {
        let int = Type::INT4.oid();
        let text = Type::TEXT.oid();
        let PositionalCall { slots, .. } = parse_positional_call(
            "CALL my_proc($1, $3)",
            CompatibleMode::Mysql,
            SqlParseSettings::default(),
        )
        .unwrap();

        let mut oids = vec![int];
        apply_parameter_directions(&slots, &[int, text], &[b'i' as i8, b'o' as i8], &mut oids)
            .unwrap();
        assert_eq!(oids, [int, 0, text | OUT]);

        let mut oids = vec![int, 0, Type::UNKNOWN.oid()];
        apply_parameter_directions(&slots, &[int, text], &[b'i' as i8, b'b' as i8], &mut oids)
            .unwrap();
        assert_eq!(oids, [int, 0, text | INOUT]);
    }

    #[test]
    fn shared_call_slot_conflict_identifies_arguments_and_preserves_oids() {
        let int = Type::INT4.oid();
        let text = Type::TEXT.oid();
        let PositionalCall { slots, .. } = parse_positional_call(
            "CALL p($1, $2, $2)",
            CompatibleMode::Oracle,
            SqlParseSettings::default(),
        )
        .unwrap();
        for (types, modes) in [
            ([int, int, int], [b'o', b'i', b'o']),
            ([int, int, text], [b'o', b'i', b'i']),
        ] {
            let mut oids = vec![0, int];
            let error = apply_parameter_directions(
                &slots,
                &types,
                &modes.map(|mode| mode as i8),
                &mut oids,
            )
            .unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
            assert!(error.to_string().contains("slot $2"));
            assert!(error.to_string().contains("arguments 2 and 3"));
            assert_eq!(oids, [0, int]);
        }

        let mut oids = vec![0, int, Type::UNKNOWN.oid()];
        apply_parameter_directions(
            &[0, 1, 2],
            &[int, int, text],
            &[b'o' as i8, b'i' as i8, b'o' as i8],
            &mut oids,
        )
        .unwrap();
        assert_eq!(oids, [int | OUT, int, text | OUT]);

        let mut oids = vec![0, int];
        apply_parameter_directions(
            &slots,
            &[int; 3],
            &[b'o' as i8, b'i' as i8, b'i' as i8],
            &mut oids,
        )
        .unwrap();
        assert_eq!(oids, [int | OUT, int]);
    }

    #[test]
    fn call_rejects_slots_beyond_the_parse_parameter_count_limit() {
        let slot = usize::from(u16::MAX);
        let mut oids = Vec::new();
        let error =
            apply_parameter_directions(&[slot], &[Type::INT4.oid()], &[b'o' as i8], &mut oids)
                .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(oids.is_empty());
    }
}
