use std::collections::BTreeMap;

use rusqlite::{params, Connection, OptionalExtension};

use crate::db::has_table;
use crate::error::{Result, S3d3Error};
use crate::model::{AttachmentData, AttachmentMeta};
use crate::repo::now_epoch_secs;

pub const ALLOWED_IMAGE_MIMES: &[&str] = &[
    "image/png",
    "image/jpeg",
    "image/webp",
    "image/gif",
];

pub fn normalize_image_mime(raw: &str) -> Result<&'static str> {
    let base = raw
        .split(';')
        .next()
        .unwrap_or(raw)
        .trim()
        .to_ascii_lowercase();
    match base.as_str() {
        "image/png" => Ok("image/png"),
        "image/jpeg" | "image/jpg" => Ok("image/jpeg"),
        "image/webp" => Ok("image/webp"),
        "image/gif" => Ok("image/gif"),
        other => Err(S3d3Error::InvalidInput(format!(
            "unsupported image mime type '{other}' (allowed: png, jpeg, webp, gif)"
        ))),
    }
}

/// Store a content-addressed (`blake3`) image attachment inside `s3d3.db`.
/// Deduplicates identical bytes automatically.
pub fn store_attachment(
    conn: &Connection,
    filename: &str,
    mime_type: &str,
    data: &[u8],
    max_bytes: usize,
) -> Result<AttachmentMeta> {
    let mime = normalize_image_mime(mime_type)?;
    if data.is_empty() {
        return Err(S3d3Error::InvalidInput("image attachment is empty".into()));
    }
    if data.len() > max_bytes {
        let mb = (max_bytes as f64) / (1024.0 * 1024.0);
        return Err(S3d3Error::InvalidInput(format!(
            "image size ({} bytes) exceeds limit of {mb:.1} MB ({max_bytes} bytes)",
            data.len()
        )));
    }
    let clean_name = filename
        .trim()
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("image.png")
        .chars()
        .take(120)
        .collect::<String>();
    let hash_hex = blake3::hash(data).to_hex().to_string();
    let id = format!("att_{}", &hash_hex[..16]);
    let now = now_epoch_secs();

    conn.execute(
        "INSERT OR IGNORE INTO attachments (id, filename, mime_type, size_bytes, data, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![id, clean_name, mime, data.len() as i64, data, now],
    )?;

    let meta = conn.query_row(
        "SELECT id, filename, mime_type, size_bytes, created_at FROM attachments WHERE id = ?1",
        [&id],
        |r| {
            Ok(AttachmentMeta {
                id: r.get(0)?,
                filename: r.get(1)?,
                mime_type: r.get(2)?,
                size_bytes: r.get::<_, i64>(3)?.max(0) as usize,
                created_at: r.get(4)?,
            })
        },
    )?;
    Ok(meta)
}

pub fn get_attachment(conn: &Connection, id: &str) -> Result<Option<AttachmentData>> {
    if !has_table(conn, "attachments")? {
        return Ok(None);
    }
    conn.query_row(
        "SELECT id, filename, mime_type, size_bytes, data, created_at
         FROM attachments WHERE id = ?1",
        [id],
        |r| {
            Ok(AttachmentData {
                meta: AttachmentMeta {
                    id: r.get(0)?,
                    filename: r.get(1)?,
                    mime_type: r.get(2)?,
                    size_bytes: r.get::<_, i64>(3)?.max(0) as usize,
                    created_at: r.get(5)?,
                },
                data: r.get(4)?,
            })
        },
    )
    .optional()
    .map_err(Into::into)
}

pub fn link_op_attachment(conn: &Connection, op_id: i64, attachment_id: &str) -> Result<()> {
    if !has_table(conn, "op_attachments")? {
        return Ok(());
    }
    conn.execute(
        "INSERT OR IGNORE INTO op_attachments (op_id, attachment_id) VALUES (?1, ?2)",
        params![op_id, attachment_id],
    )?;
    Ok(())
}

pub fn link_spec_attachment(conn: &Connection, spec_id: &str, attachment_id: &str) -> Result<()> {
    if !has_table(conn, "spec_attachments")? {
        return Ok(());
    }
    conn.execute(
        "INSERT OR IGNORE INTO spec_attachments (spec_id, attachment_id) VALUES (?1, ?2)",
        params![spec_id, attachment_id],
    )?;
    Ok(())
}

/// Propagate all image attachments from an idea (`op_id`) onto a compacted/landed spec (`spec_id`).
pub fn propagate_op_attachments_to_spec(
    conn: &Connection,
    op_id: i64,
    spec_id: &str,
) -> Result<usize> {
    if !has_table(conn, "op_attachments")? || !has_table(conn, "spec_attachments")? {
        return Ok(0);
    }
    let changed = conn.execute(
        "INSERT OR IGNORE INTO spec_attachments (spec_id, attachment_id)
         SELECT ?2, attachment_id FROM op_attachments WHERE op_id = ?1",
        params![op_id, spec_id],
    )?;
    Ok(changed)
}

pub fn list_op_attachments(conn: &Connection, op_id: i64) -> Result<Vec<AttachmentMeta>> {
    if !has_table(conn, "op_attachments")? || !has_table(conn, "attachments")? {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(
        "SELECT a.id, a.filename, a.mime_type, a.size_bytes, a.created_at
         FROM attachments a
         JOIN op_attachments oa ON oa.attachment_id = a.id
         WHERE oa.op_id = ?1
         ORDER BY a.created_at ASC, a.id ASC",
    )?;
    let rows = stmt.query_map([op_id], row_to_meta)?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub fn list_spec_attachments(conn: &Connection, spec_id: &str) -> Result<Vec<AttachmentMeta>> {
    if !has_table(conn, "spec_attachments")? || !has_table(conn, "attachments")? {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(
        "SELECT a.id, a.filename, a.mime_type, a.size_bytes, a.created_at
         FROM attachments a
         JOIN spec_attachments sa ON sa.attachment_id = a.id
         WHERE sa.spec_id = ?1
         ORDER BY a.created_at ASC, a.id ASC",
    )?;
    let rows = stmt.query_map([spec_id], row_to_meta)?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub fn list_all_op_attachments(conn: &Connection) -> Result<BTreeMap<i64, Vec<AttachmentMeta>>> {
    let mut map: BTreeMap<i64, Vec<AttachmentMeta>> = BTreeMap::new();
    if !has_table(conn, "op_attachments")? || !has_table(conn, "attachments")? {
        return Ok(map);
    }
    let mut stmt = conn.prepare(
        "SELECT oa.op_id, a.id, a.filename, a.mime_type, a.size_bytes, a.created_at
         FROM op_attachments oa
         JOIN attachments a ON a.id = oa.attachment_id
         ORDER BY oa.op_id ASC, a.created_at ASC",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            AttachmentMeta {
                id: r.get(1)?,
                filename: r.get(2)?,
                mime_type: r.get(3)?,
                size_bytes: r.get::<_, i64>(4)?.max(0) as usize,
                created_at: r.get(5)?,
            },
        ))
    })?;
    for r in rows {
        let (op_id, meta) = r?;
        map.entry(op_id).or_default().push(meta);
    }
    Ok(map)
}

fn row_to_meta(r: &rusqlite::Row<'_>) -> rusqlite::Result<AttachmentMeta> {
    Ok(AttachmentMeta {
        id: r.get(0)?,
        filename: r.get(1)?,
        mime_type: r.get(2)?,
        size_bytes: r.get::<_, i64>(3)?.max(0) as usize,
        created_at: r.get(4)?,
    })
}
