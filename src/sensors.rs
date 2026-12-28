use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Heat {
    pub chip: Option<f64>,
    pub ssd: Option<f64>,
    pub battery: Option<f64>,
}

fn heat(sensors: impl Iterator<Item = (String, f64)>) -> Heat {
    let mut out = Heat::default();
    for (name, degrees) in sensors.filter(|(_, d)| (1.0..130.0).contains(d)) {
        let part = match name.as_str() {
            n if n.contains("tdie") => &mut out.chip,
            n if n.starts_with("NAND") => &mut out.ssd,
            "gas gauge battery" => &mut out.battery,
            _ => continue,
        };
        *part = Some(part.unwrap_or(0.0).max(crate::sample::tenth(degrees)));
    }
    out
}

pub use imp::{Thermometer, listening};

#[cfg(not(target_os = "macos"))]
mod imp {
    pub struct Thermometer;
    impl Thermometer {
        pub fn new() -> Thermometer {
            Thermometer
        }
        pub fn read(&self) -> super::Heat {
            super::heat(std::iter::empty())
        }
    }
    pub fn listening() -> Vec<i32> {
        vec![]
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::{Heat, heat};
    use crate::cf::{Owned, Ref, list, string};
    use std::ffi::c_void;

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IOHIDEventSystemClientCreate(allocator: Ref) -> Ref;
        fn IOHIDEventSystemClientSetMatching(client: Ref, matching: Ref) -> i32;
        fn IOHIDEventSystemClientCopyServices(client: Ref) -> Ref;
        fn IOHIDServiceClientCopyProperty(service: Ref, key: Ref) -> Ref;
        fn IOHIDServiceClientCopyEvent(service: Ref, kind: i64, options: i32, timestamp: i64) -> Ref;
        fn IOHIDEventGetFloatValue(event: Ref, field: i32) -> f64;
    }

    const TEMPERATURE: i32 = 15;

    pub struct Thermometer(Option<Owned>);

    impl Thermometer {
        pub fn new() -> Thermometer {
            let client = Owned::new(unsafe { IOHIDEventSystemClientCreate(std::ptr::null()) });
            if let Some(client) = &client {
                let sensors = Owned::numbers(&[(c"PrimaryUsagePage", 0xff00), (c"PrimaryUsage", 5)]);
                unsafe { IOHIDEventSystemClientSetMatching(client.get(), sensors.get()) };
            }
            Thermometer(client)
        }

        pub fn read(&self) -> Heat {
            let services = self.0.as_ref().and_then(|c| Owned::new(unsafe { IOHIDEventSystemClientCopyServices(c.get()) }));
            let one = |service| {
                let name = Owned::new(unsafe { IOHIDServiceClientCopyProperty(service, Owned::text(c"Product").get()) })?;
                let event = Owned::new(unsafe { IOHIDServiceClientCopyEvent(service, TEMPERATURE.into(), 0, 0) })?;
                Some((string(name.get())?, unsafe { IOHIDEventGetFloatValue(event.get(), TEMPERATURE << 16) }))
            };
            heat(services.iter().flat_map(|s| list(s.get())).filter_map(one))
        }
    }

    #[repr(C)]
    struct Address {
        selector: u32,
        scope: u32,
        element: u32,
    }

    #[link(name = "CoreAudio", kind = "framework")]
    unsafe extern "C" {
        fn AudioObjectGetPropertyDataSize(object: u32, address: *const Address, qualifiers: u32, qualifier: Ref, size: *mut u32) -> i32;
        fn AudioObjectGetPropertyData(
            object: u32,
            address: *const Address,
            qualifiers: u32,
            qualifier: Ref,
            size: *mut u32,
            data: *mut c_void,
        ) -> i32;
    }

    fn values(object: u32, selector: &[u8; 4]) -> Vec<u32> {
        let address = Address { selector: u32::from_be_bytes(*selector), scope: u32::from_be_bytes(*b"glob"), element: 0 };
        let mut size = 0;
        if unsafe { AudioObjectGetPropertyDataSize(object, &address, 0, std::ptr::null(), &mut size) } != 0 {
            return vec![];
        }
        let mut out = vec![0u32; size as usize / 4];
        let failed = unsafe { AudioObjectGetPropertyData(object, &address, 0, std::ptr::null(), &mut size, out.as_mut_ptr().cast()) } != 0;
        out.truncate(if failed { 0 } else { size as usize / 4 });
        out
    }

    pub fn listening() -> Vec<i32> {
        const SYSTEM: u32 = 1;
        let hears = |o: &u32| values(*o, b"piri").first().is_some_and(|v| *v != 0);
        values(SYSTEM, b"prs#").into_iter().filter(hears).filter_map(|o| values(o, b"ppid").first().map(|p| *p as i32)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn this_mac_tells_its_temperature_again_and_again() {
        let t = Thermometer::new();
        for _ in 0..3 {
            assert!(t.read().chip.is_some());
            listening();
        }
    }

    #[test]
    fn each_part_shows_its_hottest_sensor_and_broken_ones_are_left_out() {
        let sensors = [
            ("PMU tdie1", 51.2),
            ("PMU2 tdie4", 58.26),
            ("PMU tdev1", 90.0),
            ("PMU tdie9", -21.0),
            ("NAND CH0 temp", 44.0),
            ("gas gauge battery", 31.0),
        ];
        let got = heat(sensors.map(|(n, d)| (n.to_string(), d)).into_iter());
        assert_eq!(got, Heat { chip: Some(58.3), ssd: Some(44.0), battery: Some(31.0) });
    }
}
