//! quickshare-linux: a Quick Share receiver over Bluetooth Classic. rquickshare's library
//! speaks the protocol on a local TCP port; we make the laptop discoverable
//! the way Nearby Connections expects and pipe each RFCOMM connection to it.
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use futures::StreamExt;
use rqs_lib::channel::{ChannelAction, ChannelDirection, ChannelMessage};
use rqs_lib::{RQS, State, Visibility};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

const PORT: u16 = 47_123;
// Java's UUID.nameUUIDFromBytes("NearbySharing"), and the first 3 bytes of its SHA-256.
const SERVICE_UUID: &str = "a82efa21-ae5c-3dde-9bbc-f16da7b16c5a";
const SERVICE_HASH: [u8; 3] = [0xfc, 0x9f, 0x5e];
const TABLET: u8 = 2; // Android offers Wi-Fi details only to phones and tablets

fn data_dir() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap()).join(".local/share/quickshare-linux")
}

/// What Quick Share shows: device type, 16 opaque bytes, then the name.
fn endpoint_info(device_name: &str) -> Vec<u8> {
    let mut info = vec![TABLET << 1];
    info.extend(rand::random::<[u8; 16]>());
    info.push(device_name.len() as u8);
    info.extend(device_name.as_bytes());
    info
}

/// Base64 of: version|PCP, endpoint id, service hash, WebRTC flag, 6 reserved, endpoint info.
fn bluetooth_name(id: &[u8; 4], info: &[u8]) -> String {
    let mut name = vec![0x23]; // V1, P2P_POINT_TO_POINT
    name.extend(id);
    name.extend(SERVICE_HASH);
    name.extend([0; 7]);
    name.push(info.len() as u8);
    name.extend(info);
    URL_SAFE_NO_PAD.encode(name)
}

/// The BLE "regular" advertisement, service data under 0xFEF3: a medium header
/// wrapping the connections advertisement, which carries our Bluetooth MAC.
fn ble_advertisement(id: &[u8; 4], info: &[u8], mac: [u8; 6]) -> Vec<u8> {
    let mut data = vec![0x23];
    data.extend(SERVICE_HASH);
    data.extend(id);
    data.push(info.len() as u8);
    data.extend(info);
    data.extend(mac);
    data.extend([0, 0]); // no UWB address, not WebRTC-connectable
    let mut adv = vec![(2 << 5) | (2 << 2)]; // medium V2, socket V2, not fast
    adv.extend(SERVICE_HASH);
    adv.extend((data.len() as u32).to_be_bytes());
    adv.extend(data);
    adv.extend(rand::random::<[u8; 2]>()); // device token
    adv
}

/// A received text, or Wi-Fi details (kept apart so the menu needn't show the password).
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(untagged)]
enum Item {
    Wifi { ssid: String, password: String },
    Text(String),
}

/// The phone we accept (address and name): the first one to connect, kept in phone.json.
type Phone = Arc<Mutex<Option<(bluer::Address, String)>>>;

fn load_phone() -> Phone {
    let saved: Option<(String, String)> = std::fs::read(data_dir().join("phone.json")).ok().and_then(|b| serde_json::from_slice(&b).ok());
    Arc::new(Mutex::new(saved.and_then(|(addr, name)| Some((addr.parse().ok()?, name)))))
}

/// Whether to talk to this device: it's our phone, or we don't have one yet.
fn allowed(phone: &Phone, device: bluer::Address) -> bool {
    phone.lock().unwrap().as_ref().is_none_or(|(addr, _)| *addr == device)
}

fn load_texts() -> Vec<Item> {
    std::fs::read(data_dir().join("texts.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// The tray icon: received texts (newest first; click to copy), the folder, and Quit.
struct Tray {
    texts: Vec<Item>,
    phone: Phone,
    quit: tokio::sync::mpsc::UnboundedSender<()>,
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        "quickshare-linux".into()
    }
    fn title(&self) -> String {
        "quickshare-linux".into()
    }
    fn icon_name(&self) -> String {
        "smartphone-symbolic".into()
    }
    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::StandardItem;
        let item = |label: String, icon: &str, activate: Box<dyn Fn(&mut Self) + Send>| {
            StandardItem { label, icon_name: icon.into(), activate, ..Default::default() }.into()
        };
        let mut menu: Vec<_> = self
            .texts
            .iter()
            .map(|it| match it {
                Item::Text(text) => {
                    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
                    let label = if line.chars().count() > 50 { line.chars().take(49).collect::<String>() + "…" } else { line };
                    let text = text.clone();
                    item(label.replace('_', "__"), "edit-copy-symbolic", Box::new(move |_| copy(&text)))
                }
                Item::Wifi { ssid, password } => {
                    let (ssid2, password) = (ssid.clone(), password.clone());
                    let connect = move |_: &mut Self| {
                        let (ssid, password) = (ssid2.clone(), password.clone());
                        std::thread::spawn(move || {
                            let nmcli = |args: &[&str]| std::process::Command::new("nmcli").args(args).output();
                            // A saved profile: update its password and bring it up (`dev wifi connect` fails on those).
                            let saved = nmcli(&["con", "modify", "id", &ssid, "wifi-sec.psk", &password]).is_ok_and(|o| o.status.success());
                            let out = if saved {
                                nmcli(&["con", "up", "id", &ssid])
                            } else {
                                // a fresh scan first: nmcli only connects to networks in its current list
                                let _ = nmcli(&["dev", "wifi", "list", "--rescan", "yes"]);
                                let pw: &[&str] = if password.is_empty() { &[] } else { &["password", &password] };
                                nmcli(&[&["dev", "wifi", "connect", &ssid][..], pw].concat())
                            };
                            let msg = match out {
                                Ok(o) if o.status.success() => format!("Connected to {ssid}"),
                                Ok(o) => String::from_utf8_lossy(&o.stderr).trim().to_owned(),
                                Err(e) => e.to_string(),
                            };
                            notify("network-wireless-symbolic", &msg, "");
                        });
                    };
                    item(format!("Connect to {}", ssid.replace('_', "__")), "network-wireless-symbolic", Box::new(connect))
                }
            })
            .collect();
        if menu.is_empty() {
            menu.push(StandardItem { label: "No texts yet".into(), enabled: false, ..Default::default() }.into());
        }
        menu.push(ksni::MenuItem::Separator);
        let phone = self.phone.lock().unwrap().clone();
        match phone {
            Some((_, name)) => {
                let label = format!("Only receiving from {}", name.replace('_', "__"));
                let forget = move |t: &mut Self| {
                    *t.phone.lock().unwrap() = None;
                    let _ = std::fs::remove_file(data_dir().join("phone.json"));
                    notify("smartphone-symbolic", &format!("Forgot {name}"), "The next phone to send something will be remembered");
                };
                menu.push(item(label, "changes-prevent-symbolic", Box::new(forget)));
            }
            None => menu.push(StandardItem { label: "The first phone to send something will be remembered".into(), enabled: false, ..Default::default() }.into()),
        }
        let open = |_: &mut Self| drop(std::process::Command::new("xdg-open").arg(data_dir()).spawn());
        menu.push(item("Open received files".into(), "folder-symbolic", Box::new(open)));
        menu.push(item("Quit".into(), "application-exit-symbolic", Box::new(|t: &mut Self| { let _ = t.quit.send(()); })));
        menu
    }
}

fn copy(text: &str) {
    use wl_clipboard_rs::copy::{MimeType, Options, Source};
    if let Err(e) = Options::new().copy(Source::Bytes(text.as_bytes().into()), MimeType::Text) {
        return notify("dialog-error-symbolic", "Couldn't copy", &e.to_string());
    }
    notify("edit-copy-symbolic", "Copied to clipboard", "");
}

/// A desktop notification (icon can be a path, to show a picture).
fn notify(icon: &str, summary: &str, body: &str) {
    let _ = std::process::Command::new("notify-send").args(["-a", "quickshare-linux", "-t", "3000", "-i", icon, summary, body]).spawn();
}

/// Accept everything, and keep the last 10 texts (and Wi-Fi details) in texts.json.
async fn handle_transfers(rqs: &RQS, tray: &ksni::Handle<Tray>) {
    let mut rx = rqs.message_sender.subscribe();
    while let Ok(msg) = rx.recv().await {
        if msg.direction != ChannelDirection::LibToFront {
            continue;
        }
        match msg.state {
            Some(State::WaitingForUserConsent) => {
                let accept = ChannelMessage { id: msg.id, action: Some(ChannelAction::AcceptTransfer), ..Default::default() };
                let _ = rqs.message_sender.send(accept);
            }
            Some(State::Finished) => {
                let Some(meta) = msg.meta else { continue };
                if let Some(text) = meta.text_payload {
                    let item = match meta.text_description {
                        // rquickshare gives Wi-Fi details as "<ssid>: <password>"
                        Some(ssid) if format!("{:?}", meta.text_type) == "Some(Wifi)" => {
                            let password = text.strip_prefix(&format!("{ssid}: ")).unwrap_or_default().to_owned();
                            Item::Wifi { ssid, password }
                        }
                        _ => Item::Text(text),
                    };
                    println!("received: {}", serde_json::to_string(&item).unwrap());
                    match &item {
                        Item::Text(text) => notify("smartphone-symbolic", "Received text", text),
                        Item::Wifi { ssid, .. } => notify("network-wireless-symbolic", "Received Wi-Fi details", &format!("Connect to {ssid} from the tray")),
                    }
                    let mut texts = load_texts();
                    texts.insert(0, item);
                    texts.truncate(10);
                    let _ = std::fs::write(data_dir().join("texts.json"), serde_json::to_vec_pretty(&texts).unwrap());
                    tray.update(|t| t.texts = texts).await;
                }
                for f in meta.files.unwrap_or_default() {
                    println!("received file: {f}");
                    let path = data_dir().join(&f);
                    notify(&path.to_string_lossy(), "Received file", &f);
                }
            }
            _ => {}
        }
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // conda's libdbus looks for the system bus inside the pixi environment
    unsafe { std::env::set_var("DBUS_SYSTEM_BUS_ADDRESS", "unix:path=/run/dbus/system_bus_socket") };
    tracing_subscriber::fmt().with_env_filter(std::env::var("RUST_LOG").unwrap_or("warn".into())).init();
    std::fs::create_dir_all(data_dir())?;

    let mut rqs = RQS::new(Visibility::Visible, Some(PORT as u32), Some(data_dir()));
    rqs.run().await?;

    let session = bluer::Session::new().await?;
    let adapter = session.default_adapter().await?;
    let (alias, discoverable) = (adapter.alias().await?, adapter.is_discoverable().await?);
    let result = serve(&session, &adapter, &alias, &rqs).await;
    adapter.set_alias(alias).await?;
    adapter.set_discoverable(discoverable).await?;
    result
}

/// Be discoverable and accept connections until Quit or Ctrl+C.
async fn serve(session: &bluer::Session, adapter: &bluer::Adapter, alias: &str, rqs: &RQS) -> anyhow::Result<()> {
    let phone = load_phone();
    let mut bluez_starts = BluezStarts::new().await?;
    let info = endpoint_info(alias);
    let id: [u8; 4] = std::array::from_fn(|_| b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789"[rand::random_range(0..36)]);
    use ksni::TrayMethods;
    let (quit, mut quit_requested) = tokio::sync::mpsc::unbounded_channel();
    let tray = Tray { texts: load_texts(), phone: phone.clone(), quit }.spawn().await?;
    println!("visible as {alias}; files go to ~/.local/share/quickshare-linux, Ctrl+C or the tray's Quit to stop");

    // bluetoothd forgets our profile, agent and advertisement when it restarts (on a BlueZ
    // update, say), so register them again whenever it starts.
    let bluetooth = async {
        loop {
            tokio::select! {
                Err(e) = listen(session, adapter, &id, &info, &phone, &tray) => {
                    eprintln!("bluetooth: {e}; trying again in 5s");
                    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                }
                Some(()) = bluez_starts.next() => println!("bluetoothd restarted; registering with it again"),
            }
        }
    };
    tokio::select! {
        _ = bluetooth => {}
        _ = handle_transfers(rqs, &tray) => {}
        _ = tokio::signal::ctrl_c() => {}
        _ = quit_requested.recv() => {}
    }
    Ok(())
}

/// Tells when bluetoothd starts, from it taking the org.bluez name on the system bus. bluer's
/// AdapterAdded event would be simpler, but it doesn't come after `systemctl restart bluetooth`.
struct BluezStarts {
    // The watch lasts as long as the connection and the match rule do.
    _conn: std::sync::Arc<dbus::nonblock::SyncConnection>,
    _rule: dbus::nonblock::MsgMatch,
    owner_changes: futures::channel::mpsc::UnboundedReceiver<(dbus::Message, (String, String, String))>,
}

impl BluezStarts {
    async fn new() -> anyhow::Result<Self> {
        let (resource, conn) = dbus_tokio::connection::new_system_sync()?;
        tokio::spawn(async move { eprintln!("D-Bus connection lost: {}", resource.await) });
        let rule = dbus::message::MatchRule::new_signal("org.freedesktop.DBus", "NameOwnerChanged").with_sender("org.freedesktop.DBus");
        let (rule, owner_changes) = conn.add_match(rule).await?.stream();
        Ok(Self { _conn: conn, _rule: rule, owner_changes })
    }

    async fn next(&mut self) -> Option<()> {
        while let Some((_, (name, _old, new))) = self.owner_changes.next().await {
            if name == "org.bluez" && !new.is_empty() {
                return Some(());
            }
        }
        None
    }
}

/// Register with bluetoothd and pass each RFCOMM connection to rquickshare. Returns only on error.
async fn listen(session: &bluer::Session, adapter: &bluer::Adapter, id: &[u8; 4], info: &[u8], phone: &Phone, tray: &ksni::Handle<Tray>) -> anyhow::Result<()> {
    adapter.set_powered(true).await?;
    adapter.set_alias(bluetooth_name(id, info)).await?;
    adapter.set_discoverable_timeout(0).await?;
    adapter.set_discoverable(true).await?;
    let profile = bluer::rfcomm::Profile {
        uuid: SERVICE_UUID.parse()?,
        name: Some("NearbySharing".into()),
        role: Some(bluer::rfcomm::Role::Server),
        require_authentication: Some(false),
        require_authorization: Some(false),
        channel: Some(0), // BlueZ only opens an RFCOMM channel for unknown UUIDs if asked; 0 = pick one
        ..Default::default()
    };
    let mut requests = session.register_profile(profile).await?;
    // The phone asks for a temporary "just works" pairing first: say yes to it (only) while we're running.
    let only_phone = |phone: Phone| {
        move |device: bluer::Address| {
            let ok = allowed(&phone, device);
            Box::pin(async move { if ok { Ok(()) } else { Err(bluer::agent::ReqError::Rejected) } })
        }
    };
    let (p1, p2, p3) = (only_phone(phone.clone()), only_phone(phone.clone()), only_phone(phone.clone()));
    let _agent = session
        .register_agent(bluer::agent::Agent {
            request_default: true,
            request_confirmation: Some(Box::new(move |r| p1(r.device))),
            request_authorization: Some(Box::new(move |r| p2(r.device))),
            authorize_service: Some(Box::new(move |r| p3(r.device))),
            ..Default::default()
        })
        .await?;
    // BLE advertisement (extended, as it's ~60 bytes) with our MAC, so Android connects over RFCOMM.
    let fef3 = bluer::Uuid::from_u128(0x0000fef3_0000_1000_8000_00805f9b34fb);
    let adv = ble_advertisement(id, info, adapter.address().await?.0);
    let _ble = adapter
        .advertise(bluer::adv::Advertisement {
            service_data: [(fef3, adv)].into(),
            ..Default::default()
        })
        .await?;
    println!("registered with bluetoothd");

    while let Some(req) = requests.next().await {
        println!("bluetooth connection from {}", req.device());
        let device = req.device();
        if !allowed(phone, device) {
            req.reject(bluer::rfcomm::ReqError::Rejected);
            continue;
        }
        if phone.lock().unwrap().is_none() {
            let name = match adapter.device(device) {
                Ok(d) => d.alias().await.unwrap_or_else(|_| device.to_string()),
                Err(_) => device.to_string(),
            };
            let _ = std::fs::write(data_dir().join("phone.json"), serde_json::to_vec(&(device.to_string(), &name)).unwrap());
            notify("smartphone-symbolic", &format!("Only receiving from {name} from now on"), "Forget it from the tray to use another phone");
            *phone.lock().unwrap() = Some((device, name));
            tray.update(|_| {}).await;
        }
        let Ok(mut bt) = req.accept() else { continue };
        tokio::spawn(async move {
            let mut tcp = tokio::net::TcpStream::connect(("127.0.0.1", PORT)).await?;
            tokio::io::copy_bidirectional(&mut bt, &mut tcp).await
        });
    }
    anyhow::bail!("bluetoothd stopped sending connections")
}
