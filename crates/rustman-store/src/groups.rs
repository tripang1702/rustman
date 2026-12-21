use std::collections::HashSet;

use rusqlite::{Connection, params};
use rustman_core::domain::collection::CollectionAuth;
use rustman_core::domain::environment::EnvVariable;
use rustman_core::domain::group::Group;
use rustman_core::domain::model::Scripts;
use serde::{Deserialize, Serialize};

use crate::error::{DbError, atomically};
use crate::rows::decode;

/// What `groups.data` holds: a JSON object, so later fields can join the
/// folder's variables without another migration.
#[derive(Debug, Default, Serialize, Deserialize)]
struct GroupData {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    description: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    variables: Vec<EnvVariable>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    auth: Option<CollectionAuth>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Scripts::is_empty")]
    scripts: Scripts,
}

pub(crate) fn all(conn: &Connection) -> Result<Vec<Group>, DbError> {
    let mut stmt = conn.prepare(
        "SELECT id, parent_id, parent_is_collection, name, sort_order, data \
         FROM groups ORDER BY sort_order ASC, rowid ASC",
    )?;
    let rows = stmt.query_map([], |r| {
        let id: String = r.get(0)?;
        let data: Option<String> = r.get(5)?;
        let data = data
            .as_deref()
            .and_then(|json| decode::<GroupData>(json, "data of group", &id))
            .unwrap_or_default();
        Ok(Group {
            description: data.description,
            variables: data.variables,
            auth: data.auth,
            tags: data.tags,
            scripts: data.scripts,
            id,
            parent_id: r.get(1)?,
            parent_is_collection: r.get(2)?,
            name: r.get(3)?,
            sort_order: r.get(4)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub(crate) fn insert(conn: &Connection, g: &Group) -> Result<(), DbError> {
    conn.execute(
        "INSERT INTO groups (id, parent_id, parent_is_collection, name, sort_order, data) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            g.id,
            g.parent_id,
            g.parent_is_collection,
            g.name,
            g.sort_order,
            data_json(
                &g.description,
                &g.variables,
                g.auth.as_ref(),
                &g.tags,
                &g.scripts
            )?
        ],
    )?;
    Ok(())
}

fn data_json(
    description: &str,
    variables: &[EnvVariable],
    auth: Option<&CollectionAuth>,
    tags: &[String],
    scripts: &Scripts,
) -> Result<Option<String>, DbError> {
    if description.is_empty()
        && variables.is_empty()
        && auth.is_none()
        && tags.is_empty()
        && scripts.is_empty()
    {
        return Ok(None);
    }
    Ok(Some(serde_json::to_string(&GroupData {
        description: description.to_owned(),
        variables: variables.to_vec(),
        auth: auth.cloned(),
        tags: tags.to_vec(),
        scripts: scripts.clone(),
    })?))
}

fn read_data(conn: &Connection, id: &str) -> Result<GroupData, DbError> {
    let data: Option<String> = conn
        .query_row("SELECT data FROM groups WHERE id=?1", params![id], |r| {
            r.get(0)
        })
        .ok();
    Ok(data
        .and_then(|json| decode::<GroupData>(&json, "data of group", id))
        .unwrap_or_default())
}

fn write_data(conn: &Connection, id: &str, data: &GroupData) -> Result<(), DbError> {
    conn.execute(
        "UPDATE groups SET data=?1 WHERE id=?2",
        params![
            data_json(
                &data.description,
                &data.variables,
                data.auth.as_ref(),
                &data.tags,
                &data.scripts
            )?,
            id
        ],
    )?;
    Ok(())
}

pub(crate) fn set_variables(
    conn: &Connection,
    id: &str,
    variables: &[EnvVariable],
) -> Result<(), DbError> {
    let mut data = read_data(conn, id)?;
    data.variables = variables.to_vec();
    write_data(conn, id, &data)
}

pub(crate) fn set_auth(
    conn: &Connection,
    id: &str,
    auth: Option<&CollectionAuth>,
) -> Result<(), DbError> {
    let mut data = read_data(conn, id)?;
    data.auth = auth.cloned();
    write_data(conn, id, &data)
}

pub(crate) fn set_tags(conn: &Connection, id: &str, tags: &[String]) -> Result<(), DbError> {
    let mut data = read_data(conn, id)?;
    data.tags = tags.to_vec();
    write_data(conn, id, &data)
}

pub(crate) fn set_scripts(conn: &Connection, id: &str, scripts: &Scripts) -> Result<(), DbError> {
    let mut data = read_data(conn, id)?;
    data.scripts = scripts.clone();
    write_data(conn, id, &data)
}

pub(crate) fn rename(conn: &Connection, id: &str, name: &str) -> Result<(), DbError> {
    conn.execute("UPDATE groups SET name=?1 WHERE id=?2", params![name, id])?;
    Ok(())
}

pub(crate) fn place(
    conn: &Connection,
    id: &str,
    parent_id: &str,
    parent_is_collection: bool,
    sort_order: i64,
) -> Result<(), DbError> {
    conn.execute(
        "UPDATE groups SET parent_id=?1, parent_is_collection=?2, sort_order=?3 WHERE id=?4",
        params![parent_id, parent_is_collection, sort_order, id],
    )?;
    Ok(())
}

/// Deletes the group, every group under it and every request in that subtree.
pub(crate) fn delete(conn: &Connection, id: &str) -> Result<(), DbError> {
    atomically(conn, || {
        let mut ids = vec![id.to_owned()];
        ids.extend(descendants(&all(conn)?, id, false));
        let mut delete_requests = conn.prepare_cached("DELETE FROM requests WHERE group_id=?1")?;
        let mut delete_group = conn.prepare_cached("DELETE FROM groups WHERE id=?1")?;
        for group in &ids {
            delete_requests.execute(params![group])?;
            delete_group.execute(params![group])?;
        }
        Ok(())
    })
}

/// Ids of every group transitively under `parent_id`, parents before
/// children whatever order `groups` is in.
pub(crate) fn descendants(
    groups: &[Group],
    parent_id: &str,
    parent_is_collection: bool,
) -> Vec<String> {
    let mut claimed: HashSet<&str> = HashSet::new();
    let mut out = Vec::new();
    let mut changed = true;
    while changed {
        changed = false;
        for g in groups {
            if claimed.contains(g.id.as_str()) {
                continue;
            }
            let direct = g.parent_id == parent_id && g.parent_is_collection == parent_is_collection;
            let nested = !g.parent_is_collection && claimed.contains(g.parent_id.as_str());
            if direct || nested {
                claimed.insert(&g.id);
                out.push(g.id.clone());
                changed = true;
            }
        }
    }
    out
}
