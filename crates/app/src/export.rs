//! Export: the usage of one network over a period, one row per step, as CSV
//! (for a spreadsheet) or JSON (for scripts), written from the recorder's
//! `GetSeries` answer. The dialog follows the mockup's "Export Usage".

use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use jiff::Timestamp;
use jiff::tz::TimeZone;
use netglance_core::json::quote;

use crate::model::{self, Period};
use crate::source::{DataSource, Scope};

/// One row: start and end in UTC seconds, received, sent.
pub type Row = (i64, i64, u64, u64);

/// Rows from a series: each ends where the next starts, the last at `to`.
pub fn rows(points: &[(i64, u64, u64)], to: i64) -> Vec<Row> {
    points
        .iter()
        .enumerate()
        .map(|(i, &(start, rx, tx))| {
            let end = points.get(i + 1).map_or(to, |p| p.0);
            (start, end, rx, tx)
        })
        .collect()
}

fn local(t: i64, tz: &TimeZone) -> String {
    Timestamp::from_second(t)
        .map(|ts| {
            ts.to_zoned_datetime(tz.clone())
                .strftime("%Y-%m-%dT%H:%M:%S%:z")
                .to_string()
        })
        .unwrap_or_default()
}

/// CSV with a header line; times in local time with their offset.
pub fn csv(rows: &[Row], tz: &TimeZone) -> String {
    let mut out = String::from("start,end,download_bytes,upload_bytes,total_bytes\n");
    for &(start, end, rx, tx) in rows {
        out.push_str(&format!(
            "{},{},{rx},{tx},{}\n",
            local(start, tz),
            local(end, tz),
            rx.saturating_add(tx)
        ));
    }
    out
}

/// JSON: the network, the range, the step, and the rows.
pub fn json(rows: &[Row], tz: &TimeZone, network: &str, scope: &str, step: &str) -> String {
    let (from, to) = (
        rows.first().map_or(0, |r| r.0),
        rows.last().map_or(0, |r| r.1),
    );
    let lines: Vec<String> = rows
        .iter()
        .map(|&(start, end, rx, tx)| {
            format!(
                "    {{\"start\": {}, \"end\": {}, \"download\": {rx}, \"upload\": {tx}}}",
                quote(&local(start, tz)),
                quote(&local(end, tz))
            )
        })
        .collect();
    format!(
        "{{\n  \"network\": {},\n  \"scope\": {},\n  \"from\": {},\n  \"to\": {},\n  \"step\": {},\n  \"rows\": [\n{}\n  ]\n}}\n",
        quote(network),
        quote(scope),
        quote(&local(from, tz)),
        quote(&local(to, tz)),
        quote(step),
        lines.join(",\n")
    )
}

/// The periods offered: the one the window shows, then the usual ones.
fn periods(shown: &model::Span, source: &dyn DataSource) -> Vec<(String, model::Span)> {
    let tz = source.tz();
    let today = source.today();
    let span = |first: jiff::civil::Date| {
        let mut s = model::span(Period::Day, today, &tz);
        s.first = first;
        s.from_utc = netglance_core::days::day_bounds(first, &tz).map_or(s.from_utc, |b| b.0);
        s
    };
    vec![
        (shown.range.clone(), shown.clone()),
        (
            "Last 7 days".into(),
            span(today.saturating_sub(jiff::Span::new().days(6))),
        ),
        (
            "Last 30 days".into(),
            span(today.saturating_sub(jiff::Span::new().days(29))),
        ),
        ("This year".into(), span(today.first_of_year())),
    ]
}

const STEPS: [(&str, &str); 4] = [
    ("5min", "5 minutes"),
    ("hour", "Hour"),
    ("day", "Day"),
    ("month", "Month"),
];

/// Writes the export, or says why it cannot.
async fn write(
    source: Rc<dyn DataSource>,
    scope: Scope,
    span: model::Span,
    step: &'static str,
    as_json: bool,
    file: gio::File,
) -> Result<(), String> {
    let points = source
        .series(&scope.id, span.from_utc, span.to_utc, step)
        .await?;
    let tz = source.tz();
    let rows = rows(&points, span.to_utc);
    let name = if scope.id == "all" {
        "All networks"
    } else {
        scope.name.as_str()
    };
    let text = if as_json {
        json(&rows, &tz, name, &scope.id, step)
    } else {
        csv(&rows, &tz)
    };
    file.replace_contents_future(
        text.into_bytes(),
        None,
        false,
        gio::FileCreateFlags::REPLACE_DESTINATION,
    )
    .await
    .map(|_| ())
    .map_err(|(_, e)| e.to_string())
}

/// The "Export Usage" dialog, over a window, for the scope and period it shows.
pub fn present(
    parent: &impl IsA<gtk::Widget>,
    source: Rc<dyn DataSource>,
    scope_id: &str,
    shown: &model::Span,
) -> adw::Dialog {
    let periods = periods(shown, source.as_ref());
    let page = adw::PreferencesPage::new();
    let what = adw::PreferencesGroup::builder()
        .title("What to export")
        .build();
    let network = adw::ComboRow::builder().title("Network").build();
    let names: Vec<&str> = periods.iter().map(|p| p.0.as_str()).collect();
    let period = adw::ComboRow::builder()
        .title("Period")
        .model(&gtk::StringList::new(&names))
        .build();
    let step_names: Vec<&str> = STEPS.iter().map(|s| s.1).collect();
    let detail = adw::ComboRow::builder()
        .title("Detail")
        .subtitle("One row for each")
        .model(&gtk::StringList::new(&step_names))
        .selected(2)
        .build();
    what.add(&network);
    what.add(&period);
    what.add(&detail);
    let format = adw::PreferencesGroup::builder().title("Format").build();
    let kind = adw::ToggleGroup::builder()
        .valign(gtk::Align::Center)
        .build();
    kind.add(adw::Toggle::builder().name("csv").label("CSV").build());
    kind.add(adw::Toggle::builder().name("json").label("JSON").build());
    kind.set_active_name(Some("csv"));
    let file_type = adw::ActionRow::builder()
        .title("File Type")
        .subtitle("CSV opens in a spreadsheet; JSON is for scripts")
        .build();
    file_type.add_suffix(&kind);
    format.add(&file_type);
    page.add(&what);
    page.add(&format);

    let cancel = gtk::Button::with_label("Cancel");
    let export = gtk::Button::with_label("Export…");
    export.add_css_class("suggested-action");
    let header = adw::HeaderBar::builder()
        .show_start_title_buttons(false)
        .show_end_title_buttons(false)
        .build();
    header.pack_start(&cancel);
    header.pack_end(&export);
    let toasts = adw::ToastOverlay::new();
    toasts.set_child(Some(&page));
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.set_content(Some(&toasts));
    let dialog = adw::Dialog::builder()
        .title("Export Usage")
        .child(&view)
        .content_width(460)
        .content_height(470)
        .build();

    let scopes: Rc<std::cell::RefCell<Vec<Scope>>> = Rc::default();
    let ask = source.scopes();
    glib::spawn_future_local({
        let network = network.downgrade();
        let scopes = scopes.clone();
        let current = scope_id.to_owned();
        async move {
            let Ok(list) = ask.await else { return };
            let Some(network) = network.upgrade() else {
                return;
            };
            let names: Vec<String> = list
                .iter()
                .map(|s| {
                    if s.id == "all" {
                        "All Networks".to_owned()
                    } else {
                        s.name.clone()
                    }
                })
                .collect();
            let refs: Vec<&str> = names.iter().map(String::as_str).collect();
            network.set_model(Some(&gtk::StringList::new(&refs)));
            network.set_selected(list.iter().position(|s| s.id == current).unwrap_or(0) as u32);
            scopes.replace(list);
        }
    });

    cancel.connect_clicked({
        let dialog = dialog.downgrade();
        move |_| {
            if let Some(d) = dialog.upgrade() {
                d.close();
            }
        }
    });
    export.connect_clicked({
        let dialog = dialog.downgrade();
        move |_| {
            let Some(d) = dialog.upgrade() else { return };
            let Some(scope) = scopes.borrow().get(network.selected() as usize).cloned() else {
                return;
            };
            let Some((_, span)) = periods.get(period.selected() as usize).cloned() else {
                return;
            };
            let step = STEPS[(detail.selected() as usize).min(STEPS.len() - 1)].0;
            let as_json = kind.active_name().as_deref() == Some("json");
            let name = format!(
                "netglance-{}-{}-to-{}.{}",
                if scope.id == "all" {
                    "all"
                } else {
                    scope.iface.as_str()
                },
                span.first,
                span.last,
                if as_json { "json" } else { "csv" }
            );
            let chooser = gtk::FileDialog::builder()
                .title("Export Usage")
                .initial_name(&name)
                .modal(true)
                .build();
            let root = d.root().and_downcast::<gtk::Window>();
            let source = source.clone();
            let toasts = toasts.downgrade();
            let dialog = d.downgrade();
            chooser.save(root.as_ref(), None::<&gio::Cancellable>, move |file| {
                let Ok(file) = file else { return };
                glib::spawn_future_local(async move {
                    let result = write(source, scope, span, step, as_json, file).await;
                    match result {
                        Ok(()) => {
                            if let Some(d) = dialog.upgrade() {
                                d.close();
                            }
                        }
                        Err(e) => {
                            let message = if e.contains("too long a range") {
                                "Too much detail for this period: choose hours or days".to_owned()
                            } else {
                                format!("Could not export: {e}")
                            };
                            if let Some(t) = toasts.upgrade() {
                                t.add_toast(adw::Toast::new(&message));
                            }
                        }
                    }
                });
            });
        }
    });
    dialog.present(Some(parent));
    dialog
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<Row> {
        rows(
            &[(1_797_379_200, 100, 10), (1_797_465_600, 200, 20)],
            1_797_552_000,
        )
    }

    #[test]
    fn each_row_ends_where_the_next_starts() {
        let r = sample();
        assert_eq!(r[0].1, r[1].0);
        assert_eq!(r[1].1, 1_797_552_000);
    }

    #[test]
    fn csv_has_a_header_local_times_and_sums() {
        let india = TimeZone::posix("IST-5:30").expect("zone");
        let text = csv(&sample(), &india);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines[0],
            "start,end,download_bytes,upload_bytes,total_bytes"
        );
        assert_eq!(
            lines[1],
            "2026-12-16T05:30:00+05:30,2026-12-17T05:30:00+05:30,100,10,110"
        );
        assert_eq!(lines.len(), 3);
    }

    #[test]
    fn json_holds_the_same_rows() {
        let text = json(
            &sample(),
            &TimeZone::UTC,
            "Wi-Fi \"Home\"",
            "iface:wlan0",
            "day",
        );
        assert!(text.contains("\"network\": \"Wi-Fi \\\"Home\\\"\""));
        assert!(text.contains("\"download\": 200, \"upload\": 20"));
        assert_eq!(text.matches("\"start\"").count(), 2);
        assert!(text.contains("\"from\": \"2026-12-16T00:00:00+00:00\""));
    }
}
