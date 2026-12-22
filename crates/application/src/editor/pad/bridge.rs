use super::*;
use crate::workspace::DesktopWorkspace;

#[derive(Deserialize, Default)]
pub(crate) struct Request {
    #[serde(skip)]
    pub(crate) intent: Option<Uuid>,
    pub(crate) script: Option<Uuid>,
    pub(crate) revision: Option<String>,
    pub(crate) anchor: Option<[f64; 4]>,
    pub(crate) arguments: Option<Values>,
    #[serde(skip)]
    pub(crate) english: bool,
    #[serde(skip)]
    pub(crate) mounted: Option<async_channel::Sender<()>>,
    #[serde(skip)]
    pub(crate) current: Option<Box<dyn FnOnce() -> bool>>,
}

impl Pad {
    pub(super) fn status(&self) -> f64 {
        let Some(d) = self.editor.draft.as_ref() else {
            return 0.;
        };
        if self.expanded {
            return 608.;
        }
        let answer = d.output.as_deref().unwrap_or_default();
        let issue = &self.editor.issue;
        let fields = if self.fields(d, false) {
            d.entry.fields().len()
        } else {
            0
        };
        let mut lines = 1;
        let mut width = 0;
        for ch in answer.chars().chain(issue.chars()).take(4096) {
            width += if ch.is_ascii() { 8 } else { 15 };
            if ch == '\n' || width > 293 {
                lines += 1;
                width = 0;
                if lines >= 12 {
                    break;
                }
            }
        }
        andthen_tip_height(TipMetrics {
            choices: self.choices.iter().filter(|c| c.2).count(),
            fields,
            measured_height: f64::from(lines * 18),
            chooser: self.choosing,
            script: true,
            problem: !issue.is_empty(),
            inline_answer: issue.is_empty() && inline(answer),
            answer: !answer.is_empty(),
            output: d.output.is_some(),
            busy: d.running(),
            shortened: answer.len() > PREVIEW_LIMIT,
        })
    }
}

pub(crate) fn open(mut request: Request, input: Selection) -> bool {
    let start = || {
        let session = DesktopWorkspace::editor()?;
        let host = windows::host()?;
        let token = (host.reserve)();
        request.english = (host.english)();
        let pad = Pad::open(session, token, request, input)?;
        WINDOWS.with_borrow_mut(|all| all.insert(token, pad));
        if !present(token) {
            closed(token);
            return None;
        }
        Some(())
    };
    start().is_some()
}
