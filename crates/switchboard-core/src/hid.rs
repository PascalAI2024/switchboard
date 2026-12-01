//! HID device enumeration and handle opening via `hidapi`.

use std::ffi::CString;

use serde::{Deserialize, Serialize};

use crate::CoreError;

/// Summary of an attached HID interface (top-level collection on Windows).
///
/// Serial numbers are intentionally omitted: only [`Self::serial_present`] is
/// recorded so serials are never logged, serialized, or persisted.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HidDeviceInfo {
    pub path: String,
    pub vendor_id: u16,
    pub product_id: u16,
    pub usage_page: u16,
    pub usage: u16,
    pub interface_number: i32,
    pub release_number: u16,
    pub manufacturer: Option<String>,
    pub product: Option<String>,
    pub serial_present: bool,
    pub bus: String,
}

/// Owned handle to an opened HID interface.
#[derive(Debug)]
pub struct HidHandle {
    inner: hidapi::HidDevice,
}

impl HidHandle {
    /// Read the raw HID report descriptor into a newly allocated buffer.
    pub fn get_report_descriptor(&self) -> Result<Vec<u8>, CoreError> {
        let mut buf = vec![0u8; hidapi::MAX_REPORT_DESCRIPTOR_SIZE];
        let len = self.inner.get_report_descriptor(&mut buf)?;
        buf.truncate(len);
        Ok(buf)
    }

    /// Read a feature report from the device.
    ///
    /// `buf[0]` must be set to the target Report ID (or `0x00` if report IDs
    /// are not used). Returns the number of bytes read, including the report ID.
    pub fn get_feature_report(&self, buf: &mut [u8]) -> Result<usize, CoreError> {
        Ok(self.inner.get_feature_report(buf)?)
    }

    /// Write an output report to the device.
    pub fn write(&self, data: &[u8]) -> Result<usize, CoreError> {
        Ok(self.inner.write(data)?)
    }

    /// Read an input report with a timeout in milliseconds (`-1` blocks, `0` non-blocking).
    ///
    /// Returns `Ok(0)` when the timeout expires with no report available.
    pub fn read_timeout(&self, buf: &mut [u8], timeout_ms: i32) -> Result<usize, CoreError> {
        Ok(self.inner.read_timeout(buf, timeout_ms)?)
    }

    /// Borrow the underlying `hidapi::HidDevice`.
    pub fn as_hidapi(&self) -> &hidapi::HidDevice {
        &self.inner
    }

    /// Consume this handle and return the underlying `hidapi::HidDevice`.
    pub fn into_hidapi(self) -> hidapi::HidDevice {
        self.inner
    }
}

/// Enumerate all connected HID interfaces, sorted deterministically by
/// `(vendor_id, product_id, interface_number, usage_page, usage)`.
pub fn enumerate() -> Result<Vec<HidDeviceInfo>, CoreError> {
    let api = hidapi::HidApi::new()?;
    Ok(enumerate_with_api(&api))
}

/// Open a single HID interface by its platform device path.
pub fn open(path: &str) -> Result<HidHandle, CoreError> {
    let api = hidapi::HidApi::new()?;
    open_with_api(&api, path)
}

pub(crate) fn enumerate_with_api(api: &hidapi::HidApi) -> Vec<HidDeviceInfo> {
    let mut devices: Vec<HidDeviceInfo> = api.device_list().map(device_info_from_hidapi).collect();
    sort_devices(&mut devices);
    devices
}

pub(crate) fn open_with_api(api: &hidapi::HidApi, path: &str) -> Result<HidHandle, CoreError> {
    let c_path = CString::new(path).map_err(|err| CoreError::InvalidPath(err.to_string()))?;
    let device = api.open_path(c_path.as_c_str())?;
    Ok(HidHandle { inner: device })
}

fn device_info_from_hidapi(dev: &hidapi::DeviceInfo) -> HidDeviceInfo {
    let serial_present = dev.serial_number().is_some_and(|s| !s.is_empty())
        || dev.serial_number_raw().is_some_and(|s| !s.is_empty());

    HidDeviceInfo {
        path: dev.path().to_string_lossy().into_owned(),
        vendor_id: dev.vendor_id(),
        product_id: dev.product_id(),
        usage_page: dev.usage_page(),
        usage: dev.usage(),
        interface_number: dev.interface_number(),
        release_number: dev.release_number(),
        manufacturer: dev
            .manufacturer_string()
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        product: dev
            .product_string()
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        serial_present,
        bus: bus_type_name(dev.bus_type()).to_owned(),
    }
}

fn bus_type_name(bus: hidapi::BusType) -> &'static str {
    match bus {
        hidapi::BusType::Usb => "usb",
        hidapi::BusType::Bluetooth => "bluetooth",
        hidapi::BusType::I2c => "i2c",
        hidapi::BusType::Spi => "spi",
        hidapi::BusType::Unknown => "unknown",
    }
}

fn sort_devices(devices: &mut [HidDeviceInfo]) {
    devices.sort_by(|a, b| {
        (
            a.vendor_id,
            a.product_id,
            a.interface_number,
            a.usage_page,
            a.usage,
        )
            .cmp(&(
                b.vendor_id,
                b.product_id,
                b.interface_number,
                b.usage_page,
                b.usage,
            ))
            .then_with(|| a.path.cmp(&b.path))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_device(
        vid: u16,
        pid: u16,
        iface: i32,
        usage_page: u16,
        usage: u16,
        path: &str,
    ) -> HidDeviceInfo {
        HidDeviceInfo {
            path: path.to_owned(),
            vendor_id: vid,
            product_id: pid,
            usage_page,
            usage,
            interface_number: iface,
            release_number: 0x0100,
            manufacturer: Some("TestCorp".to_owned()),
            product: Some("Widget".to_owned()),
            serial_present: true,
            bus: "usb".to_owned(),
        }
    }

    #[test]
    fn sorts_by_contract_tuple() {
        let mut devices = vec![
            sample_device(0x046D, 0xC547, 2, 0xFF00, 0x0002, "p4"),
            sample_device(0x046D, 0xC547, 2, 0xFF00, 0x0001, "p3"),
            sample_device(0x046D, 0xC547, 0, 0x0001, 0x0002, "p2"),
            sample_device(0x046D, 0xC094, 0, 0x0001, 0x0002, "p1"),
            sample_device(0x0001, 0x0001, 0, 0x0001, 0x0006, "p0"),
        ];

        sort_devices(&mut devices);

        let paths: Vec<&str> = devices.iter().map(|d| d.path.as_str()).collect();
        assert_eq!(paths, vec!["p0", "p1", "p2", "p3", "p4"]);
    }

    #[test]
    fn bus_type_names_match_contract() {
        assert_eq!(bus_type_name(hidapi::BusType::Usb), "usb");
        assert_eq!(bus_type_name(hidapi::BusType::Bluetooth), "bluetooth");
        assert_eq!(bus_type_name(hidapi::BusType::I2c), "i2c");
        assert_eq!(bus_type_name(hidapi::BusType::Spi), "spi");
        assert_eq!(bus_type_name(hidapi::BusType::Unknown), "unknown");
    }
}
