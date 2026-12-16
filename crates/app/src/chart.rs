//! The window's two charts, drawn with `GtkSnapshot`, GSK paths and Pango:
//! the usage bars and the last five minutes' speed. Scales and tick labels
//! come from `netglance_core::chart` (task 1.12); look and sizes follow the
//! mockup's `barChart` and `lineChart`.

use std::cell::{Cell, RefCell};

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk};
use netglance_core::chart::{column_at, scale, tick_label};
use netglance_core::units::total;

use crate::model::Bar;

const DOWN_DARK: (f32, f32, f32) = (
    0x62 as f32 / 255.0,
    0xa0 as f32 / 255.0,
    0xea as f32 / 255.0,
);
const DOWN_LIGHT: (f32, f32, f32) = (
    0x35 as f32 / 255.0,
    0x84 as f32 / 255.0,
    0xe4 as f32 / 255.0,
);
const UP: (f32, f32, f32) = (
    0xe6 as f32 / 255.0,
    0x61 as f32 / 255.0,
    0x00 as f32 / 255.0,
);

/// The two series' colours for the current style.
pub fn series_colours() -> (gdk::RGBA, gdk::RGBA) {
    let dark = adw::StyleManager::default().is_dark();
    let (r, g, b) = if dark { DOWN_DARK } else { DOWN_LIGHT };
    (
        gdk::RGBA::new(r, g, b, 1.0),
        gdk::RGBA::new(UP.0, UP.1, UP.2, 1.0),
    )
}

fn with_alpha(c: &gdk::RGBA, a: f32) -> gdk::RGBA {
    gdk::RGBA::new(c.red(), c.green(), c.blue(), c.alpha() * a)
}

/// A bar with a rounded top, standing on `bottom`.
fn bar_path(x: f32, bottom: f32, w: f32, h: f32) -> gsk::Path {
    let r = 4f32.min(w / 2.0).min(h);
    let b = gsk::PathBuilder::new();
    b.move_to(x, bottom);
    b.line_to(x, bottom - h + r);
    b.svg_arc_to(r, r, 0.0, false, true, x + r, bottom - h);
    b.line_to(x + w - r, bottom - h);
    b.svg_arc_to(r, r, 0.0, false, true, x + w, bottom - h + r);
    b.line_to(x + w, bottom);
    b.close();
    b.to_path()
}

fn text(
    snapshot: &gtk::Snapshot,
    widget: &gtk::Widget,
    s: &str,
    (x, y): (f32, f32),
    align: f32,
    colour: &gdk::RGBA,
    small: bool,
) {
    let layout = widget.create_pango_layout(Some(s));
    if small {
        // The chart's labels are smaller than the text around it.
        if let Some(mut font) = widget.pango_context().font_description() {
            font.set_size(font.size() * 3 / 4);
            layout.set_font_description(Some(&font));
        }
    }
    let (_, logical) = layout.pixel_extents();
    snapshot.save();
    snapshot.translate(&graphene::Point::new(
        x - logical.width() as f32 * align,
        y - logical.height() as f32 / 2.0,
    ));
    snapshot.append_layout(&layout, colour);
    snapshot.restore();
}

/// What a click or Enter on a bar does.
pub type OpenFn = Box<dyn Fn(usize)>;

mod bars_imp {
    use super::*;

    #[derive(Default)]
    pub struct BarChart {
        pub rows: RefCell<Vec<Bar>>,
        pub highlight: Cell<Option<usize>>,
        pub axis: Cell<bool>,
        pub cap: Cell<f64>,
        pub on_open: RefCell<Option<OpenFn>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for BarChart {
        const NAME: &'static str = "NetglanceBarChart";
        type Type = super::BarChart;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_accessible_role(gtk::AccessibleRole::Img);
        }
    }

    impl ObjectImpl for BarChart {
        fn constructed(&self) {
            self.parent_constructed();
            self.axis.set(true);
            self.cap.set(24.0);
            let obj = self.obj();
            obj.set_focusable(true);
            obj.set_has_tooltip(true);
            obj.set_hexpand(true);
            obj.set_size_request(-1, 218);
        }
    }

    impl WidgetImpl for BarChart {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            self.obj().draw(snapshot);
        }
    }
}

glib::wrapper! {
    /// Download and upload bars side by side, one pair per row.
    pub struct BarChart(ObjectSubclass<bars_imp::BarChart>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for BarChart {
    fn default() -> Self {
        Self::new()
    }
}

/// The plot's margins: top, right, bottom (labels), left (ticks).
const PT: f32 = 10.0;
const PR: f32 = 4.0;
const PB: f32 = 22.0;
const PL: f32 = 52.0;

impl BarChart {
    pub fn new() -> Self {
        let chart: Self = glib::Object::new();
        let motion = gtk::EventControllerMotion::new();
        motion.connect_motion({
            let chart = chart.downgrade();
            move |_, x, _| {
                if let Some(c) = chart.upgrade() {
                    c.set_highlight(c.column(x));
                }
            }
        });
        motion.connect_leave({
            let chart = chart.downgrade();
            move |_| {
                if let Some(c) = chart.upgrade()
                    && !c.has_focus()
                {
                    c.set_highlight(None);
                }
            }
        });
        chart.add_controller(motion);
        let click = gtk::GestureClick::new();
        click.connect_released({
            let chart = chart.downgrade();
            move |_, _, x, _| {
                if let Some(c) = chart.upgrade()
                    && let Some(i) = c.column(x)
                {
                    c.open(i);
                }
            }
        });
        chart.add_controller(click);
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed({
            let chart = chart.downgrade();
            move |_, key, _, _| {
                let Some(c) = chart.upgrade() else {
                    return glib::Propagation::Proceed;
                };
                c.key(key)
            }
        });
        chart.add_controller(keys);
        chart.connect_query_tooltip(|c, x, _, _, tooltip| {
            let Some(i) = c.column(f64::from(x)) else {
                return false;
            };
            let rows = c.imp().rows.borrow();
            let Some(row) = rows.get(i).filter(|r| !r.none) else {
                return false;
            };
            tooltip.set_markup(Some(&format!(
                "<b>{}</b>\n↓ {}  Download\n↑ {}  Upload",
                glib::markup_escape_text(&row.label),
                total(row.rx),
                total(row.tx)
            )));
            true
        });
        let focus = gtk::EventControllerFocus::new();
        focus.connect_leave({
            let chart = chart.downgrade();
            move |_| {
                if let Some(c) = chart.upgrade() {
                    c.set_highlight(None);
                }
            }
        });
        chart.add_controller(focus);
        adw::StyleManager::default().connect_dark_notify({
            let chart = chart.downgrade();
            move |_| {
                if let Some(c) = chart.upgrade() {
                    c.queue_draw();
                }
            }
        });
        adw::StyleManager::default().connect_high_contrast_notify({
            let chart = chart.downgrade();
            move |_| {
                if let Some(c) = chart.upgrade() {
                    c.queue_draw();
                }
            }
        });
        chart
    }

    /// The card's chart has no tick axis and thinner bars.
    pub fn set_compact(&self, compact: bool) {
        self.imp().axis.set(!compact);
        self.imp().cap.set(if compact { 12.0 } else { 24.0 });
        self.queue_draw();
    }

    /// New rows, with the chart's name and a one-line description for
    /// screen readers.
    pub fn set_rows(&self, rows: Vec<Bar>, name: &str) {
        let shown: Vec<&Bar> = rows.iter().filter(|r| !r.none).collect();
        let description = match shown.iter().max_by_key(|r| r.rx + r.tx) {
            Some(top) if top.rx + top.tx > 0 => format!(
                "{} bars. Highest: {}, {} in total.",
                shown.len(),
                top.label,
                total(top.rx + top.tx)
            ),
            _ => "Nothing recorded in this period.".to_owned(),
        };
        self.update_property(&[
            gtk::accessible::Property::Label(name),
            gtk::accessible::Property::Description(&description),
        ]);
        self.imp().rows.replace(rows);
        self.imp().highlight.set(None);
        self.queue_draw();
    }

    /// What Enter or a click on a bar does.
    pub fn connect_open(&self, f: impl Fn(usize) + 'static) {
        self.imp().on_open.replace(Some(Box::new(f)));
    }

    /// The highlighted bar, if any.
    pub fn highlight(&self) -> Option<usize> {
        self.imp().highlight.get()
    }

    pub fn description(&self) -> String {
        let rows = self.imp().rows.borrow();
        match self.highlight().and_then(|i| rows.get(i)) {
            Some(r) => format!("{}: {} down, {} up", r.label, total(r.rx), total(r.tx)),
            None => String::new(),
        }
    }

    fn set_highlight(&self, i: Option<usize>) {
        if self.imp().highlight.get() != i {
            self.imp().highlight.set(i);
            self.queue_draw();
            let text = self.description();
            if !text.is_empty() {
                self.update_property(&[gtk::accessible::Property::Description(&text)]);
            }
        }
    }

    fn open(&self, i: usize) {
        let ok = self
            .imp()
            .rows
            .borrow()
            .get(i)
            .is_some_and(|r| !r.none && r.open.is_some());
        if ok && let Some(f) = self.imp().on_open.borrow().as_ref() {
            f(i);
        }
    }

    /// Left and Right move the highlight over bars that exist; Enter opens.
    pub fn key(&self, key: gdk::Key) -> glib::Propagation {
        let rows = self.imp().rows.borrow();
        let shown: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter(|(_, r)| !r.none)
            .map(|(i, _)| i)
            .collect();
        drop(rows);
        let at = self
            .highlight()
            .and_then(|h| shown.iter().position(|&i| i == h));
        let next = match key {
            gdk::Key::Left | gdk::Key::KP_Left => match at {
                Some(p) => shown.get(p.saturating_sub(1)).copied(),
                None => shown.last().copied(),
            },
            gdk::Key::Right | gdk::Key::KP_Right => match at {
                Some(p) => shown
                    .get((p + 1).min(shown.len().saturating_sub(1)))
                    .copied(),
                None => shown.first().copied(),
            },
            gdk::Key::Home => shown.first().copied(),
            gdk::Key::End => shown.last().copied(),
            gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::space => {
                if let Some(h) = self.highlight() {
                    self.open(h);
                }
                return glib::Propagation::Stop;
            }
            _ => return glib::Propagation::Proceed,
        };
        self.set_highlight(next);
        glib::Propagation::Stop
    }

    fn plot(&self) -> (f32, f32, f32, f32) {
        let left = if self.imp().axis.get() { PL } else { 0.0 };
        let w = self.width() as f32 - left - PR;
        let h = self.height() as f32 - PT - PB;
        (left, PT, w.max(1.0), h.max(1.0))
    }

    fn column(&self, x: f64) -> Option<usize> {
        let (left, _, w, _) = self.plot();
        let n = self.imp().rows.borrow().len();
        column_at(x - f64::from(left), n, f64::from(w))
            .filter(|&i| !self.imp().rows.borrow()[i].none)
    }

    fn draw(&self, snapshot: &gtk::Snapshot) {
        let rows = self.imp().rows.borrow();
        let (left, top, w, h) = self.plot();
        let fg = self.color();
        let hc = adw::StyleManager::default().is_high_contrast();
        let (down, up) = series_colours();
        let grid = with_alpha(&fg, if hc { 0.35 } else { 0.1 });
        let axis = with_alpha(&fg, if hc { 0.8 } else { 0.32 });
        let tick = with_alpha(&fg, if hc { 1.0 } else { 0.6 });
        let n = rows.len().max(1);
        let band = w / n as f32;
        let max = rows.iter().map(|r| r.rx.max(r.tx)).max().unwrap_or(0);
        let s = scale(max);
        let top_v = s.top as f32;
        let y = |v: f32| top + h - v / top_v * h;
        let widget = self.upcast_ref::<gtk::Widget>();

        if self.imp().axis.get() {
            for &v in s.ticks.iter().skip(1) {
                snapshot.append_color(&grid, &graphene::Rect::new(left, y(v as f32), w, 1.0));
                text(
                    snapshot,
                    widget,
                    &tick_label(v, s.top, ""),
                    (left - 8.0, y(v as f32)),
                    1.0,
                    &tick,
                    true,
                );
            }
        }
        if let Some(i) = self.highlight() {
            let rect = graphene::Rect::new(left + band * i as f32, top - 4.0, band, h + 4.0);
            snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(rect, 6.0));
            snapshot.append_color(&with_alpha(&fg, 0.08), &rect);
            snapshot.pop();
        }
        // Labels too wide for their band keep only their first word:
        // "Thu 10" becomes "Thu" in a narrow window.
        let fits = rows.iter().filter(|r| r.tick).all(|r| {
            let layout = self.create_pango_layout(Some(&r.axis));
            if let Some(mut font) = self.pango_context().font_description() {
                font.set_size(font.size() * 3 / 4);
                layout.set_font_description(Some(&font));
            }
            (layout.pixel_extents().1.width() as f32) < band - 4.0
        });
        let cap = self.imp().cap.get() as f32;
        let bw = (((band - 2.0 - 12f32.min(band * 0.34)) / 2.0).floor()).clamp(2.0, cap);
        for (i, row) in rows.iter().enumerate() {
            let cx = left + band * i as f32 + band / 2.0;
            if !row.none {
                for (v, colour, x) in [(row.rx, &down, cx - bw - 1.0), (row.tx, &up, cx + 1.0)] {
                    if v == 0 {
                        continue;
                    }
                    let bh = (v as f32 / top_v * h).clamp(1.5, h);
                    snapshot.append_fill(
                        &bar_path(x, top + h, bw, bh),
                        gsk::FillRule::Winding,
                        colour,
                    );
                }
            }
            if row.tick {
                let shown = if fits {
                    row.axis.as_str()
                } else {
                    row.axis.split(' ').next().unwrap_or("")
                };
                text(
                    snapshot,
                    widget,
                    shown,
                    (cx, self.height() as f32 - 9.0),
                    0.5,
                    &tick,
                    true,
                );
            }
        }
        snapshot.append_color(&axis, &graphene::Rect::new(left, top + h, w, 1.0));
        if self.has_visible_focus() && self.highlight().is_none() {
            let rect = graphene::Rect::new(
                1.0,
                1.0,
                self.width() as f32 - 2.0,
                self.height() as f32 - 2.0,
            );
            let border = gsk::RoundedRect::from_rect(rect, 6.0);
            let c = with_alpha(&down, 0.6);
            snapshot.append_border(&border, &[2.0; 4], &[c, c, c, c]);
        }
    }
}

mod line_imp {
    use super::*;

    #[derive(Default)]
    pub struct LineChart {
        pub points: RefCell<Vec<(u64, u64)>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for LineChart {
        const NAME: &'static str = "NetglanceLineChart";
        type Type = super::LineChart;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_accessible_role(gtk::AccessibleRole::Img);
        }
    }

    impl ObjectImpl for LineChart {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.set_hexpand(true);
            obj.set_size_request(-1, 118);
            obj.update_property(&[gtk::accessible::Property::Label(
                "Download and upload speed over the last five minutes",
            )]);
        }
    }

    impl WidgetImpl for LineChart {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            self.obj().draw(snapshot);
        }
    }
}

glib::wrapper! {
    /// The last five minutes of speed, one point a second.
    pub struct LineChart(ObjectSubclass<line_imp::LineChart>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for LineChart {
    fn default() -> Self {
        Self::new()
    }
}

/// Seconds the live graph shows.
pub const LIVE_SECONDS: usize = 300;

impl LineChart {
    pub fn new() -> Self {
        let chart: Self = glib::Object::new();
        adw::StyleManager::default().connect_dark_notify({
            let chart = chart.downgrade();
            move |_| {
                if let Some(c) = chart.upgrade() {
                    c.queue_draw();
                }
            }
        });
        chart
    }

    /// Replaces the points: received and sent bytes a second, oldest first.
    pub fn set_points(&self, points: Vec<(u64, u64)>) {
        self.imp().points.replace(points);
        self.queue_draw();
    }

    /// Adds one second; the oldest goes once there are five minutes.
    pub fn push(&self, rx: u64, tx: u64) {
        let mut points = self.imp().points.borrow_mut();
        points.push((rx, tx));
        let over = points.len().saturating_sub(LIVE_SECONDS);
        points.drain(..over);
        drop(points);
        self.queue_draw();
    }

    fn draw(&self, snapshot: &gtk::Snapshot) {
        let points = self.imp().points.borrow();
        let (pt, pr, pb, pl) = (20.0f32, 8.0f32, 18.0f32, 8.0f32);
        let w = (self.width() as f32 - pl - pr).max(1.0);
        let h = (self.height() as f32 - pt - pb).max(1.0);
        let fg = self.color();
        let (down, up) = series_colours();
        let grid = with_alpha(&fg, 0.1);
        let tick = with_alpha(&fg, 0.6);
        let max = points
            .iter()
            .map(|p| p.0.max(p.1))
            .max()
            .unwrap_or(0)
            .max(64_000);
        let s = scale(max);
        let top_v = s.top as f32;
        let y = |v: f32| pt + h - v / top_v * h;
        let widget = self.upcast_ref::<gtk::Widget>();
        for v in [s.top / 2.0, s.top] {
            snapshot.append_color(&grid, &graphene::Rect::new(pl, y(v as f32), w, 1.0));
        }
        text(
            snapshot,
            widget,
            &tick_label(s.top, s.top, "/s"),
            (pl, y(top_v) - 8.0),
            0.0,
            &tick,
            true,
        );
        snapshot.append_color(
            &with_alpha(&fg, 0.32),
            &graphene::Rect::new(pl, pt + h, w, 1.0),
        );
        text(
            snapshot,
            widget,
            "5 minutes ago",
            (pl, self.height() as f32 - 7.0),
            0.0,
            &tick,
            true,
        );
        text(
            snapshot,
            widget,
            "now",
            (pl + w, self.height() as f32 - 7.0),
            1.0,
            &tick,
            true,
        );
        let n = points.len();
        if n < 2 {
            return;
        }
        let x = |i: usize| {
            pl + i as f32 / (LIVE_SECONDS - 1) as f32 * w
                + (LIVE_SECONDS - n) as f32 / (LIVE_SECONDS - 1) as f32 * w
        };
        for (pick, colour) in [(1usize, &up), (0usize, &down)] {
            let b = gsk::PathBuilder::new();
            for (i, p) in points.iter().enumerate() {
                let v = if pick == 0 { p.0 } else { p.1 } as f32;
                if i == 0 {
                    b.move_to(x(i), y(v));
                } else {
                    b.line_to(x(i), y(v));
                }
            }
            let stroke = gsk::Stroke::new(2.0);
            stroke.set_line_join(gsk::LineJoin::Round);
            snapshot.append_stroke(&b.to_path(), &stroke, colour);
            let last = points[n - 1];
            let v = if pick == 0 { last.0 } else { last.1 } as f32;
            let dot = gsk::PathBuilder::new();
            dot.add_circle(&graphene::Point::new(x(n - 1), y(v)), 4.0);
            snapshot.append_fill(&dot.to_path(), gsk::FillRule::Winding, colour);
        }
    }
}
