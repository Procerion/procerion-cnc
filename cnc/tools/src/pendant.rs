//! The XHC HB04 pendant (wired USB, «LHB04»/«WHB04» families with the same reports, USB
//! 10CE:EB70). The protocol was read from the device itself, not from other drivers.
//!
//! - **Input report 4** (6 bytes): `04 key1 key2 selector wheel key1`. A key is held while its
//!   code is in the report; a report with key 0 is the release. The selector gives the axis or
//!   the knob the wheel works on; the wheel is a signed count of detents since the last report.
//! - **Feature report 6** (8 bytes: the id and 7 bytes): the display, 42 bytes in six reports:
//!   `FE FD 0C`, six positions (work X Y Z, machine X Y Z), each an unsigned 16-bit integer part
//!   and a 16-bit fraction in ten-thousandths with the sign in its top bit, then the feed
//!   override %, the spindle override %, the feed and the spindle speed (16 bits each, little
//!   endian) and the step code.
//!
//! The pendant is an operator's convenience, never a safety device: the emergency stop and
//! Enable are the machine's own.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const VENDOR: u16 = 0x10CE;
pub const PRODUCT: u16 = 0xEB70;
/// How often the display is written.
pub const DISPLAY_EVERY: Duration = Duration::from_millis(150);

/// A key on the pendant.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    Reset,
    Stop,
    GotoZero,
    StartPause,
    Rewind,
    ProbeZ,
    Spindle,
    Half,
    Zero,
    SafeZ,
    Home,
    /// Macro 1–7 (macro 4 and 5 are the step and MPG keys).
    Macro(u8),
    StepPlus,
    MpgMode,
    Other(u8),
}

impl Key {
    pub fn from_code(code: u8) -> Option<Key> {
        Some(match code {
            0x00 => return None,
            0x17 => Key::Reset,
            0x16 => Key::Stop,
            0x01 => Key::GotoZero,
            0x02 => Key::StartPause,
            0x03 => Key::Rewind,
            0x04 => Key::ProbeZ,
            0x0c => Key::Spindle,
            0x06 => Key::Half,
            0x07 => Key::Zero,
            0x08 => Key::SafeZ,
            0x09 => Key::Home,
            0x0a => Key::Macro(1),
            0x0b => Key::Macro(2),
            0x05 => Key::Macro(3),
            0x0d => Key::StepPlus,
            0x0e => Key::MpgMode,
            0x0f => Key::Macro(6),
            0x10 => Key::Macro(7),
            other => Key::Other(other),
        })
    }

    /// The key's name as printed on the pendant.
    pub fn label(self) -> String {
        match self {
            Key::Reset => "RESET".into(),
            Key::Stop => "Stop".into(),
            Key::GotoZero => "Goto zero".into(),
            Key::StartPause => "Start/Pause".into(),
            Key::Rewind => "Rewind".into(),
            Key::ProbeZ => "Probe-Z".into(),
            Key::Spindle => "Spindle".into(),
            Key::Half => "=1/2".into(),
            Key::Zero => "=0".into(),
            Key::SafeZ => "Safe-Z".into(),
            Key::Home => "Home".into(),
            Key::Macro(n) => format!("Macro-{n}"),
            Key::StepPlus => "STEP++".into(),
            Key::MpgMode => "MPG mode".into(),
            Key::Other(code) => format!("0x{code:02x}"),
        }
    }
}

/// The selector knob.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selector {
    Off,
    X,
    Y,
    Z,
    A,
    Spindle,
    Feed,
    Other(u8),
}

impl Selector {
    pub fn from_code(code: u8) -> Selector {
        match code {
            0x00 => Selector::Off,
            0x11 => Selector::X,
            0x12 => Selector::Y,
            0x13 => Selector::Z,
            0x18 => Selector::A,
            0x14 => Selector::Spindle,
            0x15 => Selector::Feed,
            other => Selector::Other(other),
        }
    }

    /// The machine axis (0–2) the wheel moves in this position.
    pub fn axis(self) -> Option<usize> {
        match self {
            Selector::X => Some(0),
            Selector::Y => Some(1),
            Selector::Z => Some(2),
            _ => None,
        }
    }

    pub fn label(self) -> String {
        match self {
            Selector::Off => "OFF".into(),
            Selector::X => "X".into(),
            Selector::Y => "Y".into(),
            Selector::Z => "Z".into(),
            Selector::A => "A".into(),
            Selector::Spindle => "Spindle".into(),
            Selector::Feed => "Feed".into(),
            Selector::Other(code) => format!("0x{code:02x}"),
        }
    }
}

/// One input report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Report {
    pub key: Option<Key>,
    pub selector: Selector,
    pub wheel: i8,
}

/// Reads input report 4; anything else is none.
pub fn decode(bytes: &[u8]) -> Option<Report> {
    match bytes {
        [4, key, _, selector, wheel, ..] => Some(Report {
            key: Key::from_code(*key),
            selector: Selector::from_code(*selector),
            wheel: *wheel as i8,
        }),
        _ => None,
    }
}

/// What the pendant tells.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Connected,
    Disconnected(String),
    Pressed(Key),
    Released(Key),
    Selected(Selector),
    /// Detents of the wheel (positive clockwise) in a selector position.
    Wheel { selector: Selector, detents: i32 },
}

/// Turns reports into events: a key once when pressed, the selector when it changes.
#[derive(Default)]
pub struct Decoder {
    key: Option<Key>,
    selector: Option<Selector>,
}

impl Decoder {
    pub fn feed(&mut self, report: Report) -> Vec<Event> {
        let mut events = Vec::new();
        if self.selector != Some(report.selector) {
            self.selector = Some(report.selector);
            events.push(Event::Selected(report.selector));
        }
        if report.key != self.key {
            if let Some(key) = self.key {
                events.push(Event::Released(key));
            }
            if let Some(key) = report.key {
                events.push(Event::Pressed(key));
            }
            self.key = report.key;
        }
        if report.wheel != 0 {
            events.push(Event::Wheel { selector: report.selector, detents: i32::from(report.wheel) });
        }
        events
    }
}

/// What the display shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Display {
    /// Work coordinates X Y Z, mm.
    pub work: [f64; 3],
    /// Machine coordinates X Y Z, mm.
    pub machine: [f64; 3],
    /// The feed override, %.
    pub feed_override: f64,
    /// The spindle override, %.
    pub spindle_override: f64,
    /// The feed, mm/min.
    pub feed: f64,
    /// The spindle speed, rpm.
    pub spindle: f64,
    /// The step code shown in the corner.
    pub step: u8,
}

impl Default for Display {
    fn default() -> Self {
        Self { work: [0.; 3], machine: [0.; 3], feed_override: 100., spindle_override: 100., feed: 0., spindle: 0., step: 0 }
    }
}

/// The highest number the display can show.
pub const LARGEST: f64 = 65535.9999;

fn position(value: f64, out: &mut Vec<u8>) {
    let value = if value.is_finite() { value.clamp(-LARGEST, LARGEST) } else { 0. };
    let all = (value.abs() * 10000.).round() as u32;
    let whole = (all / 10000) as u16;
    let mut fraction = (all % 10000) as u16;
    if value < 0. && all > 0 {
        fraction |= 0x8000;
    }
    out.extend(whole.to_le_bytes());
    out.extend(fraction.to_le_bytes());
}

fn word(value: f64, out: &mut Vec<u8>) {
    let value = if value.is_finite() { value.round().clamp(0., 65535.) } else { 0. };
    out.extend((value as u16).to_le_bytes());
}

impl Display {
    /// The 42 bytes of the display.
    pub fn bytes(&self) -> [u8; 42] {
        let mut out = vec![0xFE, 0xFD, 0x0C];
        for value in self.work.iter().chain(&self.machine) {
            position(*value, &mut out);
        }
        for value in [self.feed_override, self.spindle_override, self.feed, self.spindle] {
            word(value, &mut out);
        }
        out.push(self.step);
        out.resize(42, 0);
        out.try_into().unwrap_or([0; 42])
    }

    /// The display as the six feature reports the pendant takes.
    pub fn reports(&self) -> Vec<[u8; 8]> {
        self.bytes()
            .chunks(7)
            .map(|chunk| {
                let mut report = [0u8; 8];
                report[0] = 6;
                report[1..1 + chunk.len()].copy_from_slice(chunk);
                report
            })
            .collect()
    }
}

/// The pendant, read and written in its own thread; it is found again when it is plugged in.
pub struct Pendant {
    events: Receiver<Event>,
    display: Arc<Mutex<Display>>,
    stop: Arc<AtomicBool>,
}

impl Pendant {
    pub fn start() -> Pendant {
        let (sender, events) = mpsc::channel();
        let display = Arc::new(Mutex::new(Display::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let (shown, stopped) = (display.clone(), stop.clone());
        let _ = std::thread::Builder::new().name("pendant".into()).spawn(move || watch(sender, shown, stopped));
        Pendant { events, display, stop }
    }

    /// The events since the last call.
    pub fn events(&self) -> Vec<Event> {
        self.events.try_iter().collect()
    }

    /// What the display is to show from now on.
    pub fn show(&self, display: Display) {
        if let Ok(mut shown) = self.display.lock() {
            *shown = display;
        }
    }
}

impl Drop for Pendant {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn watch(events: Sender<Event>, display: Arc<Mutex<Display>>, stop: Arc<AtomicBool>) {
    let mut last_problem = String::new();
    while !stop.load(Ordering::Relaxed) {
        match device::Device::open() {
            Ok(Some(mut device)) => {
                last_problem.clear();
                if events.send(Event::Connected).is_err() {
                    return;
                }
                let reason = serve(&mut device, &events, &display, &stop);
                if events.send(Event::Disconnected(reason)).is_err() {
                    return;
                }
            }
            Ok(None) => {}
            Err(problem) => {
                // Found but not opened (in use, or no permission): said once.
                if problem != last_problem {
                    last_problem = problem.clone();
                    if events.send(Event::Disconnected(problem)).is_err() {
                        return;
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

fn serve(device: &mut device::Device, events: &Sender<Event>, display: &Mutex<Display>, stop: &AtomicBool) -> String {
    let mut decoder = Decoder::default();
    let mut written: Option<Display> = None;
    let mut last_write = std::time::Instant::now() - DISPLAY_EVERY;
    while !stop.load(Ordering::Relaxed) {
        match device.read(Duration::from_millis(50)) {
            Ok(Some(bytes)) => {
                if let Some(report) = decode(&bytes) {
                    for event in decoder.feed(report) {
                        if events.send(event).is_err() {
                            return String::new();
                        }
                    }
                }
            }
            Ok(None) => {}
            Err(error) => return error,
        }
        let wanted = display.lock().map(|d| *d).unwrap_or_default();
        // Rewritten when it changes, and once a second in case the pendant was reset.
        let due = written != Some(wanted) || last_write.elapsed() >= Duration::from_secs(1);
        if due && last_write.elapsed() >= DISPLAY_EVERY {
            for report in wanted.reports() {
                if let Err(error) = device.set_feature(&report) {
                    return error;
                }
            }
            written = Some(wanted);
            last_write = std::time::Instant::now();
        }
    }
    String::new()
}

#[cfg(windows)]
mod device {
    //! Windows: the pendant is two HID collections, one with the input report and one with
    //! the feature report; the input is read with overlapped I/O so the thread can stop.
    use std::time::Duration;
    use windows_sys::core::GUID;
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::*;
    use windows_sys::Win32::Devices::HumanInterfaceDevice::*;
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::Storage::FileSystem::*;
    use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
    use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

    pub struct Device {
        input: HANDLE,
        feature: HANDLE,
        length: usize,
        buffer: Box<[u8; 64]>,
        overlapped: Box<OVERLAPPED>,
        pending: bool,
    }

    // The handles belong to the pendant's thread only.
    unsafe impl Send for Device {}

    fn paths() -> Vec<Vec<u16>> {
        let wanted = format!("vid_{:04x}&pid_{:04x}", super::VENDOR, super::PRODUCT);
        let mut out = Vec::new();
        unsafe {
            let mut guid: GUID = std::mem::zeroed();
            HidD_GetHidGuid(&mut guid);
            let set = SetupDiGetClassDevsW(&guid, std::ptr::null(), std::ptr::null_mut(), DIGCF_PRESENT | DIGCF_DEVICEINTERFACE);
            if set as isize == -1 {
                return out;
            }
            let mut index = 0;
            loop {
                let mut data: SP_DEVICE_INTERFACE_DATA = std::mem::zeroed();
                data.cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;
                if SetupDiEnumDeviceInterfaces(set, std::ptr::null(), &guid, index, &mut data) == 0 {
                    break;
                }
                index += 1;
                let mut size = 0u32;
                SetupDiGetDeviceInterfaceDetailW(set, &data, std::ptr::null_mut(), 0, &mut size, std::ptr::null_mut());
                if size == 0 {
                    continue;
                }
                // u64 for the alignment of the detail structure.
                let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
                let detail = buffer.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
                (*detail).cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
                if SetupDiGetDeviceInterfaceDetailW(set, &data, detail, size, std::ptr::null_mut(), std::ptr::null_mut()) == 0 {
                    continue;
                }
                let start = std::ptr::addr_of!((*detail).DevicePath) as *const u16;
                let longest = (size as usize - 4) / 2;
                let mut length = 0;
                while length < longest && *start.add(length) != 0 {
                    length += 1;
                }
                let path = std::slice::from_raw_parts(start, length).to_vec();
                if String::from_utf16_lossy(&path).to_lowercase().contains(&wanted) {
                    let mut path = path;
                    path.push(0);
                    out.push(path);
                }
            }
            SetupDiDestroyDeviceInfoList(set);
        }
        out
    }

    unsafe fn open_path(path: &[u16], flags: u32) -> HANDLE {
        CreateFileW(
            path.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            flags,
            std::ptr::null_mut(),
        )
    }

    /// The input and feature lengths of a collection.
    unsafe fn lengths(handle: HANDLE) -> (usize, usize) {
        let mut parsed: PHIDP_PREPARSED_DATA = 0;
        if !HidD_GetPreparsedData(handle, &mut parsed) {
            return (0, 0);
        }
        let mut caps: HIDP_CAPS = std::mem::zeroed();
        HidP_GetCaps(parsed, &mut caps);
        HidD_FreePreparsedData(parsed);
        (usize::from(caps.InputReportByteLength), usize::from(caps.FeatureReportByteLength))
    }

    impl Device {
        /// The pendant when it is plugged in (none when it is not).
        pub fn open() -> Result<Option<Device>, String> {
            let paths = paths();
            if paths.is_empty() {
                return Ok(None);
            }
            unsafe {
                let mut input = None;
                let mut feature = None;
                for path in &paths {
                    let probe = open_path(path, 0);
                    if probe == INVALID_HANDLE_VALUE {
                        continue;
                    }
                    let (in_length, feature_length) = lengths(probe);
                    CloseHandle(probe);
                    if in_length > 0 && input.is_none() {
                        let handle = open_path(path, FILE_FLAG_OVERLAPPED);
                        if handle != INVALID_HANDLE_VALUE {
                            input = Some((handle, in_length.min(64)));
                        }
                    } else if feature_length >= 8 && feature.is_none() {
                        let handle = open_path(path, 0);
                        if handle != INVALID_HANDLE_VALUE {
                            feature = Some(handle);
                        }
                    }
                }
                match (input, feature) {
                    (Some((input, length)), Some(feature)) => {
                        let mut overlapped: Box<OVERLAPPED> = Box::new(std::mem::zeroed());
                        overlapped.hEvent = CreateEventW(std::ptr::null(), 1, 0, std::ptr::null());
                        Ok(Some(Device { input, feature, length, buffer: Box::new([0; 64]), overlapped, pending: false }))
                    }
                    (input, feature) => {
                        if let Some((handle, _)) = input {
                            CloseHandle(handle);
                        }
                        if let Some(handle) = feature {
                            CloseHandle(handle);
                        }
                        Err("The pendant is plugged in but cannot be opened (is another program using it?).".into())
                    }
                }
            }
        }

        /// A report, or none when nothing came within the time.
        pub fn read(&mut self, wait: Duration) -> Result<Option<Vec<u8>>, String> {
            unsafe {
                if !self.pending {
                    let ok = ReadFile(
                        self.input,
                        self.buffer.as_mut_ptr(),
                        self.length as u32,
                        std::ptr::null_mut(),
                        &mut *self.overlapped,
                    );
                    if ok == 0 && GetLastError() != ERROR_IO_PENDING {
                        return Err(format!("The pendant was unplugged ({}).", GetLastError()));
                    }
                    self.pending = true;
                }
                if WaitForSingleObject(self.overlapped.hEvent, wait.as_millis() as u32) == WAIT_TIMEOUT {
                    return Ok(None);
                }
                let mut got = 0u32;
                self.pending = false;
                if GetOverlappedResult(self.input, &*self.overlapped, &mut got, 0) == 0 {
                    return Err(format!("The pendant was unplugged ({}).", GetLastError()));
                }
                Ok(Some(self.buffer[..got as usize].to_vec()))
            }
        }

        pub fn set_feature(&mut self, report: &[u8; 8]) -> Result<(), String> {
            if unsafe { HidD_SetFeature(self.feature, report.as_ptr() as _, 8) } {
                Ok(())
            } else {
                Err(format!("The pendant's display was not written ({}).", unsafe { GetLastError() }))
            }
        }
    }

    impl Drop for Device {
        fn drop(&mut self) {
            unsafe {
                if self.pending {
                    CancelIoEx(self.input, &*self.overlapped);
                    let mut got = 0u32;
                    GetOverlappedResult(self.input, &*self.overlapped, &mut got, 1);
                }
                CloseHandle(self.overlapped.hEvent);
                CloseHandle(self.input);
                CloseHandle(self.feature);
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod device {
    //! Linux: the pendant's hidraw node, found by its id in sysfs. The user needs read and
    //! write access to it (a udev rule).
    use std::fs::File;
    use std::io::Read;
    use std::os::fd::AsRawFd;
    use std::time::Duration;

    pub struct Device {
        file: File,
    }

    fn node() -> Option<String> {
        let wanted = format!("HID_ID=0003:{:08X}:{:08X}", super::VENDOR, super::PRODUCT);
        let mut nodes: Vec<String> = std::fs::read_dir("/sys/class/hidraw")
            .ok()?
            .flatten()
            .filter(|entry| {
                std::fs::read_to_string(entry.path().join("device/uevent"))
                    .is_ok_and(|text| text.lines().any(|line| line.eq_ignore_ascii_case(&wanted)))
            })
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        nodes.sort();
        nodes.into_iter().next().map(|name| format!("/dev/{name}"))
    }

    /// HIDIOCSFEATURE(len): _IOC(_IOC_READ | _IOC_WRITE, 'H', 0x06, len).
    fn set_feature_request(length: usize) -> u64 {
        (3u64 << 30) | ((length as u64) << 16) | (u64::from(b'H') << 8) | 0x06
    }

    impl Device {
        pub fn open() -> Result<Option<Device>, String> {
            let Some(path) = node() else { return Ok(None) };
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&path)
                .map(|file| Some(Device { file }))
                .map_err(|error| format!("The pendant {path} cannot be opened: {error}"))
        }

        pub fn read(&mut self, wait: Duration) -> Result<Option<Vec<u8>>, String> {
            let mut poll = libc::pollfd { fd: self.file.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            let ready = unsafe { libc::poll(&mut poll, 1, wait.as_millis() as libc::c_int) };
            if ready < 0 {
                return Err(format!("The pendant cannot be read: {}", std::io::Error::last_os_error()));
            }
            if ready == 0 {
                return Ok(None);
            }
            if poll.revents & (libc::POLLHUP | libc::POLLERR) != 0 {
                return Err("The pendant was unplugged.".into());
            }
            let mut buffer = [0u8; 64];
            match self.file.read(&mut buffer) {
                Ok(0) => Err("The pendant was unplugged.".into()),
                Ok(length) => Ok(Some(buffer[..length].to_vec())),
                Err(error) => Err(format!("The pendant was unplugged: {error}")),
            }
        }

        pub fn set_feature(&mut self, report: &[u8; 8]) -> Result<(), String> {
            let mut copy = *report;
            let result = unsafe { libc::ioctl(self.file.as_raw_fd(), set_feature_request(copy.len()) as _, copy.as_mut_ptr()) };
            if result < 0 {
                Err(format!("The pendant's display was not written: {}", std::io::Error::last_os_error()))
            } else {
                Ok(())
            }
        }
    }

    #[cfg(test)]
    #[test]
    fn the_feature_request_is_hidiocsfeature() {
        // As <linux/hidraw.h> gives it for 8 bytes.
        assert_eq!(set_feature_request(8), 0xC008_4806);
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod device {
    use std::time::Duration;

    pub struct Device;

    impl Device {
        pub fn open() -> Result<Option<Device>, String> {
            Ok(None)
        }

        pub fn read(&mut self, _: Duration) -> Result<Option<Vec<u8>>, String> {
            Ok(None)
        }

        pub fn set_feature(&mut self, _: &[u8; 8]) -> Result<(), String> {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_from_the_pendant_are_keys_the_selector_and_the_wheel() {
        // As read from the device: Start/Pause on X, released, two detents back and forth.
        let mut decoder = Decoder::default();
        let report = |bytes: [u8; 6]| decode(&bytes).unwrap();
        assert_eq!(
            decoder.feed(report([0x04, 0x02, 0x00, 0x11, 0x00, 0x02])),
            [Event::Selected(Selector::X), Event::Pressed(Key::StartPause)]
        );
        assert_eq!(decoder.feed(report([0x04, 0x00, 0x00, 0x11, 0x00, 0x00])), [Event::Released(Key::StartPause)]);
        assert_eq!(decoder.feed(report([0x04, 0x00, 0x00, 0x11, 0x01, 0x00])), [Event::Wheel { selector: Selector::X, detents: 1 }]);
        assert!(decoder.feed(report([0x04, 0x00, 0x00, 0x11, 0x00, 0x00])).is_empty());
        assert_eq!(decoder.feed(report([0x04, 0x00, 0x00, 0x15, 0xff, 0x00])), [
            Event::Selected(Selector::Feed),
            Event::Wheel { selector: Selector::Feed, detents: -1 }
        ]);
        assert_eq!(decode(&[0x06, 0, 0, 0, 0, 0]), None);
        for (code, key) in [(0x17, Key::Reset), (0x16, Key::Stop), (0x0d, Key::StepPlus), (0x0e, Key::MpgMode), (0x10, Key::Macro(7))] {
            assert_eq!(Key::from_code(code), Some(key));
        }
        assert_eq!(Selector::from_code(0x13).axis(), Some(2));
        assert_eq!(Selector::from_code(0x14).axis(), None);
    }

    #[test]
    fn the_display_is_six_feature_reports_as_the_pendant_showed_them() {
        // The test pattern shown on the pendant: work 12.345 −6.789 1.000, machine 100.500
        // 200.250 −3.000, overrides 100/90 %, feed 1500, spindle 12000, step code 3.
        let display = Display {
            work: [12.345, -6.789, 1.],
            machine: [100.5, 200.25, -3.],
            feed_override: 100.,
            spindle_override: 90.,
            feed: 1500.,
            spindle: 12000.,
            step: 3,
        };
        let bytes = display.bytes();
        assert_eq!(&bytes[..7], &[0xFE, 0xFD, 0x0C, 12, 0, 0x7A, 0x0D]);
        // −6.789: 6 and 7890 with the sign bit.
        assert_eq!(&bytes[7..11], &[6, 0, 0xD2, 0x9E]);
        assert_eq!(&bytes[23..27], &[3, 0, 0, 0x80]);
        assert_eq!(&bytes[27..36], &[100, 0, 90, 0, 0xDC, 0x05, 0xE0, 0x2E, 3]);
        assert!(bytes[36..].iter().all(|b| *b == 0));
        let reports = display.reports();
        assert_eq!(reports.len(), 6);
        assert!(reports.iter().all(|r| r[0] == 6));
        assert_eq!(&reports[0][1..], &bytes[..7]);
        assert_eq!(&reports[5][1..], &bytes[35..]);
        // Out of range and not a number: clamped and zero, never a wrong sign of 0.
        let edge = Display { work: [-0.00001, f64::NAN, 1e9], ..Display::default() }.bytes();
        assert_eq!(&edge[3..15], &[0, 0, 0, 0, 0, 0, 0, 0, 0xFF, 0xFF, 0x0F, 0x27]);
    }
}
