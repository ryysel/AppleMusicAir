//! Optional client of Station-airplay's private Shairport Sync bus (Mini 2).
//! Never use the system bus: BlueZ and the receiver have different owners.
use crate::player::Shared;
use anyhow::{bail, ensure, Context, Result};
use std::{sync::atomic::Ordering, time::Duration};
use tokio::time::{sleep, timeout};
use zbus::{connection::Builder, zvariant::OwnedValue, Connection};

const ADDRESS: &str = "unix:path=/run/station-airplay/private-bus";
const SERVICE: &str = "org.gnome.ShairportSync";
const PATH: &str = "/org/gnome/ShairportSync";
const REMOTE: &str = "org.gnome.ShairportSync.RemoteControl";
const POLL: Duration = Duration::from_millis(250);
const IO_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Session {
    active: bool,
    playing: bool,
    sender: Option<(String, String, String)>, // bus GUID, receiver owner, principal client
}
impl Session {
    pub fn same_sender(&self, other: &Self) -> bool {
        self.sender.is_some() && self.sender == other.sender
    }
    pub fn owns_transport(&self) -> bool {
        self.active || self.sender.is_some()
    }
}

struct Receiver {
    connection: Connection,
    // Bind calls to this instance. Never finish an earlier takeover on a
    // receiver that acquired the well-known name after a service restart.
    owner: String,
}
impl Receiver {
    async fn connect(address: &str) -> Result<Self> {
        let connection = Builder::address(address)?.build().await?;
        let owner = zbus::fdo::DBusProxy::new(&connection)
            .await?
            .get_name_owner(SERVICE.try_into()?)
            .await?
            .to_string();
        Ok(Self { connection, owner })
    }
    async fn property(&self, interface: &str, name: &str) -> Result<OwnedValue> {
        Ok(self
            .connection
            .call_method(
                Some(self.owner.as_str()),
                PATH,
                Some("org.freedesktop.DBus.Properties"),
                "Get",
                &(interface, name),
            )
            .await?
            .body()
            .deserialize()?)
    }
    async fn session(&self) -> Result<Session> {
        let active = bool::try_from(self.property(SERVICE, "Active").await?)?;
        let state = String::try_from(self.property(REMOTE, "PlayerState").await?)?;
        let (version, connected, client): (u32, bool, String) = self
            .connection
            .call_method(
                Some(self.owner.as_str()),
                PATH,
                Some(SERVICE),
                "GetControlStatus",
                &(),
            )
            .await?
            .body()
            .deserialize()?;
        ensure!(version == 1, "Unsupported Station-airplay control version");
        ensure!(!connected || !client.is_empty(), "Missing AirPlay sender");
        Ok(Session {
            active,
            playing: active && !matches!(state.as_str(), "Paused" | "Stopped"),
            sender: connected.then(|| {
                (
                    self.connection.server_guid().to_string(),
                    self.owner.clone(),
                    client,
                )
            }),
        })
    }
    async fn call(&self, interface: &str, method: &str) -> Result<()> {
        self.connection
            .call_method(
                Some(self.owner.as_str()),
                PATH,
                Some(interface),
                method,
                &(),
            )
            .await?;
        Ok(())
    }
    async fn release(&self, expected: &Session) -> Result<()> {
        let mut current = self.session().await?;
        if !current.owns_transport() {
            return Ok(());
        }
        ensure!(
            expected.sender.is_some() && current.sender == expected.sender,
            "AirPlay sender changed or cannot be identified; disconnect it on the phone"
        );
        if current.playing {
            self.call(REMOTE, "Pause").await?;
            current = self.session().await?;
            if !current.owns_transport() {
                return Ok(());
            }
            ensure!(
                current.sender == expected.sender,
                "AirPlay sender changed during pause"
            );
        }
        // A paused but attached iPhone still owns voice/buttons in Station-airplay.
        // Drop just that session on explicit takeover, never the receiver service.
        self.call(SERVICE, "DropSession").await?;
        loop {
            current = self.session().await?;
            if !current.owns_transport() {
                return Ok(());
            }
            if current.sender.is_some() && current.sender != expected.sender {
                bail!("AirPlay sender changed");
            }
            sleep(POLL).await;
        }
    }
}

pub fn transport_method(action: &str) -> Option<&'static str> {
    match action {
        "pause" | "stop" => Some("Pause"),
        "resume" => Some("Play"),
        "next" => Some("Next"),
        "previous" => Some("Previous"),
        _ => None,
    }
}

pub async fn command(expected: &Session, method: &'static str) -> Result<()> {
    timeout(IO_TIMEOUT, async {
        let receiver = Receiver::connect(ADDRESS).await?;
        ensure!(
            receiver.session().await?.same_sender(expected),
            "AirPlay sender changed"
        );
        receiver.call(REMOTE, method).await
    })
    .await?
}

pub async fn release(shared: &Shared, expected: &Session) -> Result<()> {
    timeout(Duration::from_secs(5), async {
        Receiver::connect(ADDRESS).await?.release(expected).await?;
        // Only the monitor publishes state. Don't overwrite a newer connection
        // with a stale idle snapshot from this independent D-Bus connection.
        while shared
            .view
            .read()
            .await
            .station_owns_transport(&shared.config)
        {
            sleep(POLL).await;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .context("Station-airplay did not release the session")?
}

async fn publish(shared: &Shared, session: Option<Session>) {
    let mut view = shared.view.write().await;
    if view.station_session == session {
        return;
    }
    view.airplay = session.as_ref().is_some_and(|s| s.playing);
    view.airplay_attached = session.as_ref().is_some_and(Session::owns_transport);
    view.station_session = session;
    if view.station_owns_transport(&shared.config) {
        shared.station_hold.store(true, Ordering::Relaxed);
    }
    println!(
        "station_airplay ready={} attached={} playing={}",
        view.station_session.is_some(),
        view.airplay_attached,
        view.airplay
    );
}
pub fn start(shared: Shared) {
    println!("station_airplay waiting_for_receiver");
    tokio::spawn(async move {
        loop {
            if let Ok(Ok(receiver)) = timeout(IO_TIMEOUT, Receiver::connect(ADDRESS)).await {
                while let Ok(Ok(session)) = timeout(IO_TIMEOUT, receiver.session()).await {
                    publish(&shared, Some(session)).await;
                    sleep(POLL).await;
                }
            }
            // Unknown isn't idle. Hold the queue until a fresh snapshot arrives.
            publish(&shared, None).await;
            sleep(Duration::from_secs(1)).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        process::Stdio,
        sync::{Arc, Mutex},
    };
    use tokio::io::{AsyncBufReadExt, BufReader};

    #[derive(Default)]
    struct Phone {
        active: bool,
        connected: bool,
        client: String,
        playing: bool,
        commands: Vec<&'static str>,
    }
    struct Service(Arc<Mutex<Phone>>);
    #[zbus::interface(name = "org.gnome.ShairportSync")]
    impl Service {
        #[zbus(property)]
        fn active(&self) -> bool {
            self.0.lock().unwrap().active
        }
        fn get_control_status(&self) -> (u32, bool, String) {
            let p = self.0.lock().unwrap();
            (1, p.connected, p.client.clone())
        }
        fn drop_session(&self) {
            let mut p = self.0.lock().unwrap();
            p.active = false;
            p.connected = false;
            p.commands.push("drop");
        }
    }
    struct Remote(Arc<Mutex<Phone>>);
    #[zbus::interface(name = "org.gnome.ShairportSync.RemoteControl")]
    impl Remote {
        #[zbus(property)]
        fn player_state(&self) -> String {
            if self.0.lock().unwrap().playing {
                "Playing"
            } else {
                "Paused"
            }
            .into()
        }
        fn pause(&self) {
            let mut p = self.0.lock().unwrap();
            p.playing = false;
            p.commands.push("pause");
        }
    }
    #[tokio::test]
    async fn private_bus_handoff_and_sender_change() -> Result<()> {
        let mut bus = tokio::process::Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address=1"])
            .kill_on_drop(true)
            .stdout(Stdio::piped())
            .spawn()?;
        let address = BufReader::new(bus.stdout.take().unwrap())
            .lines()
            .next_line()
            .await?
            .unwrap();
        let phone = Arc::new(Mutex::new(Phone::default()));
        let server = Builder::address(address.as_str())?
            .serve_at(PATH, Service(phone.clone()))?
            .serve_at(PATH, Remote(phone.clone()))?
            .name(SERVICE)?
            .build()
            .await?;
        let receiver = Receiver::connect(&address).await?;
        assert!(!receiver.session().await?.owns_transport());
        {
            let mut p = phone.lock().unwrap();
            p.connected = true;
            p.client = "first".into();
        }
        let attached = receiver.session().await?;
        assert!(attached.owns_transport() && !attached.playing);
        {
            let mut p = phone.lock().unwrap();
            p.active = true;
            p.playing = true;
            p.client = "second".into();
        }
        assert!(receiver.release(&attached).await.is_err());
        assert!(phone.lock().unwrap().commands.is_empty());
        let playing = receiver.session().await?;
        assert!(playing.playing);
        timeout(Duration::from_secs(2), receiver.release(&playing)).await??;
        assert_eq!(phone.lock().unwrap().commands, ["pause", "drop"]);
        // The last client string is still present, but there is no event channel.
        assert!(!receiver.session().await?.owns_transport());
        server.close().await?;
        assert!(receiver.session().await.is_err());
        bus.kill().await?;
        Ok(())
    }
    #[test]
    fn legacy_configs_keep_their_receiver() {
        for (extra, external) in [
            ("{}", false),
            (r#"{"airplay_enabled":false}"#, false),
            (r#"{"airplay_backend":"station_airplay"}"#, true),
            (
                r#"{"airplay_enabled":false,"airplay_backend":"station_airplay"}"#,
                false,
            ),
        ] {
            let mut json = serde_json::json!({"agent_token":"test","apple_app_token":"test","apple_user_token":"test"});
            let options: serde_json::Map<String, serde_json::Value> =
                serde_json::from_str(extra).unwrap();
            json.as_object_mut().unwrap().extend(options);
            let cfg: crate::config::Config = serde_json::from_value(json).unwrap();
            assert_eq!(cfg.station_airplay(), external);
        }
    }
}
