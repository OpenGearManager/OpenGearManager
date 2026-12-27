// SPDX-License-Identifier: MIT
//! Which input devices are connected, from what the system knows anyway: no device is opened
//! or asked anything. For saying which plugin would handle one.
//!
//! - Linux: `/sys/bus/usb/devices`.
//! - Windows: the ids in the list of present HID devices; it has no names.
//! - Others: none.

/// A connected USB device with a HID interface, which is how plugins reach devices: a webcam of
/// a maker of mice is not one.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct UsbDevice {
    pub vendor_id: u16,
    pub product_id: u16,
    /// What the device calls itself; empty if unknown.
    pub name: String,
}

/// Sorted, each kind of device once.
pub fn hid_devices() -> Vec<UsbDevice> {
    let mut found = imp::hid_devices();
    found.sort();
    found.dedup();
    found
}

#[cfg(target_os = "linux")]
mod imp {
    pub fn hid_devices() -> Vec<super::UsbDevice> {
        super::in_sysfs(std::path::Path::new("/sys/bus/usb/devices"))
    }
}

/// `1-2` is a device, `1-2:1.0` an interface of it.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn in_sysfs(root: &std::path::Path) -> Vec<UsbDevice> {
    let read = |file: std::path::PathBuf| {
        let text = std::fs::read_to_string(file).ok()?;
        let text = text.trim().to_owned();
        (!text.is_empty()).then_some(text)
    };
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let names: Vec<String> = (entries.flatten())
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    let is_hid = |interface: &&String| {
        read(root.join(interface).join("bInterfaceClass")).is_some_and(|class| class == "03")
    };
    let devices = names.iter().filter(|name| !name.contains(':'));
    devices
        .filter_map(|device| {
            let interface = format!("{device}:");
            let mut interfaces = names.iter().filter(|n| n.starts_with(&interface));
            interfaces.find(is_hid)?;
            let file = |name: &str| read(root.join(device).join(name));
            let id = |name: &str| u16::from_str_radix(&file(name)?, 16).ok();
            let (maker, product) = (file("manufacturer"), file("product"));
            let name = match (maker, product) {
                (Some(maker), Some(product)) if !product.starts_with(&maker) => {
                    format!("{maker} {product}")
                }
                (maker, product) => product.or(maker).unwrap_or_default(),
            };
            Some(UsbDevice {
                vendor_id: id("idVendor")?,
                product_id: id("idProduct")?,
                name,
            })
        })
        .collect()
}

/// `HID\VID_046D&PID_C332&MI_01&Col02\8&…`
#[cfg_attr(not(windows), allow(dead_code))]
fn from_instance_id(id: &str) -> Option<UsbDevice> {
    let id = id.to_ascii_uppercase();
    let number = |key: &str| {
        let digits = id.split_once(key)?.1.get(..4)?;
        u16::from_str_radix(digits, 16).ok()
    };
    Some(UsbDevice {
        vendor_id: number("VID_")?,
        product_id: number("PID_")?,
        name: String::new(),
    })
}

#[cfg(windows)]
mod imp {
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
        CM_GETIDLIST_FILTER_ENUMERATOR, CM_GETIDLIST_FILTER_PRESENT, CM_Get_Device_ID_List_SizeW,
        CM_Get_Device_ID_ListW, CR_SUCCESS,
    };

    #[allow(unsafe_code)] // Win32 calls
    pub fn hid_devices() -> Vec<super::UsbDevice> {
        let filter: Vec<u16> = "HID\0".encode_utf16().collect();
        let flags = CM_GETIDLIST_FILTER_ENUMERATOR | CM_GETIDLIST_FILTER_PRESENT;
        let mut size = 0u32;
        // SAFETY: `filter` ends with 0 and lives through the call; `size` is written.
        let result = unsafe { CM_Get_Device_ID_List_SizeW(&mut size, filter.as_ptr(), flags) };
        if result != CR_SUCCESS || size == 0 {
            return Vec::new();
        }
        let mut list = vec![0u16; size as usize];
        // SAFETY: as above; at most `size` units are written to `list`, which has that many.
        let result =
            unsafe { CM_Get_Device_ID_ListW(filter.as_ptr(), list.as_mut_ptr(), size, flags) };
        if result != CR_SUCCESS {
            return Vec::new();
        }
        list.split(|unit| *unit == 0)
            .filter_map(|id| super::from_instance_id(&String::from_utf16_lossy(id)))
            .collect()
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
mod imp {
    pub fn hid_devices() -> Vec<super::UsbDevice> {
        Vec::new()
    }
}

// Linux only: this is how Linux lists USB devices, and Windows has no `:` in file names.
#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn reads_sysfs() {
        let root = std::env::temp_dir().join(format!("ogm-usb-{}", std::process::id()));
        let file = |path: &str, text: &str| {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, format!("{text}\n")).unwrap();
        };
        for (device, vendor, maker, product, class) in [
            ("1-2", "046d", "Logitech", "G502", "03"),
            ("1-3", "046d", "Logitech", "Logitech Webcam", "0e"),
            ("1-20", "1038", "", "Arctis", "03"),
        ] {
            file(&format!("{device}/idVendor"), vendor);
            file(&format!("{device}/idProduct"), "c332");
            file(&format!("{device}/manufacturer"), maker);
            file(&format!("{device}/product"), product);
            file(&format!("{device}:1.0/bInterfaceClass"), "01");
            file(&format!("{device}:1.1/bInterfaceClass"), class);
        }
        let mut found = in_sysfs(&root);
        found.sort();
        std::fs::remove_dir_all(&root).unwrap();
        let device = |vendor_id, name: &str| UsbDevice {
            vendor_id,
            product_id: 0xc332,
            name: name.into(),
        };
        let expected = [device(0x046d, "Logitech G502"), device(0x1038, "Arctis")];
        assert_eq!(found, expected);
        assert!(in_sysfs(&root).is_empty(), "no such folder");
    }

    #[test]
    fn reads_windows_ids() {
        let id = r"HID\VID_046D&PID_C332&MI_01&Col02\8&1a2b3c&0&0001";
        let device = from_instance_id(id).unwrap();
        assert_eq!((device.vendor_id, device.product_id), (0x046d, 0xc332));
        for other in ["", r"HID\ELAN0001&Col01\5&", r"HID\VID_04&PID_1", "VID_é"] {
            assert_eq!(from_instance_id(other), None, "{other}");
        }
    }
}
