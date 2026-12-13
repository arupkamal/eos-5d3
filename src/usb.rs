//! The USB connection. Everything above it works on plain byte blocks, so the
//! tests can replace the camera with a simulated one.

use std::time::{Duration, Instant};

use nusb::descriptors::TransferType;
use nusb::transfer::{
    Buffer, Bulk, ControlOut, ControlType, Direction, In, Out, Recipient, TransferError,
};
use nusb::{DeviceInfo, Endpoint, ErrorKind, Interface, MaybeFuture};

use crate::{Error, Result};

pub const VENDOR_ID: u16 = 0x04a9;
pub const PRODUCT_ID: u16 = 0x323a;

/// Largest single read. A live view frame fits in one.
const READ_SIZE: usize = 512 * 1024;

/// Moves blocks of bytes to and from a camera.
pub trait Transport {
    fn send(&mut self, data: &[u8]) -> Result<()>;
    /// One USB transfer. It may be empty, and may hold less than a full message.
    fn receive(&mut self, timeout: Duration) -> Result<Vec<u8>>;
    /// Clears whatever an interrupted earlier session left behind.
    fn reset(&mut self) -> Result<()>;
}

/// Is a 5D Mark III on USB right now? This does not open it.
pub fn is_connected() -> bool {
    find().is_ok()
}

fn find() -> Result<DeviceInfo> {
    nusb::list_devices()
        .wait()
        .map_err(|e| Error::Usb(e.to_string()))?
        .find(|d| d.vendor_id() == VENDOR_ID && d.product_id() == PRODUCT_ID)
        .ok_or(Error::NotFound)
}

/// The real USB connection.
pub struct UsbTransport {
    interface: Interface,
    input: Endpoint<Bulk, In>,
    output: Endpoint<Bulk, Out>,
}

impl UsbTransport {
    /// Opens the camera, trying for up to `patience`.
    ///
    /// On macOS a system service (`ptpcamerad`) takes every camera as soon as it
    /// appears. It is stopped here as often as needed; macOS restarts it itself.
    pub fn open(patience: Duration) -> Result<Self> {
        let deadline = Instant::now() + patience;
        loop {
            let error = match find().and_then(Self::claim) {
                Ok(transport) => return Ok(transport),
                // Not on USB at all: waiting here would only hide that.
                Err(Error::NotFound) => return Err(Error::NotFound),
                Err(error) => error,
            };
            if Instant::now() >= deadline {
                return Err(error);
            }
            release_from_system();
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn claim(info: DeviceInfo) -> Result<Self> {
        let device = info.open().wait().map_err(open_error)?;
        let (number, input, output) = {
            let config = device
                .active_configuration()
                .map_err(|e| Error::Usb(e.to_string()))?;
            config
                .interface_alt_settings()
                // Still image class, or Canon's vendor class with the same layout.
                .filter(|i| matches!(i.class(), 6 | 255))
                .find_map(|i| {
                    let bulk = |direction| {
                        i.endpoints()
                            .find(|e| {
                                e.transfer_type() == TransferType::Bulk
                                    && e.direction() == direction
                            })
                            .map(|e| e.address())
                    };
                    Some((
                        i.interface_number(),
                        bulk(Direction::In)?,
                        bulk(Direction::Out)?,
                    ))
                })
                .ok_or_else(|| Error::Usb("no camera interface".into()))?
        };
        let interface = device.claim_interface(number).wait().map_err(open_error)?;
        let input = interface.endpoint(input).map_err(open_error)?;
        let output = interface.endpoint(output).map_err(open_error)?;
        Ok(Self {
            interface,
            input,
            output,
        })
    }
}

impl Transport for UsbTransport {
    fn send(&mut self, data: &[u8]) -> Result<()> {
        let timeout = Duration::from_secs(5);
        let done = self.output.transfer_blocking(data.to_vec().into(), timeout);
        done.status.map_err(transfer_error)?;
        if data.len() % self.output.max_packet_size() == 0 {
            // An empty packet marks the end when the last one was full.
            let done = self.output.transfer_blocking(Buffer::new(0), timeout);
            done.status.map_err(transfer_error)?;
        }
        Ok(())
    }

    fn receive(&mut self, timeout: Duration) -> Result<Vec<u8>> {
        let done = self
            .input
            .transfer_blocking(Buffer::new(READ_SIZE), timeout);
        done.status.map_err(transfer_error)?;
        let mut data = done.buffer.into_vec();
        data.truncate(done.actual_len);
        Ok(data)
    }

    fn reset(&mut self) -> Result<()> {
        // "Device Reset Request" of the USB still image class.
        let request = ControlOut {
            control_type: ControlType::Class,
            recipient: Recipient::Interface,
            request: 0x66,
            value: 0,
            index: self.interface.interface_number() as u16,
            data: &[],
        };
        let _ = self
            .interface
            .control_out(request, Duration::from_secs(2))
            .wait();
        let _ = self.input.clear_halt().wait();
        let _ = self.output.clear_halt().wait();
        // Throw away what an interrupted transfer left in the pipe.
        for _ in 0..64 {
            match self.receive(Duration::from_millis(200)) {
                Ok(_) => continue,
                Err(Error::Disconnected) => return Err(Error::Disconnected),
                Err(_) => break,
            }
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
fn release_from_system() {
    let _ = std::process::Command::new("/usr/bin/killall")
        .args(["-9", "ptpcamerad"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

#[cfg(not(target_os = "macos"))]
fn release_from_system() {}

fn open_error(e: nusb::Error) -> Error {
    match e.kind() {
        ErrorKind::Disconnected => Error::Disconnected,
        ErrorKind::Busy | ErrorKind::PermissionDenied | ErrorKind::Unsupported => {
            Error::InUse(e.to_string())
        }
        _ => Error::Usb(e.to_string()),
    }
}

fn transfer_error(e: TransferError) -> Error {
    match e {
        TransferError::Cancelled => Error::Timeout,
        TransferError::Disconnected => Error::Disconnected,
        other => Error::Usb(other.to_string()),
    }
}
