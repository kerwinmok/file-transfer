use std::cmp::Reverse;
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Windows counts dates from 30 december 1899, which is this many days
/// before 1970.
const DAYS_BEFORE_1970: i64 = 25_569;
const SECONDS_PER_DAY: i64 = 86_400;

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// A date without a time. The day is 0 when only the month is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Day {
    pub year: i64,
    pub month: u32,
    pub day: u32,
}

impl Day {
    /// From the number of days since 1970, after Howard Hinnant's algorithm.
    fn from_days(days: i64) -> Self {
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z.rem_euclid(146_097);
        let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
        Self {
            year: yoe + era * 400 + i64::from(month <= 2),
            month,
            day: (doy - (153 * mp + 2) / 5 + 1) as u32,
        }
    }

    /// iPhones name folders after the month, such as 202612__.
    pub fn from_folder(name: &str) -> Option<Self> {
        let digits = name.get(..6)?;
        if !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let (year, month) = (digits[..4].parse().ok()?, digits[4..].parse().ok()?);
        ((1990..2100).contains(&year) && (1..=12).contains(&month)).then_some(Self {
            year,
            month,
            day: 0,
        })
    }

    /// The name of the folder for this month, which sorts by date.
    pub fn month_folder(&self) -> String {
        format!("{}-{:02}", self.year, self.month)
    }
}

impl fmt::Display for Day {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let month = MONTHS[self.month as usize - 1];
        match self.day {
            0 => write!(f, "{month} {}", self.year),
            day => write!(f, "{day} {month} {}", self.year),
        }
    }
}

/// When a photo was taken, on the phone's own clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Taken {
    pub day: Day,
    /// Since midnight.
    pub seconds: u32,
}

impl Taken {
    /// From days since 30 december 1899, with the time as the fraction.
    pub fn from_windows(date: f64) -> Option<Self> {
        // a phone that doesn't know the date can say 0
        if !date.is_finite() || !(1.0..1_000_000.0).contains(&date) {
            return None;
        }
        let seconds = (date * SECONDS_PER_DAY as f64).round() as i64;
        Some(Self::from_seconds(
            seconds - DAYS_BEFORE_1970 * SECONDS_PER_DAY,
        ))
    }

    /// From seconds since 1970, on the same clock.
    pub fn from_seconds(seconds: i64) -> Self {
        Self {
            day: Day::from_days(seconds.div_euclid(SECONDS_PER_DAY)),
            seconds: seconds.rem_euclid(SECONDS_PER_DAY) as u32,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Photo,
    Screenshot,
    Video,
}

impl Kind {
    /// None for anything that isn't a picture, such as a file with edits.
    pub fn of(name: &str) -> Option<Self> {
        let ending = name.rsplit_once('.')?.1.to_lowercase();
        match ending.as_str() {
            _ if name.starts_with("Screenshot") => Some(Self::Screenshot),
            // the camera never makes these, but screenshots are
            "png" => Some(Self::Screenshot),
            "jpg" | "jpeg" | "heic" | "heif" | "dng" | "gif" | "webp" | "avif" | "tif" | "tiff"
            | "bmp" => Some(Self::Photo),
            "mov" | "mp4" | "m4v" | "3gp" | "avi" | "mkv" => Some(Self::Video),
            _ => None,
        }
    }
}

/// One picture or video file on the phone.
#[derive(Debug)]
pub struct Photo {
    /// What the phone calls it. Only means something while it's connected.
    pub id: String,
    /// The folder it's in on the phone.
    pub folder: String,
    pub name: String,
    pub size: u64,
    pub kind: Kind,
    pub day: Option<Day>,
    /// Since midnight, or 0 when it isn't known.
    pub seconds: u32,
    /// For the date of the saved file, in milliseconds since 1970. 0 if unknown.
    pub modified_ms: u64,
    saved: AtomicBool,
}

impl Photo {
    /// Whether this was copied to this pc at some point.
    pub fn is_saved(&self) -> bool {
        self.saved.load(Ordering::Relaxed)
    }

    pub fn mark_saved(&self) {
        self.saved.store(true, Ordering::Relaxed);
    }
}

/// What the phone says about a file.
pub struct Details {
    pub name: String,
    pub size: u64,
    pub taken: Option<Taken>,
    pub modified_ms: u64,
}

impl Details {
    /// None if it isn't a photo or video. The folder's name helps when the
    /// phone doesn't say when it was taken.
    pub fn into_photo(self, id: String, folder: &str, folder_name: &str) -> Option<Photo> {
        Some(Photo {
            kind: Kind::of(&self.name)?,
            day: self
                .taken
                .map(|t| t.day)
                .or_else(|| Day::from_folder(folder_name)),
            seconds: self.taken.map_or(0, |t| t.seconds),
            id,
            folder: folder.into(),
            name: self.name,
            size: self.size,
            modified_ms: self.modified_ms,
            saved: AtomicBool::new(false),
        })
    }
}

/// One thing in the gallery. Live photos are a picture and a short video.
#[derive(Clone, Debug)]
pub struct Shot {
    pub photo: Arc<Photo>,
    pub clip: Option<Arc<Photo>>,
}

impl Shot {
    pub fn files(&self) -> impl Iterator<Item = &Arc<Photo>> {
        std::iter::once(&self.photo).chain(&self.clip)
    }

    pub fn size(&self) -> u64 {
        self.files().map(|file| file.size).sum()
    }

    pub fn is_saved(&self) -> bool {
        self.files().all(|file| file.is_saved())
    }
}

/// Everything from one day.
#[derive(Debug)]
pub struct Section {
    pub day: Option<Day>,
    pub shots: Vec<Shot>,
}

/// Puts live photos back together and sorts everything by day, newest first.
pub fn by_day(photos: &[Arc<Photo>]) -> Vec<Section> {
    fn place(photo: &Photo) -> (&str, &str) {
        let stem = photo.name.rsplit_once('.').map_or("", |(stem, _)| stem);
        (&photo.folder, stem)
    }
    let mut clips: HashMap<_, _> = photos
        .iter()
        .filter(|p| p.kind == Kind::Video)
        .map(|p| (place(p), p.clone()))
        .collect();
    let mut shots: Vec<Shot> = Vec::with_capacity(photos.len());
    for photo in photos.iter().filter(|p| p.kind != Kind::Video) {
        shots.push(Shot {
            photo: photo.clone(),
            clip: clips.remove(&place(photo)),
        });
    }
    shots.extend(clips.into_values().map(|photo| Shot { photo, clip: None }));
    // days that aren't known sort last, since none comes before some
    shots.sort_by(|a, b| {
        let key = |s: &Shot| (s.photo.day, s.photo.seconds);
        Reverse(key(a))
            .cmp(&Reverse(key(b)))
            .then_with(|| b.photo.name.cmp(&a.photo.name))
            .then_with(|| b.photo.id.cmp(&a.photo.id))
    });

    let mut sections: Vec<Section> = Vec::new();
    for shot in shots {
        match sections.last_mut() {
            Some(last) if last.day == shot.photo.day => last.shots.push(shot),
            _ => sections.push(Section {
                day: shot.photo.day,
                shots: vec![shot],
            }),
        }
    }
    sections
}

#[cfg(test)]
mod tests {
    use super::*;

    fn photo(folder: &str, name: &str, taken: Option<i64>) -> Arc<Photo> {
        let details = Details {
            name: name.into(),
            size: 10,
            taken: taken.map(Taken::from_seconds),
            modified_ms: 0,
        };
        let photo = details.into_photo(format!("{folder}/{name}"), folder, folder);
        Arc::new(photo.unwrap())
    }

    #[test]
    fn reads_windows_dates() {
        // 22 december 2026, 18:00
        let taken = Taken::from_windows(46_378.75).unwrap();
        assert_eq!(taken.day.to_string(), "22 December 2026");
        assert_eq!(taken.seconds, 18 * 3600);
        assert_eq!(
            Taken::from_seconds(1_709_164_800).day.to_string(),
            "29 February 2024"
        );
        assert_eq!(Taken::from_windows(0.0), None);
        assert_eq!(Taken::from_windows(f64::NAN), None);
    }

    #[test]
    fn falls_back_to_the_month_in_the_folder_name() {
        let day = Day::from_folder("202612__").unwrap();
        assert_eq!(
            (day.to_string(), day.month_folder()),
            ("December 2026".into(), "2026-12".into())
        );
        for other in ["100APPLE", "DCIM", "202613__", "été 2026"] {
            assert_eq!(Day::from_folder(other), None, "{other}");
        }
    }

    #[test]
    fn sorts_out_folders_that_are_in_no_order() {
        let day = 86_400;
        let sections = by_day(&[
            photo("100APPLE", "IMG_0002.JPG", Some(5 * day)),
            photo("202612__", "IMG_9000.HEIC", None),
            photo("102APPLE", "IMG_0001.MOV", Some(9 * day + 60)),
            photo("102APPLE", "IMG_0001.HEIC", Some(9 * day + 60)),
            photo("101APPLE", "IMG_0001.MOV", Some(9 * day + 30)),
            photo("x", "a.jpg", None),
        ]);
        let names: Vec<Vec<_>> = sections
            .iter()
            .map(|s| s.shots.iter().map(|s| s.photo.id.as_str()).collect())
            .collect();
        assert_eq!(
            names,
            [
                vec!["202612__/IMG_9000.HEIC"],
                vec!["102APPLE/IMG_0001.HEIC", "101APPLE/IMG_0001.MOV"],
                vec!["100APPLE/IMG_0002.JPG"],
                vec!["x/a.jpg"],
            ]
        );
        // only the video next to the picture belongs to it
        assert!(sections[1].shots[0].clip.is_some());
        assert!(sections[1].shots[1].clip.is_none());
        assert_eq!(sections[1].shots[0].size(), 20);
    }

    #[test]
    fn leaves_out_files_that_are_not_pictures() {
        assert_eq!(Kind::of("IMG_0001.AAE"), None);
        assert_eq!(Kind::of("IMG_0001"), None);
        assert_eq!(Kind::of("IMG_0001.PNG"), Some(Kind::Screenshot));
        assert_eq!(Kind::of("IMG_0001.Mov"), Some(Kind::Video));
    }
}
