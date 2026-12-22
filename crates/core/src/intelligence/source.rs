//! Check the exact materials used by a first submission while the library's
//! transaction is open. A retry already owns a frozen conversation snapshot.

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Fields {
    pub primary: bool,
    pub has_text: bool,
    pub temporary_ocr: bool,
    pub image: bool,
    pub ocr: bool,
    pub text: bool,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Image {
    pub linked: bool,
    pub has_id: bool,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Query {
    pub image: usize,
    pub primary: bool,
    pub compare_ocr: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Observation {
    pub version: isize,
    pub expected: isize,
    pub found: bool,
    pub has_expected: bool,
    pub has_image: bool,
    pub same_image: bool,
    pub same_markup: bool,
    pub has_ocr: bool,
    pub same_text: bool,
    pub same_ocr: bool,
}

impl Observation {
    fn current(&self) -> bool {
        self.found && self.has_expected && self.version == self.expected
    }
}

#[repr(C)]
#[derive(PartialEq, Eq, Debug)]
pub struct Decision {
    pub image: usize,
    pub result: u32,
}

pub const READY: u32 = 0;
pub const STALE_IMAGE: u32 = 1;
pub const STALE_ORIGIN: u32 = 2;
pub const STALE_OCR: u32 = 3;
pub const READ_FAILED: u32 = 4;

pub fn verify(
    fields: Fields,
    images: &[Image],
    mut observe: impl FnMut(Query) -> Option<Observation>,
) -> Decision {
    let decision = |result| Decision { image: 0, result };
    if fields.image || fields.ocr {
        for (image, row) in images.iter().enumerate().filter(|(_, entry)| entry.linked) {
            let Some(record) = observe(Query {
                image,
                primary: false,
                compare_ocr: false,
            }) else {
                return decision(READ_FAILED);
            };
            // The annotation payload may protect redacted material, so even a
            // same-version record must match the original markup byte for byte.
            if !record.current()
                || record.has_image != row.has_id
                || !record.same_image
                || !record.same_markup
            {
                return Decision {
                    image,
                    result: STALE_IMAGE,
                };
            }
        }
    }
    if !fields.primary {
        return decision(READY);
    }
    let source = images.iter().position(|row| row.has_id);
    let from_ocr = fields.text && fields.has_text && source.is_none();
    let check_ocr = from_ocr || fields.ocr;
    if !check_ocr && !(fields.image && source.is_some()) {
        return decision(READY);
    }
    let Some(record) = observe(Query {
        image: source.unwrap_or(images.len()),
        primary: true,
        compare_ocr: check_ocr,
    }) else {
        return decision(READ_FAILED);
    };
    if !record.current() || !record.has_image || (source.is_some() && !record.same_image) {
        return decision(STALE_ORIGIN);
    }
    if !check_ocr {
        return decision(READY);
    }
    // A preview can precede catalog OCR only for a still-attached source.
    // Once a result exists, require exact UTF-8, including combining marks.
    if fields.ocr && fields.temporary_ocr && source.is_some() && !record.has_ocr {
        return decision(READY);
    }
    if !record.has_ocr || (from_ocr && !record.same_text) || (fields.ocr && !record.same_ocr) {
        return decision(STALE_OCR);
    }
    decision(READY)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINKED: Image = Image {
        linked: true,
        has_id: true,
    };
    const FRESH: Observation = Observation {
        version: 5,
        expected: 5,
        found: true,
        has_expected: true,
        has_image: true,
        same_image: true,
        same_markup: true,
        has_ocr: true,
        same_text: true,
        same_ocr: true,
    };

    #[test]
    fn source_reader_probes_only_referenced_fields_and_stops_on_io_error() {
        let fields = Fields {
            primary: true,
            ocr: true,
            ..Fields::default()
        };
        let rows = [
            Image {
                linked: false,
                has_id: false,
            },
            LINKED,
        ];
        let mut calls = Vec::<(bool, usize, bool)>::new();
        let verdict = verify(fields, &rows, |query| {
            calls.push((query.primary, query.image, query.compare_ocr));
            (!query.primary).then_some(FRESH)
        });
        assert_eq!(verdict.result, READ_FAILED);
        assert_eq!(calls, [(false, 1, false), (true, 1, true)]);
    }

    #[test]
    fn markup_and_version_protect_every_attached_source_before_ocr() {
        let fields = Fields {
            primary: true,
            ocr: true,
            ..Fields::default()
        };
        let batch = [
            LINKED,
            Image {
                linked: false,
                has_id: false,
            },
            LINKED,
        ];
        for stale in [
            Observation {
                same_markup: false,
                ..FRESH
            },
            Observation {
                same_image: false,
                ..FRESH
            },
            Observation {
                version: 6,
                ..FRESH
            },
            Observation {
                has_expected: false,
                ..FRESH
            },
            Observation::default(),
        ] {
            let result = verify(fields, &batch, |query| {
                assert!(!query.primary && !query.compare_ocr);
                assert_ne!(query.image, 1);
                Some(if query.image == 0 { FRESH } else { stale })
            });
            assert_eq!(
                result,
                Decision {
                    image: 2,
                    result: STALE_IMAGE
                }
            );
        }
    }

    #[test]
    fn independent_text_requires_matching_ocr_even_for_temporary_previews() {
        let input = Fields {
            primary: true,
            text: true,
            has_text: true,
            temporary_ocr: true,
            ..Fields::default()
        };
        let result = |fields, record| {
            verify(fields, &[], |query| {
                assert!(query.primary && query.compare_ocr);
                Some(record)
            })
            .result
        };
        assert_eq!(result(input, FRESH), READY);
        assert_eq!(
            result(
                input,
                Observation {
                    same_text: false,
                    ..FRESH
                }
            ),
            STALE_OCR
        );
        assert_eq!(
            result(
                input,
                Observation {
                    has_ocr: false,
                    ..FRESH
                }
            ),
            STALE_OCR
        );
        assert_eq!(
            result(
                input,
                Observation {
                    version: 6,
                    ..FRESH
                }
            ),
            STALE_ORIGIN
        );
        assert_eq!(
            result(
                Fields { ocr: true, ..input },
                Observation {
                    same_ocr: false,
                    ..FRESH
                }
            ),
            STALE_OCR
        );
        assert_eq!(verify(input, &[], |_| None).result, READ_FAILED);
    }

    #[test]
    fn attached_preview_can_precede_but_not_override_saved_ocr() {
        let input = Fields {
            primary: true,
            ocr: true,
            temporary_ocr: true,
            ..Fields::default()
        };
        let result = |fields, record| {
            verify(fields, &[LINKED], |query| {
                assert_eq!(query.image, 0);
                Some(if query.primary { record } else { FRESH })
            })
            .result
        };
        let pending = Observation {
            has_ocr: false,
            ..FRESH
        };
        assert_eq!(result(input, pending), READY);
        assert_eq!(
            result(
                Fields {
                    temporary_ocr: false,
                    ..input
                },
                pending
            ),
            STALE_OCR
        );
        assert_eq!(
            result(
                input,
                Observation {
                    same_ocr: false,
                    ..FRESH
                }
            ),
            STALE_OCR
        );
        assert_eq!(
            result(
                input,
                Observation {
                    same_image: false,
                    ..FRESH
                }
            ),
            STALE_ORIGIN
        );
        let image_only = Fields {
            image: true,
            ocr: false,
            ..input
        };
        assert_eq!(result(image_only, pending), READY);
        assert_eq!(
            verify(
                Fields {
                    primary: true,
                    ..Fields::default()
                },
                &[LINKED],
                |_| unreachable!()
            )
            .result,
            READY
        );
    }
}
