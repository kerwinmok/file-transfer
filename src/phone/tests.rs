use std::fs::{self, File};
use std::path::Path;
use std::time::{Duration, Instant, UNIX_EPOCH};

use super::folder::PretendPhone;
use super::*;

const DAY: u64 = 86_400;

fn add(phone: &Path, name: &str, content: &[u8], day: u64) {
    let path = phone.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, content).unwrap();
    let file = File::options().write(true).open(&path).unwrap();
    file.set_modified(UNIX_EPOCH + Duration::from_secs(day * DAY))
        .unwrap();
}

fn plug_in(dir: &Path) -> (Phone, Arc<App>) {
    let store = Store::open(dir.join("pc")).unwrap();
    let app = Arc::new(App::new(store));
    let saved = SavedPhotos::load_from(Some(dir.join("config/saved.txt")));
    let pretend = PretendPhone(dir.join("phone"));
    let phone = Phone::start_with(app.clone(), saved, || {}, || Box::new(pretend));
    phone.set_active(true);
    (phone, app)
}

pub fn wait_for(phone: &Phone, what: impl Fn(&Shared) -> bool) {
    let start = Instant::now();
    while !what(&phone.lock()) {
        assert!(start.elapsed() < Duration::from_secs(30), "took too long");
        thread::sleep(Duration::from_millis(10));
    }
}

pub fn save_all(phone: &Phone, app: &App, by_month: bool) -> Outcome {
    let files = phone.lock().photos.clone();
    phone.save(Job {
        files,
        store: app.store(),
        by_month,
    });
    wait_for(phone, |s| s.outcome.is_some());
    phone.lock().outcome.clone().unwrap()
}

#[test]
fn copies_photos_and_remembers_them() {
    let dir = tempfile::tempdir().unwrap();
    let on_phone = dir.path().join("phone");
    let big = vec![7; 3 * COPY_BUFFER + 5];
    add(&on_phone, "Internal/DCIM/100APPLE/IMG_1.MOV", &big, 20_000);
    add(
        &on_phone,
        "Internal/DCIM/101APPLE/IMG_1.JPG",
        b"new",
        20_050,
    );
    add(
        &on_phone,
        "Internal/DCIM/101APPLE/IMG_1.AAE",
        b"edits",
        20_050,
    );
    add(
        &on_phone,
        "Internal/Music/cover.jpg",
        b"not a photo",
        20_050,
    );

    let (phone, app) = plug_in(dir.path());
    wait_for(&phone, |s| s.status == Status::Ready);
    assert_eq!(phone.lock().photos.len(), 2);
    assert!(phone.lock().photos.iter().all(|p| !p.is_saved()));

    let outcome = save_all(&phone, &app, true);
    assert_eq!((outcome.saved, outcome.failed.len()), (2, 0));
    let pc = dir.path().join("pc");
    assert_eq!(fs::read(pc.join("2024-10/IMG_1.MOV")).unwrap(), big);
    let saved = pc.join("2024-11/IMG_1.JPG");
    assert_eq!(fs::read(&saved).unwrap(), b"new");
    let date = saved.metadata().unwrap().modified().unwrap();
    assert_eq!(date, UNIX_EPOCH + Duration::from_secs(20_050 * DAY));
    assert!(!pc.join(".partial").exists());
    assert!(!app.is_busy());

    // the same names from different folders don't replace each other
    let outcome = save_all(&phone, &app, false);
    assert_eq!(outcome.saved, 2);
    assert_eq!(save_all(&phone, &app, false).saved, 2);
    assert_eq!(fs::read(pc.join("IMG_1 (1).JPG")).unwrap(), b"new");

    let (again, _) = plug_in(dir.path());
    wait_for(&again, |s| s.status == Status::Ready);
    assert!(again.lock().photos.iter().all(|p| p.is_saved()));
}

#[test]
fn notices_plugging_in_and_out() {
    let dir = tempfile::tempdir().unwrap();
    let on_phone = dir.path().join("phone");
    let (phone, app) = plug_in(dir.path());
    assert_eq!(phone.lock().status, Status::NoPhone);

    fs::create_dir(&on_phone).unwrap();
    wait_for(&phone, |s| s.status == Status::Locked);
    add(&on_phone, "202612__/a.jpg", b"a", 20_000);
    add(&on_phone, "202612__/b.jpg", b"b", 20_000);
    wait_for(&phone, |s| s.status == Status::Ready);

    let files = phone.lock().photos.clone();
    fs::remove_dir_all(&on_phone).unwrap();
    phone.save(Job {
        files,
        store: app.store(),
        by_month: false,
    });
    wait_for(&phone, |s| s.outcome.is_some());
    let outcome = phone.lock().outcome.clone().unwrap();
    assert_eq!(outcome.saved, 0);
    assert!(outcome.failed[0].1.contains("unplugged"), "{outcome:?}");
    wait_for(&phone, |s| s.status == Status::NoPhone);
    assert!(phone.lock().photos.is_empty());
    assert_eq!(fs::read_dir(dir.path().join("pc")).unwrap().count(), 0);
}

#[test]
fn makes_small_pictures() {
    let mut jpeg = io::Cursor::new(Vec::new());
    DynamicImage::new_rgb8(800, 400)
        .write_to(&mut jpeg, image::ImageFormat::Jpeg)
        .unwrap();
    assert_eq!(decode(jpeg.get_ref()).unwrap().resolution(), [256, 128]);
    assert!(decode(b"not a picture").is_none());
}
