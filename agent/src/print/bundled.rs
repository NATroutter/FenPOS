//! The one image this agent ships with: the application's own logo, for the device test page.
//!
//! It is not an operator asset because the asset library holds the operator's own content, and
//! deleting a row from the Assets tab must not break a diagnostic that has nothing to do with
//! assets.
//!
//! Nothing here resamples a raster. The server's own ditherer reduced the logo once per bundled
//! paper width, so these are the bits the server would have synced for the same picture, and a
//! lookup matches a width exactly or finds nothing. Never the nearest width, never a scaled one.
//!
//! The file format is text, the same `.raster` files the server's tests pin:
//!
//! ```text
//! FPR1
//! <widthDots> <heightDots>
//! <base64 of the packed dots, over as many lines as it takes>
//! ```
//!
//! The dots are one bit per dot, most significant bit leftmost, each row padded to a whole byte,
//! a set bit meaning ink. Stating the size rather than inferring it from the packed length is
//! what lets the reader check the file against itself.

use super::images::printed_width_dots;
use crate::device::settings::Device;
use crate::markup::images::ImageResolver;
use crate::markup::model::Image;

/// What markup calls the bundled logo.
///
/// A legal asset slug, so nothing on this side stops an operator's asset from sharing it. The
/// server reserves the name and refuses to create or import an asset under it, which is what
/// keeps an operator's picture from being silently shadowed by this one.
pub const NAME: &str = "fenpos";

/// The first line of a bundled raster, naming the format and its version.
const MAGIC: &str = "FPR1";

/// Every bundled raster, by the printed width it was dithered for.
const RASTERS: [(u16, &str); 3] = [
    (
        384,
        include_str!("../../assets/bundled/fenpos-logo-384.raster"),
    ),
    (
        504,
        include_str!("../../assets/bundled/fenpos-logo-504.raster"),
    ),
    (
        576,
        include_str!("../../assets/bundled/fenpos-logo-576.raster"),
    ),
];

/// The bundled raster for one printed width, if there is one.
///
/// # Panics
///
/// Panics if a bundled raster is malformed. That is a broken build, not a missing image, and an
/// empty answer would be mistaken for "this agent does not hold that picture", which the test page
/// acts on.
pub fn raster(name: &str, width_dots: u16) -> Option<Image> {
    if name != NAME {
        return None;
    }
    let (_, text) = RASTERS.iter().find(|(width, _)| *width == width_dots)?;
    match parse(text) {
        Ok(image) => Some(image),
        Err(reason) => panic!("bundled raster fenpos-logo-{width_dots}.raster {reason}"),
    }
}

/// Builds a resolver over what this agent ships, for one device.
///
/// It answers only for [`NAME`], and only when the device's paper makes the asked share exactly a
/// bundled width.
pub fn for_device(device: &Device) -> impl ImageResolver + use<> {
    let columns = device.print.columns();
    move |name: &str, width_percent: u8| {
        u16::try_from(printed_width_dots(width_percent, columns))
            .ok()
            .and_then(|width| raster(name, width))
    }
}

/// Parses one bundled raster, saying what is wrong with it when it cannot.
fn parse(text: &str) -> Result<Image, String> {
    let mut lines = text.lines();

    if lines.next() != Some(MAGIC) {
        return Err(format!("does not start with {MAGIC}"));
    }

    let size: Vec<&str> = lines.next().unwrap_or("").trim().split(' ').collect();
    let [width, height] = size.as_slice() else {
        return Err("does not state a width and a height".to_string());
    };
    let width_dots = parse_size(width)?;
    let height_dots = parse_size(height)?;

    let encoded: String = lines.map(str::trim).collect();
    let packed = decode_base64(&encoded).ok_or("does not hold base64 dots")?;

    // The image constructor checks the packed length against the size, and a raster that fails it
    // would leave a printer consuming the rest of a job as image data. Letting it construct is the
    // check, rather than repeating it here.
    Image::new(width_dots, height_dots, packed)
        .map_err(|error| format!("is not a whole raster: {error}"))
}

fn parse_size(value: &str) -> Result<u32, String> {
    value
        .parse()
        .map_err(|_| format!("states a size that is not a number: {value}"))
}

/// Decodes standard base64, padding optional. A malformed body is refused rather than decoded in
/// part.
fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let body = text.trim_end_matches('=');
    let padding = text.len() - body.len();
    if padding > 2 || body.len() % 4 == 1 || (padding > 0 && !text.len().is_multiple_of(4)) {
        return None;
    }

    let mut out = Vec::with_capacity(body.len() / 4 * 3 + 2);
    let mut buffer: u32 = 0;
    let mut bits = 0;
    for byte in body.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        buffer = (buffer << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::{decode_base64, parse};

    #[test]
    fn decodes_base64_with_and_without_padding() {
        assert_eq!(decode_base64("TWFu").unwrap(), b"Man");
        assert_eq!(decode_base64("TWE=").unwrap(), b"Ma");
        assert_eq!(decode_base64("TWE").unwrap(), b"Ma");
        assert_eq!(decode_base64("TQ==").unwrap(), b"M");
        assert_eq!(decode_base64("").unwrap(), b"");
        assert!(decode_base64("TWF").is_some());
        assert!(decode_base64("T").is_none());
        assert!(decode_base64("TQ=").is_none());
        assert!(decode_base64("TW!u").is_none());
    }

    #[test]
    fn parses_a_raster_and_checks_it_against_its_size() {
        let image = parse("FPR1\n8 2\n  gA\nE=  \n").unwrap();
        assert_eq!(image.packed(), &[0x80, 0x01]);

        assert!(parse("FPR1\n8 2\ng*E=\n").unwrap_err().contains("base64"));

        assert!(parse("FPR2\n8 2\ngAE=\n").unwrap_err().contains("FPR1"));
        assert!(
            parse("FPR1\n8\ngAE=\n")
                .unwrap_err()
                .contains("width and a height")
        );
        assert!(
            parse("FPR1\n8 x\ngAE=\n")
                .unwrap_err()
                .contains("not a number")
        );
        assert!(
            parse("FPR1\n8 3\ngAE=\n")
                .unwrap_err()
                .contains("whole raster")
        );
    }
}
