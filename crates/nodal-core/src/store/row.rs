//! Row decoding, parameter encoding, and statement-cached SQLite execution helpers.

use std::path::{Path, PathBuf};

use rusqlite::types::FromSql;
use rusqlite::{Connection, Row};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::model::Timestamp;
use crate::{Error, Result};

pub(crate) fn store_error(conn: &Connection) -> impl FnOnce(rusqlite::Error) -> Error {
    let path = conn.path().map_or_else(PathBuf::new, PathBuf::from);
    move |source| classify(path, source)
}

fn classify(path: PathBuf, source: rusqlite::Error) -> Error {
    if let rusqlite::Error::SqliteFailure(failure, _) = &source
        && failure.code == rusqlite::ErrorCode::ConstraintViolation
    {
        return Error::StoreConflict { path, source: Box::new(source) };
    }
    Error::Store { path, source: Box::new(source) }
}

fn bad(
    table: &'static str,
    column: &'static str,
    source: impl std::error::Error + Send + Sync + 'static,
) -> Error {
    Error::StoreRow { table, column, source: Box::new(source) }
}

pub(crate) fn plain<T: FromSql>(
    row: &Row<'_>,
    table: &'static str,
    column: &'static str,
) -> Result<T> {
    row.get(column).map_err(|source| bad(table, column, source))
}

pub(crate) fn scalar<T>(row: &Row<'_>, table: &'static str, column: &'static str) -> Result<T>
where
    T: std::str::FromStr<Err = Error>,
{
    let text: String = plain(row, table, column)?;
    text.parse().map_err(|source: Error| bad(table, column, source))
}

pub(crate) fn scalar_opt<T>(
    row: &Row<'_>,
    table: &'static str,
    column: &'static str,
) -> Result<Option<T>>
where
    T: std::str::FromStr<Err = Error>,
{
    let text: Option<String> = plain(row, table, column)?;
    text.map(|text| text.parse().map_err(|source: Error| bad(table, column, source))).transpose()
}

pub(crate) fn stamp(row: &Row<'_>, table: &'static str, column: &'static str) -> Result<Timestamp> {
    let seconds: i64 = plain(row, table, column)?;
    Timestamp::from_unix_seconds(seconds).map_err(|source| bad(table, column, source))
}

pub(crate) fn stamp_opt(
    row: &Row<'_>,
    table: &'static str,
    column: &'static str,
) -> Result<Option<Timestamp>> {
    let seconds: Option<i64> = plain(row, table, column)?;
    seconds
        .map(|seconds| Timestamp::from_unix_seconds(seconds).map_err(|e| bad(table, column, e)))
        .transpose()
}

pub(crate) fn number<T>(row: &Row<'_>, table: &'static str, column: &'static str) -> Result<T>
where
    T: TryFrom<i64>,
    <T as TryFrom<i64>>::Error: std::error::Error + Send + Sync + 'static,
{
    let value: i64 = plain(row, table, column)?;
    T::try_from(value).map_err(|source| bad(table, column, source))
}

pub(crate) fn number_opt<T>(
    row: &Row<'_>,
    table: &'static str,
    column: &'static str,
) -> Result<Option<T>>
where
    T: TryFrom<i64>,
    <T as TryFrom<i64>>::Error: std::error::Error + Send + Sync + 'static,
{
    let value: Option<i64> = plain(row, table, column)?;
    value.map(|value| T::try_from(value).map_err(|e| bad(table, column, e))).transpose()
}

pub(crate) fn json<T: DeserializeOwned>(
    row: &Row<'_>,
    table: &'static str,
    column: &'static str,
) -> Result<T> {
    let text: String = plain(row, table, column)?;
    serde_json::from_str(&text).map_err(|source| bad(table, column, source))
}

pub(crate) fn json_opt<T: DeserializeOwned>(
    row: &Row<'_>,
    table: &'static str,
    column: &'static str,
) -> Result<Option<T>> {
    let text: Option<String> = plain(row, table, column)?;
    text.map(|text| serde_json::from_str(&text).map_err(|source| bad(table, column, source)))
        .transpose()
}

pub(crate) fn name<T: DeserializeOwned>(
    row: &Row<'_>,
    table: &'static str,
    column: &'static str,
) -> Result<T> {
    let text: String = plain(row, table, column)?;
    serde_json::from_value(serde_json::Value::String(text))
        .map_err(|source| bad(table, column, source))
}

pub(crate) fn name_opt<T: DeserializeOwned>(
    row: &Row<'_>,
    table: &'static str,
    column: &'static str,
) -> Result<Option<T>> {
    let text: Option<String> = plain(row, table, column)?;
    text.map(|text| {
        serde_json::from_value(serde_json::Value::String(text))
            .map_err(|source| bad(table, column, source))
    })
    .transpose()
}

pub(crate) fn path(row: &Row<'_>, table: &'static str, column: &'static str) -> Result<PathBuf> {
    Ok(PathBuf::from(plain::<String>(row, table, column)?))
}

pub(crate) fn name_of<T: Serialize>(value: &T, kind: &'static str) -> Result<String> {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(text)) => Ok(text),
        _ => Err(Error::StoreEncode { kind }),
    }
}

pub(crate) fn json_of<T: Serialize>(value: &T, kind: &'static str) -> Result<String> {
    serde_json::to_string(value).map_err(|_| Error::StoreEncode { kind })
}

pub(crate) fn path_of(value: &Path) -> Result<&str> {
    value.to_str().ok_or_else(|| Error::InvalidValue {
        kind: "utf-8 path",
        value: value.to_string_lossy().into_owned(),
    })
}

pub(crate) fn one<T>(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
    decode: impl FnOnce(&Row<'_>) -> Result<T>,
) -> Result<Option<T>> {
    let mut statement = conn.prepare_cached(sql).map_err(store_error(conn))?;
    match statement.query_row(params, |row| Ok(decode(row))) {
        Ok(decoded) => decoded.map(Some),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(source) => Err(store_error(conn)(source)),
    }
}

pub(crate) fn many<T>(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
    decode: impl Fn(&Row<'_>) -> Result<T>,
) -> Result<Vec<T>> {
    let mut statement = conn.prepare_cached(sql).map_err(store_error(conn))?;
    let rows = statement.query_map(params, |row| Ok(decode(row))).map_err(store_error(conn))?;
    let mut collected = Vec::new();
    for row in rows {
        collected.push(row.map_err(store_error(conn))??);
    }
    Ok(collected)
}

pub(crate) fn write(conn: &Connection, sql: &str, params: impl rusqlite::Params) -> Result<usize> {
    let mut statement = conn.prepare_cached(sql).map_err(store_error(conn))?;
    statement.execute(params).map_err(store_error(conn))
}
