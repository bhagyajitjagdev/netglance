//! The history window: a sidebar of networks, and for the chosen one the
//! summary tiles, the usage chart, the last five minutes and a table.
//! Look and wording: the "History window" section of `ui-mockup.html`.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::{gio, glib};
use jiff::civil::Date;
use netglance_core::units::total;

use crate::chart::{BarChart, LIVE_SECONDS, LineChart};
use crate::model::{self, Bar, Period};
use crate::source::{DataSource, Event, Extension, Live, Scope, Status};

/// What the banner's button does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BannerAction {
    StartRecorder,
    EnableExtension,
    None,
}

/// A summary tile's labels.
struct Tile {
    total: gtk::Label,
    down: gtk::Label,
    up: gtk::Label,
}

/// Which column the table is sorted by, and whether descending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Sort {
    column: usize,
    descending: bool,
}

pub struct Inner {
    source: Rc<dyn DataSource>,
    pub window: adw::ApplicationWindow,
    scope: RefCell<String>,
    period: Cell<Period>,
    anchor: Cell<Date>,
    /// Bumped on every full reload; late answers to older ones are dropped.
    generation: Cell<u64>,
    /// The same for the chart and the table alone.
    period_generation: Cell<u64>,
    scopes: RefCell<Vec<Scope>>,
    split: adw::NavigationSplitView,
    sidebar: adw::Sidebar,
    content: adw::NavigationPage,
    toggles: adw::ToggleGroup,
    range: gtk::MenuButton,
    calendar: gtk::Calendar,
    later: gtk::Button,
    banner: adw::Banner,
    stack: gtk::Stack,
    title: gtk::Label,
    subtitle: gtk::Label,
    tiles: Vec<Tile>,
    chart_title: gtk::Label,
    pub chart: BarChart,
    now_down: gtk::Label,
    now_up: gtk::Label,
    live: LineChart,
    table: gtk::Grid,
    rows: RefCell<Vec<Bar>>,
    sort: Cell<Sort>,
    /// The top bar extension, as last asked.
    extension: Cell<Extension>,
    banner_action: Cell<BannerAction>,
}

pub type Window = Rc<Inner>;

fn label(text: &str, classes: &[&str]) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.set_xalign(0.0);
    for c in classes {
        l.add_css_class(c);
    }
    l
}

fn swatch(kind: &str) -> gtk::Widget {
    let w = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    w.add_css_class("netglance-swatch");
    w.add_css_class(kind);
    w.set_valign(gtk::Align::Center);
    w.upcast()
}

/// "■ text": a swatch and a label, for legends and tiles.
fn keyed(kind: &str, text: &gtk::Label) -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    b.append(&swatch(kind));
    b.append(text);
    b
}

fn card(child: &impl IsA<gtk::Widget>) -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 0);
    b.add_css_class("card");
    b.append(child);
    b
}

fn tile(name: &str) -> (gtk::Box, Tile) {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 2);
    b.add_css_class("netglance-tile");
    b.append(&label(name, &["caption", "dim-label"]));
    let t = Tile {
        total: label("–", &["netglance-tile-total"]),
        down: label("↓ –", &["caption"]),
        up: label("↑ –", &["caption"]),
    };
    b.append(&t.total);
    // Wraps to two lines when the tile is narrow, so four fit in a row.
    let line = adw::WrapBox::builder()
        .child_spacing(12)
        .line_spacing(2)
        .build();
    line.append(&keyed("down", &t.down));
    line.append(&keyed("up", &t.up));
    b.append(&line);
    (card(&b), t)
}

/// Builds the window over a data source. It loads its figures at once.
pub fn new(app: Option<&adw::Application>, source: Rc<dyn DataSource>) -> Window {
    let window = adw::ApplicationWindow::builder()
        .title("Netglance")
        .default_width(1100)
        .default_height(820)
        .width_request(360)
        .height_request(400)
        .build();
    if let Some(app) = app {
        window.set_application(Some(app));
    }

    // The sidebar.
    let sidebar = adw::Sidebar::new();
    let menu = gio::Menu::new();
    let actions = gio::Menu::new();
    actions.append(Some("_Export Usage…"), Some("app.export"));
    menu.append_section(None, &actions);
    let help = gio::Menu::new();
    help.append(Some("_Preferences"), Some("app.preferences"));
    help.append(Some("_Keyboard Shortcuts"), Some("app.shortcuts"));
    help.append(Some("_About Netglance"), Some("app.about"));
    menu.append_section(None, &help);
    let menu_button = gtk::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .menu_model(&menu)
        .primary(true)
        .tooltip_text("Main Menu")
        .build();
    let side_bar = adw::HeaderBar::new();
    side_bar.pack_end(&menu_button);
    let side_view = adw::ToolbarView::new();
    side_view.add_top_bar(&side_bar);
    side_view.set_content(Some(&sidebar));
    let side_page = adw::NavigationPage::new(&side_view, "Netglance");

    // The header: periods, earlier, the range, later.
    let toggles = adw::ToggleGroup::new();
    for p in Period::ALL {
        toggles.add(adw::Toggle::builder().name(p.key()).label(p.name()).build());
    }
    toggles.set_active_name(Some("week"));
    // Whole words, never "D…": a narrow window drops the range instead.
    toggles.set_can_shrink(false);
    let earlier = gtk::Button::builder()
        .icon_name("go-previous-symbolic")
        .tooltip_text("Earlier")
        .build();
    let later = gtk::Button::builder()
        .icon_name("go-next-symbolic")
        .tooltip_text("Later")
        .build();
    let calendar = gtk::Calendar::new();
    let popover = gtk::Popover::builder().child(&calendar).build();
    let range = gtk::MenuButton::builder()
        .label("–")
        .popover(&popover)
        .always_show_arrow(true)
        .build();
    range.set_width_request(150);
    let bar = adw::HeaderBar::new();
    bar.set_title_widget(Some(&toggles));
    bar.pack_end(&later);
    bar.pack_end(&range);
    bar.pack_end(&earlier);

    let banner = adw::Banner::new("");

    // The figures.
    let title = label("", &["title-2"]);
    let subtitle = label("", &["dim-label"]);
    let head = gtk::Box::new(gtk::Orientation::Vertical, 2);
    head.append(&title);
    head.append(&subtitle);

    // Four tiles in one row, or two rows of two in a narrow window: two
    // fixed pairs, so the row never breaks three and one.
    let tiles_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(12)
        .homogeneous(true)
        .build();
    let mut tiles = Vec::new();
    for pair in [["Today", "Last 7 days"], ["Last 30 days", "This month"]] {
        let row = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(12)
            .homogeneous(true)
            .build();
        for name in pair {
            let (w, t) = tile(name);
            row.append(&w);
            tiles.push(t);
        }
        tiles_box.append(&row);
    }

    let chart_title = label("", &["heading"]);
    chart_title.set_hexpand(true);
    let legend = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    legend.append(&keyed("down", &label("↓ Download", &["caption"])));
    legend.append(&keyed("up", &label("↑ Upload", &["caption"])));
    let chart_head = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    chart_head.append(&chart_title);
    chart_head.append(&legend);
    let chart = BarChart::new();
    let chart_box = gtk::Box::new(gtk::Orientation::Vertical, 8);
    chart_box.add_css_class("netglance-card-body");
    chart_box.append(&chart_head);
    chart_box.append(&chart);
    let chart_card = card(&chart_box);
    chart_card.set_hexpand(true);

    let now_head = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let now_title = label("Now", &["heading"]);
    now_title.set_hexpand(true);
    now_head.append(&now_title);
    now_head.append(&label("Last 5 minutes", &["caption", "dim-label"]));
    let now_down = label("↓ –", &["netglance-now"]);
    let now_up = label("↑ –", &["netglance-now"]);
    let live = LineChart::new();
    let now_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
    now_box.add_css_class("netglance-card-body");
    now_box.append(&now_head);
    now_box.append(&keyed("down", &now_down));
    now_box.append(&keyed("up", &now_up));
    now_box.append(&live);
    let now_card = card(&now_box);
    // A third of the row, as in the mockup; its graph's wish to expand must
    // not take the chart's room.
    now_card.set_width_request(280);
    now_card.set_hexpand(false);

    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.append(&chart_card);
    row.append(&now_card);

    let table = gtk::Grid::builder().column_homogeneous(false).build();
    table.add_css_class("netglance-table");
    let table_card = card(&table);

    let body = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(18)
        .margin_top(18)
        .margin_bottom(24)
        .margin_start(24)
        .margin_end(24)
        .build();
    body.append(&head);
    body.append(&tiles_box);
    body.append(&row);
    body.append(&table_card);
    let clamp = adw::Clamp::builder()
        // Grows with the window, slowly above 1100 px, up to 1400.
        .maximum_size(1400)
        .tightening_threshold(1100)
        .child(&body)
        .build();
    let scrolled = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&clamp)
        .vexpand(true)
        .build();

    let empty = adw::StatusPage::builder()
        .icon_name("network-transmit-receive-symbolic")
        .title("No Usage Recorded Yet")
        .description("Netglance started recording a moment ago. The first totals appear here within a minute.")
        .build();
    let stack = gtk::Stack::new();
    stack.add_named(&scrolled, Some("data"));
    stack.add_named(&empty, Some("empty"));

    let content_view = adw::ToolbarView::new();
    content_view.add_top_bar(&bar);
    content_view.add_top_bar(&banner);
    content_view.set_content(Some(&stack));
    let content = adw::NavigationPage::new(&content_view, "All networks");

    let split = adw::NavigationSplitView::builder()
        .sidebar(&side_page)
        .content(&content)
        .min_sidebar_width(220.0)
        .max_sidebar_width(280.0)
        .build();
    window.set_content(Some(&split));

    // A narrow window: one pane at a time, the cards stacked.
    let narrow = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
        adw::BreakpointConditionLengthType::MaxWidth,
        760.0,
        adw::LengthUnit::Sp,
    ));
    narrow.add_setter(&split, "collapsed", Some(&true.to_value()));
    narrow.add_setter(
        &row,
        "orientation",
        Some(&gtk::Orientation::Vertical.to_value()),
    );
    narrow.add_setter(&now_card, "width-request", Some(&(-1).to_value()));
    narrow.add_setter(
        &tiles_box,
        "orientation",
        Some(&gtk::Orientation::Vertical.to_value()),
    );
    narrow.add_setter(&range, "visible", Some(&false.to_value()));
    narrow.add_setter(&body, "margin-start", Some(&12.to_value()));
    narrow.add_setter(&body, "margin-end", Some(&12.to_value()));
    window.add_breakpoint(narrow);

    let today = source.today();
    let inner = Rc::new(Inner {
        source,
        window,
        scope: RefCell::new("all".into()),
        period: Cell::new(Period::Week),
        anchor: Cell::new(today),
        generation: Cell::new(0),
        period_generation: Cell::new(0),
        scopes: RefCell::default(),
        split,
        sidebar,
        content,
        toggles,
        range,
        calendar,
        later,
        banner,
        stack,
        title,
        subtitle,
        tiles,
        chart_title,
        chart,
        now_down,
        now_up,
        live,
        table,
        rows: RefCell::default(),
        sort: Cell::new(Sort {
            column: 0,
            descending: false,
        }),
        extension: Cell::new(Extension::Active),
        banner_action: Cell::new(BannerAction::None),
    });
    connect(&inner, &earlier);
    inner.reload();
    inner.first_run();
    inner
}

fn connect(inner: &Window, earlier: &gtk::Button) {
    let weak = Rc::downgrade(inner);
    let with = move |f: fn(&Window)| {
        let weak = weak.clone();
        move || {
            if let Some(i) = weak.upgrade() {
                f(&i);
            }
        }
    };
    inner.toggles.connect_active_name_notify({
        let weak = Rc::downgrade(inner);
        move |t| {
            if let (Some(i), Some(name)) = (weak.upgrade(), t.active_name())
                && let Some(p) = Period::from_key(&name)
                && p != i.period.get()
            {
                i.period.set(p);
                i.reload_period();
            }
        }
    });
    earlier.connect_clicked({
        let f = with(|i| i.step(-1));
        move |_| f()
    });
    inner.later.connect_clicked({
        let f = with(|i| i.step(1));
        move |_| f()
    });
    inner.calendar.connect_day_selected({
        let weak = Rc::downgrade(inner);
        move |cal| {
            let Some(i) = weak.upgrade() else { return };
            let d = cal.date();
            if let Ok(date) =
                jiff::civil::Date::new(d.year() as i16, d.month() as i8, d.day_of_month() as i8)
            {
                i.anchor.set(date.min(i.source.today()));
                i.range.popdown();
                i.reload_period();
            }
        }
    });
    inner.sidebar.connect_activated({
        let weak = Rc::downgrade(inner);
        move |_, index| {
            let Some(i) = weak.upgrade() else { return };
            let id = i.scopes.borrow().get(index as usize).map(|s| s.id.clone());
            if let Some(id) = id {
                i.scope.replace(id);
                i.split.set_show_content(true);
                i.reload();
            }
        }
    });
    inner.chart.connect_open({
        let weak = Rc::downgrade(inner);
        move |index| {
            let Some(i) = weak.upgrade() else { return };
            let open = i.rows.borrow().get(index).and_then(|r| r.open);
            if let Some((period, date)) = open {
                i.anchor.set(date);
                i.period.set(period);
                i.toggles.set_active_name(Some(period.key()));
                i.reload_period();
            }
        }
    });
    // The extension may be turned on elsewhere: ask again on coming back.
    inner.window.connect_is_active_notify({
        let weak = Rc::downgrade(inner);
        move |w| {
            if w.is_active()
                && let Some(i) = weak.upgrade()
            {
                i.ask_extension();
            }
        }
    });
    inner.banner.connect_button_clicked({
        let weak = Rc::downgrade(inner);
        move |_| {
            let Some(i) = weak.upgrade() else { return };
            match i.banner_action.get() {
                BannerAction::StartRecorder => i.source.start_recorder(),
                BannerAction::EnableExtension => {
                    let enable = i.source.enable_extension();
                    let weak = Rc::downgrade(&i);
                    glib::spawn_future_local(async move {
                        let _ = enable.await;
                        if let Some(i) = weak.upgrade() {
                            i.ask_extension();
                        }
                    });
                }
                BannerAction::None => {}
            }
        }
    });
    // Live figures while the window is shown: the recorder samples at full
    // rate only while something is attached (task 2.7).
    inner.window.connect_map({
        let f = with(|i| i.source.attach(true));
        move |_| f()
    });
    inner.window.connect_unmap({
        let f = with(|i| i.source.attach(false));
        move |_| f()
    });
    let weak: Weak<Inner> = Rc::downgrade(inner);
    inner.source.subscribe(Box::new(move |event| {
        let Some(i) = weak.upgrade() else { return };
        match event {
            Event::Live(live) => {
                i.show_live(Some(&live));
                i.live.push(live.rx_bps, live.tx_bps);
            }
            Event::HistoryChanged => i.reload(),
            Event::Status(status) => i.show_status(&status),
        }
    }));
}

impl Inner {
    fn step(self: &Rc<Self>, steps: i64) {
        let period = self.period.get();
        let next = model::shift(period, self.anchor.get(), steps).min(self.source.today());
        self.anchor.set(next);
        self.reload_period();
    }

    /// Everything: the sidebar, the tiles, the chart and the live graph.
    pub fn reload(self: &Rc<Self>) {
        self.show_status(&self.source.status());
        self.show_live(self.source.live().as_ref());
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        let scope = self.scope.borrow().clone();
        let me = Rc::downgrade(self);
        let scopes = self.source.scopes();
        let daily = self.source.daily(&scope, 31);
        let recent = self.source.recent(LIVE_SECONDS as u32);
        glib::spawn_future_local(async move {
            let (scopes, daily, recent) = (scopes.await, daily.await, recent.await);
            let Some(i) = me.upgrade() else { return };
            if i.generation.get() != generation {
                return;
            }
            if let Ok(scopes) = scopes {
                i.show_scopes(scopes);
            }
            if let Ok(days) = daily {
                let empty = days.iter().all(|d| d.1 == 0 && d.2 == 0);
                i.stack
                    .set_visible_child_name(if empty { "empty" } else { "data" });
                i.show_tiles(&model::tiles(&days));
            }
            if let Ok(points) = recent {
                i.live
                    .set_points(points.into_iter().map(|p| (p.1, p.2)).collect());
            }
        });
        self.reload_period();
    }

    /// Only the chart and the table: another period or anchor.
    fn reload_period(self: &Rc<Self>) {
        let generation = self.period_generation.get() + 1;
        self.period_generation.set(generation);
        self.load_period(generation);
    }

    fn load_period(self: &Rc<Self>, generation: u64) {
        let tz = self.source.tz();
        let period = self.period.get();
        let span = model::span(period, self.anchor.get(), &tz);
        let today = self.source.today();
        let now = self.source.now().as_second();
        self.range.set_label(&span.range);
        self.later
            .set_sensitive(!model::at_latest(period, self.anchor.get(), today, &tz));
        let d = self.anchor.get();
        if let Ok(g) = glib::DateTime::from_local(
            i32::from(d.year()),
            i32::from(d.month()),
            i32::from(d.day()),
            0,
            0,
            0.0,
        ) {
            self.calendar.set_date(&g);
        }
        self.chart_title.set_label(period.title());
        let me = Rc::downgrade(self);
        let scope = self.scope.borrow().clone();
        let series = self
            .source
            .series(&scope, span.from_utc, span.to_utc, period.step());
        glib::spawn_future_local(async move {
            let points = series.await;
            let Some(i) = me.upgrade() else { return };
            if i.period_generation.get() != generation {
                return;
            }
            let rows = points
                .map(|p| model::bars(&span, &p, today, now, &tz))
                .unwrap_or_default();
            i.chart.set_rows(
                rows.clone(),
                &format!("{}, download and upload, {}", period.title(), span.range),
            );
            i.rows.replace(rows);
            i.sort.set(Sort {
                column: 0,
                descending: false,
            });
            i.fill_table();
        });
    }

    fn show_scopes(&self, scopes: Vec<Scope>) {
        let current = self.scope.borrow().clone();
        let main = adw::SidebarSection::new();
        let others = adw::SidebarSection::new();
        others.set_title(Some("Not counted in All networks"));
        let absent = adw::SidebarSection::new();
        absent.set_title(Some("Not connected"));
        let mut selected = 0;
        let mut order = Vec::new();
        let (tz, today) = (self.source.tz(), self.source.today());
        // Counted, then not counted, then whatever is not here now.
        let section = |s: &Scope| match (s.connected, s.in_all) {
            (true, true) => 0,
            (true, false) => 1,
            (false, _) => 2,
        };
        let mut sorted: Vec<&Scope> = scopes.iter().collect();
        sorted.sort_by_key(|s| section(s));
        for s in sorted {
            let subtitle = match s.last_seen {
                Some(t) if !s.connected => model::last_seen(t, today, &tz, false),
                _ => format!("{} today", total(s.today.0.saturating_add(s.today.1))),
            };
            let item = adw::SidebarItem::builder()
                .title(&s.name)
                .subtitle(subtitle)
                .icon_name(s.icon)
                .build();
            match section(s) {
                0 => main.append(item),
                1 => others.append(item),
                _ => absent.append(item),
            }
            if s.id == current {
                selected = order.len();
                self.title.set_label(&s.name);
                self.subtitle.set_label(&s.subtitle);
                self.content.set_title(&s.name);
            }
            order.push(s.clone());
        }
        self.sidebar.remove_all();
        self.sidebar.append(main);
        if order.iter().any(|s| section(s) == 1) {
            self.sidebar.append(others);
        }
        if order.iter().any(|s| section(s) == 2) {
            self.sidebar.append(absent);
        }
        self.sidebar.set_selected(selected as u32);
        self.scopes.replace(order);
    }

    fn show_tiles(&self, t: &model::Tiles) {
        for (tile, (rx, tx)) in self.tiles.iter().zip([t.today, t.week, t.thirty, t.month]) {
            tile.total.set_label(&total(rx.saturating_add(tx)));
            tile.down.set_label(&format!("↓ {}", total(rx)));
            tile.up.set_label(&format!("↑ {}", total(tx)));
        }
    }

    fn show_live(&self, live: Option<&Live>) {
        match live {
            Some(l) => {
                self.now_down.set_label(&format!("↓ {}", l.rx_text));
                self.now_up.set_label(&format!("↑ {}", l.tx_text));
            }
            None => {
                self.now_down.set_label("–");
                self.now_up.set_label("–");
            }
        }
    }

    /// The banner: not recording first, then a history problem, then the
    /// top bar extension.
    fn show_status(&self, status: &Status) {
        let (title, button, action) = if !status.running {
            (
                "Netglance is not recording".to_owned(),
                Some("Start Recording"),
                BannerAction::StartRecorder,
            )
        } else if !status.notice.is_empty() {
            (status.notice.clone(), None, BannerAction::None)
        } else {
            match self.extension.get() {
                Extension::Disabled => (
                    "Speeds are not shown in the top bar".to_owned(),
                    Some("Turn On"),
                    BannerAction::EnableExtension,
                ),
                Extension::NeedsLogin => (
                    "Log out and back in to show speeds in the top bar".to_owned(),
                    None,
                    BannerAction::None,
                ),
                Extension::NotInstalled => (
                    "The top bar extension is not installed".to_owned(),
                    None,
                    BannerAction::None,
                ),
                Extension::Active | Extension::Unknown => (String::new(), None, BannerAction::None),
            }
        };
        self.banner_action.set(action);
        if title.is_empty() {
            self.banner.set_revealed(false);
        } else {
            self.banner.set_title(&title);
            self.banner.set_button_label(button);
            self.banner.set_revealed(true);
        }
    }

    /// Asks the Shell about the top bar extension, then shows the banner.
    pub fn ask_extension(self: &Rc<Self>) {
        let ask = self.source.extension();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let state = ask.await.unwrap_or(Extension::Unknown);
            if let Some(i) = weak.upgrade() {
                i.extension.set(state);
                i.show_status(&i.source.status());
            }
        });
    }

    /// On opening: the extension's state, and the recorder started if it
    /// should record in the background but is not running.
    fn first_run(self: &Rc<Self>) {
        self.ask_extension();
        let background = self.source.background();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            if let (Ok(b), Some(i)) = (background.await, weak.upgrade())
                && b.enabled
                && !b.running
            {
                i.source.start_recorder();
            }
        });
    }

    /// The table: a header that sorts, one row per bar, and the sums.
    fn fill_table(self: &Rc<Self>) {
        while let Some(child) = self.table.first_child() {
            self.table.remove(&child);
        }
        let sort = self.sort.get();
        let period = self.period.get();
        let mut rows: Vec<(usize, Bar)> = self
            .rows
            .borrow()
            .iter()
            .cloned()
            .enumerate()
            .filter(|(_, r)| !r.none)
            .collect();
        let key = |(i, r): &(usize, Bar)| match sort.column {
            1 => r.rx as u128,
            2 => r.tx as u128,
            3 => u128::from(r.rx) + u128::from(r.tx),
            _ => *i as u128,
        };
        rows.sort_by_key(key);
        if sort.descending {
            rows.reverse();
        }
        let headers = [period.column(), "Download", "Upload", "Total"];
        for (c, name) in headers.iter().enumerate() {
            let mark = if sort.column == c {
                if sort.descending { " ↓" } else { " ↑" }
            } else {
                ""
            };
            let button = gtk::Button::builder()
                .label(format!("{name}{mark}"))
                .css_classes(["flat", "netglance-head"])
                .hexpand(c == 0)
                .build();
            if let Some(child) = button.child().and_downcast::<gtk::Label>() {
                child.set_xalign(if c == 0 { 0.0 } else { 1.0 });
            }
            button.update_property(&[gtk::accessible::Property::Label(&format!(
                "Sort by {}",
                name.to_lowercase()
            ))]);
            button.connect_clicked({
                let me = Rc::downgrade(self);
                move |_| {
                    if let Some(i) = me.upgrade() {
                        let s = i.sort.get();
                        i.sort.set(Sort {
                            column: c,
                            descending: s.column == c && !s.descending,
                        });
                        i.fill_table();
                    }
                }
            });
            self.table.attach(&button, c as i32, 0, 1, 1);
        }
        let cell = |text: &str, c: usize, bold: bool| {
            let l = gtk::Label::new(Some(text));
            l.set_xalign(if c == 0 { 0.0 } else { 1.0 });
            l.add_css_class("netglance-cell");
            if bold {
                l.add_css_class("heading");
            }
            l.set_hexpand(c == 0);
            l
        };
        let (mut sum_rx, mut sum_tx) = (0u64, 0u64);
        let mut line = 1;
        for (_, r) in &rows {
            sum_rx = sum_rx.saturating_add(r.rx);
            sum_tx = sum_tx.saturating_add(r.tx);
            let sep = gtk::Separator::new(gtk::Orientation::Horizontal);
            self.table.attach(&sep, 0, line, 4, 1);
            line += 1;
            for (c, t) in [
                r.label.clone(),
                total(r.rx),
                total(r.tx),
                total(r.rx.saturating_add(r.tx)),
            ]
            .iter()
            .enumerate()
            {
                self.table.attach(&cell(t, c, false), c as i32, line, 1, 1);
            }
            line += 1;
        }
        let sep = gtk::Separator::new(gtk::Orientation::Horizontal);
        self.table.attach(&sep, 0, line, 4, 1);
        line += 1;
        for (c, t) in [
            "Total".to_owned(),
            total(sum_rx),
            total(sum_tx),
            total(sum_rx.saturating_add(sum_tx)),
        ]
        .iter()
        .enumerate()
        {
            self.table.attach(&cell(t, c, true), c as i32, line, 1, 1);
        }
    }

    /// For dumps and tests: show a period around a day, a network, a width.
    pub fn show(self: &Rc<Self>, period: Period, anchor: Date) {
        self.period.set(period);
        self.anchor.set(anchor);
        self.toggles.set_active_name(Some(period.key()));
        self.reload_period();
    }

    /// In a narrow window, the figures rather than the list of networks.
    pub fn show_content(&self) {
        self.split.set_show_content(true);
    }

    pub fn source(&self) -> Rc<dyn DataSource> {
        self.source.clone()
    }

    pub fn scope_id(&self) -> String {
        self.scope.borrow().clone()
    }

    /// The period the chart shows.
    pub fn span(&self) -> model::Span {
        model::span(self.period.get(), self.anchor.get(), &self.source.tz())
    }

    pub fn period(&self) -> Period {
        self.period.get()
    }

    pub fn anchor(&self) -> Date {
        self.anchor.get()
    }

    /// How many rows the chart has now.
    pub fn bars(&self) -> usize {
        self.rows.borrow().len()
    }

    /// The table's sums row: total received and sent.
    pub fn table_sums(&self) -> (u64, u64) {
        self.rows
            .borrow()
            .iter()
            .filter(|r| !r.none)
            .fold((0, 0), |s, r| (s.0 + r.rx, s.1 + r.tx))
    }
}
