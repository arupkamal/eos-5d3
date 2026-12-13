//! Tries everything on the real camera and prints what happened.
//!
//!     cargo run --release --example camera_test -- <folder> [--photo] [--iso]
//!
//! Pictures go to the folder. `--photo` takes photos. `--iso` changes the ISO
//! and sets it back.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eos_5d3::{Camera, Direction, FocusPoint, Setting, Step, Zoom};

type AnyResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn main() -> AnyResult {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(folder) = args
        .first()
        .filter(|a| !a.starts_with("--"))
        .map(PathBuf::from)
    else {
        return Err("give a folder for the pictures".into());
    };
    let wants = |flag: &str| args.iter().any(|a| a == flag);
    std::fs::create_dir_all(&folder)?;

    let start = Instant::now();
    let mut camera = Camera::connect()?;
    println!("connected after {:.1} s", start.elapsed().as_secs_f64());
    println!("{}", describe(&mut camera)?);

    let first = camera.live_frame()?;
    println!(
        "first frame after {:.1} s, {} bytes",
        start.elapsed().as_secs_f64(),
        first.len()
    );
    stream(&mut camera, "1x", 5.0, &folder)?;

    println!("autofocus in the centre");
    camera.autofocus_at(FocusPoint::default())?;
    while camera.is_autofocusing() {
        camera.live_frame()?;
    }
    camera.set_zoom(Zoom::X5)?;
    stream(&mut camera, "5x", 3.0, &folder)?;

    // A sharper picture needs a bigger JPEG, which is a simple check that the
    // lens really moved.
    let size = |camera: &mut Camera| -> AnyResult<usize> {
        let until = Instant::now() + Duration::from_millis(700);
        let mut last = 0;
        while Instant::now() < until {
            last = camera.live_frame()?.len();
        }
        Ok(last)
    };
    println!("focused:            {:>7} bytes", size(&mut camera)?);
    for step in [Step::Small, Step::Medium, Step::Big] {
        for direction in [Direction::Nearer, Direction::Farther] {
            camera.nudge_focus(direction, step)?;
            let name = format!("{direction:?} {step:?}:");
            println!("{name:<19} {:>7} bytes", size(&mut camera)?);
        }
    }

    if wants("--iso") {
        let iso = camera.exposure()?.iso;
        let other = iso
            .choices
            .iter()
            .rev()
            .find(|c| c.code != iso.current.code)
            .cloned();
        if let Some(other) = other {
            camera.set(Setting::Iso, other.code)?;
            println!("ISO changed to {}", camera.exposure()?.iso.current.label);
            camera.set(Setting::Iso, iso.current.code)?;
            println!("ISO set back to {}", camera.exposure()?.iso.current.label);
        }
    }

    if wants("--photo") {
        let before = size(&mut camera)?;
        let start = Instant::now();
        for photo in camera.take_photo()? {
            let name = format!("photo.{}", photo.extension);
            std::fs::write(folder.join(&name), &photo.data)?;
            println!(
                "{name}: {} bytes, {:.1} s",
                photo.data.len(),
                start.elapsed().as_secs_f64()
            );
        }
        println!("zoom after the photo: {:?}", camera.zoom());
        println!(
            "live view size before {before}, after {}",
            size(&mut camera)?
        );
        stream(&mut camera, "after-photo", 1.0, &folder)?;
    }

    camera.set_zoom(Zoom::Full)?;
    stream(&mut camera, "1x-again", 1.0, &folder)?;
    camera.disconnect()?;
    println!("disconnected");

    let start = Instant::now();
    let mut camera = Camera::connect()?;
    camera.live_frame()?;
    println!(
        "second connection: first frame after {:.1} s",
        start.elapsed().as_secs_f64()
    );
    camera.disconnect()?;
    println!("all done");
    Ok(())
}

fn describe(camera: &mut Camera) -> AnyResult<String> {
    let e = camera.exposure()?;
    let show =
        |s: &eos_5d3::SettingState| format!("{} ({} choices)", s.current.label, s.choices.len());
    Ok(format!(
        "mode {}, ISO {}, aperture {}, shutter {}",
        e.mode,
        show(&e.iso),
        show(&e.aperture),
        show(&e.shutter)
    ))
}

fn stream(camera: &mut Camera, name: &str, seconds: f64, folder: &Path) -> AnyResult {
    let start = Instant::now();
    let (mut frames, mut broken, mut bytes) = (0u32, 0u32, 0usize);
    let mut last = Vec::new();
    while start.elapsed().as_secs_f64() < seconds {
        last = camera.live_frame()?;
        frames += 1;
        bytes += last.len();
        if !last.starts_with(&[0xff, 0xd8]) {
            broken += 1;
        }
    }
    std::fs::write(folder.join(format!("{name}.jpg")), &last)?;
    println!(
        "{name}: {:.1} frames/s, {broken} of {frames} with a bad start, {} KB each",
        frames as f64 / start.elapsed().as_secs_f64(),
        bytes / frames.max(1) as usize / 1024
    );
    Ok(())
}
