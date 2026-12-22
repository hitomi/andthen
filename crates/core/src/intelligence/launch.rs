//! Follow-up commands snapshot the user's choice once. Opening or expanding a
//! result is distinct from explicitly invoking the operation.
#[repr(C)]
pub struct Launch {
    pub tip: bool,
    pub ask: bool,
    pub run: bool,
}

#[repr(C)]
pub struct Prompt {
    pub selected: bool,
    pub free: bool,
    pub tip_capable: bool,
    pub offer_choices: bool,
    pub has_fields: bool,
    pub supplied: bool,
}

pub fn andthen_ai_launch(prompt: Prompt) -> Launch {
    let tip = prompt.tip_capable || (!prompt.selected && prompt.offer_choices);
    let ask = prompt.has_fields && !prompt.supplied;
    Launch {
        tip,
        ask,
        // A removed template resolves to a free question. Never transmit
        // anything just because the original operation ID was supplied.
        run: (tip || prompt.selected) && !prompt.free && !ask,
    }
}

pub fn andthen_script_launch(
    selected: bool,
    available: bool,
    fields: bool,
    supplied: bool,
) -> Launch {
    let ask = selected && available && fields && !supplied;
    Launch {
        tip: true,
        ask,
        run: selected && available && !ask,
    }
}

/// State lives with the editor, not a window. A new input invalidates the
/// outstanding call. An old worker's late completion cannot stop a new one.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ScriptJob {
    epoch: u64,
    active: bool,
    closed: bool,
}

#[repr(u32)]
#[derive(PartialEq, Eq)]
pub enum Outcome {
    Ignore,
    Apply,
    Stale,
    MissingCode,
    Disabled,
}

#[repr(C)]
pub struct Transition {
    state: ScriptJob,
    outcome: Outcome,
}

#[repr(C)]
pub struct Editor {
    composing: bool,
    current: bool,
    code: bool,
    enabled: bool,
}

/// The host measures one bounded text fragment with the system font and
/// clamps the result to the available monitor. No content is transferred.
#[repr(C)]
pub struct TipMetrics {
    pub choices: usize,
    pub fields: usize,
    pub measured_height: f64,
    pub chooser: bool,
    pub script: bool,
    pub problem: bool,
    pub inline_answer: bool,
    pub answer: bool,
    pub output: bool,
    pub busy: bool,
    pub shortened: bool,
}

pub fn andthen_tip_height(input: TipMetrics) -> f64 {
    if input.chooser {
        if input.script {
            return (48.0 + 34.0 * input.choices.max(1) as f64).min(248.0);
        }
        return 46.0;
    }
    if input.fields != 0 {
        let error = if input.problem { 46.0 } else { 0.0 };
        return (54.0 + 38.0 * input.fields as f64 + error).min(278.0);
    }
    if input.inline_answer || (!input.answer && !input.problem && (!input.output || input.busy)) {
        return 46.0;
    }
    let footer = if input.shortened { 22.0 } else { 0.0 };
    let limit = if input.script { 244.0 } else { 272.0 };
    (60.0 + (input.measured_height * 1.2).ceil().max(24.0) + footer).min(limit)
}
