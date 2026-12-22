use rusqlite::{Connection, params};
use rustman_core::domain::collection::{Collection, CollectionSettings, CollectionSource};
use rustman_core::domain::environment::EnvVariable;

use crate::error::{DbError, atomically};
use crate::groups;
use crate::rows::decode;

pub(crate) fn all(conn: &Connection) -> Result<Vec<Collection>, DbError> {
    let mut stmt = conn.prepare(
        "SELECT id, name, created_at, source, variables, settings, tags, description FROM collections \
         ORDER BY sort_order ASC, created_at ASC",
    )?;
    let rows = stmt.query_map([], |r| {
        let id: String = r.get(0)?;
        let source: Option<String> = r.get(3)?;
        let variables: Option<String> = r.get(4)?;
        let settings: Option<String> = r.get(5)?;
        let tags: Option<String> = r.get(6)?;
        let description: Option<String> = r.get(7)?;
        Ok(Collection {
            source: source.and_then(|json| decode(&json, "source of collection", &id)),
            variables: variables
                .and_then(|json| decode::<Vec<EnvVariable>>(&json, "variables of collection", &id))
                .unwrap_or_default(),
            settings: settings
                .and_then(|json| decode::<CollectionSettings>(&json, "settings of collection", &id))
                .map(Box::new),
            tags: tags
                .and_then(|json| decode::<Vec<String>>(&json, "tags of collection", &id))
                .unwrap_or_default(),
            id,
            name: r.get(1)?,
            description: description.unwrap_or_default(),
            created_at: r.get(2)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub(crate) fn insert(conn: &Connection, c: &Collection) -> Result<(), DbError> {
    conn.execute(
        "INSERT INTO collections (id, name, created_at, source, variables, settings, tags, description, sort_order) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, \
             (SELECT COALESCE(MAX(sort_order), -1) + 1 FROM collections))",
        params![
            c.id,
            c.name,
            c.created_at,
            source_json(c.source.as_ref())?,
            variables_json(&c.variables)?,
            settings_json(c.settings.as_deref())?,
            tags_json(&c.tags)?,
            (!c.description.is_empty()).then_some(c.description.as_str())
        ],
    )?;
    Ok(())
}

/// Inserts `c` at the end, or updates the collection with its id in place
/// (name, source, variables, settings, tags, description).
pub(crate) fn upsert(conn: &Connection, c: &Collection) -> Result<(), DbError> {
    conn.execute(
        "INSERT INTO collections (id, name, created_at, source, variables, settings, tags, description, sort_order) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, \
             (SELECT COALESCE(MAX(sort_order), -1) + 1 FROM collections)) \
         ON CONFLICT(id) DO UPDATE SET name = excluded.name, source = excluded.source, \
             variables = excluded.variables, settings = excluded.settings, \
             tags = excluded.tags, description = excluded.description",
        params![
            c.id,
            c.name,
            c.created_at,
            source_json(c.source.as_ref())?,
            variables_json(&c.variables)?,
            settings_json(c.settings.as_deref())?,
            tags_json(&c.tags)?,
            (!c.description.is_empty()).then_some(c.description.as_str())
        ],
    )?;
    Ok(())
}

/// Sets each collection's `sort_order` to its index in `ids`.
pub(crate) fn reorder(conn: &Connection, ids: &[String]) -> Result<(), DbError> {
    atomically(conn, || {
        let mut stmt =
            conn.prepare_cached("UPDATE collections SET sort_order = ?1 WHERE id = ?2")?;
        for (index, id) in ids.iter().enumerate() {
            let order = i64::try_from(index).unwrap_or(i64::MAX);
            stmt.execute(params![order, id])?;
        }
        Ok(())
    })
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

fn tags_json(tags: &[String]) -> Result<Option<String>, DbError> {
    if tags.is_empty() {
        return Ok(None);
    }
    Ok(Some(serde_json::to_string(tags)?))
}

pub(crate) fn set_tags(conn: &Connection, id: &str, tags: &[String]) -> Result<(), DbError> {
    conn.execute(
        "UPDATE collections SET tags=?1 WHERE id=?2",
        params![tags_json(tags)?, id],
    )?;
    Ok(())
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
