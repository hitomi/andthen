use super::*;
use andthen_core::{
    search::{normalize, project},
    storage::SearchPlan,
};
use std::ffi::CString;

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
pub struct Chapter<'a> {
    pub category: &'a str,
    pub recent: bool,
    pub images: bool,
}

impl Catalog<'_> {
    /// Select one matching occurrence per retained version. Field, time and source
    /// tests happen on that occurrence before deduplication, count and paging.
    pub fn search_content(&self, query: &Query<'_>, limit: usize, offset: usize) -> Result<Page> {
        self.search_content_while(query, limit, offset, || Ok(()))
    }

    pub fn search_content_while(
        &self,
        query: &Query<'_>,
        limit: usize,
        offset: usize,
        check: impl FnMut() -> Result<()>,
    ) -> Result<Page> {
        let mut page = Page::default();
        self.visit_hits(query, None, check, |hit| {
            if page.total >= offset && page.hits.len() < limit {
                page.hits.push(hit)
            }
            page.total += 1;
            Ok(())
        })?;
        Ok(page)
    }

    pub fn chapter_hits(
        &self,
        query: &Query<'_>,
        chapter: Chapter<'_>,
        check: impl FnMut() -> Result<()>,
        visit: impl FnMut(Hit) -> Result<()>,
    ) -> Result<()> {
        self.visit_hits(query, Some(chapter), check, visit)
    }

    fn visit_hits(
        &self,
        query: &Query<'_>,
        chapter: Option<Chapter<'_>>,
        mut check: impl FnMut() -> Result<()>,
        mut visit: impl FnMut(Hit) -> Result<()>,
    ) -> Result<()> {
        check()?;
        if query.from.is_some_and(|s| !s.is_finite()) || query.until.is_some_and(|s| !s.is_finite())
        {
            return Err(INVALID_ARGUMENT);
        }
        let needle = normalize(query.text);
        let kind = query.kind.map(|k| code(json!(k))).transpose()?;
        let origin = query.origin.map(|k| code(json!(k))).transpose()?;
        let app = query.app.map(normalize);
        let url = query.url.map(normalize);
        let conversations = chapter
            .as_ref()
            .is_some_and(|c| c.category == "conversation");
        let mut sql = String::from(
            "SELECT r.id,v.version,e.id,e.app,e.url,r.kind,
            CASE WHEN ?1 AND (v.version=c.version OR v.item IS NULL) THEN r.body END,
            t.id,v.version<>c.version,CASE WHEN ?1 THEN v.title END,e.member,usage.item,
            CASE WHEN ?1 THEN v.material END, CASE WHEN ?1 AND r.kind='member' THEN owner.body END,t.conversation
          FROM records r JOIN ranking k ON k.item=r.id
          LEFT JOIN content c ON r.id=c.item
          LEFT JOIN revisions v ON v.item=c.item AND (?2 OR v.version=c.version OR r.kind='clipboard')
          LEFT JOIN occurrences e ON e.item=v.item AND e.version=v.version
          LEFT JOIN events usage ON usage.id=e.id
          LEFT JOIN ranking timeline ON timeline.item=usage.item
          LEFT JOIN records owner ON owner.id=usage.item
          LEFT JOIN chat_turns t ON t.answer=v.item
          LEFT JOIN ranking chat ON chat.item=t.conversation
          WHERE (v.item IS NOT NULL OR r.kind='conversation')",
        );
        let mut params = vec![
            Integer((!needle.is_empty()).into()),
            Integer((query.scope == Scope::Retained).into()),
        ];
        if let Some(chapter) = &chapter {
            match chapter.category {
                "" => (),
                "screenshot" => sql.push_str(" AND c.origin='screenshot' AND c.kind='image'"),
                "image" => sql.push_str(" AND c.kind='image'"),
                "conversation" => {
                    sql.push_str(" AND (r.kind='conversation' OR t.conversation IS NOT NULL)")
                }
                "clipboard" | "note" | "recording" | "content" => {
                    sql.push_str(" AND coalesce(owner.kind,r.kind)=?");
                    params.push(Text(chapter.category));
                }
                _ => return Err(INVALID_ARGUMENT),
            }
            if chapter.images {
                sql.push_str(" AND EXISTS(SELECT 1 FROM image_refs WHERE owner=r.id)");
            }
        }
        if let Some(kind) = kind.as_deref() {
            sql.push_str(" AND c.kind=?");
            params.push(Text(kind));
        }
        if let Some(origin) = origin.as_deref() {
            sql.push_str(" AND c.origin=?");
            params.push(Text(origin));
        }
        if let Some(operation) = query.operation {
            sql.push_str(
                " AND EXISTS(SELECT 1 FROM outputs o JOIN executions x ON x.id=o.execution
                WHERE o.item=v.item AND o.version=v.version AND x.operation=?)",
            );
            params.push(Text(operation));
        }
        if let Some(from) = query.from {
            sql.push_str(" AND COALESCE(e.stamp,r.created)>=?");
            params.push(Real(from));
        }
        if let Some(until) = query.until {
            sql.push_str(" AND COALESCE(e.stamp,r.created)<?");
            params.push(Real(until));
        }
        let plan = SearchPlan::new(&needle);
        let predicate = crate::catalog::predicate(self.0, &plan, needle.as_bytes(), &mut params)?;
        if !needle.is_empty() {
            sql.push_str(" AND ((v.version IS NULL OR v.version=c.version)");
            sql.push_str(&predicate);
            sql.push_str(
                " OR (v.version<>c.version AND (instr(v.fields,?)>0 OR instr(e.fields,?)>0))
                  OR (r.kind='member' AND EXISTS(SELECT 1 FROM searchable WHERE id=owner.rowid AND instr(fields,?)>0)))",
            );
            params.extend([
                Blob(needle.as_bytes()),
                Blob(needle.as_bytes()),
                Blob(needle.as_bytes()),
            ]);
        } else {
            sql.push_str(&predicate);
        }
        sql.push_str(if conversations && chapter.as_ref().is_some_and(|c|c.recent) {
            " ORDER BY coalesce(chat.pinned,k.pinned) DESC, coalesce(chat.used,k.used) DESC,"
        } else if chapter.as_ref().is_some_and(|c|!c.recent) {
            " ORDER BY coalesce(owner.created,r.created) DESC,"
        } else {
            " ORDER BY coalesce(timeline.pinned,k.pinned) DESC, coalesce(timeline.used,k.used) DESC,"
        });
        sql.push_str("coalesce(owner.rowid,r.rowid) DESC,CASE WHEN r.kind<>'member' THEN v.version END DESC,e.stamp DESC,usage.serial DESC,e.member,e.id");
        let sql = CString::new(sql).map_err(|_| INVALID_ARGUMENT)?;
        let mut seen = std::collections::HashSet::new();
        self.0.query(&sql, &params, |row| {
            check()?;
            let identity = (parse_uuid(row.bytes(0)?)?, row.integer(1));
            let group = if row.bytes(5)? == b"member" {
                (parse_uuid(row.bytes(11)?)?, 0)
            } else {
                identity
            };
            if seen.contains(&group) {
                return Ok(());
            }
            let event = row.bytes(2)?;
            let event = if event.is_empty() {
                None
            } else {
                Some(parse_uuid(event)?)
            };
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
            let answer = row.bytes(7)?;
            let answer = if answer.is_empty() {
                None
            } else {
                Some(parse_uuid(answer)?)
            };
            let mut hit = Hit {
                // Keep the exact answer as the processing target. Only the
                // conversation chapter groups it under the enclosing chat.
                owner: if conversations && answer.is_some() {
                    parse_uuid(row.bytes(14)?)?
                } else {
                    group.0
                },
                target: if row.bytes(5)? == b"conversation" {
                    Target::Navigation {
                        conversation: identity.0,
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
            if !needle.is_empty() {
                let clipboard = row.bytes(5)? == b"member";
                let mut consider = |name: &str, text: &str, turn: Option<Uuid>| {
                    if hit.field.is_none() && normalize(text).contains(&needle) {
                        hit.field = Some(if answer.is_some() { "answer" } else { name }.to_owned());
                        hit.turn = turn.or(answer);
                        // Only literal original byte ranges are safe for highlighting.
                        hit.range = text
                            .find(query.text)
                            .map(|start| start..start + query.text.len());
                    }
                };
                if row.integer(8) == 0 {
                    let body = if clipboard {
                        row.bytes(13)?
                    } else {
                        row.bytes(6)?
                    };
                    project(body, |name, text, turn| {
                        if name == "answer" || (answer.is_some() && name == "title") {
                            return;
                        }
                        if clipboard {
                            if !matches!(name, "tags" | "comment") {
                                return;
                            }
                        } else if matches!(name, "text" | "filePaths") {
                            return;
                        }
                        consider(name, text, turn)
                    })?;
                }
                if identity.1 > 0 {
                    versions::project_revision(
                        &string(row, 9)?,
                        &parse(row.bytes(12)?)?,
                        |name, text| {
                            if !(answer.is_some() && name == "title") {
                                consider(name, text, None)
                            }
                        },
                    );
                }
                consider("source", &source, None);
                consider("url", &address, None);
                if hit.field.is_none() {
                    return Ok(());
                }
            }
            seen.insert(group);
            visit(hit)
        })
    }
}
