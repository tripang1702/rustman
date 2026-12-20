use rusqlite::{Connection, params};
use rustman_core::domain::collection::{Collection, CollectionSettings, CollectionSource};
use rustman_core::domain::environment::EnvVariable;

use crate::error::{DbError, atomically};
use crate::groups;
use crate::rows::decode;

pub(crate) fn all(conn: &Connection) -> Result<Vec<Collection>, DbError> {
    let mut stmt = conn.prepare(
        "SELECT id, name, created_at, source, variables, settings FROM collections ORDER BY created_at ASC",
    )?;
    let rows = stmt.query_map([], |r| {
        let id: String = r.get(0)?;
        let source: Option<String> = r.get(3)?;
        let variables: Option<String> = r.get(4)?;
        let settings: Option<String> = r.get(5)?;
        Ok(Collection {
            source: source.and_then(|json| decode(&json, "source of collection", &id)),
            variables: variables
                .and_then(|json| decode::<Vec<EnvVariable>>(&json, "variables of collection", &id))
                .unwrap_or_default(),
            settings: settings
                .and_then(|json| decode::<CollectionSettings>(&json, "settings of collection", &id))
                .map(Box::new),
            id,
            name: r.get(1)?,
            created_at: r.get(2)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub(crate) fn insert(conn: &Connection, c: &Collection) -> Result<(), DbError> {
    conn.execute(
        "INSERT INTO collections (id, name, created_at, source, variables, settings) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            c.id,
            c.name,
            c.created_at,
            source_json(c.source.as_ref())?,
            variables_json(&c.variables)?,
            settings_json(c.settings.as_deref())?
        ],
    )?;
    Ok(())
}

/// Inserts `c`, or renames the collection with its id and sets its source
/// and variables.
pub(crate) fn upsert(conn: &Connection, c: &Collection) -> Result<(), DbError> {
    conn.execute(
        "INSERT INTO collections (id, name, created_at, source, variables, settings) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
         ON CONFLICT(id) DO UPDATE SET name = excluded.name, source = excluded.source, \
             variables = excluded.variables, settings = excluded.settings",
        params![
            c.id,
            c.name,
            c.created_at,
            source_json(c.source.as_ref())?,
            variables_json(&c.variables)?,
            settings_json(c.settings.as_deref())?
        ],
    )?;
    Ok(())
}

fn source_json(source: Option<&CollectionSource>) -> Result<Option<String>, DbError> {
    Ok(source.map(serde_json::to_string).transpose()?)
}

fn variables_json(variables: &[EnvVariable]) -> Result<Option<String>, DbError> {
    if variables.is_empty() {
        return Ok(None);
    }
    Ok(Some(serde_json::to_string(variables)?))
}

fn settings_json(settings: Option<&CollectionSettings>) -> Result<Option<String>, DbError> {
    Ok(match settings {
        Some(s) if !s.is_empty() => Some(serde_json::to_string(s)?),
        _ => None,
    })
}

pub(crate) fn set_variables(
    conn: &Connection,
    id: &str,
    variables: &[EnvVariable],
) -> Result<(), DbError> {
    conn.execute(
        "UPDATE collections SET variables=?1 WHERE id=?2",
        params![variables_json(variables)?, id],
    )?;
    Ok(())
}

pub(crate) fn set_settings(
    conn: &Connection,
    id: &str,
    settings: Option<&CollectionSettings>,
) -> Result<(), DbError> {
    conn.execute(
        "UPDATE collections SET settings=?1 WHERE id=?2",
        params![settings_json(settings)?, id],
    )?;
    Ok(())
}

pub(crate) fn rename(conn: &Connection, id: &str, name: &str) -> Result<(), DbError> {
    conn.execute(
        "UPDATE collections SET name=?1 WHERE id=?2",
        params![name, id],
    )?;
    Ok(())
}

/// Deletes the collection with every request and group inside it.
pub(crate) fn delete(conn: &Connection, id: &str) -> Result<(), DbError> {
    atomically(conn, || {
        conn.execute("DELETE FROM requests WHERE collection_id=?1", params![id])?;
        let groups = groups::all(conn)?;
        let mut delete_group = conn.prepare_cached("DELETE FROM groups WHERE id=?1")?;
        for group in groups::descendants(&groups, id, true) {
            delete_group.execute(params![group])?;
        }
        conn.execute("DELETE FROM collections WHERE id=?1", params![id])?;
        Ok(())
    })
}
