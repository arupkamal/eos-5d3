//! Runs the library against a simulated camera, including one that misbehaves.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Duration;

use eos_5d3::{Camera, Direction, Error, FocusPoint, Result, Setting, Step, Transport, Zoom};

const ISO: u32 = 0xd103;
const DESTINATION: u32 = 0xd11c;
const OUTPUT: u32 = 0xd1b0;

#[derive(Default)]
struct World {
    /// Commands received, with their parameters.
    log: Vec<(u16, Vec<u32>)>,
    /// Settings received.
    sets: Vec<(u32, u32)>,
    events: Vec<u8>,
    /// Transfers waiting to be read.
    outbox: VecDeque<Vec<u8>>,
    /// Photos the next shutter press delivers: format and contents.
    photos: Vec<(u16, Vec<u8>)>,
    stored: Vec<Vec<u8>>,
    /// This command answers "busy" this many times.
    busy: Option<(u16, u32)>,
    refuse_session: bool,
    refuse_full_press: bool,
    was_reset: bool,
    unplugged: bool,
    /// Cut answers into odd pieces, with empty packets between messages.
    fragment: bool,
}

type Shared = Rc<RefCell<World>>;

struct Simulated(Shared);

fn words(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn event(kind: u32, data: &[u8]) -> Vec<u8> {
    let mut e = words(&[8 + data.len() as u32, kind]);
    e.extend_from_slice(data);
    e
}

fn value(property: u32, value: u32) -> Vec<u8> {
    event(0xc189, &words(&[property, value]))
}

fn choices(property: u32, codes: &[u32]) -> Vec<u8> {
    let mut data = words(&[property, 3, codes.len() as u32]);
    data.extend(words(codes));
    event(0xc18a, &data)
}

const JPEG: &[u8] = &[0xff, 0xd8, 1, 2, 3, 0xff, 0xd9];

impl World {
    fn message(&mut self, kind: u16, code: u16, id: u32, data: &[u8]) {
        let mut m = words(&[12 + data.len() as u32]);
        m.extend(kind.to_le_bytes());
        m.extend(code.to_le_bytes());
        m.extend(id.to_le_bytes());
        m.extend_from_slice(data);
        if self.fragment {
            for piece in [&m[..5], &m[5..12], &m[12..]] {
                self.outbox.push_back(piece.to_vec());
            }
            self.outbox.push_back(Vec::new());
        } else {
            self.outbox.push_back(m);
        }
    }

    fn command(&mut self, op: u16, id: u32, p: Vec<u32>) {
        self.log.push((op, p.clone()));
        if let Some((busy, left)) = &mut self.busy {
            if *busy == op && *left > 0 {
                *left -= 1;
                return self.message(3, 0x2019, id, &[]);
            }
        }
        match op {
            0x1002 if self.refuse_session && !self.was_reset => {
                return self.message(3, 0x2002, id, &[]);
            }
            0x9128 if p[0] == 2 && self.refuse_full_press => {
                return self.message(3, 0x2002, id, &[]);
            }
            0x9116 => {
                let mut list = std::mem::take(&mut self.events);
                list.extend(words(&[8, 0]));
                self.message(2, op, id, &list);
            }
            0x9153 => {
                // A block of something else comes before the picture.
                let mut data = words(&[12, 5, 99]);
                data.extend(words(&[8 + JPEG.len() as u32, 1]));
                data.extend_from_slice(JPEG);
                data.extend(words(&[12, 6, 99]));
                self.message(2, op, id, &data);
            }
            0x9128 if p[0] == 2 => {
                for (format, contents) in std::mem::take(&mut self.photos) {
                    let handle = self.stored.len() as u32;
                    let size = contents.len() as u32;
                    self.stored.push(contents);
                    let data = words(&[handle, format as u32, 0, size, 0, 0]);
                    self.events.extend(event(0xc186, &data));
                }
            }
            0x101b => {
                let (at, length) = (p[1] as usize, p[2] as usize);
                let block = self.stored[p[0] as usize][at..at + length].to_vec();
                self.message(2, op, id, &block);
            }
            _ => {}
        }
        // Setting a value is answered after its data has arrived.
        if op != 0x9110 {
            self.message(3, 0x2001, id, &[]);
        }
    }
}

impl Transport for Simulated {
    fn send(&mut self, data: &[u8]) -> Result<()> {
        let mut w = self.0.borrow_mut();
        if w.unplugged {
            return Err(Error::Disconnected);
        }
        let word = |at: usize| u32::from_le_bytes(data[at..at + 4].try_into().unwrap());
        let kind = u16::from_le_bytes([data[4], data[5]]);
        let op = u16::from_le_bytes([data[6], data[7]]);
        assert_eq!(word(0) as usize, data.len());
        if kind == 1 {
            let params = (12..data.len()).step_by(4).map(word).collect();
            w.command(op, word(8), params);
        } else {
            let (property, new) = (word(16), word(20));
            w.sets.push((property, new));
            w.events.extend(value(property, new));
            w.message(3, 0x2001, word(8), &[]);
        }
        Ok(())
    }

    fn receive(&mut self, _: Duration) -> Result<Vec<u8>> {
        let mut w = self.0.borrow_mut();
        if w.unplugged {
            return Err(Error::Disconnected);
        }
        w.outbox.pop_front().ok_or(Error::Timeout)
    }

    fn reset(&mut self) -> Result<()> {
        let mut w = self.0.borrow_mut();
        w.was_reset = true;
        w.outbox.clear();
        Ok(())
    }
}

fn world() -> Shared {
    let mut w = World::default();
    for (property, start) in [
        (DESTINATION, 2),
        (0xd11b, 999),
        (OUTPUT, 0),
        (0xd1b1, 1),
        (0xd105, 2),
        (ISO, 0x55),
    ] {
        w.events.extend(value(property, start));
    }
    w.events.extend(value(0xd101, 0x40));
    w.events.extend(choices(ISO, &[0x48, 0x55, 0x60]));
    w.events.extend(choices(DESTINATION, &[2, 4]));
    Rc::new(RefCell::new(w))
}

fn connect(w: &Shared) -> Camera<Simulated> {
    Camera::with_transport(Simulated(w.clone())).unwrap()
}

fn sent(w: &Shared, op: u16) -> Vec<Vec<u32>> {
    w.borrow()
        .log
        .iter()
        .filter(|c| c.0 == op)
        .map(|c| c.1.clone())
        .collect()
}

#[test]
fn photos_go_to_the_computer_and_back_to_the_card_afterwards() {
    let w = world();
    let camera = connect(&w);
    assert_eq!(w.borrow().sets, [(DESTINATION, 4)]);
    camera.disconnect().unwrap();
    assert_eq!(w.borrow().sets.last(), Some(&(DESTINATION, 2)));
    assert_eq!(w.borrow().log.last().unwrap().0, 0x1003);
}

#[test]
fn dropping_the_camera_ends_live_view_and_the_session() {
    let w = world();
    let mut camera = connect(&w);
    camera.live_frame().unwrap();
    drop(camera);
    assert!(w.borrow().sets.contains(&(OUTPUT, 0)));
    assert_eq!(w.borrow().log.last().unwrap().0, 0x1003);
}

#[test]
fn live_view_starts_once_and_returns_only_the_picture() {
    let w = world();
    let mut camera = connect(&w);
    assert_eq!(camera.live_frame().unwrap(), JPEG);
    assert_eq!(camera.live_frame().unwrap(), JPEG);
    assert_eq!(
        w.borrow()
            .sets
            .iter()
            .filter(|s| **s == (OUTPUT, 2))
            .count(),
        1
    );
}

#[test]
fn messages_may_arrive_in_pieces() {
    let w = world();
    w.borrow_mut().fragment = true;
    let mut camera = connect(&w);
    assert_eq!(camera.live_frame().unwrap(), JPEG);
    assert_eq!(camera.exposure().unwrap().iso.current.label, "320");
}

#[test]
fn leftovers_of_an_earlier_command_are_skipped() {
    let w = world();
    let mut camera = connect(&w);
    w.borrow_mut().message(3, 0x2001, 1, &[]);
    assert_eq!(camera.live_frame().unwrap(), JPEG);
}

#[test]
fn a_stuck_session_is_reset() {
    let w = world();
    w.borrow_mut().refuse_session = true;
    let mut camera = connect(&w);
    assert!(w.borrow().was_reset);
    camera.live_frame().unwrap();
}

#[test]
fn a_crash_while_magnified_is_undone() {
    let w = world();
    w.borrow_mut().events.extend(value(OUTPUT, 2));
    let camera = connect(&w);
    assert_eq!(sent(&w, 0x9158), [[1]]);
    camera.disconnect().unwrap();
    assert!(w.borrow().sets.contains(&(OUTPUT, 0)));
}

#[test]
fn a_busy_camera_is_asked_again() {
    let w = world();
    let mut camera = connect(&w);
    camera.live_frame().unwrap();
    w.borrow_mut().busy = Some((0x9155, 3));
    camera
        .nudge_focus(Direction::Farther, Step::Medium)
        .unwrap();
    assert_eq!(sent(&w, 0x9155), vec![vec![0x8002]; 4]);

    w.borrow_mut().busy = Some((0x9155, 1000));
    assert_eq!(
        camera.nudge_focus(Direction::Nearer, Step::Small),
        Err(Error::Busy)
    );
    w.borrow_mut().busy = None;
}

#[test]
fn zoom_moves_to_the_focus_point_first() {
    let w = world();
    let mut camera = connect(&w);
    camera.set_focus_point(FocusPoint::new(1.0, 0.0)).unwrap();
    w.borrow_mut().log.clear();
    camera.set_zoom(Zoom::X5).unwrap();
    let order: Vec<_> = w
        .borrow()
        .log
        .iter()
        .filter(|c| c.0 != 0x9116)
        .cloned()
        .collect();
    assert_eq!(order, [(0x9159, vec![4608, 0]), (0x9158, vec![5])]);
}

#[test]
fn autofocus_runs_for_two_seconds_of_live_view() {
    let w = world();
    let mut camera = connect(&w);
    camera.autofocus_at(FocusPoint::default()).unwrap();
    camera.live_frame().unwrap();
    assert!(camera.is_autofocusing());
    assert!(sent(&w, 0x9160).is_empty());
    std::thread::sleep(Duration::from_millis(2050));
    camera.live_frame().unwrap();
    assert!(!camera.is_autofocusing());
    assert_eq!(sent(&w, 0x9160).len(), 1);
}

#[test]
fn a_focus_step_ends_autofocus_first() {
    let w = world();
    let mut camera = connect(&w);
    camera.autofocus_at(FocusPoint::default()).unwrap();
    w.borrow_mut().log.clear();
    camera.nudge_focus(Direction::Nearer, Step::Big).unwrap();
    let order: Vec<u16> = w
        .borrow()
        .log
        .iter()
        .map(|c| c.0)
        .filter(|op| *op != 0x9116)
        .collect();
    assert_eq!(order, [0x9160, 0x9155]);
}

#[test]
fn exposure_settings() {
    let w = world();
    let mut camera = connect(&w);
    let e = camera.exposure().unwrap();
    assert_eq!(
        (e.mode.as_str(), e.aperture.current.label.as_str()),
        ("AV", "11")
    );
    let labels: Vec<_> = e.iso.choices.iter().map(|c| c.label.as_str()).collect();
    assert_eq!(labels, ["100", "320", "800"]);
    assert!(e.iso.can_change() && !e.shutter.can_change());

    camera.set(Setting::Iso, 0x60).unwrap();
    assert_eq!(camera.exposure().unwrap().iso.current.label, "800");
    // Neither a value that is not offered nor a setting the dial decides.
    assert!(matches!(
        camera.set(Setting::Iso, 0x58),
        Err(Error::NotAvailable(_))
    ));
    assert!(matches!(
        camera.set(Setting::Shutter, 0x60),
        Err(Error::NotAvailable(_))
    ));
}

#[test]
fn raw_and_jpeg_arrive_complete() {
    let w = world();
    let raw: Vec<u8> = (0..2_500_000u32).map(|i| (i * 7 / 3) as u8).collect();
    w.borrow_mut().photos = vec![(0xb103, raw.clone()), (0x3801, JPEG.to_vec())];
    let mut camera = connect(&w);
    camera.live_frame().unwrap();
    camera.set_zoom(Zoom::X5).unwrap();
    let photos = camera.take_photo().unwrap();
    assert_eq!(photos.len(), 2);
    assert!(photos[0].extension == "CR2" && photos[0].data == raw);
    assert!(photos[1].extension == "JPG" && photos[1].data == JPEG);
    // The camera is told it may forget each photo, and the button is let go.
    assert_eq!(sent(&w, 0x9117), [[0], [1]]);
    assert_eq!(sent(&w, 0x9129), [[2], [1]]);
    // Zoomed in again, because live view restarts with the whole picture.
    assert_eq!(sent(&w, 0x9158), [[5], [5]]);
}

#[test]
fn the_shutter_button_is_always_let_go() {
    let w = world();
    let mut camera = connect(&w);
    w.borrow_mut().busy = Some((0x9128, 1));
    w.borrow_mut().photos = vec![(0x3801, JPEG.to_vec())];
    assert_eq!(camera.take_photo().unwrap().len(), 1);
    assert_eq!(sent(&w, 0x9128), [[1, 1], [1, 1], [2, 1]]);
    assert_eq!(sent(&w, 0x9129), [[2], [1]]);

    w.borrow_mut().log.clear();
    w.borrow_mut().refuse_full_press = true;
    assert!(matches!(camera.take_photo(), Err(Error::Refused { .. })));
    assert_eq!(sent(&w, 0x9129), [[1]]);
}

#[test]
fn pulling_the_cable_is_reported_at_once() {
    let w = world();
    let mut camera = connect(&w);
    camera.live_frame().unwrap();
    w.borrow_mut().unplugged = true;
    let error = camera.live_frame().unwrap_err();
    assert!(error == Error::Disconnected && error.is_fatal());
    assert_eq!(camera.disconnect(), Err(Error::Disconnected));
}

#[test]
fn nonsense_events_do_no_harm() {
    let w = world();
    let mut camera = connect(&w);
    for junk in [
        words(&[0xffff_ffff, 0xc189]),
        words(&[3, 0xc189]),
        event(0xc189, &[1]),
        event(0xc18a, &words(&[ISO, 3, 0xffff_ffff])),
        event(0xc186, &[1, 2, 3]),
    ] {
        w.borrow_mut().events = junk;
        camera.exposure().unwrap();
    }
    assert!(camera.exposure().unwrap().iso.choices.is_empty());
}

#[test]
fn focus_point_geometry() {
    let close = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).abs() < 1e-3 && (a.1 - b.1).abs() < 1e-3;
    assert!(close(FocusPoint::new(0.5, 0.5).centre(), (0.5, 0.5)));
    assert!(close(FocusPoint::new(0.0, 0.0).centre(), (0.1, 0.1)));
    assert!(close(FocusPoint::new(1.0, 1.0).centre(), (0.9, 0.9)));
    assert!(close(FocusPoint::new(f64::NAN, 9.0).centre(), (0.5, 0.9)));
    let zoomed = FocusPoint::new(0.4, 0.4);
    assert!(close(zoomed.clicked(1.0, 0.0, 5.0).centre(), (0.5, 0.3)));
    assert!(close(zoomed.clicked(1.0, 0.0, 10.0).centre(), (0.45, 0.35)));
}
