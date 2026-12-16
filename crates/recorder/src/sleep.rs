//! logind, when it is there: a delay inhibitor, so the recorder writes what
//! it holds before the machine sleeps or shuts down, and word of a resume.
//! logind waits for the inhibitor to be let go (at most `InhibitDelayMaxSec`,
//! 5 seconds here) before it goes on; the write comes first.
//!
//! logind is never required: without it, the recorder still records, and
//! the commit on SIGTERM covers a shutdown. Evidence: storage 2.4.

use futures_util::StreamExt;
use zbus::zvariant::OwnedFd;

pub const LOGIND: &str = "org.freedesktop.login1";
const PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";

/// What logind announces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Power {
    /// About to sleep: write now.
    Sleeping,
    Resumed,
    /// About to shut down: write now; SIGTERM follows.
    ShuttingDown,
    ShutdownCancelled,
}

async fn inhibit(conn: &zbus::Connection) -> zbus::Result<OwnedFd> {
    let reply = conn
        .call_method(
            Some(LOGIND),
            PATH,
            Some(MANAGER),
            "Inhibit",
            &(
                "sleep:shutdown",
                "Netglance",
                "Saving network usage",
                "delay",
            ),
        )
        .await?;
    reply.body().deserialize::<OwnedFd>()
}

/// Takes the inhibitor, saying once if it cannot.
async fn take(conn: &zbus::Connection, said: &mut bool) -> Option<OwnedFd> {
    match inhibit(conn).await {
        Ok(fd) => {
            *said = false;
            Some(fd)
        }
        Err(e) => {
            if !*said {
                crate::log::info(&format!(
                    "no sleep inhibitor from logind ({e}); usage is still saved every minute and on stop"
                ));
                *said = true;
            }
            None
        }
    }
}

/// Follows logind for as long as the connection lasts. `on` runs, and does
/// its write, before the inhibitor is let go.
pub async fn follow(conn: zbus::Connection, mut on: impl FnMut(Power)) {
    let signal = || zbus::MatchRule::builder().msg_type(zbus::message::Type::Signal);
    let rules = [
        signal()
            .sender(LOGIND)
            .and_then(|b| b.interface(MANAGER))
            .and_then(|b| b.member("PrepareForSleep"))
            .map(|b| b.build()),
        signal()
            .sender(LOGIND)
            .and_then(|b| b.interface(MANAGER))
            .and_then(|b| b.member("PrepareForShutdown"))
            .map(|b| b.build()),
        // logind starting (again).
        signal()
            .sender("org.freedesktop.DBus")
            .and_then(|b| b.member("NameOwnerChanged"))
            .and_then(|b| b.arg(0, LOGIND))
            .map(|b| b.build()),
    ];
    let mut streams = Vec::new();
    for rule in rules {
        let stream = match rule {
            Ok(rule) => zbus::MessageStream::for_match_rule(rule, &conn, Some(16)).await,
            Err(e) => Err(e),
        };
        match stream {
            Ok(stream) => streams.push(stream),
            Err(e) => return crate::log::warning(&format!("cannot follow logind: {e}")),
        }
    }
    let mut events = futures_util::stream::select_all(streams);
    let mut said = false;
    let mut held = take(&conn, &mut said).await;
    while let Some(message) = events.next().await {
        let Ok(message) = message else { continue };
        let member = message.header().member().map(|m| m.to_string());
        match member.as_deref() {
            Some(member @ ("PrepareForSleep" | "PrepareForShutdown")) => {
                let Ok(start) = message.body().deserialize::<bool>() else {
                    continue;
                };
                let sleep = member == "PrepareForSleep";
                match (sleep, start) {
                    (true, true) => on(Power::Sleeping),
                    (true, false) => on(Power::Resumed),
                    (false, true) => on(Power::ShuttingDown),
                    (false, false) => on(Power::ShutdownCancelled),
                }
                if start {
                    // Written: let logind go on.
                    held = None;
                } else if held.is_none() {
                    held = take(&conn, &mut said).await;
                }
            }
            Some("NameOwnerChanged") => {
                let Ok((_, _, new)) = message.body().deserialize::<(String, String, String)>()
                else {
                    continue;
                };
                held = if new.is_empty() {
                    None
                } else {
                    take(&conn, &mut said).await
                };
            }
            _ => {}
        }
    }
    drop(held);
}
