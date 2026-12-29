//! Alpaca ImageBytes v1. The last index changes fastest, so each
//! transmitted column becomes part of many rows. Read a strip at a time
//! straight into the frame's shared allocation. Never materialize an
//! Int32 image, a full HTTP buffer, or a JSON array.
//! [Alpaca API](https://ascom-standards.org/AlpacaDeveloper/ASCOMAlpacaAPIReference.html)
use capture_device::{DeviceError, Interrupt};
use std::io::Read;
use std::sync::Arc;

const HEADER: usize = 44;
const MAX_PIXELS: usize = 512 * 1024 * 1024 / 2;

fn invalid(message: impl std::fmt::Display) -> DeviceError {
    DeviceError::Failed(format!("Alpaca ImageBytes: {message}"))
}

pub(crate) fn read(
    mut input: impl Read,
    width: usize,
    height: usize,
    stop: &Interrupt,
) -> Result<Arc<[u16]>, DeviceError> {
    stop.check()?;
    let mut header = [0u8; HEADER];
    input.read_exact(&mut header).map_err(invalid)?;
    let word = |i: usize| u32::from_le_bytes(header[i..i + 4].try_into().unwrap()) as usize;
    if word(0) != 1 {
        return Err(invalid("Unsupported metadata version"));
    }
    if word(4) != 0 {
        return Err(invalid(format!("Camera error {}", word(4))));
    }
    if !(HEADER..=64 * 1024).contains(&word(16)) {
        return Err(invalid("Invalid pixel offset"));
    }
    if word(28) != 2 || word(40) != 0 {
        return Err(invalid("Select a raw two-dimensional image"));
    }
    if (word(32), word(36)) != (width, height) {
        return Err(invalid("Unexpected image size"));
    }
    let count = width
        .checked_mul(height)
        .filter(|n| (1..=MAX_PIXELS).contains(n))
        .ok_or_else(|| invalid("Invalid image size"))?;
    let ty = word(24);
    let size = match ty {
        6 => 1,
        1 | 8 => 2,
        2 | 9 => 4,
        _ => return Err(invalid("Select integer pixels")),
    };
    if !matches!(word(20), 1 | 2 | 6 | 8 | 9) {
        return Err(invalid("Unsupported source format"));
    }
    input
        .read_exact(&mut vec![0; word(16) - HEADER])
        .map_err(invalid)?;

    // Cap the temporary buffer even for a long strip or a corrupt camera.
    // A partial column is allowed. Most cameras fit 16 columns in 1 MiB.
    let per_strip = (height * 16).min(1024 * 1024 / size);
    let mut strip = vec![0; per_strip * size];
    let mut frame: Arc<[u16]> = std::iter::repeat_n(0, count).collect();
    let output = Arc::get_mut(&mut frame).unwrap();
    let mut at = 0;
    while at < count {
        stop.check()?;
        let n = (count - at).min(per_strip);
        let buf = &mut strip[..n * size];
        input.read_exact(buf).map_err(invalid)?;
        let (mut x, mut y) = (at / height, at % height);
        for b in buf.chunks_exact(size) {
            let value = match ty {
                6 => u16::from(b[0]),
                8 => u16::from_le_bytes([b[0], b[1]]),
                1 if b[1] < 128 => u16::from_le_bytes([b[0], b[1]]),
                2 | 9 if b[2] == 0 && b[3] == 0 => u16::from_le_bytes([b[0], b[1]]),
                _ => return Err(invalid("Pixel outside 0–65535")),
            };
            output[y * width + x] = value;
            y += 1;
            if y == height {
                y = 0;
                x += 1;
            }
        }
        at += n;
    }
    if input.read(&mut [0]).map_err(invalid)? != 0 {
        return Err(invalid("Trailing image data"));
    }
    stop.check()?;
    Ok(frame)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(ty: u32) -> Vec<u8> {
        let mut bytes: Vec<_> = [1, 0, 1, 1, 48, 2, ty, 2, 3, 2, 0, 0]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        let n = match ty {
            6 => 1,
            1 | 8 => 2,
            _ => 4,
        };
        for value in [1u32, 4, 2, 5, 3, 6] {
            bytes.extend(&value.to_le_bytes()[..n]);
        }
        bytes
    }

    #[test]
    fn transposes_non_square_strips_after_the_offset() {
        for ty in [1, 2, 6, 8, 9] {
            let raw = read(&image(ty)[..], 3, 2, &Interrupt::default()).unwrap();
            assert_eq!(&*raw, &[1, 2, 3, 4, 5, 6]);
        }
        let mut full = image(8);
        full[48..50].fill(255);
        assert_eq!(
            read(&full[..], 3, 2, &Interrupt::default()).unwrap()[0],
            65535
        );
    }

    #[test]
    fn rejects_bad_headers_excess_pixels_and_negative_adu() {
        let stop = Interrupt::default();
        for (offset, value) in [
            (0, 2),
            (4, 1),
            (16, 43),
            (20, 3),
            (24, 0),
            (28, 3),
            (32, u32::MAX),
            (36, 1),
            (40, 1),
            (48, 65536),
            (52, u32::MAX),
        ] {
            let mut bytes = image(2);
            bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            assert!(read(&bytes[..], 3, 2, &stop).is_err(), "offset {offset}");
        }
        let mut bytes = image(1);
        bytes[49] = 128;
        assert!(read(&bytes[..], 3, 2, &stop).is_err());
        let mut bytes = image(8);
        for end in 0..bytes.len() {
            assert!(read(&bytes[..end], 3, 2, &stop).is_err());
        }
        bytes.push(1);
        assert!(read(&bytes[..], 3, 2, &stop).is_err());
        stop.raise();
        assert!(matches!(
            read(&image(8)[..], 3, 2, &stop),
            Err(DeviceError::Aborted(_))
        ));
    }
}
