//! Compute exposed cut edges and successive coverage from rendered stencils.
use super::*;
use andthen_application::{
    content::Kind, operations::Arguments, operations::Context, operations::IMAGE,
    operations::Operand, operations::Operation, operations::Outputs, operations::Product,
    operations::Shape,
};
use andthen_core::{ActionParameter, ParameterKind, actions::script::Argument};
use std::{
    collections::HashSet,
    sync::atomic::{AtomicUsize, Ordering},
};

pub(super) const CUT: OperationId = OperationId::Native("stencilCutLength");
pub(super) const INK: OperationId = OperationId::Native("overprintNewArea");
static CUTS: AtomicUsize = AtomicUsize::new(0);
static PRINTS: AtomicUsize = AtomicUsize::new(0);

pub(super) fn counts() -> (usize, usize) {
    (CUTS.load(Ordering::SeqCst), PRINTS.load(Ordering::SeqCst))
}

type Holes = HashSet<(i32, i32)>;

fn plates(items: &[Operand<'_>], cx: &Context<'_>) -> Result<Vec<Holes>, Error> {
    items
        .iter()
        .map(|item| {
            let Operand::RenderedImage(plate) = item else {
                return Err(Error::Invalid);
            };
            let mut holes = Holes::new();
            let mut visible = 0;
            let dims = plate.visit_pixels(cx, |x, y, pixel| {
                if x >= 6 {
                    return Err(Error::Denied);
                }
                visible += 1;
                match pixel {
                    [0, 0, 0, 255] => {
                        holes.insert((x as i32, y as i32));
                    }
                    [255, 255, 255, 255] => (),
                    _ => return Err(Error::Invalid),
                }
                Ok(())
            })?;
            if dims != (8, 8) || visible != 48 {
                return Err(Error::Invalid);
            }
            Ok(holes)
        })
        .collect()
}

fn pitch(args: &Arguments) -> Result<u64, Error> {
    let Some(Argument::Text(value)) = args.get("pitch") else {
        return Err(Error::Invalid);
    };
    value
        .parse::<u16>()
        .ok()
        .filter(|n| *n > 0)
        .map(u64::from)
        .ok_or(Error::Invalid)
}

fn spec(
    id: OperationId,
    label: (&'static str, &'static str),
    count: Quantity,
    handler: andthen_application::operations::Processor,
) -> Result<andthen_application::operations::Definition, Error> {
    andthen_application::operations::Definition::processor(
        Operation::new(
            id,
            1,
            Shape::List(count, IMAGE),
            Outputs::Content(Kind::Text, count),
            UsePurpose::Transform,
        )
        .with_parameters(vec![ActionParameter {
            id: Uuid::from_u128(0xc077),
            key: "pitch".into(),
            label: "mm / px".into(),
            kind: ParameterKind::Text,
            options: vec![],
            default_value: "1".into(),
            default_source: None,
        }]),
        label,
        handler,
    )
}

pub(super) fn register(tasks: &Tasks) -> Result<(), Error> {
    let cut = spec(
        CUT,
        ("模板切割总长", "Stencil cut length"),
        Quantity::One,
        |items, args, cx| {
            let pitch = pitch(args)?;
            let plates = plates(items, cx)?;
            CUTS.fetch_add(1, Ordering::SeqCst);
            let holes = &plates[0];
            let mut edges = 0;
            for &(x, y) in holes {
                if cx.cancelled() {
                    return Err(Error::Stale);
                }
                for next in [(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)] {
                    if !holes.contains(&next) {
                        edges += 1;
                    }
                }
            }
            Ok(vec![Product::Text(format!("{} mm", edges * pitch).into())])
        },
    )?;
    let ink = spec(
        INK,
        ("逐层新增着墨面积", "New ink area per layer"),
        Quantity::AtLeast(2),
        |items, args, cx| {
            let pitch = pitch(args)?;
            let plates = plates(items, cx)?;
            PRINTS.fetch_add(1, Ordering::SeqCst);
            let mut inked = Holes::new();
            let mut areas = Vec::with_capacity(plates.len());
            for holes in plates {
                if cx.cancelled() {
                    return Err(Error::Stale);
                }
                let before = inked.len();
                inked.extend(holes);
                let cells = (inked.len() - before) as u64;
                areas.push(Product::Text(
                    format!("{} mm²", cells * pitch * pitch).into(),
                ));
            }
            Ok(areas)
        },
    )?;
    tasks.register_transform(cut)?;
    tasks.register_transform(ink)
}
