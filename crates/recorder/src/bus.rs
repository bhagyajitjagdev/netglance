//! The recorder on the session bus. `Panel1` is what the top bar uses; the
//! names and signatures are the contract in `netglance_core::contract`.
//!
//! zbus answers calls on its own thread, so the recorder's state sits
//! behind a mutex that the main loop's timer also takes. No lock is held
//! across an `await`.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use futures_util::StreamExt;
use netglance_core::contract::{self, API_VERSION};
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
}

pub type Shared = Arc<Mutex<State>>;

pub fn shared(service: Service) -> Shared {
    Arc::new(Mutex::new(State {
        service,
        attached: BTreeSet::new(),
    }))
}

/// The state, even if a panic elsewhere left the lock poisoned.
pub fn lock(shared: &Shared) -> MutexGuard<'_, State> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The picker's label for "All", as the card's menu writes it.
pub const ALL_LABEL: &str = "All Networks";

/// Devices first, in the order people look for them, then tunnels.
fn rank(kind: Kind, role: Role) -> (u8, u8) {
    let kind = match kind {
        Kind::Wifi => 0,
        Kind::Ethernet => 1,
        Kind::MobileBroadband => 2,
        Kind::Bluetooth => 3,
        _ => 4,
    };
    (u8::from(role != Role::Counted), kind)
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
    // Until NetworkManager names the connection (task 2.8), the detail is
    // the kernel's name, which tells two adapters of one kind apart.
    list.extend(known.into_iter().map(|i| {
        (
            format!("iface:{}", i.name),
            i.label().to_owned(),
            i.name.clone(),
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
        API_VERSION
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
        }
    }

    fn detach(&self, #[zbus(header)] header: Header<'_>) {
        if let Some(sender) = header.sender() {
            lock(&self.shared).attached.remove(sender.as_str());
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
        self.source_changed(&emitter).await?;
        self.source_label_changed(&emitter).await?;
        Ok(())
    }

    fn get_week(&self) -> fdo::Result<Vec<(String, u64, u64)>> {
        lock(&self.shared)
            .service
            .week()
            .map_err(|e| fdo::Error::Failed(e.to_string()))
    }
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
        if args.new_owner().is_none() {
            lock(&shared).attached.remove(args.name().as_str());
        }
    }
}
