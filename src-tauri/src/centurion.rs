//! The G522 LIGHTSPEED receiver transports Centurion messages over a dedicated
//! collection on its composite USB interface. Its bridge acknowledges delivery
//! separately from the headset's reply. Audio and profile operations must wait
//! for the latter, including when it spans multiple HID reports.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::time::{Duration, Instant};

use hidapi::{HidApi, HidDevice};

use crate::hidpp::features::{BatteryState, ChargeStatus};
use crate::hidpp::{self, DeviceAddress, Error, Result};

pub const G522_RECEIVER: u16 = 0x0b18;
pub const G522_WIRED: u16 = 0x0b19;
const REPORT_LEN: usize = 64;
const PREFIX: [u8; 2] = [0x50, 0x23];
const MAX_MESSAGE: usize = 0x0fff;
const BRIDGE: u16 = 0x0003;
const BATTERY: u16 = 0x0104;
const SW_ID: u8 = 0x0a;

pub fn enumerate(api: &HidApi) -> Vec<DeviceAddress> {
    let mut paths = HashSet::new();
    api.device_list()
        .filter(|d| {
            d.vendor_id() == hidpp::LOGITECH_VID
                && matches!(d.product_id(), G522_RECEIVER | G522_WIRED)
                && d.usage_page() == 0xffa0
                && d.usage() == 1
        })
        .filter_map(|d| {
            let path = d.path().to_str().ok()?;
            if !paths.insert(path) {
                return None;
            }
            Some(DeviceAddress {
                path: path.into(),
                vendor_id: d.vendor_id(),
                product_id: d.product_id(),
                device_index: 0,
                // This receiver reports an all-zero USB serial. Use its socket
                // to keep two connected receivers distinct and stable on Linux.
                port: Some(hidpp::usb_port(path).unwrap_or_else(|| {
                    // Raw paths can contain slashes and '?' which are not
                    // safe inside the device page's URL path segment.
                    let mut hasher = std::collections::hash_map::DefaultHasher::new();
                    path.hash(&mut hasher);
                    format!("{:016x}", hasher.finish())
                })),
            })
        })
        .collect()
}

fn reports(prefix: &[u8], payload: &[u8]) -> Result<Vec<[u8; REPORT_LEN]>> {
    if payload.is_empty() || payload.len() > MAX_MESSAGE + 4 {
        return Err(Error::other("Centurion message exceeds the supported size"));
    }
    let mut frames = Vec::new();
    let header = prefix.len() + 2;
    let chunks = payload.chunks(REPORT_LEN - header);
    let count = chunks.len();
    for (i, chunk) in chunks.enumerate() {
        let mut frame = [0; REPORT_LEN];
        frame[..prefix.len()].copy_from_slice(prefix);
        frame[header - 2] = (chunk.len() + 1) as u8;
        frame[header - 1] = ((i as u8) << 1) | u8::from(i + 1 < count);
        frame[header..header + chunk.len()].copy_from_slice(chunk);
        frames.push(frame);
    }
    Ok(frames)
}

#[derive(Default)]
struct Reassembly {
    buffer: Vec<u8>,
    next: u8,
}

impl Reassembly {
    fn push(&mut self, prefix: &[u8], frame: &[u8]) -> Result<Option<Vec<u8>>> {
        if !frame.starts_with(prefix) {
            return Ok(None); // other HID collections and unsolicited reports
        }
        let header = prefix.len() + 2;
        let length = *frame.get(header - 2).ok_or(Error::Malformed)? as usize;
        let flags = *frame.get(header - 1).ok_or(Error::Malformed)?;
        let data = frame
            .get(header..header - 1 + length)
            .ok_or(Error::Malformed)?;
        if data.is_empty() || data.len() > REPORT_LEN - header {
            return Err(Error::Malformed);
        }
        let index = flags >> 1;
        if index == 0 {
            self.buffer.clear();
        } else if index != self.next || self.buffer.is_empty() {
            // A continuation from a transaction already in flight at open.
            self.buffer.clear();
            self.next = 0;
            return Ok(None);
        }
        if self.buffer.len() + data.len() > MAX_MESSAGE + 4 {
            return Err(Error::Malformed);
        }
        self.buffer.extend_from_slice(data);
        self.next = index + 1;
        if flags & 1 == 0 {
            self.next = 0;
            return Ok(Some(std::mem::take(&mut self.buffer)));
        }
        Ok(None)
    }
}

fn reply_data(payload: &[u8], index: u8, function_sw: u8) -> Result<Option<&[u8]>> {
    match payload {
        [0xff, i, f, code, ..] if (*i, *f) == (index, function_sw) => Err(Error::other(format!(
            "Centurion feature {index:#04x} function {:#x} returned error {code:#04x}",
            function_sw >> 4
        ))),
        [i, f, params @ ..] if (*i, *f) == (index, function_sw) => Ok(Some(params)),
        _ => Ok(None),
    }
}

pub struct Handle {
    device: HidDevice,
    prefix: &'static [u8],
    wired: bool,
    bridge: Option<u8>,
    features: HashMap<u16, (u8, u8)>,
}

impl Handle {
    pub fn open(api: &HidApi, address: &DeviceAddress) -> Result<Self> {
        let path = std::ffi::CString::new(address.path.as_str()).map_err(|_| Error::Malformed)?;
        Ok(Self {
            device: api.open_path(&path)?,
            prefix: &PREFIX,
            wired: address.product_id == G522_WIRED,
            bridge: None,
            features: HashMap::new(),
        })
    }

    fn exchange(
        &mut self,
        payload: &[u8],
        accept: impl Fn(&[u8]) -> Result<Option<Vec<u8>>>,
    ) -> Result<Vec<u8>> {
        let mut frame = [0; REPORT_LEN];
        // A timed-out transaction can leave a late reply on the input queue.
        for _ in 0..128 {
            if self.device.read_timeout(&mut frame, 0)? == 0 {
                break;
            }
        }
        for request in reports(self.prefix, payload)? {
            if self.device.write(&request)? != request.len() {
                return Err(Error::other("Short Centurion HID write"));
            }
        }
        let mut message = Reassembly::default();
        let deadline = Instant::now() + Duration::from_millis(1500);
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            let n = self
                .device
                .read_timeout(&mut frame, left.as_millis().max(1) as i32)?;
            if n == 0 {
                break;
            }
            if let Some(data) = message.push(self.prefix, &frame[..n])? {
                if let Some(params) = accept(&data)? {
                    return Ok(params);
                }
            }
        }
        Err(Error::Timeout)
    }

    fn bridge_index(&mut self) -> Result<u8> {
        if let Some(i) = self.bridge {
            return Ok(i);
        }
        let data = self.exchange(&[0, SW_ID, 0, BRIDGE as u8], |p| {
            Ok(reply_data(p, 0, SW_ID)?.map(<[u8]>::to_vec))
        })?;
        let index = *data.first().ok_or(Error::Malformed)?;
        if index == 0 {
            return Err(Error::UnsupportedFeature(BRIDGE));
        }
        self.bridge = Some(index);
        Ok(index)
    }

    fn call(&mut self, index: u8, function: u8, params: &[u8]) -> Result<Vec<u8>> {
        if params.len() > MAX_MESSAGE - 3 || function > 15 {
            return Err(Error::other("Invalid Centurion request"));
        }
        let function_sw = function << 4 | SW_ID;
        if self.wired {
            let mut request = vec![index, function_sw];
            request.extend_from_slice(params);
            return self.exchange(&request, |p| {
                Ok(reply_data(p, index, function_sw)?.map(<[u8]>::to_vec))
            });
        }
        let bridge = self.bridge_index()?;
        let length = ((params.len() + 3) as u16).to_be_bytes();
        let mut request = vec![
            bridge,
            0x10 | SW_ID,
            length[0],
            length[1],
            0,
            index,
            function_sw,
        ];
        request.extend_from_slice(params);
        self.exchange(&request, |p| {
            // An empty ACK from the receiver does not confirm a headset write.
            reply_data(p, bridge, 0x10 | SW_ID)?;
            if p.starts_with(&[bridge, 0, 0, 0]) {
                return Err(Error::NotConnected);
            }
            if !p.starts_with(&[bridge, 0x10]) {
                return Ok(None);
            }
            let [_, _, hi, lo, 0, inner @ ..] = p else {
                return Err(Error::Malformed);
            };
            if u16::from_be_bytes([*hi, *lo]) as usize != inner.len() + 1 {
                return Err(Error::Malformed);
            }
            Ok(reply_data(inner, index, function_sw)?.map(<[u8]>::to_vec))
        })
    }

    pub fn feature_info(&mut self, feature: u16) -> Result<(u8, u8)> {
        if let Some(info) = self.features.get(&feature) {
            return Ok(*info);
        }
        let reply = self.call(0, 0, &feature.to_be_bytes())?;
        let [index, _, version, ..] = reply.as_slice() else {
            return Err(Error::Malformed);
        };
        if *index == 0 && feature != 0 {
            return Err(Error::UnsupportedFeature(feature));
        }
        let info = (*index, *version);
        self.features.insert(feature, info);
        Ok(info)
    }

    pub fn request(&mut self, feature: u16, function: u8, params: &[u8]) -> Result<Vec<u8>> {
        let (index, _) = self.feature_info(feature)?;
        self.call(index, function, params)
    }

    pub fn enumerate_features(&mut self) -> Result<Vec<(u16, u8, u8)>> {
        let reply = self.request(0x0001, 1, &[0])?;
        let (&count, table) = reply.split_first().ok_or(Error::Malformed)?;
        if table.len() != usize::from(count) * 4 {
            return Err(Error::Malformed);
        }
        Ok(table
            .chunks_exact(4)
            .enumerate()
            .map(|(index, entry)| {
                (
                    u16::from_be_bytes([entry[0], entry[1]]),
                    index as u8,
                    entry[2],
                )
            })
            .collect())
    }

    pub fn battery(&mut self) -> Result<BatteryState> {
        let reply = self.request(BATTERY, 0, &[])?;
        let [percent @ 0..=100, _, status, ..] = reply.as_slice() else {
            return Err(Error::Malformed);
        };
        Ok(BatteryState {
            percentage: *percent,
            approximate: false,
            voltage_mv: None,
            status: match status {
                0 => ChargeStatus::Discharging,
                1 | 2 => ChargeStatus::Charging,
                _ => ChargeStatus::Unknown,
            },
        })
    }

    /// Direct USB and bridged LIGHTSPEED have different routes. Only accept
    /// a direct framing variant after the wired headset itself identifies its
    /// playback feature. Probing is read-only and never retries a setter.
    pub fn identify(&mut self) -> Result<()> {
        if self.wired && !self.features.contains_key(&0x020d) {
            for prefix in [&[0x51][..], &PREFIX, &[0x50, 0x00]] {
                self.prefix = prefix;
                if self.feature_info(0x020d).is_ok() {
                    return Ok(());
                }
            }
            return Err(Error::other(
                "G522 wired Centurion endpoint did not respond",
            ));
        }
        self.feature_info(0x020d).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observed_g522_bridge_lookup() {
        let frames = reports(&PREFIX, &[0, SW_ID, 0, 3]).unwrap();
        assert_eq!(&frames[0][..8], &[0x50, 0x23, 5, 0, 0, 0x0a, 0, 3]);
        let mut msg = Reassembly::default();
        let answer = msg
            .push(&PREFIX, &[0x50, 0x23, 6, 0, 0, 0x0a, 3, 0, 1])
            .unwrap()
            .unwrap();
        assert_eq!(
            reply_data(&answer, 0, SW_ID).unwrap(),
            Some([3, 0, 1].as_slice())
        );
    }

    #[test]
    fn fragmented_payload_is_complete_or_discarded() {
        let data: Vec<u8> = (0..124).collect();
        let frames = reports(&PREFIX, &data).unwrap();
        assert_eq!([frames[0][3], frames[1][3], frames[2][3]], [1, 3, 4]);
        let mut msg = Reassembly::default();
        assert!(msg.push(&PREFIX, &frames[0]).unwrap().is_none());
        assert!(msg.push(&PREFIX, &frames[2]).unwrap().is_none());
        for frame in &frames[..2] {
            assert!(msg.push(&PREFIX, frame).unwrap().is_none());
        }
        assert_eq!(msg.push(&PREFIX, &frames[2]).unwrap().unwrap(), data);
        assert!(msg.push(&PREFIX, &[0x50, 0x23, 30, 0, 1]).is_err());
    }
}
