//! Where the focus point is, in the camera's coordinates.

/// The camera counts 5760 x 3840 over the whole picture.
pub const PICTURE: (u32, u32) = (5760, 3840);
/// Part of the picture that fills a magnified frame, and the focus frame's size.
pub const BOX: (u32, u32) = (1152, 768);

/// The focus frame. The camera wants its top left corner, so it cannot be
/// centred on the very edge of the picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FocusPoint {
    pub(crate) x: u32,
    pub(crate) y: u32,
}

impl FocusPoint {
    /// The frame around a spot, given as fractions (0 to 1) of the whole picture.
    pub fn new(x: f64, y: f64) -> Self {
        let corner = |at: f64, whole: u32, frame: u32| {
            let at = if at.is_finite() { at } else { 0.5 };
            (at * whole as f64 - frame as f64 / 2.0)
                .round()
                .clamp(0.0, (whole - frame) as f64) as u32
        };
        FocusPoint {
            x: corner(x, PICTURE.0, BOX.0),
            y: corner(y, PICTURE.1, BOX.1),
        }
    }

    /// Where the frame's centre really is. Draw the focus frame around this.
    pub fn centre(&self) -> (f64, f64) {
        (
            (self.x + BOX.0 / 2) as f64 / PICTURE.0 as f64,
            (self.y + BOX.1 / 2) as f64 / PICTURE.1 as f64,
        )
    }

    /// The focus point for a click at `(x, y)` (fractions of the view) while the
    /// view shows `1 / zoom` of the picture around this point.
    pub fn clicked(&self, x: f64, y: f64, zoom: f64) -> Self {
        let (cx, cy) = self.centre();
        FocusPoint::new(
            (cx + (x - 0.5) / zoom).clamp(0.0, 1.0),
            (cy + (y - 0.5) / zoom).clamp(0.0, 1.0),
        )
    }
}

impl Default for FocusPoint {
    fn default() -> Self {
        FocusPoint::new(0.5, 0.5)
    }
}
