use super::*;
use andthen_application::ai::{chat::Frame, runner::View};
use andthen_core::intelligence::launch::{TipMetrics, andthen_tip_height};

impl Snapshot {
    pub(super) fn conversation(view: View, token: u64, w: &Window) -> (Self, Option<Frame>) {
        let mut data = Self {
            kind: if view.tip { "tipAI" } else { "chat" }.into(),
            id: view.frame.id.clone(),
            epoch: view.frame.epoch,
            title: view.title,
            output: view.output,
            answer: view.answer,
            issue: view.issue,
            choosing: view.choosing,
            expandable: true,
            busy: view.busy,
            unsaved: view.unsaved,
            retry: view.retry,
            actionable: view.actionable,
            can_pin: true,
            choices: view
                .choices
                .into_iter()
                .map(|(id, label, enabled)| Choice { id, label, enabled })
                .collect(),
            fields: view
                .fields
                .into_iter()
                .map(|f| Field {
                    id: f.id,
                    label: f.label,
                    value: f.value,
                    options: f
                        .options
                        .into_iter()
                        .map(|item| Choice {
                            id: item.id,
                            label: item.label,
                            enabled: true,
                        })
                        .collect(),
                })
                .collect(),
            ..Default::default()
        };
        if !view.tip {
            return (data, Some(view.frame));
        }
        let (width, height) = measure(&data.answer, &data.issue, w);
        data.inline = data.actionable
            && !data.unsaved
            && data.issue.is_empty()
            && !data.answer.trim().is_empty()
            && !data.answer.contains(['\r', '\n'])
            && width < px(148.);
        let height = andthen_tip_height(TipMetrics {
            choices: data.choices.len(),
            fields: data.fields.len(),
            measured_height: height,
            chooser: data.choosing,
            script: false,
            problem: !data.issue.is_empty(),
            inline_answer: data.inline,
            answer: !data.answer.is_empty(),
            output: !data.output.is_empty(),
            busy: data.busy,
            shortened: false,
        });
        crate::overlay::resize(token, 336., height as f32);
        (data, None)
    }
}

fn measure(answer: &str, issue: &str, w: &Window) -> (Pixels, f64) {
    if answer.len() + issue.len() > 16_384 {
        return (px(304.), 200.);
    }
    let text = if issue.is_empty() {
        answer.to_owned()
    } else {
        format!("{answer}\n{issue}")
    };
    let run = w.text_style().to_run(text.len());
    let Ok(lines) =
        w.text_system()
            .shape_text(text.into(), px(14.), &[run], Some(px(304.)), Some(12))
    else {
        return (px(304.), 200.);
    };
    let mut width = px(0.);
    let mut height = px(0.);
    for line in lines {
        let extent = line.size(px(19.));
        width = width.max(extent.width);
        height += extent.height;
    }
    (width, f32::from(height.min(px(200.))) as f64)
}
