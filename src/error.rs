use std::fmt;

pub type Result<T> = std::result::Result<T, Error>;

/// Everything that can go wrong while talking to the camera.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// No 5D Mark III on USB. It is off, asleep or unplugged.
    NotFound,
    /// Another program has the camera, or Windows has no WinUSB driver for it.
    InUse(String),
    /// The camera went away while it was being used.
    Disconnected,
    /// The camera did not answer in time.
    Timeout,
    /// The camera is still busy after many tries.
    Busy,
    /// The camera refused a command.
    Refused { operation: u16, response: u16 },
    /// The value is not one of the choices the camera offers now.
    NotAvailable(String),
    /// The camera took no photo within the time limit.
    NoPhoto,
    /// The camera sent something that makes no sense.
    Protocol(String),
    /// Any other USB problem.
    Usb(String),
}

impl Error {
    /// True if the session is over and a new [`Camera`](crate::Camera) is needed.
    pub fn is_fatal(&self) -> bool {
        matches!(
            self,
            Error::NotFound
                | Error::InUse(_)
                | Error::Disconnected
                | Error::Timeout
                | Error::Protocol(_)
                | Error::Usb(_)
        )
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotFound => write!(f, "no Canon EOS 5D Mark III found on USB"),
            Error::InUse(why) => write!(f, "the camera is in use by another program ({why})"),
            Error::Disconnected => write!(f, "the camera was disconnected"),
            Error::Timeout => write!(f, "the camera did not answer in time"),
            Error::Busy => write!(f, "the camera is busy"),
            Error::Refused {
                operation,
                response,
            } => write!(
                f,
                "the camera refused command 0x{operation:04x}: {} (0x{response:04x})",
                crate::ptp::response_name(*response)
            ),
            Error::NotAvailable(what) => write!(f, "{what} is not available now"),
            Error::NoPhoto => write!(f, "the camera did not deliver a photo"),
            Error::Protocol(what) => write!(f, "unexpected data from the camera: {what}"),
            Error::Usb(what) => write!(f, "USB error: {what}"),
        }
    }
}

impl std::error::Error for Error {}
