//! The recorder on the session bus. `Panel1` is what the top bar uses; the
//! names and signatures are the contract in `netglance_core::contract`.
//!
//! zbus answers calls on its own thread, so the recorder's state sits
//! behind a mutex that the main loop's timer also takes. No lock is held
//! across an `await`.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use futures_util::StreamExt;
use netglance_core::contract::{self, HISTORY_API_VERSION, PANEL_API_VERSION};
use netglance_core::interfaces::{Kind, Role};
use netglance_core::scope::Scope;
use netglance_core::units;
use zbus::message::Header;
use zbus::object_server::SignalEmitter;
use zbus::{fdo, interface};

use crate::service::Service;

pub struct State {
    pub service: Service,
    /// Unique bus names of the clients showing the speed.
    pub attached: BTreeSet<String>,
    /// The `card-open-on-hover` setting, for the extension.
    pub open_on_hover: bool,
}

pub type Shared = Arc<Mutex<State>>;

pub fn shared(service: Service) -> Shared {
    Arc::new(Mutex::new(State {
        service,
        attached: BTreeSet::new(),
        open_on_hover: true,
    }))
}

/// The state, even if a panic elsewhere left the lock poisoned.
pub fn lock(shared: &Shared) -> MutexGuard<'_, State> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Connects a Unix-socket address here rather than in zbus. zbus would
/// connect it on the `blocking` crate's thread pool, whose idle thread then
/// wakes twice a second for the rest of the run (blocking 1.7): more than
/// the recorder itself does while unwatched. `None` for other transports.
fn unix_builder(
    address: &zbus::Address,
) -> Option<zbus::Result<zbus::connection::Builder<'static>>> {
    use std::os::unix::net::UnixStream;
    use zbus::address::transport::{Transport, UnixSocket};

    let Transport::Unix(unix) = address.transport() else {
        return None;
    };
    let stream = match unix.path() {
        UnixSocket::File(path) => UnixStream::connect(path),
        UnixSocket::Abstract(name) => {
            use std::os::linux::net::SocketAddrExt;
            std::os::unix::net::SocketAddr::from_abstract_name(name.as_encoded_bytes())
                .and_then(|addr| UnixStream::connect_addr(&addr))
        }
        _ => return None,
    };
    let io = |e| zbus::Error::InputOutput(Arc::new(e));
    Some(stream.map_err(io).and_then(|stream| {
        stream.set_nonblocking(true).map_err(io)?;
        Ok(zbus::connection::Builder::async_io_unix_stream(stream))
    }))
}

/// A builder for the session bus.
pub fn session() -> zbus::Result<zbus::connection::Builder<'static>> {
    unix_builder(&zbus::Address::session()?).unwrap_or_else(zbus::connection::Builder::session)
}

/// A builder for the system bus (NetworkManager, logind).
pub fn system() -> zbus::Result<zbus::connection::Builder<'static>> {
    unix_builder(&zbus::Address::system()?).unwrap_or_else(zbus::connection::Builder::system)
}

/// The picker's label for "All", as the card's menu writes it.
pub const ALL_LABEL: &str = "All Networks";

/// Devices first, in the order people look for them, then tunnels.
fn rank(kind: Kind, role: Role) -> (u8, u8) {
    let kind = match kind {
        Kind::Wifi => 0,
        Kind::Ethernet => 1,
        Kind::Tethering => 2,
        Kind::MobileBroadband => 3,
        Kind::Bluetooth => 4,
        _ => 5,
    };
    (u8::from(role != Role::Counted), kind)
}

/// The second line under an interface in the picker: the connection's
/// name, "Not connected", or, without NetworkManager, the kernel's name,
/// which tells two adapters of one kind apart.
pub fn detail(iface: &str, devices: &crate::nm::Devices) -> String {
    match devices.get(iface) {
        Some(crate::nm::Device {
            network: Some(network),
        }) => network.name.clone(),
        Some(_) => "Not connected".to_owned(),
        None => iface.to_owned(),
    }
}

/// The network picker: id, label, detail, kind. "All" first, then every
/// recorded interface present now.
pub fn sources(service: &Service) -> Vec<(String, String, String, String)> {
    let mut known: Vec<_> = service
        .source()
        .known()
        .into_iter()
        .map(|k| &k.iface)
        .filter(|i| i.role() != Role::Ignored)
        .collect();
    known.sort_by(|a, b| {
        rank(a.kind, a.role())
            .cmp(&rank(b.kind, b.role()))
            .then_with(|| a.name.cmp(&b.name))
    });
    let mut list = vec![(
        "all".to_owned(),
        ALL_LABEL.to_owned(),
        String::new(),
        "all".to_owned(),
    )];
    let devices = service.devices();
    list.extend(known.into_iter().map(|i| {
        (
            format!("iface:{}", i.name),
            i.label().to_owned(),
            detail(&i.name, devices),
            i.kind.key().to_owned(),
        )
    }));
    list
}

/// The label of the bar's scope.
pub fn source_label(service: &Service) -> String {
    let scope = service.live().scope();
    let id = contract::scope_text(scope).unwrap_or_default();
    sources(service)
        .into_iter()
        .find(|s| s.0 == id)
        .map(|s| s.1)
        .unwrap_or_else(|| match scope {
            Scope::One(name) => name.clone(),
            _ => ALL_LABEL.to_owned(),
        })
}

pub struct Panel {
    pub shared: Shared,
}

#[interface(name = "io.github.bhagyajitjagdev.Netglance.Panel1")]
impl Panel {
    #[zbus(property)]
    fn api_version(&self) -> u32 {
        PANEL_API_VERSION
    }

    #[zbus(property)]
    fn show(&self) -> String {
        lock(&self.shared)
            .service
            .live()
            .display()
            .show
            .key()
            .to_owned()
    }

    #[zbus(property)]
    fn source(&self) -> String {
        contract::scope_text(lock(&self.shared).service.live().scope())
            .unwrap_or_else(|| "all".to_owned())
    }

    #[zbus(property)]
    fn source_label(&self) -> String {
        source_label(&lock(&self.shared).service)
    }

    #[zbus(property)]
    fn number_samples(&self) -> Vec<String> {
        units::NUMBER_SAMPLES
            .iter()
            .map(|s| (*s).to_owned())
            .collect()
    }

    #[zbus(property)]
    fn unit_samples(&self) -> Vec<String> {
        let family = lock(&self.shared).service.live().display().family;
        family
            .rate_units()
            .iter()
            .map(|s| (*s).to_owned())
            .collect()
    }

    #[zbus(property)]
    fn open_on_hover(&self) -> bool {
        lock(&self.shared).open_on_hover
    }

    #[zbus(property)]
    fn notice(&self) -> String {
        lock(&self.shared).service.health().notice().to_owned()
    }

    /// Once per interval, already formatted.
    #[zbus(signal)]
    pub async fn tick(
        emitter: &SignalEmitter<'_>,
        rx_bps: u64,
        tx_bps: u64,
        rx_number: &str,
        rx_unit: &str,
        tx_number: &str,
        tx_unit: &str,
    ) -> zbus::Result<()>;

    /// A bar is showing the speed.
    fn attach(&self, #[zbus(header)] header: Header<'_>) {
        if let Some(sender) = header.sender() {
            lock(&self.shared).attached.insert(sender.to_string());
            crate::daemon::attachments_changed();
        }
    }

    fn detach(&self, #[zbus(header)] header: Header<'_>) {
        if let Some(sender) = header.sender() {
            lock(&self.shared).attached.remove(sender.as_str());
            crate::daemon::attachments_changed();
        }
    }

    fn list_sources(&self) -> Vec<(String, String, String, String)> {
        sources(&lock(&self.shared).service)
    }

    async fn set_source(
        &self,
        id: String,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<()> {
        {
            let mut state = lock(&self.shared);
            let scope = contract::parse_scope(&id)
                .ok_or_else(|| fdo::Error::InvalidArgs(format!("not a network id: {id}")))?;
            if !sources(&state.service).iter().any(|s| s.0 == id) {
                return Err(fdo::Error::InvalidArgs(format!(
                    "no such network now: {id}"
                )));
            }
            state.service.set_scope(scope);
        }
        crate::settings::write_source(id);
        self.source_changed(&emitter).await?;
        self.source_label_changed(&emitter).await?;
        Ok(())
    }

    #[zbus(out_args("today_rx", "today_tx", "days", "total_rx", "total_tx"))]
    #[allow(clippy::type_complexity)]
    fn get_card(
        &self,
    ) -> fdo::Result<(String, String, Vec<crate::service::CardDay>, String, String)> {
        let card = lock(&self.shared)
            .service
            .card()
            .map_err(|e| fdo::Error::Failed(e.to_string()))?;
        Ok((
            card.today.0,
            card.today.1,
            card.days,
            card.total.0,
            card.total.1,
        ))
    }

    fn get_week(&self) -> fdo::Result<Vec<(String, u64, u64)>> {
        lock(&self.shared)
            .service
            .week()
            .map_err(|e| fdo::Error::Failed(e.to_string()))
    }
}

/// Returns when the recorder's name is lost or the connection closes:
/// the session bus has gone away (GNOME stops it at every logout).
pub async fn until_lost(conn: &zbus::Connection) {
    let Ok(proxy) = fdo::DBusProxy::new(conn).await else {
        return;
    };
    let Ok(mut lost) = proxy.receive_name_lost().await else {
        return;
    };
    while let Some(signal) = lost.next().await {
        if signal
            .args()
            .is_ok_and(|a| a.name().as_str() == contract::BUS_NAME)
        {
            return;
        }
    }
    // The stream ends when the connection closes.
}

/// Forgets attached clients whose bus name has gone, for when a client
/// ends without saying so.
pub async fn forget_vanished(conn: zbus::Connection, shared: Shared) {
    let proxy = match fdo::DBusProxy::new(&conn).await {
        Ok(proxy) => proxy,
        Err(e) => return crate::log::error(&format!("cannot watch bus names: {e}")),
    };
    let mut changes = match proxy.receive_name_owner_changed().await {
        Ok(changes) => changes,
        Err(e) => return crate::log::error(&format!("cannot watch bus names: {e}")),
    };
    while let Some(change) = changes.next().await {
        let Ok(args) = change.args() else { continue };
        if args.new_owner().is_none() && lock(&shared).attached.remove(args.name().as_str()) {
            crate::daemon::attachments_changed();
        }
    }
}

fn query_error(e: crate::service::QueryError) -> fdo::Error {
    match e {
        crate::service::QueryError::Invalid(why) => fdo::Error::InvalidArgs(why),
        other => fdo::Error::Failed(other.to_string()),
    }
}

/// What the app uses. Every answer includes the bytes not written yet.
pub struct History {
    pub shared: Shared,
}

#[interface(name = "io.github.bhagyajitjagdev.Netglance.History1")]
impl History {
    #[zbus(property)]
    fn api_version(&self) -> u32 {
        HISTORY_API_VERSION
    }

    /// name, kind, label, up, counted in All.
    #[zbus(property)]
    fn interfaces(&self) -> Vec<(String, String, String, bool, bool)> {
        lock(&self.shared).service.interfaces()
    }

    /// Not present now: name, kind, label, counted in All, last seen.
    #[zbus(property)]
    fn absent(&self) -> Vec<(String, String, String, bool, i64)> {
        lock(&self.shared).service.absent()
    }

    #[zbus(property)]
    fn health(&self) -> String {
        lock(&self.shared).service.health().key().to_owned()
    }

    /// After each write, with the local day written.
    #[zbus(signal)]
    pub async fn history_changed(emitter: &SignalEmitter<'_>, local_day: &str) -> zbus::Result<()>;

    fn get_daily(&self, scope: String, days: u32) -> fdo::Result<Vec<(String, u64, u64)>> {
        lock(&self.shared)
            .service
            .daily(&scope, days)
            .map_err(query_error)
    }

    #[zbus(out_args("rx", "tx"))]
    fn get_totals(&self, scope: String, from_utc: i64, to_utc: i64) -> fdo::Result<(u64, u64)> {
        lock(&self.shared)
            .service
            .totals(&scope, from_utc, to_utc)
            .map_err(query_error)
    }

    fn get_series(
        &self,
        scope: String,
        from_utc: i64,
        to_utc: i64,
        step: String,
    ) -> fdo::Result<Vec<(i64, u64, u64)>> {
        lock(&self.shared)
            .service
            .series(&scope, from_utc, to_utc, &step)
            .map_err(query_error)
    }

    fn get_recent(&self, seconds: u32) -> Vec<(u64, u64, u64)> {
        lock(&self.shared).service.recent(seconds)
    }

    async fn clear_history(
        &self,
        scope: String,
        before_utc: i64,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<()> {
        let day = {
            let mut state = lock(&self.shared);
            state
                .service
                .clear_history(&scope, before_utc)
                .map_err(query_error)?;
            state.service.take_changed_day()
        };
        if let Some(day) = day {
            Self::history_changed(&emitter, &day).await?;
        }
        Ok(())
    }
}

/// What changed, to announce on the bus.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Changes {
    /// A write, with its local day: `HistoryChanged`.
    pub day: Option<String>,
    pub health: bool,
    pub interfaces: bool,
    /// `Show`.
    pub show: bool,
    /// `UnitSamples`.
    pub units: bool,
    /// `Source` and `SourceLabel`.
    pub source: bool,
    /// `OpenOnHover`.
    pub open_on_hover: bool,
}

impl Changes {
    pub fn any(&self) -> bool {
        *self != Changes::default()
    }
}

/// Sends the signals for what changed.
pub async fn announce(conn: zbus::Connection, changes: Changes) {
    let path = contract::object_path();
    let server = conn.object_server();
    let mut sent = Ok(());
    if let Ok(history) = server.interface::<_, History>(path.as_str()).await {
        let emitter = history.signal_emitter();
        if let Some(day) = &changes.day {
            sent = sent.and(History::history_changed(emitter, day).await);
        }
        if changes.health {
            sent = sent.and(history.get().await.health_changed(emitter).await);
        }
        if changes.interfaces {
            // Absent changes with Interfaces: a device comes or goes, or a
            // switch for All changes.
            let history = history.get().await;
            sent = sent.and(history.interfaces_changed(emitter).await);
            sent = sent.and(history.absent_changed(emitter).await);
        }
    }
    if let Ok(panel) = server.interface::<_, Panel>(path.as_str()).await {
        let emitter = panel.signal_emitter();
        let panel = panel.get().await;
        if changes.show {
            sent = sent.and(panel.show_changed(emitter).await);
        }
        if changes.units {
            sent = sent.and(panel.unit_samples_changed(emitter).await);
        }
        if changes.source {
            sent = sent.and(panel.source_changed(emitter).await);
            sent = sent.and(panel.source_label_changed(emitter).await);
        }
        if changes.health {
            sent = sent.and(panel.notice_changed(emitter).await);
        }
        if changes.open_on_hover {
            sent = sent.and(panel.open_on_hover_changed(emitter).await);
        }
    }
    if let Err(e) = sent {
        crate::log::warning(&format!("cannot announce a change: {e}"));
    }
}
