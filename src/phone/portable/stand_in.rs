//! An iPhone that answers through the same windows interfaces as a real one,
//! so everything above the driver can be tested without a phone.

use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::UNIX_EPOCH;

use image::{DynamicImage, ImageFormat};
use windows::Win32::Foundation::{E_FAIL, E_NOTIMPL, S_FALSE, S_OK};
use windows::Win32::System::Com::CoTaskMemAlloc;
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::core::{HRESULT, OutRef, PCWSTR, Ref, Result, implement};

use super::*;
use crate::app::App;
use crate::phone::tests::{save_all, wait_for};
use crate::phone::{Phone, Status};
use crate::saved::SavedPhotos;
use crate::storage::Store;

/// Midnight on 22 december 2026, the way windows counts.
const DATE: f64 = 46_378.0;

#[derive(Clone)]
struct Object {
    id: &'static str,
    parent: &'static str,
    /// Folders don't have one.
    content: Option<Vec<u8>>,
    name: &'static str,
    date: Option<f64>,
    /// What it says the size is, when that isn't true.
    claimed: Option<u64>,
    broken: bool,
}

fn folder(id: &'static str, parent: &'static str, name: &'static str) -> Object {
    Object {
        id,
        parent,
        content: None,
        name,
        date: None,
        claimed: None,
        broken: false,
    }
}

fn file(id: &'static str, parent: &'static str, name: &'static str, date: f64) -> Object {
    let content = name.bytes().cycle().take(2_500_000).collect();
    Object {
        content: Some(content),
        date: Some(date),
        ..folder(id, parent, name)
    }
}

type Objects = Arc<Vec<Object>>;

fn find<'a>(objects: &'a Objects, id: &PCWSTR) -> Result<&'a Object> {
    let id = unsafe { id.to_string() }.unwrap();
    let object = objects.iter().find(|object| object.id == id);
    object.ok_or_else(|| E_FAIL.into())
}

/// Text that the other side has to free.
fn give(text: &str) -> PWSTR {
    let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
    unsafe {
        let copy = CoTaskMemAlloc(wide.len() * 2).cast::<u16>();
        copy.copy_from_nonoverlapping(wide.as_ptr(), wide.len());
        PWSTR(copy)
    }
}

fn no<T>() -> Result<T> {
    Err(E_NOTIMPL.into())
}

#[implement(IPortableDevice)]
struct Device(Objects);

impl IPortableDevice_Impl for Device_Impl {
    fn Content(&self) -> Result<IPortableDeviceContent> {
        Ok(Content(self.0.clone()).into())
    }
    fn Close(&self) -> Result<()> {
        Ok(())
    }
    fn Open(&self, _: &PCWSTR, _: Ref<IPortableDeviceValues>) -> Result<()> {
        no()
    }
    fn SendCommand(&self, _: u32, _: Ref<IPortableDeviceValues>) -> Result<IPortableDeviceValues> {
        no()
    }
    fn Capabilities(&self) -> Result<IPortableDeviceCapabilities> {
        no()
    }
    fn Cancel(&self) -> Result<()> {
        no()
    }
    fn Advise(
        &self,
        _: u32,
        _: Ref<IPortableDeviceEventCallback>,
        _: Ref<IPortableDeviceValues>,
    ) -> Result<PWSTR> {
        no()
    }
    fn Unadvise(&self, _: &PCWSTR) -> Result<()> {
        no()
    }
    fn GetPnPDeviceID(&self) -> Result<PWSTR> {
        no()
    }
}

#[implement(IPortableDeviceContent)]
struct Content(Objects);

impl IPortableDeviceContent_Impl for Content_Impl {
    fn EnumObjects(
        &self,
        _: u32,
        parent: &PCWSTR,
        _: Ref<IPortableDeviceValues>,
    ) -> Result<IEnumPortableDeviceObjectIDs> {
        let parent = unsafe { parent.to_string() }.unwrap();
        let inside = self.0.iter().filter(|object| object.parent == parent);
        let ids = inside.map(|object| object.id).collect();
        Ok(List(ids, AtomicUsize::new(0)).into())
    }
    fn Properties(&self) -> Result<IPortableDeviceProperties> {
        Ok(Properties(self.0.clone()).into())
    }
    fn Transfer(&self) -> Result<IPortableDeviceResources> {
        Ok(Resources(self.0.clone()).into())
    }
    fn CreateObjectWithPropertiesOnly(
        &self,
        _: Ref<IPortableDeviceValues>,
        _: *mut PWSTR,
    ) -> Result<()> {
        panic!("tried to change the phone")
    }
    fn CreateObjectWithPropertiesAndData(
        &self,
        _: Ref<IPortableDeviceValues>,
        _: OutRef<IStream>,
        _: *mut u32,
        _: *mut PWSTR,
    ) -> Result<()> {
        panic!("tried to change the phone")
    }
    fn Delete(
        &self,
        _: u32,
        _: Ref<IPortableDevicePropVariantCollection>,
        _: OutRef<IPortableDevicePropVariantCollection>,
    ) -> Result<()> {
        panic!("tried to change the phone")
    }
    fn GetObjectIDsFromPersistentUniqueIDs(
        &self,
        _: Ref<IPortableDevicePropVariantCollection>,
    ) -> Result<IPortableDevicePropVariantCollection> {
        no()
    }
    fn Cancel(&self) -> Result<()> {
        no()
    }
    fn Move(
        &self,
        _: Ref<IPortableDevicePropVariantCollection>,
        _: &PCWSTR,
        _: OutRef<IPortableDevicePropVariantCollection>,
    ) -> Result<()> {
        panic!("tried to change the phone")
    }
    fn Copy(
        &self,
        _: Ref<IPortableDevicePropVariantCollection>,
        _: &PCWSTR,
        _: OutRef<IPortableDevicePropVariantCollection>,
    ) -> Result<()> {
        panic!("tried to change the phone")
    }
}

#[implement(IEnumPortableDeviceObjectIDs)]
struct List(Vec<&'static str>, AtomicUsize);

impl IEnumPortableDeviceObjectIDs_Impl for List_Impl {
    fn Next(&self, most: u32, ids: *mut PWSTR, count: *mut u32) -> HRESULT {
        let rest = &self.0[self.1.load(Ordering::Relaxed)..];
        // drivers can hand out fewer than asked for
        let some = rest.len().min(most as usize).min(3);
        for (place, id) in rest[..some].iter().enumerate() {
            unsafe { ids.add(place).write(give(id)) };
        }
        unsafe { count.write(some as u32) };
        self.1.fetch_add(some, Ordering::Relaxed);
        if some == 0 { S_FALSE } else { S_OK }
    }
    fn Skip(&self, _: u32) -> HRESULT {
        E_NOTIMPL
    }
    fn Reset(&self) -> Result<()> {
        no()
    }
    fn Clone(&self) -> Result<IEnumPortableDeviceObjectIDs> {
        no()
    }
    fn Cancel(&self) -> Result<()> {
        no()
    }
}

#[implement(IPortableDeviceProperties)]
struct Properties(Objects);

impl IPortableDeviceProperties_Impl for Properties_Impl {
    fn GetValues(
        &self,
        id: &PCWSTR,
        _: Ref<IPortableDeviceKeyCollection>,
    ) -> Result<IPortableDeviceValues> {
        // these are windows' own, the same ones a driver fills in
        let values: IPortableDeviceValues = create(&PortableDeviceValues)?;
        unsafe {
            if id.to_string().unwrap() == "DEVICE" {
                values.SetStringValue(&WPD_DEVICE_FRIENDLY_NAME, &HSTRING::from("Apple iPhone"))?;
                return Ok(values);
            }
            let object = find(&self.0, id)?;
            if object.broken {
                return Err(E_FAIL.into());
            }
            let Some(content) = &object.content else {
                let kind = if object.parent == "DEVICE" {
                    &WPD_CONTENT_TYPE_FUNCTIONAL_OBJECT
                } else {
                    &WPD_CONTENT_TYPE_FOLDER
                };
                values.SetGuidValue(&WPD_OBJECT_CONTENT_TYPE, kind)?;
                values.SetStringValue(&WPD_OBJECT_NAME, &HSTRING::from(object.name))?;
                return Ok(values);
            };
            values.SetGuidValue(&WPD_OBJECT_CONTENT_TYPE, &WPD_CONTENT_TYPE_IMAGE)?;
            // the plain name comes without its ending
            let stem = object.name.split('.').next().unwrap();
            values.SetStringValue(&WPD_OBJECT_NAME, &HSTRING::from(stem))?;
            values.SetStringValue(&WPD_OBJECT_ORIGINAL_FILE_NAME, &HSTRING::from(object.name))?;
            let size = object.claimed.unwrap_or(content.len() as u64);
            values.SetUnsignedLargeIntegerValue(&WPD_OBJECT_SIZE, size)?;
            // missing values are there as errors
            values.SetErrorValue(&WPD_OBJECT_DATE_AUTHORED, E_FAIL)?;
            if let Some(date) = object.date {
                let mut value = PROPVARIANT::default();
                (*value.Anonymous.Anonymous).vt = VT_DATE as _;
                (*value.Anonymous.Anonymous).Anonymous.date = date;
                values.SetValue(&WPD_OBJECT_DATE_CREATED, &value)?;
            }
        }
        Ok(values)
    }
    fn GetSupportedProperties(&self, _: &PCWSTR) -> Result<IPortableDeviceKeyCollection> {
        no()
    }
    fn GetPropertyAttributes(
        &self,
        _: &PCWSTR,
        _: *const PROPERTYKEY,
    ) -> Result<IPortableDeviceValues> {
        no()
    }
    fn SetValues(
        &self,
        _: &PCWSTR,
        _: Ref<IPortableDeviceValues>,
    ) -> Result<IPortableDeviceValues> {
        panic!("tried to change the phone")
    }
    fn Delete(&self, _: &PCWSTR, _: Ref<IPortableDeviceKeyCollection>) -> Result<()> {
        panic!("tried to change the phone")
    }
    fn Cancel(&self) -> Result<()> {
        no()
    }
}

#[implement(IPortableDeviceResources)]
struct Resources(Objects);

impl IPortableDeviceResources_Impl for Resources_Impl {
    fn GetStream(
        &self,
        id: &PCWSTR,
        what: *const PROPERTYKEY,
        mode: u32,
        size: *mut u32,
        stream: OutRef<IStream>,
    ) -> Result<()> {
        assert_eq!(mode, STGM_READ.0);
        unsafe { size.write(65_536) };
        let content = find(&self.0, id)?.content.as_ref().ok_or(E_FAIL)?;
        if unsafe { *what } == WPD_RESOURCE_DEFAULT {
            return stream.write(unsafe { SHCreateMemStream(Some(content)) });
        }
        let mut picture = io::Cursor::new(Vec::new());
        DynamicImage::new_rgb8(160, 120)
            .write_to(&mut picture, ImageFormat::Jpeg)
            .unwrap();
        stream.write(unsafe { SHCreateMemStream(Some(picture.get_ref())) })
    }
    fn GetSupportedResources(&self, _: &PCWSTR) -> Result<IPortableDeviceKeyCollection> {
        no()
    }
    fn GetResourceAttributes(
        &self,
        _: &PCWSTR,
        _: *const PROPERTYKEY,
    ) -> Result<IPortableDeviceValues> {
        no()
    }
    fn Delete(&self, _: &PCWSTR, _: Ref<IPortableDeviceKeyCollection>) -> Result<()> {
        panic!("tried to change the phone")
    }
    fn Cancel(&self) -> Result<()> {
        no()
    }
    fn CreateResource(
        &self,
        _: Ref<IPortableDeviceValues>,
        _: OutRef<IStream>,
        _: *mut u32,
        _: *mut PWSTR,
    ) -> Result<()> {
        panic!("tried to change the phone")
    }
}

struct Plugged(Vec<Object>);

impl Finder for Plugged {
    fn find(&mut self) -> Option<String> {
        Some("stand-in".into())
    }

    fn open(&self, _key: &str) -> io::Result<Box<dyn Camera>> {
        let device: IPortableDevice = Device(Arc::new(self.0.clone())).into();
        Ok(Box::new(Connection::with(device)?))
    }
}

#[test]
fn copies_photos_through_the_windows_interfaces() {
    let evening = DATE + 0.75;
    let mut broken = file("o9", "f12", "IMG_9.JPG", DATE);
    broken.broken = true;
    let mut cut_off = file("o8", "f12", "IMG_8.HEIC", DATE);
    cut_off.claimed = Some(9_000_000);
    let mut dateless = file("o7", "f11", "IMG_7.JPG", 0.0);
    dateless.date = None;
    let objects = vec![
        folder("s1", "DEVICE", "Internal Storage"),
        folder("f11", "s1", "202611__"),
        folder("f12", "s1", "202612__"),
        file("o1", "f12", "IMG_1.HEIC", evening),
        file("o2", "f12", "IMG_1.MOV", evening),
        file("o3", "f12", "IMG_1.AAE", evening),
        file("o4", "f12", "IMG_4.PNG", DATE - 30.0),
        file("o5", "f12", "IMG_5.JPG", DATE),
        dateless,
        cut_off,
        broken,
    ];

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("pc")).unwrap();
    let app = Arc::new(App::new(store));
    let saved = SavedPhotos::load_from(Some(dir.path().join("saved.txt")));
    let phone = Phone::start_with(
        app.clone(),
        saved,
        || {},
        move || {
            // sets up com on this thread
            Phones::new();
            Box::new(Plugged(objects))
        },
    );
    phone.set_active(true);
    wait_for(&phone, |s| s.status == Status::Ready);

    let photos = phone.lock().photos.clone();
    assert_eq!(phone.lock().name, "Apple iPhone");
    assert_eq!((photos.len(), phone.lock().unreadable), (6, 1));
    let day = |name: &str| {
        let photo = photos.iter().find(|p| p.name == name).unwrap();
        (photo.day.unwrap().to_string(), photo.seconds)
    };
    assert_eq!(day("IMG_1.HEIC"), ("22 December 2026".into(), 18 * 3600));
    assert_eq!(day("IMG_4.PNG"), ("22 November 2026".into(), 0));
    assert_eq!(day("IMG_7.JPG"), ("November 2026".into(), 0));

    phone.want(photos.clone());
    wait_for(&phone, |s| s.thumbnails.len() == photos.len());
    let pictures = std::mem::take(&mut phone.lock().thumbnails);
    assert!(pictures.iter().all(|(_, picture)| picture.is_some()));

    // half a photo is never saved as if it was whole
    let outcome = save_all(&phone, &app, false);
    assert_eq!((outcome.saved, outcome.failed.len()), (5, 1));
    assert_eq!(outcome.failed[0].0, "IMG_8.HEIC");
    let pc = dir.path().join("pc");
    assert_eq!(fs::read_dir(&pc).unwrap().count(), 5);
    for photo in photos.iter().filter(|p| p.name != "IMG_8.HEIC") {
        let copy = pc.join(&photo.name);
        let original = file("", "", photo.name.clone().leak(), 0.0).content;
        assert!(Some(fs::read(&copy).unwrap()) == original);
        if photo.modified_ms > 0 {
            let date = copy.metadata().unwrap().modified().unwrap();
            let ms = date.duration_since(UNIX_EPOCH).unwrap().as_millis();
            assert_eq!(ms, u128::from(photo.modified_ms));
        }
    }
}
