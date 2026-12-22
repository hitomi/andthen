//! Read the volume directory from the same catalog snapshot as the counters.
//! Probes are read-only. A known missing/rejected restore must never fall
//! through to a coincidentally available file at its former path.
use super::*;
use crate::documents::Catalog;
use std::collections::HashSet;

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Availability {
    Online,
    Missing,
    Awaiting,
    Rejected,
    Different,
    Changed,
    Damaged,
}

#[derive(Debug, Clone)]
pub struct Volume {
    pub id: String,
    pub number: i64,
    pub path: PathBuf,
    pub version: i64,
    pub checksum: String,
    pub images: i64,
    pub bytes: i64,
    pub reusable: i64,
    pub pending: i64,
    pub dates: String,
    pub sealed: bool,
    pub external: bool,
    pub availability: Availability,
}

#[derive(Default, Debug)]
pub struct Overview {
    pub catalog: i64,
    pub records: i64,
    pub pending: i64,
    pub volumes: Vec<Volume>,
}

fn probe(entry: &Entry, reserved: bool) -> Availability {
    use Availability::*;
    match entry.source.as_str() {
        "awaiting" => return Awaiting,
        "rejected" => return Rejected,
        _ => (),
    }
    let file = match files::open(&entry.path, Mode::Read, false) {
        Ok(Some(file)) => file,
        Ok(None) => return Missing,
        Err(_) => return Damaged,
    };
    match entry.inspect(&file.0) {
        Ok(header)
            if andthen_core::volume::version_matches(
                header.version,
                header.sealed,
                entry.version,
                entry.sealed,
                reserved,
            ) && header.capacity.count == entry.capacity.count
                && header.capacity.bytes == entry.capacity.bytes =>
        {
            Online
        }
        Ok(_) | Err(VOLUME_STALE) => Changed,
        Err(VOLUME_MISMATCH) => Different,
        Err(_) => Damaged,
    }
}

/// Only owned catalog fields cross the writer lease. Inspecting a removable
/// disk must not keep the writer locked or force probes of redundant copies.
pub struct VolumeProbe {
    entry: Entry,
    reserved: bool,
}

impl VolumeProbe {
    pub fn inspect(&self) -> (i64, Availability) {
        (self.entry.number, probe(&self.entry, self.reserved))
    }
}

pub struct Restoration {
    pub volumes: Vec<Volume>,
    pub offline: i64,
    pub unlocated: i64,
}

impl Catalog<'_> {
    pub fn volume_numbers(&self, digest: &str) -> Result<Vec<i64>> {
        let mut numbers = Vec::new();
        lifecycle::directory(self.0, "copies", &[Text(digest)], |row| {
            numbers.push(row.integer(1));
            Ok(())
        })?;
        numbers.reverse();
        Ok(numbers)
    }

    pub fn volume_probe(&self, id: &str, reserved: bool) -> Result<VolumeProbe> {
        Ok(VolumeProbe {
            entry: Entry::lookup(self.0, id)?,
            reserved,
        })
    }

    pub fn restoration(&self, reserved: &HashSet<String>) -> Result<Restoration> {
        let volumes = self.overview(reserved)?.volumes;
        let ids: Vec<_> = volumes
            .iter()
            .filter(|v| v.availability != Availability::Online)
            .map(|v| &v.id)
            .collect();
        let offline = if ids.is_empty() {
            0
        } else {
            let json = serde_json::to_string(&ids).map_err(|_| DAMAGED_IMAGE)?;
            self.0.scalar(lifecycle::OFFLINE, &[Text(&json)])?
        };
        Ok(Restoration {
            volumes,
            offline,
            unlocated: self.0.scalar(lifecycle::MISSING, &[])?,
        })
    }

    /// Recheck just the selected row under the live writer lease. File
    /// probing, verification and hashing are separate I/O operations.
    pub fn metadata(&self, id: &str) -> Result<Volume> {
        let mut volume = None;
        lifecycle::directory(self.0, "volume", &[Text(id)], |row| {
            let entry = Entry::read(row)?;
            volume = Some(Volume {
                id: entry.id.to_ascii_uppercase(),
                number: entry.number,
                path: entry.path,
                version: entry.version,
                checksum: text(row, 9)?,
                images: entry.capacity.count,
                bytes: entry.capacity.bytes,
                reusable: entry.capacity.reusable,
                pending: row.integer(12),
                dates: String::new(),
                sealed: entry.sealed,
                external: !entry.source.is_empty(),
                availability: Availability::Missing,
            });
            Ok(())
        })?;
        volume.ok_or(VOLUME_STALE)
    }

    pub fn overview(&self, reserved: &HashSet<String>) -> Result<Overview> {
        let db = self.0;
        let mut data = Overview {
            catalog: db
                .scalar(c"PRAGMA page_size", &[])?
                .checked_mul(db.scalar(c"PRAGMA page_count", &[])?)
                .ok_or(DAMAGED_IMAGE)?,
            records: db.scalar(c"SELECT count(*) FROM records", &[])?,
            pending: db.scalar(
                c"SELECT (SELECT count(*) FROM operations)+(SELECT count(*) FROM pending_writes)",
                &[],
            )?,
            volumes: Vec::new(),
        };
        let mut seen = HashSet::new();
        lifecycle::directory(db, "volumes", &[], |row| {
            let entry = Entry::read(row)?;
            let id = entry.id.to_ascii_uppercase();
            if !seen.insert(id.clone()) {
                return Err(DAMAGED_IMAGE);
            }
            let mut dates = String::new();
            db.query(
                c"SELECT date(?,'unixepoch','localtime'),date(?,'unixepoch','localtime')",
                &[Real(row.real(10)), Real(row.real(11))],
                |r| {
                    let start = text(r, 0)?;
                    let end = text(r, 1)?;
                    dates = if start == end {
                        start
                    } else {
                        format!("{start} – {end}")
                    };
                    Ok(())
                },
            )?;
            let availability = probe(&entry, reserved.contains(&id));
            data.volumes.push(Volume {
                id,
                number: entry.number,
                path: entry.path,
                version: entry.version,
                checksum: text(row, 9)?,
                images: entry.capacity.count,
                bytes: entry.capacity.bytes,
                reusable: entry.capacity.reusable,
                pending: row.integer(12),
                dates,
                sealed: entry.sealed,
                external: !entry.source.is_empty(),
                availability,
            });
            Ok(())
        })?;
        Ok(data)
    }

    pub fn allocations(&self) -> Result<Vec<(usize, i64)>> {
        let mut rows = Vec::new();
        self.0.query(
            c"SELECT CASE WHEN name='attachments' THEN 0 WHEN name='preferences' THEN 1
            WHEN name='searchable' OR name LIKE 'search_fts%' THEN 2
            WHEN name IN ('events','formats') THEN 3 ELSE 4 END AS category,sum(pgsize)
            FROM dbstat GROUP BY category ORDER BY sum(pgsize) DESC",
            &[],
            |row| {
                rows.push((row.integer(0) as usize, row.integer(1)));
                Ok(())
            },
        )?;
        Ok(rows)
    }
}
