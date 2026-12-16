//! JPEG encoding for captured frames.
//!
//! Frames with at least two MCU rows are split at an MCU-row boundary and encoded in two
//! halves on two threads; the two entropy-coded strips are joined into one valid JPEG
//! scan with a restart marker (DRI + RST0) at the split, which resets the DC prediction
//! exactly as the second encoder assumed. Smaller frames and single-core machines use
//! one encode call. The result decodes to the same pixels as the single-threaded encode.

use jpeg_encoder::{ColorType, Encoder};

use crate::error::CaptureError;

/// A JPEG header location parsed from a baseline stream.
struct HeaderInfo {
    /// Offset of the SOF0 marker (`FF C0`).
    sof_start: usize,
    /// Offset of the SOS marker (`FF DA`).
    sos_start: usize,
    /// Offset just past the SOS segment, where entropy-coded data starts.
    entropy_start: usize,
}

/// Parses marker segments from SOI up to the start of scan data.
fn parse_header(bytes: &[u8]) -> Option<HeaderInfo> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut i = 2;
    let mut sof_start = None;
    loop {
        if i >= bytes.len() || bytes[i] != 0xFF {
            return None;
        }
        let marker_ff = i;
        while i < bytes.len() && bytes[i] == 0xFF {
            i += 1;
        }
        if i >= bytes.len() {
            return None;
        }
        let marker = bytes[i];
        i += 1;
        if marker == 0xDA {
            if i + 2 > bytes.len() {
                return None;
            }
            let length = usize::from(u16::from_be_bytes([bytes[i], bytes[i + 1]]));
            if length < 2 {
                return None;
            }
            let entropy_start = i.checked_add(length)?;
            if entropy_start > bytes.len() {
                return None;
            }
            return Some(HeaderInfo {
                sof_start: sof_start?,
                sos_start: marker_ff,
                entropy_start,
            });
        }
        // Standalone markers without a length field.
        if marker == 0x01 || (0xD0..=0xD9).contains(&marker) {
            continue;
        }
        if i + 2 > bytes.len() {
            return None;
        }
        let length = usize::from(u16::from_be_bytes([bytes[i], bytes[i + 1]]));
        if length < 2 {
            return None;
        }
        if marker == 0xC0 {
            sof_start = Some(marker_ff);
        }
        i = i.checked_add(length)?;
        if i > bytes.len() {
            return None;
        }
    }
}

/// Joins two independently encoded strips into one baseline JPEG scan.
///
/// `restart_interval` is the MCU count of the top strip: the decoder resets its DC
/// predictors after reading RST0 there, matching the bottom strip's fresh encoder.
fn stitch(top: &[u8], bottom: &[u8], height: u16, restart_interval: u16) -> Option<Vec<u8>> {
    let top_header = parse_header(top)?;
    let bottom_header = parse_header(bottom)?;
    if top.len() < top_header.entropy_start + 2
        || bottom.len() < bottom_header.entropy_start + 2
        || top[top.len() - 2..] != [0xFF, 0xD9]
        || bottom[bottom.len() - 2..] != [0xFF, 0xD9]
    {
        return None;
    }
    // The two headers are produced with identical settings; only the SOF height can
    // differ, so the top header layout applies to both.
    if top_header.entropy_start != bottom_header.entropy_start {
        return None;
    }
    let sof = top_header.sof_start;
    if top.len() < sof + 9 || top[sof] != 0xFF || top[sof + 1] != 0xC0 {
        return None;
    }

    let mut out = Vec::with_capacity(top.len() + bottom.len() + 10);
    out.extend_from_slice(&top[..top_header.sos_start]);
    // DRI: restart interval in MCUs.
    out.extend_from_slice(&[
        0xFF,
        0xDD,
        0x00,
        0x04,
        (restart_interval >> 8) as u8,
        restart_interval as u8,
    ]);
    out.extend_from_slice(&top[top_header.sos_start..top_header.entropy_start]);
    // SOF0 height (bytes 5..7 of the segment) becomes the full frame height.
    out[sof + 5] = (height >> 8) as u8;
    out[sof + 6] = height as u8;
    out.extend_from_slice(&top[top_header.entropy_start..top.len() - 2]);
    // RST0 resets DC prediction before the independently encoded bottom strip.
    out.extend_from_slice(&[0xFF, 0xD0]);
    out.extend_from_slice(&bottom[bottom_header.entropy_start..bottom.len() - 2]);
    out.extend_from_slice(&[0xFF, 0xD9]);
    Some(out)
}

/// Where to split the frame for two-thread encoding.
struct SplitPlan {
    /// Height of the top strip in pixels (a multiple of the MCU size).
    split_y: u32,
    /// Restart interval in MCUs (the top strip's MCU count).
    restart_interval: u16,
}

/// Plans a two-strip split when the top strip has at least as many MCU rows as the
/// bottom strip so only one restart marker is needed between them.
///
/// `jpeg-encoder` uses 4:2:0 MCUs (16×16 px) below quality 90 and 4:4:4 MCUs
/// (8×8 px) at quality 90 and above; the split must sit on an MCU-row boundary.
fn split_plan(width: u32, height: u32, quality: u8) -> Option<SplitPlan> {
    let mcu = if quality < 90 { 16u32 } else { 8u32 };
    let total_rows = height.div_ceil(mcu);
    if total_rows < 2 || width == 0 {
        return None;
    }
    let width_mcus = width.div_ceil(mcu);
    let top_rows = total_rows - total_rows / 2;
    let restart_interval = width_mcus.checked_mul(top_rows)?;
    let restart_interval = u16::try_from(restart_interval).ok()?;
    if restart_interval == 0 {
        return None;
    }
    let split_y = top_rows.checked_mul(mcu)?;
    if split_y >= height {
        return None;
    }
    Some(SplitPlan {
        split_y,
        restart_interval,
    })
}

fn encode_bgra(data: &[u8], width: u16, height: u16, quality: u8) -> Result<Vec<u8>, String> {
    let mut jpeg = Vec::with_capacity(64 * 1024);
    Encoder::new(&mut jpeg, quality)
        .encode(data, width, height, ColorType::Bgra)
        .map_err(|err| err.to_string())?;
    Ok(jpeg)
}

/// Encodes tightly packed BGRA pixels as a baseline JPEG using `jpeg-encoder`'s
/// quality-based chroma subsampling (4:2:0 below quality 90, 4:4:4 at 90 and above).
///
/// Returns [`CaptureError::InvalidFrame`] when dimensions or buffer length are invalid
/// and [`CaptureError::Processing`] when the encoder rejects the image.
pub(crate) fn encode_jpeg(
    bgra: &[u8],
    width: u32,
    height: u32,
    quality: u8,
) -> Result<Vec<u8>, CaptureError> {
    let width16 = u16::try_from(width)
        .map_err(|_| CaptureError::InvalidFrame("frame is wider than JPEG allows".to_owned()))?;
    let height16 = u16::try_from(height)
        .map_err(|_| CaptureError::InvalidFrame("frame is taller than JPEG allows".to_owned()))?;
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| CaptureError::InvalidFrame("frame dimensions overflow".to_owned()))?;
    if width == 0 || height == 0 || bgra.len() < expected {
        return Err(CaptureError::InvalidFrame(format!(
            "expected {width}x{height} BGRA pixels ({expected} bytes), got {} bytes",
            bgra.len()
        )));
    }
    let quality = quality.clamp(1, 100);
    let multi_core = std::thread::available_parallelism().is_ok_and(|count| count.get() > 1);
    if multi_core {
        if let Some(plan) = split_plan(width, height, quality) {
            let row_bytes = width as usize * 4;
            let split_offset = plan.split_y as usize * row_bytes;
            let (top_data, bottom_data) = bgra.split_at(split_offset);
            let bottom_height = height - plan.split_y;
            let (top, bottom) = std::thread::scope(|scope| {
                let bottom_handle = std::thread::Builder::new()
                    .name("jarvis-jpeg".to_owned())
                    .spawn_scoped(scope, || {
                        encode_bgra(bottom_data, width16, bottom_height as u16, quality)
                    })
                    .ok();
                let top = encode_bgra(top_data, width16, plan.split_y as u16, quality);
                let bottom = match bottom_handle {
                    Some(handle) => handle
                        .join()
                        .unwrap_or_else(|_| Err("JPEG worker thread panicked".to_owned())),
                    None => encode_bgra(bottom_data, width16, bottom_height as u16, quality),
                };
                (top, bottom)
            });
            let top = top.map_err(CaptureError::Processing)?;
            let bottom = bottom.map_err(CaptureError::Processing)?;
            if let Some(jpeg) = stitch(&top, &bottom, height16, plan.restart_interval) {
                return Ok(jpeg);
            }
        }
    }
    encode_bgra(bgra, width16, height16, quality).map_err(CaptureError::Processing)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::ImageFormat;

    fn pattern(width: u32, height: u32) -> Vec<u8> {
        let mut state = 0x1234_5678u32;
        let mut out = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                let checker = if ((x / 7) + (y / 5)) % 2 == 0 { 1 } else { 0 };
                out.extend_from_slice(&[
                    (state & 0xFF) as u8,
                    (((state >> 8) & 0x7F) as u8).wrapping_add(checker * 90),
                    (((state >> 16) & 0xFF) as u8).wrapping_add((x & 0xFF) as u8),
                    255,
                ]);
            }
        }
        out
    }

    fn decode(jpeg: &[u8]) -> image::RgbImage {
        image::load_from_memory_with_format(jpeg, ImageFormat::Jpeg)
            .expect("encoded JPEG should decode")
            .to_rgb8()
    }

    fn single_encode(bgra: &[u8], width: u32, height: u32, quality: u8) -> Vec<u8> {
        let mut jpeg = Vec::new();
        Encoder::new(&mut jpeg, quality)
            .encode(bgra, width as u16, height as u16, ColorType::Bgra)
            .expect("single-threaded encode");
        jpeg
    }

    #[test]
    fn split_encode_decodes_like_single_threaded_encode() {
        for (width, height) in [
            (1280, 720),
            (192, 108),
            (101, 63),
            (65, 17),
            (33, 32),
            (64, 36),
            (32, 18),
        ] {
            let bgra = pattern(width, height);
            for quality in [40, 75, 90, 95] {
                let single = single_encode(&bgra, width, height, quality);
                let split = encode_jpeg(&bgra, width, height, quality)
                    .expect("split encode should succeed");
                assert!(
                    split.windows(4).any(|w| w == [0xFF, 0xDD, 0x00, 0x04]),
                    "{width}x{height} should use the restart-marker split"
                );
                let baseline = decode(&single);
                let joined = decode(&split);
                assert_eq!(
                    joined.dimensions(),
                    (width, height),
                    "{width}x{height} decoded dimensions"
                );
                assert_eq!(
                    joined.as_raw(),
                    baseline.as_raw(),
                    "{width}x{height} q{quality} decoded pixels differ"
                );
            }
        }
    }

    #[test]
    fn solid_frames_split_decode_cleanly() {
        for (width, height) in [(32, 18), (64, 36), (64, 4), (32, 2)] {
            for color in [[0u8, 0, 255, 255], [255, 255, 255, 255]] {
                let bgra = color.repeat((width * height) as usize);
                let split = encode_jpeg(&bgra, width, height, 90).expect("encode");
                let joined = decode(&split);
                let single = single_encode(&bgra, width, height, 90);
                let baseline = decode(&single);
                let mut bad = Vec::new();
                for y in 0..height {
                    for x in 0..width {
                        let a = joined.get_pixel(x, y).0;
                        let b = baseline.get_pixel(x, y).0;
                        if a != b {
                            bad.push((x, y, a, b));
                        }
                    }
                }
                assert!(
                    bad.is_empty(),
                    "{width}x{height} color {color:?}: {} differing pixels, first {:?}",
                    bad.len(),
                    &bad[..bad.len().min(5)]
                );
                let pixel = joined.get_pixel(width / 2, height / 2).0;
                for (got, want) in pixel.iter().zip([color[2], color[1], color[0]]) {
                    assert!(
                        got.abs_diff(want) <= 5,
                        "{width}x{height} pixel {pixel:?} differs from {color:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn tiny_and_invalid_frames_are_handled() {
        for (width, height) in [(16, 16), (17, 15), (5, 3), (1, 1)] {
            let bgra = pattern(width, height);
            let jpeg = encode_jpeg(&bgra, width, height, 75).expect("encode");
            assert_eq!(
                decode(&jpeg).dimensions(),
                (width, height),
                "{width}x{height}"
            );
        }
        assert!(matches!(
            encode_jpeg(&[0; 4], 0, 4, 75),
            Err(CaptureError::InvalidFrame(_))
        ));
        assert!(matches!(
            encode_jpeg(&[0; 4], 4, 4, 75),
            Err(CaptureError::InvalidFrame(_))
        ));
        assert!(matches!(
            encode_jpeg(&[0u8; 8 * 4 * 4], 70_000, 4, 75),
            Err(CaptureError::InvalidFrame(_))
        ));
    }

    #[test]
    fn split_plan_picks_a_whole_mcu_row_with_the_larger_half_first() {
        let plan = split_plan(1280, 720, 80).expect("720p splits");
        // 4:2:0: 45 MCU rows of 16 px: 23 top, 22 bottom; 80 MCUs per row.
        assert_eq!(plan.split_y, 23 * 16);
        assert_eq!(plan.restart_interval, 80 * 23);
        let plan = split_plan(1920, 1080, 80).expect("1080p splits");
        // 68 MCU rows: 34/34; 120 MCUs per row.
        assert_eq!(plan.split_y, 34 * 16);
        assert_eq!(plan.restart_interval, 120 * 34);
        let plan = split_plan(1280, 720, 90).expect("720p high quality splits");
        // 4:4:4: 90 MCU rows of 8 px: 45 top, 45 bottom; 160 MCUs per row.
        assert_eq!(plan.split_y, 45 * 8);
        assert_eq!(plan.restart_interval, 160 * 45);
        assert!(split_plan(1280, 16, 80).is_none());
        assert!(split_plan(1280, 0, 80).is_none());
    }
}
