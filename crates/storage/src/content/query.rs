use super::*;
use andthen_core::search::{normalize, project};
use std::ffi::CString;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Scope {
    #[default]
    Current,
    Retained,
}

#[derive(Clone, Debug, Default)]
pub struct Query<'a> {
    pub text: &'a str,
    pub scope: Scope,
    pub kind: Option<Kind>,
    pub origin: Option<Origin>,
    pub operation: Option<&'a str>,
    pub app: Option<&'a str>,
    pub url: Option<&'a str>,
    pub from: Option<f64>,
    pub until: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Content {
        reference: ContentRef,
        event: Option<Uuid>,
    },
    Navigation {
        conversation: Uuid,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub owner: Uuid,
    pub target: Target,
    pub field: Option<String>,
    pub range: Option<std::ops::Range<usize>>,
    pub turn: Option<Uuid>,
    pub member: Option<usize>,
}
impl Hit {
    pub fn reference(&self) -> Option<ContentRef> {
        match self.target {
            Target::Content { reference, .. } => Some(reference),
            Target::Navigation { .. } => None,
        }
    }
    pub fn event(&self) -> Option<Uuid> {
        match self.target {
            Target::Content { event, .. } => event,
            Target::Navigation { .. } => None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Page {
    pub hits: Vec<Hit>,
    pub total: usize,
}

/// Constraints that affect grouping and order in a library chapter.
#[derive(Clone, Copy)]
pub struct Chapter<'a> {
    pub category: &'a str,
    pub recent: bool,
    pub images: bool,
}

/// Sorting is by (created,rowid) or (pinned,used,rowid). Resolve the edge
/// inside the same catalog revision, never by a changing list index.
#[derive(Clone, Copy, Default)]
pub enum Boundary {
    #[default]
    First,
    Last,
    Before(Uuid),
    After(Uuid),
    At(Uuid),
}
pub struct Group {
    pub owner: Uuid,
    pub first: Option<Hit>,
}
#[derive(Default, Debug, PartialEq, Eq)]
pub struct Counts {
    pub records: usize,
    pub hits: usize,
}
pub struct HitPage {
    pub hits: Vec<Hit>,
    pub more: bool,
}

/// Count matches in the indexed spelling, but only highlight verified source
/// boundaries. Advance a single cursor as the caller consumes the page. A fold
/// such as ß → ss still contributes matches even without a one-to-one range.
fn match_ranges<'a>(
    text: &'a str,
    folded: &'a str,
    needle: &'a str,
) -> impl Iterator<Item = Option<std::ops::Range<usize>>> + 'a {
    let aligned = text.eq_ignore_ascii_case(folded);
    let mut source = text.graphemes(true);
    let mut cursor = Some((0, 0));
    folded.match_indices(needle).map(move |(start, matched)| {
        let end = start + matched.len();
        if aligned {
            return Some(start..end);
        }
        // A disagreement with whole-field normalization invalidates later
        // offsets, never the matches themselves.
        let (mut raw, mut at) = cursor.take()?;
        let mut begin = (at == start).then_some(raw);
        while at < end {
            let cluster = source.next()?;
            let rest = &folded[at..];
            if rest
                .get(..cluster.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(cluster))
            {
                at += cluster.len();
            } else {
                let part = normalize(cluster);
                if !rest.starts_with(&part) {
                    return None;
                }
                if part.graphemes(true).nth(1).is_some() {
                    begin = None;
                }
                at += part.len();
            }
            raw += cluster.len();
            if at == start {
                begin = Some(raw);
            }
        }
        cursor = Some((raw, at));
        begin.filter(|_| at == end).map(|raw_start| raw_start..raw)
    })
}

impl Catalog<'_> {
    /// A counted material query has one result per version, or one per
    /// clipboard timeline. It does not allocate an intermediate result set.
    pub fn search_content(&self, query: &Query<'_>, limit: usize, offset: usize) -> Result<Page> {
        self.search_content_while(query, limit, offset, || Ok(()))
    }
    pub fn search_content_while(
        &self,
        query: &Query<'_>,
        limit: usize,
        offset: usize,
        mut check: impl FnMut() -> Result<()>,
    ) -> Result<Page> {
        let mut page = Page::default();
        let chapter = Chapter {
            category: "",
            recent: true,
            images: false,
        };
        self.owners(query, chapter, Boundary::First, |id, clipboard| {
            check()?;
            let mut last = None;
            self.visit_hits(query, chapter, id, clipboard, &mut check, |hit| {
                if last != Some(hit.reference()) {
                    last = Some(hit.reference());
                    if page.total >= offset && page.hits.len() < limit {
                        page.hits.push(hit)
                    }
                    page.total += 1;
                }
                !clipboard
            })?;
            Ok(true)
        })?;
        Ok(page)
    }
    /// Explicit aggregate only. The list never waits for this scan and it
    /// needs no visited-ID set, even when one event has repeated members.
    pub fn chapter_counts(
        &self,
        query: &Query<'_>,
        chapter: Chapter<'_>,
        mut check: impl FnMut() -> Result<()>,
    ) -> Result<Counts> {
        let mut counts = Counts::default();
        self.owners(query, chapter, Boundary::First, |id, clipboard| {
            check()?;
            let prior = counts.hits;
            self.visit_hits(query, chapter, id, clipboard, &mut check, |_| {
                counts.hits += 1;
                true
            })?;
            if prior < counts.hits {
                counts.records += 1;
            }
            Ok(true)
        })?;
        Ok(counts)
    }

    /// Only the first verified match accompanies a collapsed record.
    /// The caller can request one additional row for a continuation probe.
    pub fn chapter_page(
        &self,
        query: &Query<'_>,
        chapter: Chapter<'_>,
        edge: Boundary,
        limit: usize,
        mut check: impl FnMut() -> Result<()>,
    ) -> Result<Vec<Group>> {
        if limit == 0 {
            return Err(INVALID_ARGUMENT);
        }
        let mut groups = Vec::new();
        let verify = !normalize(query.text).is_empty()
            || query.app.is_some()
            || query.url.is_some()
            || query.operation.is_some()
            || query.kind.is_some()
            || query.origin.is_some()
            || query.from.is_some()
            || query.until.is_some();
        self.owners(query, chapter, edge, |id, clipboard| {
            check()?;
            let mut first = None;
            if verify {
                self.visit_hits(query, chapter, id, clipboard, &mut check, |hit| {
                    first = Some(hit);
                    false
                })?;
                if first.is_none() {
                    return Ok(true);
                }
            }
            groups.push(Group { owner: id, first });
            Ok(groups.len() < limit)
        })?;
        Ok(groups)
    }
    /// An ordinal is local to one immutable group. Stream over skipped fields
    /// without retaining matches, including repeated literals in one field.
    pub fn group_hits(
        &self,
        query: &Query<'_>,
        chapter: Chapter<'_>,
        owner: Uuid,
        offset: usize,
        limit: usize,
        mut check: impl FnMut() -> Result<()>,
    ) -> Result<HitPage> {
        if limit == 0 {
            return Err(INVALID_ARGUMENT);
        }
        let mut page = HitPage {
            hits: vec![],
            more: false,
        };
        self.owners(query, chapter, Boundary::At(owner), |id, clipboard| {
            if id == owner {
                let mut skip = offset;
                self.visit_hits(query, chapter, id, clipboard, &mut check, |hit| {
                    if skip > 0 {
                        skip -= 1
                    } else if page.hits.len() == limit {
                        page.more = true;
                        return false;
                    } else {
                        page.hits.push(hit)
                    }
                    true
                })?;
            }
            Ok(false)
        })?;
        Ok(page)
    }

    fn owners(
        &self,
        query: &Query<'_>,
        chapter: Chapter<'_>,
        edge: Boundary,
        mut visit: impl FnMut(Uuid, bool) -> Result<bool>,
    ) -> Result<()> {
        if query.from.is_some_and(|s| !s.is_finite()) || query.until.is_some_and(|s| !s.is_finite())
        {
            return Err(INVALID_ARGUMENT);
        }
        let needle = normalize(query.text);
        let mut params = vec![];
        let mut sql = String::from("SELECT r.id,r.kind='clipboard' FROM ");
        sql.push_str(if chapter.recent {
            "ranking k CROSS JOIN records r ON r.id=k.item"
        } else {
            "records r"
        });
        sql.push_str(" WHERE r.kind<>'member'");
        match chapter.category {
            ""=>(),
            "screenshot"=>sql.push_str(" AND EXISTS(SELECT 1 FROM content WHERE item=r.id AND origin='screenshot' AND kind='image')"),
            "image"=>sql.push_str(" AND EXISTS(SELECT 1 FROM content WHERE item=r.id AND kind='image')"),
            "conversation"|"clipboard"|"note"|"recording"|"content"=>{
                sql.push_str(" AND r.kind=?");
                params.push(Text(chapter.category));
            }
            _=>return Err(INVALID_ARGUMENT),
        }
        if chapter.images {
            sql.push_str(" AND (EXISTS(SELECT 1 FROM image_refs WHERE owner=r.id)
             OR (r.kind='clipboard' AND EXISTS(SELECT 1 FROM events a JOIN occurrences o ON o.id=a.id
               JOIN image_refs i ON i.owner=o.item WHERE a.item=r.id)))");
        }
        let id;
        if let Boundary::Before(anchor) | Boundary::After(anchor) | Boundary::At(anchor) = edge {
            id = key(anchor);
            let comparison = match edge {
                Boundary::Before(_) => ">",
                Boundary::At(_) => "<=",
                _ => "<",
            };
            let columns = if chapter.recent {
                "ifnull(k.pinned,-1e300),k.used,r.rowid"
            } else {
                "r.created,r.rowid"
            };
            sql.push_str(&format!(" AND ({columns}) {comparison} (SELECT {columns} FROM records r JOIN ranking k ON k.item=r.id WHERE r.id=?)"));
            params.push(Text(&id));
        }
        if !needle.is_empty() {
            // Seek owners in display order. An IN/UNION of every matching
            // posting would materialize the whole index for common terms.
            let n = params.len() + 1;
            params.push(Blob(needle.as_bytes()));
            sql.push_str(&format!(" AND (EXISTS(SELECT 1 FROM searchable s WHERE s.id=r.rowid AND instr(s.fields,?{n})>0)
              OR (r.kind='clipboard' AND EXISTS(
                  SELECT 1 FROM events a CROSS JOIN occurrences e ON e.id=a.id
                  CROSS JOIN revisions v ON v.item=e.item AND v.version=e.version
                  WHERE a.item=r.id AND (instr(e.fields,?{n})>0 OR instr(v.fields,?{n})>0)))
              OR (r.kind<>'clipboard' AND (EXISTS(SELECT 1 FROM occurrences o WHERE o.item=r.id AND instr(o.fields,?{n})>0)"));
            if query.scope == Scope::Retained {
                sql.push_str(&format!(" OR EXISTS(SELECT 1 FROM revisions v WHERE v.item=r.id AND instr(v.fields,?{n})>0)"));
            }
            sql.push_str("))");
            if chapter.category == "conversation" {
                sql.push_str(&format!(" OR EXISTS(SELECT 1 FROM chat_turns t JOIN revisions v ON v.item=t.answer WHERE t.conversation=r.id AND instr(v.fields,?{n})>0)"));
            }
            sql.push(')');
        }
        let dir = if matches!(edge, Boundary::Before(_) | Boundary::Last) {
            "ASC"
        } else {
            "DESC"
        };
        if chapter.recent {
            sql.push_str(&format!(
                " ORDER BY ifnull(k.pinned,-1e300) {dir},k.used {dir},r.rowid {dir}"
            ));
        } else {
            sql.push_str(&format!(" ORDER BY r.created {dir},r.rowid {dir}"));
        }
        let sql = CString::new(sql).map_err(|_| INVALID_ARGUMENT)?;
        let mut done = false;
        let result = self.0.query(&sql, &params, |row| {
            done = !visit(parse_uuid(row.bytes(0)?)?, row.integer(1) != 0)?;
            if done { Err(crate::CANCELLED) } else { Ok(()) }
        });
        if done { Ok(()) } else { result }
    }

    fn visit_hits(
        &self,
        query: &Query<'_>,
        chapter: Chapter<'_>,
        owner: Uuid,
        clipboard: bool,
        mut check: impl FnMut() -> Result<()>,
        mut visit: impl FnMut(Hit) -> bool,
    ) -> Result<()> {
        check()?;
        let needle = normalize(query.text);
        let app = query.app.map(normalize);
        let url = query.url.map(normalize);
        let kind = query.kind.map(|k| code(json!(k))).transpose()?;
        let origin = query.origin.map(|k| code(json!(k))).transpose()?;
        let id = key(owner);
        let mut params = vec![Text(&id)];
        let mut sql = String::from("SELECT r.id,v.version,e.id,e.app,e.url,r.kind,");
        sql.push_str(if clipboard { "owner.body" } else { "r.body" });
        sql.push_str(",t.id,v.version<>c.version,v.title,e.member,v.material FROM ");
        if clipboard {
            sql.push_str("records owner CROSS JOIN events a ON a.item=owner.id
                CROSS JOIN occurrences e ON e.id=a.id CROSS JOIN records r ON r.id=e.item
                CROSS JOIN content c ON c.item=e.item CROSS JOIN revisions v ON v.item=e.item AND v.version=e.version
                LEFT JOIN chat_turns t ON t.answer=v.item WHERE owner.id=?1");
        } else {
            sql.push_str(
                "records r LEFT JOIN content c ON r.id=c.item
              LEFT JOIN revisions v ON v.item=c.item",
            );
            if query.scope != Scope::Retained {
                sql.push_str(" AND v.version=c.version")
            }
            sql.push_str(" LEFT JOIN occurrences e ON e.item=v.item AND e.version=v.version
                LEFT JOIN chat_turns t ON t.answer=v.item WHERE (v.item IS NOT NULL OR r.kind='conversation')");
            if chapter.category == "conversation" {
                sql.push_str(" AND (r.id=?1 OR r.id IN (SELECT answer FROM chat_turns WHERE conversation=?1))");
            } else {
                sql.push_str(" AND r.id=?1")
            }
        }
        if let Some(k) = kind.as_deref() {
            sql.push_str(" AND c.kind=?");
            params.push(Text(k));
        }
        if let Some(o) = origin.as_deref() {
            sql.push_str(" AND c.origin=?");
            params.push(Text(o));
        }
        if let Some(op) = query.operation {
            sql.push_str(
                " AND EXISTS(SELECT 1 FROM outputs o JOIN executions x ON x.id=o.execution
              WHERE o.item=v.item AND o.version=v.version AND x.operation=?)",
            );
            params.push(Text(op));
        }
        if let Some(from) = query.from {
            sql.push_str(" AND COALESCE(e.stamp,r.created)>=?");
            params.push(Real(from));
        }
        if let Some(until) = query.until {
            sql.push_str(" AND COALESCE(e.stamp,r.created)<?");
            params.push(Real(until));
        }
        sql.push_str(if clipboard {
            " ORDER BY a.stamp DESC,a.serial DESC,e.member"
        } else if chapter.category == "conversation" {
            " ORDER BY t.position,v.version DESC,e.stamp DESC,e.id,e.member"
        } else {
            " ORDER BY v.version DESC,e.stamp DESC,e.id,e.member"
        });
        let sql = CString::new(sql).map_err(|_| INVALID_ARGUMENT)?;
        let mut done = false;
        let mut history_ocr = None;
        let result = self.0.query(&sql, &params, |row| {
            check()?;
            let source = string(row, 3)?;
            let address = string(row, 4)?;
            if app
                .as_ref()
                .is_some_and(|v| source.is_empty() || !normalize(&source).contains(v))
                || url
                    .as_ref()
                    .is_some_and(|v| address.is_empty() || !normalize(&address).contains(v))
            {
                return Ok(());
            }
            let event = optional_id(row, 2)?;
            let answer = optional_id(row, 7)?;
            let hit = Hit {
                owner,
                target: if row.bytes(5)? == b"conversation" {
                    Target::Navigation {
                        conversation: owner,
                    }
                } else {
                    Target::Content {
                        reference: reference(row)?,
                        event,
                    }
                },
                field: None,
                range: None,
                turn: answer,
                member: event.map(|_| row.integer(10) as usize),
            };
            if needle.is_empty() {
                done = !visit(hit)
            } else {
                let member = hit.reference();
                let mut consider = |name: &str, text: &str, turn: Option<Uuid>| {
                    if done {
                        return;
                    }
                    let folded = normalize(text);
                    let field = if answer.is_some() && name == "text" {
                        "answer"
                    } else {
                        name
                    };
                    for range in match_ranges(text, &folded, &needle) {
                        if !visit(Hit {
                            field: Some(field.to_owned()),
                            turn: turn.or(answer),
                            range,
                            ..hit
                        }) {
                            done = true;
                            break;
                        }
                    }
                };
                let version = row.integer(1);
                if row.integer(8) == 0 {
                    let mut recognized = false;
                    project(row.bytes(6)?, |name, text, turn| {
                        if clipboard && name == "ocr" {
                            recognized = true;
                            return;
                        }
                        if name == "answer"
                            || clipboard && !matches!(name, "tags" | "comment")
                            || version > 0 && matches!(name, "text" | "filePaths" | "title")
                            || event.is_some() && matches!(name, "source" | "url")
                        {
                            return;
                        }
                        consider(name, text, turn)
                    })?;
                    if recognized {
                        if history_ocr.is_none() {
                            history_ocr = Some(self.history_ocr(owner)?);
                        }
                        if let Some(Some((reference, text))) = &history_ocr
                            && Some(*reference) == member
                        {
                            consider("ocr", text, None);
                        }
                    }
                }
                if version > 0 {
                    versions::project_revision(
                        &string(row, 9)?,
                        &parse(row.bytes(11)?)?,
                        |name, text| {
                            if !(answer.is_some() && name == "title") {
                                consider(name, text, None)
                            }
                        },
                    );
                }
                consider("source", &source, None);
                consider("url", &address, None);
            }
            if done { Err(crate::CANCELLED) } else { Ok(()) }
        });
        if done { Ok(()) } else { result }
    }
}
fn optional_id(row: &mut Row, col: i32) -> Result<Option<Uuid>> {
    let bytes = row.bytes(col)?;
    if bytes.is_empty() {
        Ok(None)
    } else {
        parse_uuid(bytes).map(Some)
    }
}
