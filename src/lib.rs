//! Controls a Canon EOS 5D Mark III over USB: live view, click-to-focus, manual
//! focus steps, 5x zoom, exposure settings and taking photos.
//!
//! It speaks the camera's own protocol and needs neither libgphoto2 nor any
//! other C library. It supports this one camera only.
//!
//! ```no_run
//! use eos_5d3::{Camera, FocusPoint};
//!
//! # fn main() -> eos_5d3::Result<()> {
//! let mut camera = Camera::connect()?;
//! camera.live_frame()?;
//! camera.autofocus_at(FocusPoint::new(0.5, 0.5))?;
//! while camera.is_autofocusing() {
//!     let _jpeg = camera.live_frame()?;
//! }
//! for photo in camera.take_photo()? {
//!     std::fs::write(format!("photo.{}", photo.extension), photo.data).unwrap();
//! }
//! camera.disconnect()
//! # }
//! ```

mod camera;
mod error;
mod events;
mod geometry;
mod ptp;
mod usb;
mod values;

pub use camera::{Camera, Choice, Direction, Exposure, Photo, Setting, SettingState, Step, Zoom};
pub use error::{Error, Result};
pub use geometry::{FocusPoint, BOX, PICTURE};
pub use usb::{is_connected, Transport, UsbTransport, PRODUCT_ID, VENDOR_ID};
