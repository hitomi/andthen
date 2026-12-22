//! The work area of one invocation. Input leases already own their workspace
//! share. Decodes, row buffers and outputs also need a share until dropped.
use super::*;
use crate::script::Cancellation;
use image::ImageDecoder;
use std::io::{Cursor, Write};

pub(crate) const IMAGE_LIMIT: usize = 128 << 20;
pub(crate) const TEXT_LIMIT: usize = 16 << 20;
pub(crate) const OUTPUT_LIMIT: usize = 4096;
const PNG_LIMIT: usize = 64 << 20;
const CHUNK: usize = 16 << 10;

fn large() -> Error {
    Error::Rejected(Status::Forbidden(Reason::TooLarge))
}

pub(crate) fn size(width: u32, height: u32, channels: usize) -> Result<usize, Error> {
    let pixels = (width as usize)
        .checked_mul(height as usize)
        .ok_or_else(large)?;
    let bytes = pixels.checked_mul(channels).ok_or_else(large)?;
    if width.max(height) > 16384 || pixels == 0 || pixels > 16_777_216 || bytes > PNG_LIMIT {
        return Err(large());
    }
    Ok(bytes)
}

pub(crate) struct Pool {
    content: Content,
    cancel: Arc<Cancellation>,
    images: Arc<AtomicUsize>,
    text: Arc<AtomicUsize>,
    outputs: Arc<AtomicUsize>,
}

pub(crate) struct Allocation {
    local: Reservation,
    shared: Reservation,
}
impl Allocation {
    fn extend(&mut self, mut other: Self) {
        self.local.1 += std::mem::take(&mut other.local.1);
        self.shared.1 += std::mem::take(&mut other.shared.1);
    }
}

pub(crate) struct Encoded {
    pub(crate) png: Arc<[u8]>,
    pub(crate) _bytes: Allocation,
    pub(crate) _output: Reservation,
}

impl Pool {
    pub(crate) fn new(content: &Content, cancel: Arc<Cancellation>) -> Self {
        Self {
            content: content.clone(),
            cancel,
            images: Default::default(),
            text: Default::default(),
            outputs: Default::default(),
        }
    }

    pub(crate) fn check(&self) -> Result<(), Error> {
        if self.cancel.cancelled() {
            Err(Error::Stale)
        } else {
            Ok(())
        }
    }
    pub(crate) fn text_input(&self, len: usize) -> Result<Reservation, Error> {
        self.check()?;
        Reservation::take(&self.text, len, TEXT_LIMIT)
    }
    pub(crate) fn text(&self, len: usize) -> Result<Allocation, Error> {
        Ok(Allocation {
            local: self.text_input(len)?,
            shared: self.content.reserve_pixels(len)?,
        })
    }
    pub(crate) fn borrowed(&self, len: usize) -> Result<Reservation, Error> {
        self.check()?;
        Reservation::take(&self.images, len, IMAGE_LIMIT)
    }
    pub(crate) fn reserve(&self, len: usize) -> Result<Allocation, Error> {
        Ok(Allocation {
            local: self.borrowed(len)?,
            shared: self.content.reserve_pixels(len)?,
        })
    }
    pub(crate) fn output(&self) -> Result<Reservation, Error> {
        self.check()?;
        Reservation::take(&self.outputs, 1, OUTPUT_LIMIT)
            .map_err(|_| Error::OutputLimit(OUTPUT_LIMIT))
    }
    pub(crate) fn decode(&self, bytes: &[u8]) -> Result<(image::DynamicImage, Allocation), Error> {
        self.check()?;
        if bytes.len() > PNG_LIMIT {
            return Err(large());
        }
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(16384);
        limits.max_image_height = Some(16384);
        limits.max_alloc = Some(PNG_LIMIT as u64);
        let decoder = image::codecs::png::PngDecoder::with_limits(Cursor::new(bytes), limits)
            .map_err(|_| Error::Invalid)?;
        let (w, h) = decoder.dimensions();
        let bytes = size(w, h, decoder.color_type().bytes_per_pixel().into())?;
        let lease = self.reserve(bytes)?;
        let decoded = image::DynamicImage::from_decoder(decoder).map_err(|_| Error::Invalid)?;
        Ok((decoded, lease))
    }

    pub(crate) fn load(
        &self,
        mut read: impl FnMut(&mut dyn FnMut(bool, &[u8]) -> bool) -> Result<bool, Error>,
    ) -> Result<(Arc<[u8]>, Allocation), Error> {
        let mut out = Buffer::new(self, PNG_LIMIT)?;
        let mut error = None;
        let ready = read(&mut |reset, part| {
            if reset {
                out.bytes.clear();
            }
            match out.append(part) {
                Ok(()) => true,
                Err(e) => {
                    error = Some(e);
                    false
                }
            }
        });
        if let Some(e) = error {
            return Err(e);
        }
        if !ready? {
            return Err(Error::Missing);
        }
        out.finish(Ok(()))
    }
    pub(crate) fn seal(&self, masks: &[Rect]) -> Result<(Arc<[u8]>, Allocation), Error> {
        let mut out = Buffer::new(self, TEXT_LIMIT)?;
        let result = crate::input::archive::write_seal(masks, &mut out).map_err(|_| Error::Denied);
        out.finish(result)
    }

    /// Only the device's video-frame reader may supply an external raster.
    pub(crate) fn video_frame(&self, png: Arc<[u8]>) -> Result<Encoded, Error> {
        let slot = self.output()?;
        let held = self.reserve(png.len())?;
        self.decode(&png)?;
        Ok(Encoded {
            png,
            _bytes: held,
            _output: slot,
        })
    }

    /// Encode one row at a time. The png stream writer keeps previous, current
    /// and filtered rows plus a chunk. A Vec-backed whole-image encoder would
    /// allocate an unmetered intermediate compressed image before calling Write.
    pub(crate) fn png(
        &self,
        width: u32,
        height: u32,
        format: png::ColorType,
        draw: impl FnMut(u32, &mut [u8]),
    ) -> Result<Encoded, Error> {
        self.encode(self.output()?, width, height, format, draw)
    }
    pub(super) fn encode(
        &self,
        slot: Reservation,
        width: u32,
        height: u32,
        format: png::ColorType,
        mut draw: impl FnMut(u32, &mut [u8]),
    ) -> Result<Encoded, Error> {
        let stride = size(width, height, format.samples())? / height as usize;
        let mut out = Buffer::new(self, PNG_LIMIT)?;
        let result = (|| {
            let _rows = self.reserve(stride * 4 + CHUNK)?;
            let mut line = vec![0; stride];
            let mut encoder = png::Encoder::new(&mut out, width, height);
            encoder.set_color(format);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_compression(png::Compression::Fast);
            let mut writer = encoder.write_header().map_err(|_| Error::Invalid)?;
            let mut stream = writer
                .stream_writer_with_size(CHUNK)
                .map_err(|_| Error::Invalid)?;
            for y in 0..height {
                self.check()?;
                draw(y, &mut line);
                stream.write_all(&line).map_err(|_| Error::Invalid)?;
            }
            stream.finish().map_err(|_| Error::Invalid)?;
            writer.finish().map_err(|_| Error::Invalid)
        })();
        let (png, held) = out.finish(result)?;
        Ok(Encoded {
            png,
            _bytes: held,
            _output: slot,
        })
    }
}

struct Buffer<'a> {
    pool: &'a Pool,
    bytes: Vec<u8>,
    held: Allocation,
    limit: usize,
    failed: Option<Error>,
}
impl<'a> Buffer<'a> {
    fn new(pool: &'a Pool, limit: usize) -> Result<Self, Error> {
        Ok(Self {
            pool,
            limit,
            bytes: Vec::new(),
            held: pool.reserve(0)?,
            failed: None,
        })
    }
    fn finish(self, result: Result<(), Error>) -> Result<(Arc<[u8]>, Allocation), Error> {
        if let Some(error) = self.failed {
            return Err(error);
        }
        result?;
        // Arc<[u8]> briefly coexists with the encoder's Vec.
        let held = self.pool.reserve(self.bytes.len())?;
        Ok((self.bytes.into(), held))
    }
    fn append(&mut self, block: &[u8]) -> Result<(), Error> {
        self.pool.check()?;
        let target = self
            .bytes
            .len()
            .checked_add(block.len())
            .filter(|&n| n <= self.limit)
            .ok_or_else(large)?;
        if target > self.bytes.capacity() {
            let required = target - self.bytes.capacity();
            let preferred = required.max(CHUNK).min(self.limit - self.bytes.capacity());
            let (extra, charge) = match self.pool.reserve(preferred) {
                Ok(reserved) => (preferred, reserved),
                Err(_) => (required, self.pool.reserve(required)?),
            };
            self.bytes
                .try_reserve_exact(self.bytes.capacity() - self.bytes.len() + extra)
                .map_err(|_| large())?;
            self.held.extend(charge);
        }
        self.bytes.extend_from_slice(block);
        Ok(())
    }
}
impl Write for Buffer<'_> {
    fn write(&mut self, block: &[u8]) -> std::io::Result<usize> {
        if self.failed.is_none() {
            self.failed = self.append(block).err();
        }
        if self.failed.is_some() {
            return Err(std::io::Error::other("PNG output rejected"));
        }
        Ok(block.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn a6_limits_apply_before_each_row_append_and_workspace_loan() {
    assert_eq!(size(16384, 1024, 4), Ok(64 << 20));
    assert_eq!(size(16384, 1023, 4), Ok(16384 * 1023 * 4));
    for (w, h, n) in [
        (16385, 1, 1),
        (4096, 4097, 1),
        (1, 0, 4),
        (u32::MAX, u32::MAX, 8),
        (16384, 1024, 8),
    ] {
        assert_eq!(size(w, h, n), Err(large()));
    }
    let content = Content::default();
    let pool = Pool::new(&content, Default::default());
    let handlers = (0..4)
        .map(|_| content.enter_handler().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(content.enter_handler().err(), Some(large()));
    drop(handlers);
    let slots = (0..OUTPUT_LIMIT)
        .map(|_| pool.output().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(pool.output().err(), Some(Error::OutputLimit(OUTPUT_LIMIT)));
    drop(slots);
    let full = pool.reserve(IMAGE_LIMIT).unwrap();
    assert_eq!(pool.reserve(1).err(), Some(large()));
    let other = content.reserve_pixels(IMAGE_LIMIT).unwrap();
    assert_eq!(content.loaned_bytes(), 256 << 20);
    assert_eq!(content.reserve_pixels(1).err(), Some(large()));
    assert_eq!(pool.borrowed(usize::MAX).err(), Some(large()));
    drop((full, other));
    let generate = || pool.png(32, 8, png::ColorType::Rgba, |y, line| line.fill(y as u8));
    let image = generate().unwrap();
    let bytes = image.png.len();
    assert_eq!(content.loaned_bytes(), bytes);
    let expected_peak = CHUNK + 32 * 4 * 4 + bytes;
    drop(image);
    for delta in [-1, 0, 1] {
        let held = pool
            .reserve(
                (IMAGE_LIMIT - expected_peak)
                    .checked_add_signed(delta)
                    .unwrap(),
            )
            .unwrap();
        let result = generate();
        if delta == 1 {
            assert_eq!(result.err(), Some(large()));
        } else {
            assert!(result.is_ok());
            drop(result);
        }
        drop(held);
        assert_eq!(content.loaned_bytes(), 0);
    }
    let mut entered = false;
    let held = pool.reserve(IMAGE_LIMIT - CHUNK - 32 * 4 * 4 + 1).unwrap();
    assert_eq!(
        pool.png(32, 8, png::ColorType::Rgba, |_, _| entered = true)
            .err(),
        Some(large())
    );
    assert!(!entered);
    drop(held);
    let encoded = generate().unwrap();
    let held = pool.reserve(IMAGE_LIMIT - bytes - 32 * 8 * 4).unwrap();
    let decoded = pool.decode(&encoded.png).unwrap();
    assert_eq!(content.loaned_bytes(), IMAGE_LIMIT);
    drop(decoded);
    let over = pool.reserve(1).unwrap();
    assert_eq!(pool.decode(&encoded.png).err(), Some(large()));
    drop((held, over, encoded));
    let mut rows = 0;
    assert_eq!(
        pool.png(256, 256, png::ColorType::Rgba, |_, _| {
            rows += 1;
            pool.cancel.cancel();
        })
        .err(),
        Some(Error::Stale)
    );
    assert_eq!(rows, 1);
    assert_eq!(content.loaned_bytes(), 0);
    eprintln!(
        "A6 encoded={bytes} row+chunk={} peak={expected_peak} decoded=1024 workspace=268435456 released=0",
        CHUNK + 32 * 4 * 4
    );
}
