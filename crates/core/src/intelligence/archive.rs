//! V1 chat history projection. All strings remain in their original native
//! storage. The ordered instructions address specific turns and attachments,
//! so progress checkpoints need no intermediate serialization of the chat.
use super::conversation::TurnId;
use std::{ptr, slice};

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Record {
    id: TurnId,
    stored_id: TurnId,
    stored_created: f64,
    now: f64,
    stored: bool,
    conversation: bool,
    recovery: bool,
}

#[repr(C)]
pub struct Turn {
    created: f64,
    images: usize,
    running: bool,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Title,
    Source,
    NameTerm,
    BodyTerm,
    OriginTerm,
    Interrupt,
    TargetTerm,
    StatusTerm,
    Image,
    Prompt,
    Answer,
    Failure,
    Line,
    Paragraph,
}

#[repr(C)]
struct Part {
    turn: usize,
    image: usize,
    field: Field,
}

#[repr(C)]
pub struct Projection {
    parts: *const Part,
    count: usize,
    created: f64,
    last_used: f64,
    result: u32,
}

const INVALID: u32 = 0;
const SKIP: u32 = 1;
const SAVE: u32 = 2;

impl Projection {
    fn empty(result: u32) -> Self {
        Self {
            parts: ptr::null(),
            count: 0,
            created: 0.,
            last_used: 0.,
            result,
        }
    }
}

fn project(record: Record, turns: &[Turn], mut image_ids: &[bool]) -> Projection {
    use Field::*;
    // Never patch a different record, even if its metadata happens to decode.
    if record.stored && (!record.conversation || record.stored_id != record.id) {
        return Projection::empty(INVALID);
    }
    // The query for the V1 running status can also match message text.
    if record.recovery && (!record.stored || !turns.iter().any(|t| t.running)) {
        return Projection::empty(SKIP);
    }
    let created = if record.stored {
        record.stored_created
    } else {
        turns.first().map_or(record.now, |turn| turn.created)
    };
    let last_used = turns.last().map_or(created, |turn| turn.created);
    // Header, search terms, separators and attachment references occupy only
    // small fixed-size slots. Preserve turn order, even after clock changes.
    let mut parts = Vec::with_capacity(5 + turns.len() * 8 + image_ids.len());
    let emit = |turn, field| Part {
        turn,
        image: 0,
        field,
    };
    if !record.stored {
        parts.push(emit(0, Title));
    }
    parts.extend([Source, NameTerm, BodyTerm, OriginTerm].map(|field| emit(0, field)));
    for (turn, entry) in turns.iter().enumerate() {
        let Some((images, rest)) = image_ids.split_at_checked(entry.images) else {
            return Projection::empty(INVALID);
        };
        image_ids = rest;
        // Apply the transition before projecting the status search term.
        if record.recovery && entry.running {
            parts.push(emit(turn, Interrupt));
        }
        parts.extend([TargetTerm, StatusTerm].map(|field| emit(turn, field)));
        for (image, present) in images.iter().enumerate() {
            if *present {
                parts.push(Part {
                    turn,
                    image,
                    field: Image,
                });
            }
        }
        if turn != 0 {
            parts.push(emit(turn, Paragraph));
        }
        parts.extend([Prompt, Line, Answer, Line, Failure].map(|field| emit(turn, field)));
    }
    if !image_ids.is_empty() {
        return Projection::empty(INVALID);
    }
    Projection {
        count: parts.len(),
        parts: Box::into_raw(parts.into_boxed_slice()).cast(),
        created,
        last_used,
        result: SAVE,
    }
}

/// # Safety
/// The host holds both initialized arrays for this call. Images are flattened
/// in turn order. Release the returned projection exactly once.
pub unsafe fn andthen_chat_record(
    record: Record,
    turns: *const Turn,
    count: usize,
    has_id: *const bool,
    image_count: usize,
) -> Projection {
    if (count != 0 && turns.is_null())
        || count > isize::MAX as usize / size_of::<Turn>()
        || (image_count != 0 && has_id.is_null())
        || image_count > isize::MAX as usize
    {
        return Projection::empty(INVALID);
    }
    let rows = if count == 0 {
        &[]
    } else {
        unsafe { slice::from_raw_parts(turns, count) }
    };
    let images = if image_count == 0 {
        &[]
    } else {
        unsafe { slice::from_raw_parts(has_id, image_count) }
    };
    project(record, rows, images)
}

/// # Safety
/// The projection must be unmodified and not previously released.
pub unsafe fn andthen_chat_record_release(projection: Projection) {
    if !projection.parts.is_null() {
        let parts = ptr::slice_from_raw_parts_mut(projection.parts.cast_mut(), projection.count);
        unsafe { drop(Box::from_raw(parts)) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Field::*;

    fn header() -> Record {
        let id = TurnId { bytes: [1; 16] };
        Record {
            id,
            stored_id: id,
            stored_created: 20.,
            now: 99.,
            stored: false,
            conversation: true,
            recovery: false,
        }
    }

    fn turn(created: f64, images: usize, running: bool) -> Turn {
        Turn {
            created,
            images,
            running,
        }
    }

    fn collect(
        header: Record,
        turns: &[Turn],
        present: &[bool],
    ) -> (f64, f64, Vec<(Field, usize, usize)>) {
        let plan = unsafe {
            andthen_chat_record(
                header,
                turns.as_ptr(),
                turns.len(),
                present.as_ptr(),
                present.len(),
            )
        };
        assert_eq!(plan.result, SAVE);
        let entries = unsafe { slice::from_raw_parts(plan.parts, plan.count) };
        let result = (
            plan.created,
            plan.last_used,
            entries.iter().map(|p| (p.field, p.turn, p.image)).collect(),
        );
        unsafe { andthen_chat_record_release(plan) };
        result
    }

    #[test]
    fn transcript_order_retains_empty_failures_and_repeated_attachments() {
        let (created, last, parts) = collect(
            header(),
            &[turn(41., 3, true), turn(37., 1, false)],
            &[true, false, true, true],
        );
        // Timestamps follow durable turn order, including clock adjustments.
        assert_eq!((created, last), (41., 37.));
        assert_eq!(
            parts.iter().map(|p| p.0).collect::<Vec<_>>(),
            [
                Title, Source, NameTerm, BodyTerm, OriginTerm, TargetTerm, StatusTerm, Image,
                Image, Prompt, Line, Answer, Line, Failure, TargetTerm, StatusTerm, Image,
                Paragraph, Prompt, Line, Answer, Line, Failure
            ]
        );
        assert_eq!(
            parts
                .into_iter()
                .filter(|p| p.0 == Image)
                .collect::<Vec<_>>(),
            [(Image, 0, 0), (Image, 0, 2), (Image, 1, 0)]
        );
    }

    #[test]
    fn recovery_repairs_running_turns_before_indexing_and_keeps_user_title() {
        let record = Record {
            stored: true,
            recovery: true,
            ..header()
        };
        let (created, last, parts) = collect(
            record,
            &[turn(1., 0, true), turn(2., 0, false), turn(3., 0, true)],
            &[],
        );
        assert_eq!((created, last), (20., 3.));
        assert_eq!(
            parts
                .into_iter()
                .filter(|p| matches!(p.0, Title | Interrupt | StatusTerm))
                .collect::<Vec<_>>(),
            [
                (Interrupt, 0, 0),
                (StatusTerm, 0, 0),
                (StatusTerm, 1, 0),
                (Interrupt, 2, 0),
                (StatusTerm, 2, 0)
            ]
        );
        assert_eq!(project(record, &[turn(2., 0, false)], &[]).result, SKIP);
        let mismatched = Record {
            stored_id: TurnId { bytes: [2; 16] },
            ..record
        };
        assert_eq!(
            project(mismatched, &[turn(3., 0, true)], &[]).result,
            INVALID
        );
        assert_eq!(
            project(
                Record {
                    conversation: false,
                    ..record
                },
                &[turn(3., 0, true)],
                &[]
            )
            .result,
            INVALID
        );
    }

    #[test]
    fn empty_and_misaligned_records() {
        let (created, last, parts) = collect(header(), &[], &[]);
        assert_eq!((created, last), (99., 99.));
        assert_eq!(parts.len(), 5);
        let (created, last, _) = collect(
            Record {
                stored: true,
                ..header()
            },
            &[],
            &[],
        );
        assert_eq!((created, last), (20., 20.));
        assert_eq!(project(header(), &[turn(1., 1, true)], &[]).result, INVALID);
        assert_eq!(project(header(), &[], &[true]).result, INVALID);
    }
}
