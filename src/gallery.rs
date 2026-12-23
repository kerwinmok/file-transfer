use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Button, Color32, Context, FontId, Id, Layout, ProgressBar, Rect, RichText,
    Role, ScrollArea, Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, UiBuilder,
    WidgetInfo, pos2, vec2,
};

use crate::app::App;
use crate::phone::{Job, Outcome, Phone, Status};
use crate::photo::{Kind, Photo, Section, Shot, by_day};
use crate::window::{format_size, good};

const TILE: f32 = 124.0;
const GAP: f32 = 6.0;
const HEADER: f32 = 40.0;
/// Pictures kept in memory. The ones seen longest ago go first.
const MAX_PICTURES: usize = 1_500;
/// Sorting thousands of photos for every new one would be slow.
const SORT_EVERY: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, PartialEq)]
enum Show {
    Everything,
    Only(Kind),
}

struct Picture {
    texture: Option<TextureHandle>,
    seen: Instant,
}

/// The photos on a phone that's plugged in, sorted by day.
pub struct Gallery {
    phone: Phone,
    show: Show,
    only_new: bool,
    by_month: bool,
    /// Ids of the selected photos.
    selected: HashSet<String>,
    /// The last one clicked, for selecting a range with shift.
    anchor: Option<String>,
    pictures: HashMap<String, Picture>,
    photos: Vec<Arc<Photo>>,
    sections: Vec<Section>,
    version: u64,
    connection: u64,
    sorted: Instant,
}

impl Gallery {
    pub fn new(phone: Phone) -> Self {
        Self {
            phone,
            show: Show::Everything,
            only_new: false,
            by_month: false,
            selected: HashSet::new(),
            anchor: None,
            pictures: HashMap::new(),
            photos: Vec::new(),
            sections: Vec::new(),
            version: 0,
            connection: 0,
            sorted: Instant::now(),
        }
    }

    /// Takes over what the phone sent since the last time.
    pub fn update(&mut self, ctx: &Context) {
        let phone = self.phone.clone();
        let mut shared = phone.lock();
        if shared.connection != self.connection {
            self.connection = shared.connection;
            self.selected.clear();
            self.pictures.clear();
            self.anchor = None;
        }
        let pictures = std::mem::take(&mut shared.thumbnails);
        let still_reading = shared.status == Status::Reading;
        let wait = still_reading && !self.photos.is_empty() && self.sorted.elapsed() < SORT_EVERY;
        let changed = shared.version != self.version && !wait;
        if changed {
            self.version = shared.version;
            self.photos.clone_from(&shared.photos);
        }
        drop(shared);
        if changed {
            self.sort();
        }
        let seen = Instant::now();
        for (id, picture) in pictures {
            let texture = picture.map(|p| ctx.load_texture(&id, p, TextureOptions::LINEAR));
            self.pictures.insert(id, Picture { texture, seen });
        }
        if self.pictures.len() > MAX_PICTURES {
            let mut ages: Vec<_> = self.pictures.values().map(|p| p.seen).collect();
            ages.sort();
            let oldest = ages[ages.len() - MAX_PICTURES * 3 / 4];
            self.pictures.retain(|_, picture| picture.seen >= oldest);
        }
    }

    fn sort(&mut self) {
        self.sections = by_day(&self.photos);
        for section in &mut self.sections {
            section.shots.retain(|shot| {
                let shown = match self.show {
                    Show::Everything => true,
                    Show::Only(kind) => shot.photo.kind == kind,
                };
                shown && !(self.only_new && shot.is_saved())
            });
        }
        self.sections.retain(|section| !section.shots.is_empty());
        // nothing gets saved that can't be seen
        let shown: HashSet<&str> = self.shots().map(|s| s.photo.id.as_str()).collect();
        let selected = self.selected.iter();
        self.selected = selected
            .filter(|id| shown.contains(id.as_str()))
            .cloned()
            .collect();
        self.sorted = Instant::now();
    }

    fn shots(&self) -> impl Iterator<Item = &Shot> {
        self.sections.iter().flat_map(|section| &section.shots)
    }

    pub fn show(&mut self, ui: &mut Ui) {
        let (status, name, unreadable) = {
            let shared = self.phone.lock();
            (
                shared.status.clone(),
                shared.name.clone(),
                shared.unreadable,
            )
        };
        match status {
            Status::NoPhone => {
                ui.heading("Connect your iPhone with its cable");
                ui.label("1. Plug it into this PC and unlock it.");
                ui.label("2. Tap Trust or Allow if your iPhone asks.");
                ui.label("3. Your photos show up here, sorted by day.");
                ui.add_space(8.0);
                ui.label("Nothing on your phone is changed or deleted. This only makes copies.");
                return;
            }
            Status::Locked => {
                ui.heading("Unlock your iPhone");
                ui.label("It's connected, but it isn't showing any photos yet. Unlock it and tap Trust or Allow if it asks.");
                ui.label("If nothing happens, unplug it and plug it back in while it's unlocked.");
                return;
            }
            Status::Problem(problem) => {
                ui.heading("The phone can't be read");
                ui.label(problem);
                ui.label("Unlock it, then unplug it and plug it back in.");
                return;
            }
            Status::Reading | Status::Ready => {}
        }
        self.toolbar(ui, &name, status == Status::Reading);
        if unreadable > 0 {
            let text = format!("{unreadable} files or folders on the phone couldn't be read.");
            ui.colored_label(ui.visuals().warn_fg_color, text);
        }
        ui.separator();
        if self.sections.is_empty() {
            ui.label(if self.only_new {
                "Everything here was saved before."
            } else {
                "There's nothing of this kind on the phone."
            });
            return;
        }
        self.grid(ui);
    }

    fn toolbar(&mut self, ui: &mut Ui, name: &str, reading: bool) {
        ui.horizontal(|ui| {
            ui.heading(name);
            let count = self.photos.len();
            if reading {
                ui.spinner();
                ui.label(format!("Reading… {count} files so far"));
            } else {
                ui.label(format!("{} shown", self.shots().count()));
                if ui.button("Refresh").clicked() {
                    self.phone.reload();
                }
            }
        });
        let before = (self.show, self.only_new);
        ui.horizontal(|ui| {
            for (show, text) in [
                (Show::Everything, "All"),
                (Show::Only(Kind::Photo), "Photos"),
                (Show::Only(Kind::Video), "Videos"),
                (Show::Only(Kind::Screenshot), "Screenshots"),
            ] {
                ui.selectable_value(&mut self.show, show, text);
            }
            ui.checkbox(&mut self.only_new, "Hide saved ones");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let any = !self.selected.is_empty();
                if ui.add_enabled(any, Button::new("Select none")).clicked() {
                    self.selected.clear();
                }
                if ui.button("Select all").clicked() {
                    self.selected = self.shots().map(|s| s.photo.id.clone()).collect();
                }
            });
        });
        if before != (self.show, self.only_new) {
            self.sort();
        }
    }

    /// Only lays out the rows that are on screen, so it stays quick with
    /// thousands of photos.
    fn grid(&mut self, ui: &mut Ui) {
        let sections = std::mem::take(&mut self.sections);
        let mut wanted = Vec::new();
        ScrollArea::vertical()
            .auto_shrink(false)
            .show_viewport(ui, |ui, visible| {
                let columns = (((ui.available_width() + GAP) / (TILE + GAP)) as usize).max(1);
                let start = ui.min_rect().min;
                let mut top = 0.0;
                for (number, section) in sections.iter().enumerate() {
                    let rows = section.shots.len().div_ceil(columns);
                    let height = HEADER + rows as f32 * (TILE + GAP);
                    if top + height >= visible.min.y && top <= visible.max.y {
                        let place = pos2(start.x, start.y + top);
                        let header = Rect::from_min_size(place, vec2(ui.available_width(), HEADER));
                        self.day_header(ui, header, number, section);
                        let first = ((visible.min.y - top - HEADER) / (TILE + GAP)).max(0.0);
                        let last = ((visible.max.y - top - HEADER) / (TILE + GAP)).max(0.0);
                        let range = row_range(first, last, columns, section.shots.len());
                        for index in range {
                            let (row, column) = (index / columns, index % columns);
                            let corner = place
                                + vec2(
                                    column as f32 * (TILE + GAP),
                                    HEADER + row as f32 * (TILE + GAP),
                                );
                            let rect = Rect::from_min_size(corner, vec2(TILE, TILE));
                            let shot = &section.shots[index];
                            if !self.tile(ui, rect, shot, &sections) {
                                wanted.push(shot.photo.clone());
                            }
                        }
                    }
                    top += height;
                }
                ui.set_height(top);
            });
        self.sections = sections;
        self.phone.want(wanted);
    }

    /// The day with a checkbox that selects all of it.
    fn day_header(&mut self, ui: &mut Ui, rect: Rect, number: usize, section: &Section) {
        let chosen = |s: &&Shot| self.selected.contains(&s.photo.id);
        let selected = section.shots.iter().filter(chosen).count();
        let mut all = selected == section.shots.len();
        let day = section
            .day
            .map_or("Date unknown".into(), |day| day.to_string());
        let text = match selected {
            0 => format!("{day}  ({})", section.shots.len()),
            n => format!("{day}  ({n} of {} selected)", section.shots.len()),
        };
        let place = UiBuilder::new()
            .id_salt(("day", number))
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center));
        ui.scope_builder(place, |ui| {
            let some = selected > 0 && !all;
            let checkbox = egui::Checkbox::new(&mut all, RichText::new(text).strong());
            if ui.add(checkbox.indeterminate(some)).clicked() {
                for shot in &section.shots {
                    self.select(&shot.photo.id, all);
                }
            }
        });
    }

    fn select(&mut self, id: &str, selected: bool) {
        if selected {
            self.selected.insert(id.into());
        } else {
            self.selected.remove(id);
        }
    }

    /// Draws one photo. False if its picture still has to come from the phone.
    fn tile(&mut self, ui: &mut Ui, rect: Rect, shot: &Shot, sections: &[Section]) -> bool {
        let photo = &shot.photo;
        let response = ui.interact(rect, Id::unique(("photo", &photo.id)), Sense::click());
        if response.clicked() {
            let range = ui.input(|input| input.modifiers.shift);
            match self.anchor.take().filter(|_| range) {
                Some(anchor) => self.select_between(&anchor, &photo.id, sections),
                None => self.select(&photo.id, !self.selected.contains(&photo.id)),
            }
            self.anchor = Some(photo.id.clone());
        }
        let selected = self.selected.contains(&photo.id);
        response.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, selected, &photo.name));

        let painter = ui.painter_at(rect);
        let visuals = ui.visuals();
        painter.rect_filled(rect, 6, visuals.faint_bg_color);
        let picture = self.pictures.get_mut(&photo.id);
        let loaded = picture.is_some();
        let texture = picture.and_then(|picture| {
            picture.seen = Instant::now();
            picture.texture.as_ref()
        });
        if let Some(texture) = texture {
            painter.image(
                texture.id(),
                rect,
                cover(texture.resolution_vec2()),
                Color32::WHITE,
            );
        } else {
            let ending = photo.name.rsplit_once('.').map_or("", |(_, e)| e);
            let text = if loaded { ending } else { "…" };
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                text.to_uppercase(),
                FontId::proportional(16.0),
                visuals.weak_text_color(),
            );
        }
        let badge = match photo.kind {
            Kind::Video => Some("Video"),
            _ if shot.clip.is_some() => Some("Live"),
            _ => None,
        };
        if let Some(text) = badge {
            tag(
                &painter,
                rect.left_bottom() + vec2(5.0, -5.0),
                Align2::LEFT_BOTTOM,
                text,
                dark(),
            );
        }
        if shot.is_saved() {
            let green = Color32::from_rgb(0x1a, 0x7a, 0x45);
            tag(
                &painter,
                rect.left_top() + vec2(5.0, 5.0),
                Align2::LEFT_TOP,
                "Saved",
                green,
            );
        }

        let accent = Color32::from_rgb(0x2f, 0x7c, 0xf6);
        if selected {
            painter.rect_stroke(rect, 6, Stroke::new(4.0, accent), StrokeKind::Inside);
        } else if response.hovered() || response.has_focus() {
            let stroke = Stroke::new(2.0, visuals.strong_text_color());
            painter.rect_stroke(rect, 6, stroke, StrokeKind::Inside);
        }
        if selected || response.hovered() {
            let center = rect.right_top() + vec2(-16.0, 16.0);
            painter.circle_filled(center, 10.0, if selected { accent } else { dark() });
            let stroke = Stroke::new(2.0, Color32::WHITE);
            let points = [vec2(-4.5, 0.5), vec2(-1.0, 4.0), vec2(5.0, -3.5)];
            painter.line_segment([center + points[0], center + points[1]], stroke);
            painter.line_segment([center + points[1], center + points[2]], stroke);
        }
        response.on_hover_ui(|ui| {
            ui.label(RichText::new(&photo.name).strong());
            let size = format_size(shot.size());
            ui.label(match photo.day {
                Some(day) if day.day > 0 => {
                    let (hour, minute) = (photo.seconds / 3600, photo.seconds / 60 % 60);
                    format!("{day}, {hour}:{minute:02}, {size}")
                }
                Some(day) => format!("{day}, {size}"),
                None => size,
            });
            if shot.clip.is_some() {
                ui.label("Live photo. Saved as a picture and a short video.");
            }
        });
        loaded
    }

    /// Selects everything from one photo to another, whichever comes first.
    fn select_between(&mut self, from: &str, to: &str, sections: &[Section]) {
        let ids: Vec<&String> = sections
            .iter()
            .flat_map(|section| &section.shots)
            .map(|shot| &shot.photo.id)
            .collect();
        let place = |id: &str| ids.iter().position(|other| *other == id);
        let (Some(from), Some(to)) = (place(from), place(to)) else {
            return;
        };
        for id in &ids[from.min(to)..=from.max(to)] {
            self.selected.insert((*id).clone());
        }
    }

    /// The button that saves what's selected, or how far that is.
    pub fn save_bar(&mut self, ui: &mut Ui, app: &App) {
        let (progress, outcome) = {
            let shared = self.phone.lock();
            (shared.progress.clone(), shared.outcome.clone())
        };
        if let Some(progress) = progress {
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Stop").clicked() {
                        self.phone.cancel();
                    }
                    let part = progress.bytes_done as f32 / progress.bytes.max(1) as f32;
                    let text = format!(
                        "Saving {} of {}, {} of {}",
                        (progress.files_done + 1).min(progress.files),
                        progress.files,
                        format_size(progress.bytes_done),
                        format_size(progress.bytes)
                    );
                    ui.add(ProgressBar::new(part).text(text));
                });
            });
            ui.label("Keep your iPhone unlocked and plugged in.");
            return;
        }
        if let Some(outcome) = outcome {
            show_outcome(ui, &outcome);
        }
        ui.horizontal(|ui| {
            let chosen = self.shots().filter(|s| self.selected.contains(&s.photo.id));
            let (count, size) = chosen.fold((0, 0), |(n, size), s| (n + 1, size + s.size()));
            let text = match count {
                0 => "Click photos to select them".into(),
                n => format!("Save {n} selected ({})", format_size(size)),
            };
            let button = Button::new(RichText::new(text).strong());
            if ui.add_enabled(count > 0, button).clicked() {
                self.phone.save(Job {
                    files: self.selected_files(),
                    store: app.store(),
                    by_month: self.by_month,
                });
                self.selected.clear();
            }
            ui.checkbox(&mut self.by_month, "Put them in a folder for each month");
        });
    }

    fn selected_files(&self) -> Vec<Arc<Photo>> {
        self.shots()
            .filter(|shot| self.selected.contains(&shot.photo.id))
            .flat_map(|shot| shot.files().cloned())
            .collect()
    }
}

fn show_outcome(ui: &mut Ui, outcome: &Outcome) {
    let folder = outcome.folder.display();
    let (saved, total) = (outcome.saved, outcome.total);
    if saved == total {
        let text = format!("Saved {saved} files to {folder}");
        ui.label(RichText::new(text).color(good(ui)).strong());
        return;
    }
    let why = if outcome.cancelled { "Stopped. " } else { "" };
    let text = format!("{why}{saved} of {total} files were saved to {folder}");
    ui.label(
        RichText::new(text)
            .color(ui.visuals().warn_fg_color)
            .strong(),
    );
    if outcome.failed.is_empty() {
        return;
    }
    ScrollArea::vertical().max_height(60.0).show(ui, |ui| {
        for (name, reason) in &outcome.failed {
            ui.label(format!("{name}: {reason}"));
        }
    });
    ui.label("If it keeps happening, open Settings, Apps, Photos on your iPhone and set Transfer to Mac or PC to Keep Originals.");
}

/// Which photos are on the rows from first to last.
fn row_range(first: f32, last: f32, columns: usize, count: usize) -> Range<usize> {
    let start = (first as usize * columns).min(count);
    start..((last as usize + 1) * columns).min(count)
}

/// The part of a picture that fills a square without stretching it.
fn cover(size: egui::Vec2) -> Rect {
    let side = size.min_elem();
    let part = vec2(side / size.x.max(1.0), side / size.y.max(1.0));
    Rect::from_center_size(pos2(0.5, 0.5), part)
}

fn dark() -> Color32 {
    Color32::from_black_alpha(170)
}

fn tag(painter: &egui::Painter, place: egui::Pos2, side: Align2, text: &str, color: Color32) {
    let text = painter.layout_no_wrap(text.into(), FontId::proportional(11.0), Color32::WHITE);
    let rect = side.anchor_size(place, text.size() + vec2(8.0, 4.0));
    painter.rect_filled(rect, 4, color);
    painter.galley(rect.min + vec2(4.0, 2.0), text, Color32::WHITE);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_shows_rows_on_screen() {
        assert_eq!(row_range(0.0, 2.5, 4, 100), 0..12);
        assert_eq!(row_range(3.9, 5.0, 4, 22), 12..22);
        assert_eq!(row_range(9.0, 12.0, 4, 22), 22..22);
    }

    #[test]
    fn fills_squares_without_stretching() {
        let part = cover(vec2(200.0, 100.0));
        assert_eq!((part.width(), part.height()), (0.5, 1.0));
    }
}
