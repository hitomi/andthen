//! Compute channel means over opaque, unmasked pixels. The second transform
//! returns the signed change at each step, including repeated samples.
use super::*;
use andthen_application::{
    content::Kind, operations::Arguments, operations::Context, operations::IMAGE,
    operations::Input, operations::Operation, operations::Outputs, operations::Shape,
    operations::UsePurpose,
};
use andthen_core::{ActionParameter, ParameterKind, actions::script::Argument};
use std::sync::atomic::{AtomicUsize, Ordering};

pub(super) const MEAN: OperationId = OperationId::Native("visibleChannelMean");
pub(super) const CHANGES: OperationId = OperationId::Native("channelSteps");

static MEANS: AtomicUsize = AtomicUsize::new(0);
static STEPS: AtomicUsize = AtomicUsize::new(0);
pub(super) fn counts() -> (usize, usize) {
    (MEANS.load(Ordering::SeqCst), STEPS.load(Ordering::SeqCst))
}

fn channel(values: &Arguments) -> Result<usize, Error> {
    let Some(Argument::Text(value)) = values.get("channel") else {
        return Err(Error::Invalid);
    };
    ["R", "G", "B"]
        .iter()
        .position(|key| key == value)
        .ok_or(Error::Invalid)
}

fn mean(item: &Input<'_>, channel: usize, cx: &Context<'_>) -> Result<i32, Error> {
    let frame = item.image()?;
    let (mut sum, mut n) = (0_u64, 0_u64);
    frame.visit_pixels(cx, |_, _, pixel| {
        if pixel[3] == 255 {
            sum += u64::from(pixel[channel]);
            n += 1;
        }
        Ok(())
    })?;
    if n == 0 {
        return Err(Error::Missing);
    }
    Ok(((sum + n / 2) / n) as i32)
}

fn spec(
    id: OperationId,
    label: (&'static str, &'static str),
    inputs: usize,
    outputs: usize,
    handler: andthen_application::operations::Processor,
) -> Result<andthen_application::operations::Definition, Error> {
    andthen_application::operations::Definition::processor(
        Operation::new(
            id,
            1,
            Shape::List(Quantity::Exactly(inputs), IMAGE),
            Outputs::Content(Kind::Text, Quantity::Exactly(outputs)),
            UsePurpose::Transform,
        )
        .with_parameters(vec![ActionParameter {
            id: Uuid::from_u128(0xc010),
            key: "channel".into(),
            label: "RGB".into(),
            kind: ParameterKind::Text,
            options: Vec::new(),
            default_value: "B".into(),
            default_source: None,
        }]),
        label,
        handler,
    )
}

pub(super) fn register(tasks: &Tasks) -> Result<(), Error> {
    let average = spec(
        MEAN,
        ("可见通道均值", "Visible channel mean"),
        1,
        1,
        |frames, args, cx| {
            let channel = channel(args)?;
            MEANS.fetch_add(1, Ordering::SeqCst);
            Ok(vec![cx.text(mean(&frames[0], channel, cx)?.to_string())?])
        },
    )?;
    let changes = spec(
        CHANGES,
        ("四个色样的通道变化", "Channel steps across four swatches"),
        4,
        3,
        |frames, args, cx| {
            let channel = channel(args)?;
            STEPS.fetch_add(1, Ordering::SeqCst);
            let values = frames
                .iter()
                .map(|f| mean(f, channel, cx))
                .collect::<Result<Vec<_>, _>>()?;
            values
                .windows(2)
                .map(|pair| cx.text((pair[1] - pair[0]).to_string()))
                .collect()
        },
    )?;
    for definition in [average, changes] {
        tasks.register_transform(definition)?;
    }
    Ok(())
}
