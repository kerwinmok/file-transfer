use eframe::egui::{Color32, ColorImage};
use qrcodegen::{QrCode, QrCodeEcc};

/// Blank modules scanners need around the code.
const QUIET_ZONE: i32 = 4;

/// Draws the text as a qr code with one pixel per module.
pub fn render(text: &str) -> ColorImage {
    let code = QrCode::encode_text(text, QrCodeEcc::Medium).expect("link fits in a qr code");
    let side = code.size() + QUIET_ZONE * 2;
    let pixels = (0..side * side)
        .map(|i| {
            let (x, y) = (i % side - QUIET_ZONE, i / side - QUIET_ZONE);
            if code.get_module(x, y) {
                Color32::BLACK
            } else {
                Color32::WHITE
            }
        })
        .collect();
    ColorImage::new([side as usize, side as usize], pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_back_to_the_same_link() {
        let link = "http://192.168.100.200:8765/#k=AbCdEf0123456789AbCdEf0123456789";
        let image = render(link);
        let scale = 6;
        let side = image.resolution()[0];
        let mut scan =
            rqrr::PreparedImage::prepare_from_greyscale(side * scale, side * scale, |x, y| {
                image[(x / scale, y / scale)].r()
            });
        let (_, text) = scan.detect_grids()[0].decode().unwrap();
        assert_eq!(text, link);
    }
}
