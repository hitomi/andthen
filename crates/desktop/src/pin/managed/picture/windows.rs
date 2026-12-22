//! WCS/ICM handles the device color transform. Profile lifetimes and all I/O
//! are confined to the background conversion; GPUI sees only straight sRGB.
use super::{Decoder, os, pins};
use image::{ImageDecoder, ImageReader, RgbaImage};
use std::{
    io::{Cursor, Read},
    path::{Path, PathBuf},
    ptr::null,
};
use windows_sys::Win32::UI::ColorSystem::*;

impl Decoder {
    pub fn copy(&self, image: &pins::ImageSource) -> bool {
        os::copy_pin(self.parent, &self.owner, image)
    }
}
#[derive(Clone, Copy)]
pub(super) struct Port;

impl Port {
    pub(super) fn profiles(self) -> Vec<String> {
        let Some(directory) = system_path(false) else {
            return vec![];
        };
        let Ok(files) = std::fs::read_dir(directory) else {
            return vec![];
        };
        let mut result: Vec<_> = files
            .flatten()
            .filter_map(|file| {
                let path = file.path();
                let mut header = [0; 128];
                if !file.file_type().ok()?.is_file() || !extension(&path) {
                    return None;
                }
                std::fs::File::open(&path)
                    .ok()?
                    .read_exact(&mut header)
                    .ok()?;
                device(&header)?;
                path.into_os_string().into_string().ok()
            })
            .collect();
        result.sort_unstable();
        result
    }
    pub(super) fn decode(self, bytes: &[u8], effect: Option<&str>) -> Option<RgbaImage> {
        let mut decoder = ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .ok()?
            .into_decoder()
            .ok()?;
        let (w, h) = decoder.dimensions();
        if !andthen_core::canvas::andthen_image_size_valid(w.into(), h.into())
            || decoder.total_bytes() > 384_000_000
        {
            return None;
        }
        let profile = decoder.icc_profile().ok().flatten();
        let orientation = decoder.orientation().ok()?;
        let mut image = image::DynamicImage::from_decoder(decoder).ok()?;
        image.apply_orientation(orientation);
        let mut pixels = image.into_rgba8();
        let proof = effect.filter(|p| *p != "gray");
        {
            // Decode errors or a stale profile may not masquerade as a proof.
            // The shared presentation code retries the original and clears it.
            if proof.is_some() {
                transform(&mut pixels, profile, proof)?;
            } else if let Some(profile) = profile {
                let mut normalized = pixels.clone();
                if transform(&mut normalized, Some(profile), None).is_some() {
                    pixels = normalized;
                }
            }
        }
        if effect == Some("gray") {
            pixels = image::DynamicImage::ImageRgba8(pixels)
                .grayscale()
                .into_rgba8();
        }
        Some(pixels)
    }
}

fn system_path(srgb: bool) -> Option<PathBuf> {
    let mut data = vec![0u16; 32768];
    let mut size = (data.len() * 2) as u32;
    // SAFETY: WCS receives a mutable UTF-16 buffer and its length in bytes.
    let ok = unsafe {
        if srgb {
            GetStandardColorSpaceProfileW(null(), LCS_sRGB as _, data.as_mut_ptr(), &mut size)
        } else {
            GetColorDirectoryW(null(), data.as_mut_ptr(), &mut size)
        }
    };
    if ok == 0 {
        return None;
    }
    let count = data.iter().position(|c| *c == 0)?;
    Some(PathBuf::from(String::from_utf16(&data[..count]).ok()?))
}

fn extension(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("icc") || ext.eq_ignore_ascii_case("icm"))
}

fn device(header: &[u8]) -> Option<BMFORMAT> {
    if header.len() < 128
        || &header[36..40] != b"acsp"
        || !matches!(&header[12..16], b"mntr" | b"prtr")
    {
        return None;
    }
    match &header[16..20] {
        b"RGB " => Some(BM_BGRTRIPLETS),
        b"CMYK" => Some(BM_CMYKQUADS),
        b"GRAY" => Some(BM_GRAY),
        _ => None,
    }
}
const MAX_ICC: usize = 32 * 1024 * 1024;
struct Profile(isize, Vec<u8>);
impl Drop for Profile {
    fn drop(&mut self) {
        // SAFETY: this guard uniquely owns the open profile and its backing data.
        unsafe {
            CloseColorProfile(self.0);
        }
    }
}
impl Profile {
    fn file(path: &Path) -> Option<Self> {
        if !path.is_absolute() || !extension(path) || !path.symlink_metadata().ok()?.is_file() {
            return None;
        }
        let mut bytes = Vec::new();
        std::fs::File::open(path)
            .ok()?
            .take(MAX_ICC as u64 + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        device(&bytes)?;
        Self::memory(bytes)
    }
    fn memory(mut bytes: Vec<u8>) -> Option<Self> {
        if !(128..=MAX_ICC).contains(&bytes.len()) || &bytes[36..40] != b"acsp" {
            return None;
        }
        let data = PROFILE {
            dwType: PROFILE_MEMBUFFER,
            pProfileData: bytes.as_mut_ptr().cast(),
            cbDataSize: bytes.len() as u32,
        };
        // SAFETY: PROFILE_MEMBUFFER is owned for the full handle lifetime.
        // Share mode and creation disposition are ignored for memory profiles.
        let h = unsafe { OpenColorProfileW(&data, PROFILE_READ, 1, 3) };
        if h == 0 {
            return None;
        }
        let profile = Self(h, bytes);
        let mut valid = 0;
        // SAFETY: valid is a caller-owned BOOL. The profile outlives this call.
        if unsafe { IsColorProfileValid(h, &mut valid) } == 0 || valid == 0 {
            return None;
        }
        Some(profile)
    }
}
struct Transform(isize);
impl Drop for Transform {
    fn drop(&mut self) {
        // SAFETY: one exclusive owner for each transform handle.
        unsafe {
            DeleteColorTransform(self.0);
        }
    }
}
impl Transform {
    fn new(from: &Profile, to: &Profile, intent: u32) -> Option<Self> {
        // SAFETY: both HPROFILEs and the intent are live, borrowed on this thread.
        let h = unsafe {
            CreateMultiProfileTransform(
                [from.0, to.0].as_ptr(),
                2,
                &intent,
                1,
                BEST_MODE,
                INDEX_DONT_CARE,
            )
        };
        (h != 0).then_some(Self(h))
    }
    fn map(&self, src: &Strip, dst: &mut Strip, w: u32, h: u32) -> Option<()> {
        let n = |s: &Strip| {
            s.stride as usize * h as usize <= s.bytes.len() && stride(w, s.mode) == s.stride
        };
        if !n(src) || !n(dst) {
            return None;
        }
        // SAFETY: checked padded row strides, disjoint input/output storage,
        // both images have at least h rows and no async callback is requested.
        let ok = unsafe {
            TranslateBitmapBits(
                self.0,
                src.bytes.as_ptr().cast(),
                src.mode,
                w,
                h,
                src.stride,
                dst.bytes.as_mut_ptr().cast(),
                dst.mode,
                dst.stride,
                None,
                0,
            )
        };
        (ok != 0).then_some(())
    }
}
struct Strip {
    bytes: Vec<u8>,
    stride: u32,
    mode: BMFORMAT,
}
fn stride(width: u32, mode: BMFORMAT) -> u32 {
    let channels = if mode == BM_GRAY {
        1
    } else if mode == BM_CMYKQUADS {
        4
    } else {
        3
    };
    (width * channels).next_multiple_of(4)
}
impl Strip {
    fn new(w: u32, h: u32, mode: BMFORMAT) -> Self {
        let stride = stride(w, mode);
        Self {
            bytes: vec![0; stride as usize * h as usize],
            stride,
            mode,
        }
    }
}

fn transform(
    pixels: &mut RgbaImage,
    embedded: Option<Vec<u8>>,
    target: Option<&str>,
) -> Option<()> {
    let srgb = Profile::file(&system_path(true)?)?;
    let input = embedded.map(Profile::memory);
    let source = match input.as_ref() {
        Some(Some(profile)) if &profile.1[16..20] == b"RGB " => profile,
        Some(_) => return None,
        None => &srgb,
    };
    let proof = match target {
        Some(path) => Some(Profile::file(Path::new(path))?),
        None => None,
    };
    let dest = proof.as_ref().unwrap_or(&srgb);
    let to_device = Transform::new(source, dest, INTENT_RELATIVE_COLORIMETRIC)?;
    let simulate = match &proof {
        Some(p) => Some(Transform::new(p, &srgb, INTENT_ABSOLUTE_COLORIMETRIC)?),
        None => None,
    };
    // Convert bounded strips. Windows spells packed bytes in RGB order
    // BM_BGRTRIPLETS. Straight alpha is not part of the device transform.
    let (w, h) = pixels.dimensions();
    let rows = h.min(32);
    let mut rgb = Strip::new(w, rows, BM_BGRTRIPLETS);
    let mut device = Strip::new(w, rows, device(&dest.1)?);
    let line = w as usize * 4;
    for block in pixels.chunks_mut(rows as usize * line) {
        let n = (block.len() / line) as u32;
        for (source, out) in block
            .chunks_exact(line)
            .zip(rgb.bytes.chunks_mut(rgb.stride as usize))
        {
            for (p, q) in source
                .as_chunks::<4>()
                .0
                .iter()
                .zip(out.as_chunks_mut::<3>().0)
            {
                q.copy_from_slice(&p[..3]);
            }
        }
        to_device.map(&rgb, &mut device, w, n)?;
        let out = if let Some(back) = &simulate {
            back.map(&device, &mut rgb, w, n)?;
            &rgb
        } else {
            &device
        };
        for (out, row) in out
            .bytes
            .chunks(out.stride as usize)
            .zip(block.chunks_exact_mut(line))
        {
            for (p, q) in out
                .as_chunks::<3>()
                .0
                .iter()
                .zip(row.as_chunks_mut::<4>().0)
            {
                q[..3].copy_from_slice(p);
            }
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn proof_accepts_device_profiles_only_and_preserves_alpha() {
        let path = system_path(true).unwrap();
        let profile = Profile::file(&path).unwrap();
        let mut invalid = profile.1.clone();
        invalid[12..16].copy_from_slice(b"link");
        assert!(device(&invalid).is_none());
        let mut data = RgbaImage::from_fn(7, 33, |x, y| image::Rgba([210, 55, 21, (x * y) as u8]));
        transform(&mut data, None, path.to_str()).unwrap();
        for (x, y, p) in data.enumerate_pixels() {
            assert!(p.0[0] > p.0[2]);
            assert_eq!(p.0[3], (x * y) as u8);
        }
    }
}
