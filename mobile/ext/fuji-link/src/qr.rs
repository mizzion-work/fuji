//! Reading the pairing code from a photo of the QR code Fuji shows.
//!
//! The camera only takes photos, so the app takes one and this finds the
//! QR code in it. A photo of a screen is large and often a little blurred:
//! the image is tried as it is, then scaled down, which also smooths moiré.

use std::path::Path;

use image::{GrayImage, imageops::FilterType};
use remote::Ticket;

const NOT_FOUND: &str = "No Fuji pairing code in that photo. Fill the frame with the QR code, or paste the code instead.";

/// The pairing code in the image file at `path`.
pub fn decode_file(path: &Path) -> Result<String, String> {
    let img = image::ImageReader::open(path)
        .map_err(|e| format!("Couldn't open the photo: {e}"))?
        .with_guessed_format()
        .map_err(|e| format!("Couldn't read the photo: {e}"))?
        .decode()
        .map_err(|e| format!("Couldn't read the photo: {e}"))?;
    decode(&img.to_luma8())
}

/// The pairing code in a greyscale image.
pub fn decode(img: &GrayImage) -> Result<String, String> {
    let mut other = false;
    for size in [0, 1200, 800] {
        let scaled;
        let img = if size == 0 || img.width().max(img.height()) <= size {
            if size != 0 {
                continue;
            }
            img
        } else {
            let (w, h) = (img.width(), img.height());
            let f = size as f32 / w.max(h) as f32;
            scaled = image::imageops::resize(
                img,
                ((w as f32 * f) as u32).max(1),
                ((h as f32 * f) as u32).max(1),
                FilterType::Triangle,
            );
            &scaled
        };
        let mut prepared = rqrr::PreparedImage::prepare_from_greyscale(
            img.width() as usize,
            img.height() as usize,
            |x, y| img.get_pixel(x as u32, y as u32).0[0],
        );
        for grid in prepared.detect_grids() {
            let Ok((_, text)) = grid.decode() else {
                continue;
            };
            if Ticket::decode(&text).is_ok() {
                return Ok(text.trim().to_string());
            }
            other = true;
        }
    }
    if other {
        Err("That QR code isn't a Fuji pairing code.".into())
    } else {
        Err(NOT_FOUND.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A QR code of `text` as Fuji would show it, `scale` pixels a module,
    /// with a quiet zone, inside a larger grey "photo".
    fn qr_image(text: &str, scale: u32) -> GrayImage {
        let code = qrcode::QrCode::new(text.as_bytes()).unwrap();
        let w = code.width() as u32;
        let colors = code.to_colors();
        let quiet = 4;
        let side = (w + quiet * 2) * scale;
        let pad = 300;
        let mut img = GrayImage::from_pixel(side + pad * 2, side + pad * 2, image::Luma([90]));
        for y in 0..side {
            for x in 0..side {
                let (mx, my) = (x / scale, y / scale);
                let dark = mx >= quiet
                    && my >= quiet
                    && mx < w + quiet
                    && my < w + quiet
                    && colors[((my - quiet) * w + (mx - quiet)) as usize] == qrcode::Color::Dark;
                img.put_pixel(x + pad, y + pad, image::Luma([if dark { 10 } else { 245 }]));
            }
        }
        img
    }

    fn ticket() -> String {
        Ticket {
            id: "ab".repeat(32),
            relay: Some("https://aps1-1.relay.n0.iroh.network./".into()),
            addrs: vec!["192.168.1.4:51000".into(), "[fe80::1]:51000".into()],
            secret: remote::ticket::new_secret(),
            name: "Mee's MacBook Pro".into(),
        }
        .encode()
    }

    #[test]
    fn reads_a_pairing_code() {
        let code = ticket();
        assert_eq!(decode(&qr_image(&code, 6)).unwrap(), code);
    }

    #[test]
    fn reads_it_from_a_large_photo_file() {
        let code = ticket();
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("photo.jpg");
        // 2000+ pixels a side, saved as a JPEG as the camera gives it.
        let img = qr_image(&code, 20);
        assert!(img.width() > 2000);
        img.save(&path).unwrap();
        assert_eq!(decode_file(&path).unwrap(), code);
    }

    #[test]
    fn other_qr_codes_and_no_code_are_told_apart() {
        let e = decode(&qr_image("https://example.com", 6)).unwrap_err();
        assert!(e.contains("isn't a Fuji pairing code"), "{e}");
        let blank = GrayImage::from_pixel(400, 300, image::Luma([200]));
        assert_eq!(decode(&blank).unwrap_err(), NOT_FOUND);
        let tmp = tempfile::tempdir().unwrap();
        assert!(decode_file(&tmp.path().join("missing.jpg")).is_err());
    }
}
