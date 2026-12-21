use std::collections::BTreeMap;

use rusqlite::{Connection, params};

use crate::error::{DbError, atomically};

/// Every global variable, by key.
pub(crate) fn all(conn: &Connection) -> Result<BTreeMap<String, String>, DbError> {
    let mut stmt = conn.prepare("SELECT key, value FROM global_variables ORDER BY key ASC")?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Replaces the whole set: `map` as it stands becomes the table, so a key
/// removed from the map is removed from storage.
pub(crate) fn replace(conn: &Connection, map: &BTreeMap<String, String>) -> Result<(), DbError> {
    atomically(conn, || {
        conn.execute("DELETE FROM global_variables", [])?;
        let mut insert =
            conn.prepare_cached("INSERT INTO global_variables (key, value) VALUES (?1, ?2)")?;
        for (key, value) in map {
            insert.execute(params![key, value])?;
        }
        Ok(())
    })
}
