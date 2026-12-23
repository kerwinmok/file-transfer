use std::io::{self, Read};

use windows::Win32::Devices::PortableDevices::*;
use windows::Win32::Foundation::{FILETIME, GENERIC_READ, PROPERTYKEY, SYSTEMTIME};
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PropVariantClear};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    IStream, STGM_READ,
};
use windows::Win32::System::Time::{SystemTimeToFileTime, TzSpecificLocalTimeToSystemTime};
use windows::Win32::System::Variant::VT_DATE;
use windows::core::{GUID, HSTRING, Interface, PWSTR};

use super::{Camera, Entry, Finder};
use crate::photo::{Details, Taken};

/// Lets the driver act for the app, which some of them need.
const SECURITY_IMPERSONATION: u32 = 0x0002_0000;
/// Between 1601, where windows starts counting, and 1970.
const MS_BEFORE_1970: u64 = 11_644_473_600_000;

fn create<T: Interface>(class: &GUID) -> windows::core::Result<T> {
    // SAFETY: com was set up on this thread by Phones::new
    unsafe { CoCreateInstance(class, None, CLSCTX_INPROC_SERVER) }
}

/// Copies text that windows made, and frees it.
fn take(text: PWSTR) -> String {
    if text.is_null() {
        return String::new();
    }
    // SAFETY: windows gives these away as null terminated and to be freed once
    unsafe {
        let copy = String::from_utf16_lossy(text.as_wide());
        CoTaskMemFree(Some(text.0 as *const _));
        copy
    }
}

/// Phones and cameras that windows knows about.
pub struct Phones(Option<IPortableDeviceManager>);

impl Phones {
    /// Has to be made on the thread that uses it. That thread never ends, so
    /// com isn't shut down again.
    pub fn new() -> Self {
        // SAFETY: called before anything else uses com on this thread
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Self(create(&PortableDeviceManager).ok())
    }

    fn all(&self) -> windows::core::Result<Vec<String>> {
        let Some(manager) = &self.0 else {
            return Ok(Vec::new());
        };
        // SAFETY: the list is as long as windows just said, and it only fills
        // in as many as it reports back
        unsafe {
            manager.RefreshDeviceList()?;
            let mut count = 0;
            manager.GetDevices(std::ptr::null_mut(), &mut count)?;
            if count == 0 {
                return Ok(Vec::new());
            }
            let mut ids = vec![PWSTR::null(); count as usize];
            manager.GetDevices(ids.as_mut_ptr(), &mut count)?;
            Ok(ids.into_iter().take(count as usize).map(take).collect())
        }
    }

    fn is_apple(&self, id: &str) -> bool {
        // the usb number for apple is part of the id
        if id.to_lowercase().contains("vid_05ac") {
            return true;
        }
        let Some(manager) = &self.0 else { return false };
        let mut text = [0u16; 128];
        let mut length = text.len() as u32;
        // SAFETY: windows gets the length of the text it can write to
        let answer = unsafe {
            let text = PWSTR(text.as_mut_ptr());
            manager.GetDeviceManufacturer(&HSTRING::from(id), text, &mut length)
        };
        answer.is_ok() && String::from_utf16_lossy(&text).contains("Apple")
    }
}

impl Finder for Phones {
    /// An iPhone if there is one, or else another phone or camera.
    fn find(&mut self) -> Option<String> {
        let mut ids = self.all().ok()?;
        // usb sticks and memory cards are listed too
        ids.retain(|id| !id.to_lowercase().contains("wpdbusenum"));
        let apple = ids.iter().position(|id| self.is_apple(id));
        (!ids.is_empty()).then(|| ids.swap_remove(apple.unwrap_or(0)))
    }

    fn open(&self, key: &str) -> io::Result<Box<dyn Camera>> {
        Ok(Box::new(Connection::open(key)?))
    }
}

struct Connection {
    device: IPortableDevice,
    content: IPortableDeviceContent,
    properties: IPortableDeviceProperties,
    resources: IPortableDeviceResources,
    /// What to ask about each file.
    keys: IPortableDeviceKeyCollection,
}

impl Connection {
    fn open(id: &str) -> windows::core::Result<Self> {
        let about_us: IPortableDeviceValues = create(&PortableDeviceValues)?;
        let device: IPortableDevice = create(&PortableDeviceFTM)?;
        // SAFETY: only passes values that live until the call is over
        unsafe {
            about_us.SetStringValue(&WPD_CLIENT_NAME, &HSTRING::from("File Transfer"))?;
            about_us.SetUnsignedIntegerValue(&WPD_CLIENT_MAJOR_VERSION, 1)?;
            about_us.SetUnsignedIntegerValue(&WPD_CLIENT_MINOR_VERSION, 0)?;
            about_us.SetUnsignedIntegerValue(&WPD_CLIENT_REVISION, 0)?;
            about_us.SetUnsignedIntegerValue(
                &WPD_CLIENT_SECURITY_QUALITY_OF_SERVICE,
                SECURITY_IMPERSONATION,
            )?;
            // reading is all it asks for, so nothing on the phone can change
            about_us.SetUnsignedIntegerValue(&WPD_CLIENT_DESIRED_ACCESS, GENERIC_READ.0)?;
            device.Open(&HSTRING::from(id), &about_us)?;
        }
        Self::with(device)
    }

    fn with(device: IPortableDevice) -> windows::core::Result<Self> {
        let keys: IPortableDeviceKeyCollection = create(&PortableDeviceKeyCollection)?;
        // SAFETY: the device is open, and the keys are constants
        unsafe {
            for key in [
                &WPD_OBJECT_CONTENT_TYPE,
                &WPD_OBJECT_ORIGINAL_FILE_NAME,
                &WPD_OBJECT_NAME,
                &WPD_OBJECT_SIZE,
                &WPD_OBJECT_DATE_AUTHORED,
                &WPD_OBJECT_DATE_CREATED,
                &WPD_OBJECT_DATE_MODIFIED,
            ] {
                keys.Add(key)?;
            }
            let content = device.Content()?;
            Ok(Self {
                properties: content.Properties()?,
                resources: content.Transfer()?,
                content,
                device,
                keys,
            })
        }
    }

    fn stream(&self, id: &str, what: &PROPERTYKEY) -> windows::core::Result<Stream> {
        let (mut stream, mut size) = (None, 0);
        // SAFETY: both results outlive the call
        unsafe {
            let read = STGM_READ.0;
            self.resources
                .GetStream(&HSTRING::from(id), what, read, &mut size, &mut stream)?;
        }
        stream
            .map(Stream)
            .ok_or_else(windows::core::Error::from_thread)
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        // SAFETY: nothing uses the device after this
        let _ = unsafe { self.device.Close() };
    }
}

impl Camera for Connection {
    fn name(&self) -> String {
        // SAFETY: the text is taken over and freed by take
        let name = unsafe {
            self.properties
                .GetValues(WPD_DEVICE_OBJECT_ID, None::<&IPortableDeviceKeyCollection>)
                .and_then(|values| {
                    values
                        .GetStringValue(&WPD_DEVICE_FRIENDLY_NAME)
                        .or_else(|_| values.GetStringValue(&WPD_DEVICE_MODEL))
                })
        };
        let name = name.map(take).unwrap_or_default();
        if name.is_empty() {
            "Phone".into()
        } else {
            name
        }
    }

    fn root(&self) -> String {
        "DEVICE".into()
    }

    fn children(&self, folder: &str) -> io::Result<Vec<String>> {
        let mut found = Vec::new();
        // SAFETY: windows gets the real length of the list and says how much
        // of it was filled in
        unsafe {
            let list = self.content.EnumObjects(
                0,
                &HSTRING::from(folder),
                None::<&IPortableDeviceValues>,
            )?;
            loop {
                let mut ids = [PWSTR::null(); 64];
                let mut count = 0;
                let answer = list.Next(&mut ids, &mut count);
                found.extend(ids.into_iter().take(count as usize).map(take));
                answer.ok()?;
                // anything but s_ok means that was the last of it
                if answer.0 != 0 || count == 0 {
                    return Ok(found);
                }
            }
        }
    }

    fn describe(&self, id: &str) -> io::Result<Entry> {
        // SAFETY: only reads values, and text is taken over by take
        unsafe {
            let values = self.properties.GetValues(&HSTRING::from(id), &self.keys)?;
            let text = |key| values.GetStringValue(key).map(take).unwrap_or_default();
            let mut name = text(&WPD_OBJECT_ORIGINAL_FILE_NAME);
            if name.is_empty() {
                name = text(&WPD_OBJECT_NAME);
            }
            let kind = values.GetGuidValue(&WPD_OBJECT_CONTENT_TYPE)?;
            if kind == WPD_CONTENT_TYPE_FOLDER || kind == WPD_CONTENT_TYPE_FUNCTIONAL_OBJECT {
                return Ok(Entry::Folder(name));
            }
            let date = [
                &WPD_OBJECT_DATE_AUTHORED,
                &WPD_OBJECT_DATE_CREATED,
                &WPD_OBJECT_DATE_MODIFIED,
            ]
            .into_iter()
            .find_map(|key| read_date(values.GetValue(key).ok()?));
            Ok(Entry::File(Details {
                name,
                size: values
                    .GetUnsignedLargeIntegerValue(&WPD_OBJECT_SIZE)
                    .unwrap_or(0),
                taken: date,
                modified_ms: date.and_then(to_unix_ms).unwrap_or(0),
            }))
        }
    }

    fn thumbnail(&self, id: &str) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        // they're a few kb, so a huge one is a mistake
        self.stream(id, &WPD_RESOURCE_THUMBNAIL)?
            .take(8 * 1024 * 1024)
            .read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    fn read(&self, id: &str) -> io::Result<Box<dyn Read>> {
        Ok(Box::new(self.stream(id, &WPD_RESOURCE_DEFAULT)?))
    }
}

fn read_date(mut value: PROPVARIANT) -> Option<Taken> {
    // SAFETY: the date is only read when the type says it is one, and the
    // value is cleared once
    unsafe {
        let inner = &value.Anonymous.Anonymous;
        let date = (inner.vt == VT_DATE as _).then(|| inner.Anonymous.date);
        let _ = PropVariantClear(&mut value);
        date.and_then(Taken::from_windows)
    }
}

/// The phone gives local time, but files have theirs in utc.
fn to_unix_ms(taken: Taken) -> Option<u64> {
    let local = SYSTEMTIME {
        wYear: taken.day.year.try_into().ok()?,
        wMonth: taken.day.month as u16,
        wDay: taken.day.day as u16,
        wHour: (taken.seconds / 3600) as u16,
        wMinute: (taken.seconds / 60 % 60) as u16,
        wSecond: (taken.seconds % 60) as u16,
        ..Default::default()
    };
    let (mut utc, mut file) = (SYSTEMTIME::default(), FILETIME::default());
    // SAFETY: plain values that outlive the calls
    unsafe {
        TzSpecificLocalTimeToSystemTime(None, &local, &mut utc).ok()?;
        SystemTimeToFileTime(&utc, &mut file).ok()?;
    }
    let ticks = u64::from(file.dwHighDateTime) << 32 | u64::from(file.dwLowDateTime);
    (ticks / 10_000).checked_sub(MS_BEFORE_1970)
}

struct Stream(IStream);

impl Read for Stream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let mut count = 0;
        let size = buffer.len().min(u32::MAX as usize) as u32;
        // SAFETY: windows gets the real size of the buffer
        unsafe {
            self.0
                .Read(buffer.as_mut_ptr().cast(), size, Some(&mut count))
                .ok()?;
        }
        Ok(count as usize)
    }
}

#[cfg(test)]
mod stand_in;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looks_for_phones_without_one() {
        // this pc may have one or not, it just shouldn't go wrong
        let _ = Phones::new().find();
    }

    #[test]
    fn keeps_the_time_when_converting_to_utc() {
        let taken = Taken::from_windows(46_378.75).unwrap();
        let ms = to_unix_ms(taken).unwrap();
        // 18:00 on 22 december 2026, give or take the time zone
        assert!(ms.abs_diff(1_797_962_400_000) <= 14 * 3_600_000, "{ms}");
        assert_eq!(ms % 60_000, 0);
    }
}
