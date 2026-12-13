use std::time::{Duration, Instant};

use crate::events::{property, State, Waiting};
use crate::ptp::{self, u32_at, Ptp};
use crate::usb::{Transport, UsbTransport};
use crate::values;
use crate::{Error, FocusPoint, Result};

mod op {
    pub const GET_PARTIAL_OBJECT: u16 = 0x101b;
    pub const SET_PROPERTY: u16 = 0x9110;
    pub const SET_REMOTE_MODE: u16 = 0x9114;
    pub const SET_EVENT_MODE: u16 = 0x9115;
    pub const GET_EVENT: u16 = 0x9116;
    pub const TRANSFER_COMPLETE: u16 = 0x9117;
    pub const HOST_CAPACITY: u16 = 0x911a;
    pub const KEEP_AWAKE: u16 = 0x911d;
    pub const RELEASE_ON: u16 = 0x9128;
    pub const RELEASE_OFF: u16 = 0x9129;
    pub const SET_INFO_GROUPS: u16 = 0x913d;
    pub const LIVE_VIEW_FRAME: u16 = 0x9153;
    pub const START_AF: u16 = 0x9154;
    pub const DRIVE_LENS: u16 = 0x9155;
    pub const ZOOM: u16 = 0x9158;
    pub const ZOOM_POSITION: u16 = 0x9159;
    pub const CANCEL_AF: u16 = 0x9160;
}

const TO_COMPUTER: u32 = 4;
const LIVE_VIEW_TO_COMPUTER: u32 = 2;
/// Autofocus needs this long. Cancelling it earlier stops the lens.
const AUTOFOCUS_TIME: Duration = Duration::from_millis(2000);
/// Tries while the camera is busy focusing or zooming.
const BUSY_TRIES: u32 = 40;
/// How long to wait for a second file (RAW + JPEG) after a photo.
const QUIET_TIME: Duration = Duration::from_millis(1500);
const BLOCK: u32 = 1024 * 1024;

/// How much of the picture live view shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Zoom {
    /// The whole picture, 960 x 640.
    Full,
    /// A fifth of the width and height, 1152 x 768, at the sensor's own pixels.
    X5,
}

/// Which way to move the lens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Nearer,
    Farther,
}

/// How far to move the lens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Small = 1,
    Medium = 2,
    Big = 3,
}

/// A setting that can be changed from the computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Setting {
    Iso,
    Aperture,
    Shutter,
}

impl Setting {
    fn property(self) -> u32 {
        match self {
            Setting::Iso => property::ISO,
            Setting::Aperture => property::APERTURE,
            Setting::Shutter => property::SHUTTER,
        }
    }

    fn label(self, code: u16) -> String {
        values::label(
            match self {
                Setting::Iso => values::ISO,
                Setting::Aperture => values::APERTURE,
                Setting::Shutter => values::SHUTTER,
            },
            code,
        )
    }
}

/// One value of a setting. The code goes to the camera, the label to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub code: u16,
    pub label: String,
}

/// A setting's value and what it can be changed to now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingState {
    pub current: Choice,
    /// One entry or none means the mode dial decides this setting.
    pub choices: Vec<Choice>,
}

impl SettingState {
    pub fn can_change(&self) -> bool {
        self.choices.len() > 1
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exposure {
    /// The mode dial, for example "AV" or "Manual". It cannot be set from here.
    pub mode: String,
    pub iso: SettingState,
    pub aperture: SettingState,
    pub shutter: SettingState,
}

/// A photo as the camera made it. The camera gives it no name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Photo {
    /// "CR2" or "JPG".
    pub extension: &'static str,
    pub data: Vec<u8>,
}

/// A connected Canon EOS 5D Mark III.
///
/// Use it from one thread. While live view is on, call
/// [`live_frame`](Self::live_frame) continuously: that also ends autofocus on
/// time and keeps the camera awake.
///
/// Dropping it returns the camera to normal. [`disconnect`](Self::disconnect)
/// does the same and reports problems.
pub struct Camera<T: Transport = UsbTransport> {
    ptp: Ptp<T>,
    state: State,
    original_destination: Option<u32>,
    live: bool,
    zoom: Zoom,
    focus: FocusPoint,
    autofocus_since: Option<Instant>,
    last_kept_awake: Instant,
    closed: bool,
}

impl Camera<UsbTransport> {
    /// Connects to the camera, trying for up to 12 seconds if another program
    /// holds it.
    pub fn connect() -> Result<Self> {
        Self::with_transport(UsbTransport::open(Duration::from_secs(12))?)
    }
}

impl<T: Transport> Camera<T> {
    /// Connects over something other than USB, such as a simulated camera.
    pub fn with_transport(transport: T) -> Result<Self> {
        let mut camera = Camera {
            ptp: Ptp::open(transport)?,
            state: State::default(),
            original_destination: None,
            live: false,
            zoom: Zoom::Full,
            focus: FocusPoint::default(),
            autofocus_since: None,
            last_kept_awake: Instant::now(),
            closed: false,
        };
        camera.prepare()?;
        Ok(camera)
    }

    fn prepare(&mut self) -> Result<()> {
        self.ptp.command(op::SET_REMOTE_MODE, &[1])?;
        self.ptp.command(op::SET_EVENT_MODE, &[1])?;
        match self.ptp.command(op::SET_INFO_GROUPS, &[0x1fff]) {
            Err(Error::Refused {
                response: ptp::NOT_SUPPORTED,
                ..
            }) => {}
            result => result?,
        }
        // The first event list holds every setting. It can come late.
        for _ in 0..20 {
            self.poll()?;
            if self.state.values.contains_key(&property::LIVE_VIEW_OUTPUT)
                && self.state.values.contains_key(&property::DESTINATION)
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        self.send_photos_to_computer()?;
        let output = self.value(property::LIVE_VIEW_OUTPUT).unwrap_or(0);
        if output & LIVE_VIEW_TO_COMPUTER != 0 {
            // A program that crashed left live view on, perhaps magnified.
            self.live = true;
            self.set_zoom(Zoom::Full)?;
        }
        Ok(())
    }

    /// Without this the camera saves to the card and reports nothing to fetch.
    fn send_photos_to_computer(&mut self) -> Result<()> {
        let destination = self.value(property::DESTINATION);
        if destination != Some(TO_COMPUTER) {
            self.original_destination = destination;
            self.set_property(property::DESTINATION, TO_COMPUTER)?;
            self.poll()?;
        }
        self.announce_space()?;
        for _ in 0..40 {
            self.poll()?;
            if self.value(property::FREE_SHOTS).unwrap_or(1) > 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(())
    }

    /// The camera refuses to shoot if it believes the computer's disk is full.
    fn announce_space(&mut self) -> Result<()> {
        match self
            .ptp
            .command(op::HOST_CAPACITY, &[0x0fff_ffff, 0x1000, 1])
        {
            Err(Error::Refused {
                response: ptp::DEVICE_BUSY,
                ..
            }) => Ok(()),
            result => result,
        }
    }

    // --- Live view ---

    /// The newest live view picture, a JPEG. The first call starts live view.
    pub fn live_frame(&mut self) -> Result<Vec<u8>> {
        if self
            .autofocus_since
            .is_some_and(|t| t.elapsed() >= AUTOFOCUS_TIME)
        {
            self.stop_autofocus()?;
        }
        self.frame()
    }

    /// Like `live_frame`, but leaves autofocus alone.
    fn frame(&mut self) -> Result<Vec<u8>> {
        if !self.live {
            self.start_live_view()?;
        }
        self.keep_awake()?;
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut pause = Duration::from_millis(5);
        loop {
            self.poll()?;
            match self.ptp.request(op::LIVE_VIEW_FRAME, &[0x0020_0000, 0, 0]) {
                Ok(data) => {
                    if let Some(jpeg) = picture_in(data) {
                        return Ok(jpeg);
                    }
                }
                // The mirror is still moving, or the camera is focusing.
                Err(Error::Refused {
                    response: ptp::NOT_READY | ptp::DEVICE_BUSY,
                    ..
                }) => {}
                Err(e) => return Err(e),
            }
            if Instant::now() >= deadline {
                return Err(Error::Busy);
            }
            std::thread::sleep(pause);
            pause = (pause * 2).min(Duration::from_millis(100));
        }
    }

    fn start_live_view(&mut self) -> Result<()> {
        if self.value(property::LIVE_VIEW_MODE).is_some_and(|v| v != 1) {
            match self.set_property(property::LIVE_VIEW_MODE, 1) {
                Err(Error::Refused {
                    response: ptp::DEVICE_BUSY,
                    ..
                }) => {}
                result => result?,
            }
        }
        if self.value(property::LIVE_VIEW_OUTPUT).unwrap_or(0) & LIVE_VIEW_TO_COMPUTER == 0 {
            self.set_property(property::LIVE_VIEW_OUTPUT, LIVE_VIEW_TO_COMPUTER)?;
        }
        self.live = true;
        Ok(())
    }

    /// Ends live view and lowers the mirror. The connection stays open.
    pub fn stop_live_view(&mut self) -> Result<()> {
        if !self.live {
            return Ok(());
        }
        self.stop_autofocus()?;
        if self.zoom != Zoom::Full {
            self.set_zoom(Zoom::Full)?;
        }
        self.live = false;
        self.when_free(|c| c.set_property(property::LIVE_VIEW_OUTPUT, 0))
    }

    /// Shows the part of the picture around the focus point.
    pub fn set_zoom(&mut self, zoom: Zoom) -> Result<()> {
        self.stop_autofocus()?;
        if zoom == Zoom::X5 {
            // First the place, then the zoom. Otherwise it shows the wrong part.
            self.move_focus_point()?;
        }
        let factor = if zoom == Zoom::X5 { 5 } else { 1 };
        self.when_free(|c| c.ptp.command(op::ZOOM, &[factor]))?;
        self.zoom = zoom;
        self.poll()
    }

    pub fn zoom(&self) -> Zoom {
        self.zoom
    }

    // --- Focus ---

    pub fn focus_point(&self) -> FocusPoint {
        self.focus
    }

    /// Moves the focus frame without focusing. A magnified view moves with it.
    pub fn set_focus_point(&mut self, point: FocusPoint) -> Result<()> {
        self.focus = point;
        self.stop_autofocus()?;
        self.move_focus_point()
    }

    /// Starts autofocus at a point. The lens moves during the next two seconds
    /// of [`live_frame`](Self::live_frame) calls.
    pub fn autofocus_at(&mut self, point: FocusPoint) -> Result<()> {
        self.set_focus_point(point)?;
        // Give the frame time to move before focusing on it.
        self.frame()?;
        self.when_free(|c| c.ptp.command(op::START_AF, &[]))?;
        self.autofocus_since = Some(Instant::now());
        self.poll()
    }

    pub fn is_autofocusing(&self) -> bool {
        self.autofocus_since.is_some()
    }

    pub fn stop_autofocus(&mut self) -> Result<()> {
        if self.autofocus_since.take().is_some() {
            self.when_free(|c| c.ptp.command(op::CANCEL_AF, &[]))?;
            self.poll()?;
        }
        Ok(())
    }

    /// Moves the lens one step. Needs live view, and the lens switch on AF.
    pub fn nudge_focus(&mut self, direction: Direction, step: Step) -> Result<()> {
        self.stop_autofocus()?;
        let amount = step as u32
            | if direction == Direction::Farther {
                0x8000
            } else {
                0
            };
        self.when_free(|c| c.ptp.command(op::DRIVE_LENS, &[amount]))?;
        self.poll()
    }

    fn move_focus_point(&mut self) -> Result<()> {
        let FocusPoint { x, y } = self.focus;
        self.when_free(|c| c.ptp.command(op::ZOOM_POSITION, &[x, y]))?;
        self.poll()
    }

    // --- Exposure ---

    /// The camera's exposure settings as they are now.
    pub fn exposure(&mut self) -> Result<Exposure> {
        self.poll()?;
        let mode = self.value(property::MODE).unwrap_or(0) as u16;
        Ok(Exposure {
            mode: values::label(values::MODE, mode),
            iso: self.setting(Setting::Iso),
            aperture: self.setting(Setting::Aperture),
            shutter: self.setting(Setting::Shutter),
        })
    }

    fn setting(&self, setting: Setting) -> SettingState {
        let choice = |code: u32| {
            let code = code as u16;
            Choice {
                code,
                label: setting.label(code),
            }
        };
        let property = setting.property();
        SettingState {
            current: choice(self.value(property).unwrap_or(0)),
            choices: self
                .state
                .choices
                .get(&property)
                .map(|codes| codes.iter().copied().map(choice).collect())
                .unwrap_or_default(),
        }
    }

    /// Changes a setting to one of its choices, and waits until the camera has
    /// confirmed it. Read [`exposure`](Self::exposure) again afterwards, because
    /// other settings can change with it.
    pub fn set(&mut self, setting: Setting, code: u16) -> Result<()> {
        self.poll()?;
        let state = self.setting(setting);
        if state.current.code == code {
            return Ok(());
        }
        if !state.can_change() || !state.choices.iter().any(|c| c.code == code) {
            return Err(Error::NotAvailable(format!(
                "{setting:?} {}",
                setting.label(code)
            )));
        }
        self.stop_autofocus()?;
        let property = setting.property();
        self.when_free(|c| c.set_property(property, code as u32))?;
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            self.poll()?;
            if self.setting(setting).current.code == code {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(Error::NotAvailable(format!(
                    "{setting:?} {}",
                    setting.label(code)
                )));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    // --- Photos ---

    /// Takes a photo and returns its files: one, or two for RAW + JPEG.
    ///
    /// Blocks for a few seconds plus the exposure time. The lens stays where it
    /// is, and nothing is written to the memory card.
    pub fn take_photo(&mut self) -> Result<Vec<Photo>> {
        self.stop_autofocus()?;
        // Old events could make the camera report busy or deliver an old photo.
        self.poll()?;
        self.state.photos.clear();
        if self.value(property::FREE_SHOTS).is_some_and(|n| n < 100) {
            self.announce_space()?;
        }
        self.press_shutter()?;

        let mut photos = Vec::new();
        // The longest automatic exposure is 30 s; noise reduction doubles that.
        let mut deadline = Instant::now() + Duration::from_secs(75);
        while Instant::now() < deadline {
            self.poll()?;
            let waiting = std::mem::take(&mut self.state.photos);
            if waiting.is_empty() {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            for photo in waiting {
                photos.push(self.download(photo)?);
            }
            deadline = Instant::now() + QUIET_TIME;
        }
        if photos.is_empty() {
            return Err(Error::NoPhoto);
        }
        if self.live && self.zoom == Zoom::X5 {
            // Live view comes back showing the whole picture.
            self.frame()?;
            self.set_zoom(Zoom::X5)?;
        }
        Ok(photos)
    }

    fn press_shutter(&mut self) -> Result<()> {
        // 1 is a half press, 2 a full one. The second value, 1, means no autofocus.
        self.when_free(|c| c.ptp.command(op::RELEASE_ON, &[1, 1]))?;
        self.poll()?;
        let pressed = self.ptp.command(op::RELEASE_ON, &[2, 1]);
        // Always let go again, or the camera stays half pressed.
        let full = match pressed {
            Ok(()) => self.ptp.command(op::RELEASE_OFF, &[2]),
            Err(_) => Ok(()),
        };
        self.poll()?;
        let half = self.ptp.command(op::RELEASE_OFF, &[1]);
        pressed.and(full).and(half)
    }

    fn download(&mut self, photo: Waiting) -> Result<Photo> {
        let mut data = Vec::with_capacity(photo.size as usize);
        while (data.len() as u32) < photo.size {
            let at = data.len() as u32;
            let length = (photo.size - at).min(BLOCK);
            let block = self
                .ptp
                .request(op::GET_PARTIAL_OBJECT, &[photo.handle, at, length])?;
            if block.is_empty() || block.len() > length as usize {
                return Err(Error::Protocol("photo transfer broke off".into()));
            }
            data.extend_from_slice(&block);
        }
        self.ptp.command(op::TRANSFER_COMPLETE, &[photo.handle])?;
        let extension = match photo.format {
            0xb101 | 0xb103 => "CR2",
            _ => "JPG",
        };
        Ok(Photo { extension, data })
    }

    // --- Session ---

    /// Stops the camera's automatic power off. Live view does this by itself;
    /// call it now and then if the camera is connected but idle.
    pub fn keep_awake(&mut self) -> Result<()> {
        if self.last_kept_awake.elapsed() > Duration::from_secs(10) {
            self.last_kept_awake = Instant::now();
            match self.ptp.command(op::KEEP_AWAKE, &[]) {
                Err(Error::Refused { .. }) => {}
                result => result?,
            }
        }
        Ok(())
    }

    /// Ends live view, undoes the settings made while connecting, and closes the
    /// connection.
    pub fn disconnect(mut self) -> Result<()> {
        self.shut_down()
    }

    fn shut_down(&mut self) -> Result<()> {
        if std::mem::replace(&mut self.closed, true) {
            return Ok(());
        }
        // Each step matters on its own, so one failure must not skip the rest.
        // Without a camera, though, every further step would only wait.
        let mut first = Ok(());
        let steps: [fn(&mut Self) -> Result<()>; 7] = [
            |c| c.stop_live_view(),
            |c| c.restore_destination(),
            |c| c.poll(),
            |c| c.ptp.command(op::SET_REMOTE_MODE, &[0]),
            // This one brings the camera's own display back.
            |c| c.ptp.command(op::SET_REMOTE_MODE, &[1]),
            |c| c.ptp.command(op::SET_EVENT_MODE, &[0]),
            |c| c.ptp.close(),
        ];
        for step in steps {
            if let Err(e) = step(self) {
                let fatal = e.is_fatal();
                first = first.and(Err(e));
                if fatal {
                    break;
                }
            }
        }
        first
    }

    fn restore_destination(&mut self) -> Result<()> {
        // After a crash the camera may still have been set to "computer". Then
        // pick the memory card, if there is one.
        let card = self.original_destination.or_else(|| {
            let choices = self.state.choices.get(&property::DESTINATION)?;
            choices.iter().copied().find(|c| *c != TO_COMPUTER)
        });
        match card {
            Some(card) => self.when_free(|c| c.set_property(property::DESTINATION, card)),
            None => Ok(()),
        }
    }

    fn value(&self, property: u32) -> Option<u32> {
        self.state.values.get(&property).copied()
    }

    fn set_property(&mut self, property: u32, value: u32) -> Result<()> {
        let mut data = Vec::with_capacity(12);
        for part in [12, property, value] {
            data.extend_from_slice(&part.to_le_bytes());
        }
        self.ptp.send(op::SET_PROPERTY, &data)
    }

    /// Fetches events until there are no more.
    fn poll(&mut self) -> Result<()> {
        for _ in 0..50 {
            let data = self.ptp.request(op::GET_EVENT, &[])?;
            if self.state.update(&data) == 0 {
                break;
            }
        }
        Ok(())
    }

    /// Repeats a command while the camera is busy. Live view has to go on in the
    /// meantime, so a frame is fetched between tries.
    fn when_free(&mut self, mut action: impl FnMut(&mut Self) -> Result<()>) -> Result<()> {
        for _ in 0..BUSY_TRIES {
            match action(self) {
                Err(Error::Refused {
                    response: ptp::DEVICE_BUSY,
                    ..
                }) => {
                    if self.live {
                        self.frame()?;
                    } else {
                        self.poll()?;
                        std::thread::sleep(Duration::from_millis(50));
                    }
                }
                result => return result,
            }
        }
        Err(Error::Busy)
    }
}

impl<T: Transport> Drop for Camera<T> {
    fn drop(&mut self) {
        let _ = self.shut_down();
    }
}

/// A live view answer is a list of blocks: length, type, data. Type 1 is the
/// picture; the others describe the focus frame, the histogram and so on.
fn picture_in(mut data: Vec<u8>) -> Option<Vec<u8>> {
    let mut at = 0;
    loop {
        let length = u32_at(&data, at)? as usize;
        let kind = u32_at(&data, at + 4)?;
        let end = at.checked_add(length)?;
        if length < 8 || end > data.len() {
            return None;
        }
        if matches!(kind, 1 | 11) {
            data.truncate(end);
            data.drain(..at + 8);
            return (!data.is_empty()).then_some(data);
        }
        at = end;
    }
}
