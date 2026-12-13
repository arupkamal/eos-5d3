# eos-5d3

A Rust library that controls a **Canon EOS 5D Mark III** over USB. It speaks the
camera's own protocol and needs no libgphoto2 or other C library.

It does what [5D III Remote](https://github.com/arupkamal/5d-iii-remote) needs,
and only for this camera:

- live view at 30 frames per second, and 5x zoom
- autofocus at any point, and small, medium and big focus steps
- reading the mode dial; reading and changing ISO, aperture and shutter speed
- taking photos straight to the computer (RAW, JPEG or both)

5D III Remote itself does not use this library yet. It still uses libgphoto2.

## Use

In your project's `Cargo.toml`:

```toml
[dependencies]
eos-5d3 = { git = "https://github.com/arupkamal/eos-5d3" }
```

```rust
use eos_5d3::{Camera, Direction, FocusPoint, Setting, Step, Zoom};

let mut camera = Camera::connect()?;
let jpeg = camera.live_frame()?;                    // starts live view

camera.autofocus_at(FocusPoint::new(0.3, 0.5))?;    // fractions of the picture
camera.set_zoom(Zoom::X5)?;
camera.nudge_focus(Direction::Nearer, Step::Small)?;

let iso = camera.exposure()?.iso;
camera.set(Setting::Iso, iso.choices[0].code)?;

for photo in camera.take_photo()? {
    std::fs::write(format!("photo.{}", photo.extension), photo.data)?;
}
camera.disconnect()?;
```

- Use the camera from one thread.
- While live view is on, call `live_frame` continuously. That also ends autofocus
  after its two seconds and keeps the camera awake.
- `take_photo` blocks for about 3 seconds plus the exposure time. It does not
  move the lens.
- After an error with `is_fatal()`, drop the camera and connect again.
- Aperture and shutter labels can repeat (two codes for "1/10"), so settings are
  changed by code, not by label.

The camera needs the lens switch on AF and the live view AF method
"FlexiZone - Single".

## Try it

```bash
cargo test
cargo run --release --example camera_test -- /tmp/camera-test --photo --iso
```

The first needs no camera. The second tries everything on the real one.

## Tested

On a real 5D Mark III with macOS on Apple silicon: connecting, live view, zoom,
autofocus, all focus steps, changing ISO, taking a RAW photo at 5x, reconnecting,
and recovering after the program was killed during live view.

Only with the simulated camera: RAW + JPEG, a pulled cable.

Not tested: changing aperture and shutter speed, JPEG only, exposures of many
seconds, Linux and Windows. Windows also needs the WinUSB driver for the camera;
see [section 5 of the Windows document](https://github.com/arupkamal/5d-iii-remote/blob/main/docs/WINDOWS_PROJECT.md).

## How it is built

| File | Job |
|---|---|
| `src/usb.rs` | USB connection, through the `nusb` crate |
| `src/ptp.rs` | PTP messages: command, data, response |
| `src/events.rs` | Canon's event list: settings and finished photos |
| `src/camera.rs` | The public `Camera` |
| `src/geometry.rs` | Focus point coordinates |
| `src/values.rs` | What the exposure codes mean |
| `tests/simulated.rs` | Tests against a simulated camera |

Two things differ from using libgphoto2:

- Live view frames arrive intact. Through libgphoto2, the first 32 bytes of many
  frames are damaged and the apps have to repair them.
- In Av mode the shutter speed reads as the metered time, not "auto".

On macOS, connecting stops the system's `ptpcamerad`, which would otherwise hold
the camera. macOS starts it again by itself.

## License

LGPL-2.1-or-later, see [LICENSE](LICENSE). The command numbers, data layouts and
value tables come from [libgphoto2](https://github.com/gphoto/libgphoto2), which
has the same license. Not affiliated with Canon.
