//! Canon's event list. The camera reports every setting, and every photo that is
//! ready, as a list of records: length, type, then data.

use std::collections::HashMap;

use crate::ptp::{u16_at, u32_at};

pub(crate) mod property {
    pub const APERTURE: u32 = 0xd101;
    pub const SHUTTER: u32 = 0xd102;
    pub const ISO: u32 = 0xd103;
    pub const MODE: u32 = 0xd105;
    pub const FREE_SHOTS: u32 = 0xd11b;
    pub const DESTINATION: u32 = 0xd11c;
    pub const LIVE_VIEW_OUTPUT: u32 = 0xd1b0;
    pub const LIVE_VIEW_MODE: u32 = 0xd1b1;
}

/// A photo in the camera's memory, waiting to be fetched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Waiting {
    pub handle: u32,
    pub format: u16,
    pub size: u32,
}

/// What the camera has told us so far.
#[derive(Debug, Default)]
pub(crate) struct State {
    pub values: HashMap<u32, u32>,
    pub choices: HashMap<u32, Vec<u32>>,
    pub photos: Vec<Waiting>,
}

impl State {
    /// Reads one event list. Returns how many events it held.
    pub fn update(&mut self, mut data: &[u8]) -> usize {
        let mut count = 0;
        while let (Some(length), Some(kind)) = (u32_at(data, 0), u32_at(data, 4)) {
            let length = length as usize;
            if length < 8 || length > data.len() || (length == 8 && kind == 0) {
                break;
            }
            let (record, rest) = data.split_at(length);
            self.record(kind, record);
            data = rest;
            count += 1;
        }
        count
    }

    fn record(&mut self, kind: u32, record: &[u8]) {
        match kind {
            // A setting has a new value.
            0xc189 => {
                let Some(property) = u32_at(record, 8) else {
                    return;
                };
                let mut value = [0u8; 4];
                let data = &record[12.min(record.len())..];
                let n = data.len().min(4);
                value[..n].copy_from_slice(&data[..n]);
                self.values.insert(property, u32::from_le_bytes(value));
            }
            // The choices for a setting have changed. Type 3 is a plain list.
            0xc18a => {
                let (Some(property), Some(3), Some(count)) =
                    (u32_at(record, 8), u32_at(record, 12), u32_at(record, 16))
                else {
                    return;
                };
                let choices = record[20.min(record.len())..]
                    .chunks_exact(4)
                    .take(count as usize)
                    .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                    .collect();
                self.choices.insert(property, choices);
            }
            // A photo is ready to be fetched.
            0xc186 | 0xc1a9 => {
                let (Some(handle), Some(format), Some(size)) =
                    (u32_at(record, 8), u16_at(record, 12), u32_at(record, 20))
                else {
                    return;
                };
                self.photos.push(Waiting {
                    handle,
                    format,
                    size,
                });
            }
            _ => {}
        }
    }
}
