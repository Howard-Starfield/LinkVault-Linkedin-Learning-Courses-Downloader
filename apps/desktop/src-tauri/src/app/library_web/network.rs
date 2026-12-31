//! Only desktop IPC can start sharing or change permissions. All registry access
//! runs on blocking threads, serialized with durable publication of device changes.
use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    Engine,
};
use hyper::{header, HeaderMap, Response, StatusCode};
use qrcode::{render::svg, QrCode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use tauri::{AppHandle, Manager, Runtime};
use tokio::{net::TcpListener, task::JoinHandle};
use tokio_rustls::TlsAcceptor;

use super::{identity::Profile, Browser, NewspaperState, Reply, BAD, ERROR};

const PORT: u16 = 43621;
const COOKIE: &str = "__Host-lv-device=";
const INVITE_TTL: Duration = Duration::from_secs(300);
const OFF: &str = "Start home network access first.";
const LOCKED: &str = "Network access is unavailable. Restart LinkedVault.";

#[cfg(all(test, windows))]
mod tests;

fn now() -> i64 {
    jiff::Timestamp::now().as_second()
}
fn random<const N: usize>() -> Result<[u8; N], &'static str> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|_| "Could not generate secure random data.")?;
    Ok(bytes)
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct Permissions {
    pub newspapers: bool,
    pub progress: bool,
    pub layout: bool,
    pub courses: bool,
    pub videos: bool,
    pub clippings: bool,
    #[serde(default)]
    pub clipping_notes: bool,
    #[serde(default)]
    pub media_notes: bool,
    #[serde(default)]
    pub files: bool,
    #[serde(default)]
    pub books: bool,
    #[serde(default)]
    pub annotations: bool,
    #[serde(default)]
    pub paper_notes: bool,
    #[serde(default)]
    pub save_ocr: bool,
    #[serde(default)]
    pub search_content: bool,
    #[serde(default)]
    pub collections: bool,
    #[serde(default)]
    pub manage_collections: bool,
    #[serde(default)]
    pub create_clippings: bool,
    #[serde(default)]
    pub playback: bool,
    #[serde(default)]
    pub downloads: bool,
}

impl Permissions {
    // Even with every browser permission, local folders must be explicitly shared.
    pub(super) fn all() -> Self {
        Self {
            newspapers: true,
            progress: true,
            layout: true,
            courses: true,
            videos: true,
            files: true,
            books: true,
            annotations: true,
            paper_notes: true,
            save_ocr: true,
            clippings: true,
            clipping_notes: true,
            media_notes: true,
            search_content: true,
            collections: true,
            manage_collections: true,
            create_clippings: true,
            playback: true,
            downloads: true,
        }
    }
}

impl Default for Permissions {
    fn default() -> Self {
        Self {
            newspapers: true,
            progress: true,
            layout: false,
            courses: false,
            videos: false,
            clippings: false,
            clipping_notes: false,
            media_notes: false,
            files: false,
            books: false,
            annotations: false,
            paper_notes: false,
            save_ocr: false,
            search_content: false,
            collections: false,
            manage_collections: false,
            create_clippings: false,
            playback: false,
            downloads: false,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Device {
    id: String,
    name: String,
    expires: i64,
    permissions: Permissions,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Credential {
    #[serde(default)]
    remembered: Option<bool>,
    digest: [u8; 32],
    device: Device,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pair {
    name: String,
    code: String,
    remember: bool,
}

#[derive(Clone, Serialize)]
struct Invite {
    full: bool,
    code: String,
    qr: String,
    expires: i64,
    #[serde(skip)]
    secret: String,
    #[serde(skip)]
    deadline: Instant,
    attempts: u8,
}

impl Invite {
    fn new(origin: &str, full: bool) -> Result<Self, &'static str> {
        let secret = URL_SAFE_NO_PAD.encode(random::<32>()?);
        let code = format!("{:08}", u32::from_le_bytes(random()?) % 100_000_000);
        let svg = QrCode::new(format!("{origin}/#pair={secret}"))
            .map_err(|_| "Could not prepare the pairing image.")?
            .render::<svg::Color>()
            .min_dimensions(240, 240)
            .build();
        Ok(Self {
            full,
            code,
            qr: format!("data:image/svg+xml;base64,{}", STANDARD.encode(svg)),
            expires: now() + INVITE_TTL.as_secs() as i64,
            secret,
            deadline: Instant::now() + INVITE_TTL,
            attempts: 5,
        })
    }
    fn valid(&self) -> bool {
        self.attempts > 0 && self.deadline > Instant::now() && self.expires > now()
    }
}

#[derive(Serialize)]
struct Adapter {
    name: String,
    ip: Ipv4Addr,
    #[serde(skip)]
    mask: Ipv4Addr,
}

fn adapters() -> Result<Vec<Adapter>, &'static str> {
    let all = if_addrs::get_if_addrs().map_err(|_| "Could not list network adapters.")?;
    Ok(all
        .into_iter()
        .filter(|i| i.is_oper_up() && !i.is_p2p())
        .filter_map(|i| {
            let if_addrs::IfAddr::V4(net) = i.addr else {
                return None;
            };
            (net.ip.is_private() && !net.netmask.is_unspecified()).then_some(Adapter {
                name: i.name,
                ip: net.ip,
                mask: net.netmask,
            })
        })
        .collect())
}

pub(super) struct Transport {
    pub tls: TlsAcceptor,
    pub epoch: u64,
    ip: Ipv4Addr,
    mask: Ipv4Addr,
}

impl Transport {
    pub fn accepts(&self, peer: SocketAddr) -> bool {
        let SocketAddr::V4(peer) = peer else {
            return false;
        };
        let ip = *peer.ip();
        (ip.is_private() || (self.ip.is_loopback() && ip.is_loopback()))
            && (ip & self.mask) == (self.ip & self.mask)
    }
}

struct Running {
    task: JoinHandle<()>,
    origin: String,
    invite: Option<Invite>,
    setup: Option<SetupDownload>,
    epoch: u64,
}

struct SetupDownload {
    bytes: bytes::Bytes,
    expires: i64,
    deadline: Instant,
}

impl SetupDownload {
    fn new(bytes: Vec<u8>) -> Self {
        Self {
            bytes: bytes.into(),
            expires: now() + INVITE_TTL.as_secs() as i64,
            deadline: Instant::now() + INVITE_TTL,
        }
    }

    fn valid(&self) -> bool {
        self.deadline > Instant::now() && self.expires > now()
    }
}

// A direct address-bar navigation has no referring site or credentials.
// Drop the connection on every other request, including after cancellation.
pub(super) fn setup_download<R: Runtime>(
    app: &AppHandle<R>,
    epoch: u64,
    host: &str,
    request: hyper::Request<hyper::body::Incoming>,
) -> Result<Response<http_body_util::Full<bytes::Bytes>>, std::io::Error> {
    use std::io::ErrorKind::PermissionDenied;
    let headers = request.headers();
    if request.method() != hyper::Method::GET
        || request.uri() != "/"
        || headers.get_all(header::HOST).iter().count() != 1
        || headers.get(header::HOST).is_none_or(|h| h != host)
        || headers
            .get("sec-fetch-site")
            .is_some_and(|site| site != "none")
        || [
            header::ORIGIN,
            header::REFERER,
            header::AUTHORIZATION,
            header::COOKIE,
            header::TRANSFER_ENCODING,
            header::CONTENT_LENGTH,
            header::UPGRADE,
        ]
        .iter()
        .any(|name| headers.contains_key(name))
    {
        return Err(PermissionDenied.into());
    }
    let browser = app.state::<Browser>();
    let network = browser.network.try_lock().map_err(|_| PermissionDenied)?;
    let file = network
        .running
        .as_ref()
        .filter(|live| live.epoch == epoch)
        .and_then(|live| live.setup.as_ref())
        .filter(|file| file.valid())
        .ok_or(PermissionDenied)?;
    Response::builder()
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(
            header::CONTENT_DISPOSITION,
            "attachment; filename=\"LinkedVault-Setup.cmd\"",
        )
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; sandbox",
        )
        .body(http_body_util::Full::new(file.bytes.clone()))
        .map_err(|_| PermissionDenied.into())
}

#[derive(Default)]
pub(super) struct Network {
    profile: Option<Profile>,
    running: Option<Running>,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "camelCase", deny_unknown_fields)]
pub(crate) enum Change {
    Status,
    Start {
        ip: Ipv4Addr,
    },
    Stop,
    Invite {
        // Older desktop forms promised newspaper access only.
        #[serde(default)]
        full: bool,
    },
    Cancel,
    Update {
        id: String,
        permissions: Permissions,
    },
    Revoke {
        id: String,
    },
    Export,
    WindowsSetup,
    ShareSetup,
    StopSetup,
    Reset {
        ip: Ipv4Addr,
    },
}

#[derive(Serialize)]
pub(crate) struct Status {
    adapters: Vec<Adapter>,
    origin: Option<String>,
    address: Option<Ipv4Addr>,
    fingerprint: Option<String>,
    #[serde(rename = "setupSha256", skip_serializing_if = "Option::is_none")]
    setup_sha256: Option<String>,
    #[serde(rename = "setupUntil", skip_serializing_if = "Option::is_none")]
    setup_until: Option<i64>,
    expires: Option<i64>,
    invite: Option<Invite>,
    devices: Vec<Device>,
}

fn profile_path<R: Runtime>(app: &AppHandle<R>) -> PathBuf {
    app.state::<NewspaperState>()
        .db_path()
        .with_file_name("library-network.dpapi")
}

impl Network {
    fn stop(&mut self) {
        if let Some(live) = self.running.take() {
            live.task.abort();
        }
    }

    fn listen<R: Runtime>(
        &mut self,
        app: AppHandle<R>,
        adapter: &Adapter,
        port: u16,
        path: &Path,
    ) -> Result<(), &'static str> {
        if self.running.is_some() {
            return Err("Stop the current network session first.");
        }
        let ip = adapter.ip;
        let listener = std::net::TcpListener::bind((ip, port))
            .map_err(|_| "That address or port is unavailable.")?;
        let profile = match self.profile.as_ref() {
            Some(p) if p.ip != ip || p.expires <= now() => {
                return Err(
                    "Reset access before changing address or replacing an expired certificate.",
                )
            }
            Some(p) => p,
            None => {
                let profile = Profile::new(ip).map_err(|_| "Could not create a certificate.")?;
                profile.save(path)?;
                self.profile.insert(profile)
            }
        };
        let tls = profile
            .acceptor()
            .map_err(|_| "Could not load the HTTPS certificate.")?;
        listener.set_nonblocking(true).map_err(|_| LOCKED)?;
        let host = listener.local_addr().map_err(|_| LOCKED)?.to_string();
        let listener = TcpListener::from_std(listener).map_err(|_| LOCKED)?;
        let epoch = u64::from_le_bytes(random()?);
        let transport = Transport {
            tls,
            epoch,
            ip,
            mask: adapter.mask,
        };
        let origin = format!("https://{host}");
        let task = super::serve(app, listener, host, super::Access::Network(transport));
        self.running = Some(Running {
            task,
            origin,
            invite: None,
            setup: None,
            epoch,
        });
        Ok(())
    }

    fn pair(&mut self, path: &Path, input: Pair) -> Reply {
        let name = input.name.trim();
        if name.is_empty() || name.chars().count() > 48 || name.chars().any(char::is_control) {
            return Err(BAD);
        }
        let live = self.running.as_mut().ok_or(StatusCode::FORBIDDEN)?;
        // QR and code share a single attempt budget and are consumed together.
        let Some(mut invite) = live.invite.take().filter(Invite::valid) else {
            return Err(StatusCode::GONE);
        };
        if !bool::from(
            invite.secret.as_bytes().ct_eq(input.code.as_bytes())
                | invite.code.as_bytes().ct_eq(input.code.as_bytes()),
        ) {
            invite.attempts -= 1;
            if !invite.valid() {
                return Err(StatusCode::GONE);
            }
            live.invite = Some(invite);
            // A rejected Origin or Host never reaches this check or uses an attempt.
            return Err(StatusCode::UNPROCESSABLE_ENTITY);
        }
        let profile = self.profile.as_mut().ok_or(ERROR)?;
        let mut devices = profile.devices.clone();
        devices.retain(|d| d.device.expires > now());
        if devices.len() >= 32 {
            return Err(StatusCode::CONFLICT);
        }
        let key = URL_SAFE_NO_PAD.encode(random::<32>().map_err(|_| ERROR)?);
        let age = if input.remember {
            180 * 86400
        } else {
            8 * 3600
        };
        let device = Device {
            id: URL_SAFE_NO_PAD.encode(random::<16>().map_err(|_| ERROR)?),
            name: name.to_string(),
            permissions: if invite.full {
                Permissions::all()
            } else {
                Permissions::default()
            },
            expires: (now() + age).min(profile.expires),
        };
        devices.push(Credential {
            remembered: Some(input.remember),
            digest: Sha256::digest(key.as_bytes()).into(),
            device,
        });
        profile.commit(path, devices).map_err(|_| ERROR)?;
        let mut cookie = format!("{COOKIE}{key}; Path=/; Secure; HttpOnly; SameSite=Strict");
        if input.remember {
            cookie.push_str(&format!("; Max-Age={age}"));
        }
        Response::builder()
            .status(StatusCode::NO_CONTENT)
            .header(header::CACHE_CONTROL, "no-store")
            .header(header::SET_COOKIE, cookie)
            .body(Default::default())
            .map_err(|_| ERROR)
    }

    fn permissions(&self, headers: &HeaderMap) -> Option<Grant> {
        let token = headers
            .get(header::COOKIE)?
            .to_str()
            .ok()?
            .split(';')
            .find_map(|s| s.trim().strip_prefix(COOKIE))?;
        let digest: [u8; 32] = Sha256::digest(token.as_bytes()).into();
        self.profile
            .as_ref()?
            .devices
            .iter()
            .find(|c| c.device.expires > now() && bool::from(c.digest.ct_eq(&digest)))
            .map(|c| {
                let d = &c.device;
                // Legacy guest credentials never lasted more than eight hours.
                let remembered = c.remembered.unwrap_or(d.expires > now() + 8 * 3600);
                Grant::Access(
                    d.permissions,
                    (remembered
                        && (d.permissions.newspapers
                            || (d.permissions.files && d.permissions.books)))
                        .then(|| OfflineGrant {
                            id: d.id.clone(),
                            name: d.name.clone(),
                            expires: d.expires,
                        }),
                )
            })
    }
}

#[derive(Serialize)]
pub(super) struct OfflineGrant {
    id: String,
    pub name: String,
    expires: i64,
}

pub(super) enum Grant {
    Paired(Response<http_body_util::Full<bytes::Bytes>>),
    Access(Permissions, Option<OfflineGrant>),
}

pub(super) async fn authorize<R: Runtime>(
    app: AppHandle<R>,
    epoch: u64,
    headers: HeaderMap,
    pair: Option<bytes::Bytes>,
) -> Result<Grant, StatusCode> {
    tokio::task::spawn_blocking(move || {
        let browser = app.state::<Browser>();
        let mut net = browser.network.lock().map_err(|_| ERROR)?;
        if net.running.as_ref().is_none_or(|r| r.epoch != epoch) {
            return Err(StatusCode::FORBIDDEN);
        }
        if let Some(body) = pair {
            let input = serde_json::from_slice(&body).map_err(|_| BAD)?;
            return net.pair(&profile_path(&app), input).map(Grant::Paired);
        }
        net.permissions(&headers).ok_or(StatusCode::UNAUTHORIZED)
    })
    .await
    .map_err(|_| ERROR)?
}

#[tauri::command]
pub(crate) async fn library_network(app: AppHandle, change: Change) -> Result<Status, String> {
    tokio::task::spawn_blocking(move || manage(&app, change))
        .await
        .map_err(|_| LOCKED.to_string())?
        .map_err(str::to_owned)
}

fn manage<R: Runtime>(app: &AppHandle<R>, change: Change) -> Result<Status, &'static str> {
    let path = profile_path(app);
    let browser = app.state::<Browser>();
    let mut net = browser.network.lock().map_err(|_| LOCKED)?;
    if net.running.as_ref().is_some_and(|r| r.task.is_finished()) {
        net.stop();
    }
    if net.profile.is_none() {
        net.profile = Profile::load(&path)?;
    }
    let adapters = adapters().unwrap_or_default();
    let find = |ip| {
        adapters
            .iter()
            .find(|a| a.ip == ip)
            .ok_or("Choose an available private IPv4 adapter.")
    };
    let mut export = None;
    match change {
        Change::Status => {}
        Change::Stop => net.stop(),
        Change::Start { ip } => net.listen(app.clone(), find(ip)?, PORT, &path)?,
        Change::Reset { ip } => {
            if net.running.is_some() {
                return Err("Stop sharing before resetting access.");
            }
            find(ip)?;
            let profile = Profile::new(ip).map_err(|_| "Could not create a certificate.")?;
            profile.save(&path)?;
            net.profile = Some(profile);
        }
        Change::Export => {
            let profile = net.profile.as_ref().ok_or(OFF)?;
            export = Some((
                "LinkedVault-Home.cer",
                "Certificate",
                "cer",
                profile.root.clone(),
            ));
        }
        Change::WindowsSetup | Change::ShareSetup => {
            let profile = net.profile.as_ref().ok_or(OFF)?;
            if profile.expires <= now() {
                return Err(OFF);
            }
            let bytes = windows_setup(profile.ip, &profile.root)?;
            let live = net.running.as_mut().ok_or(OFF)?;
            if matches!(change, Change::ShareSetup) {
                if live.invite.as_ref().is_some_and(Invite::valid) {
                    return Err("Cancel pairing before sharing setup.");
                }
                live.setup = Some(SetupDownload::new(bytes));
            } else {
                export = Some(("LinkedVault-Setup.cmd", "Windows setup", "cmd", bytes));
            }
        }
        Change::StopSetup => net.running.as_mut().ok_or(OFF)?.setup = None,
        Change::Invite { full } => {
            let live = net.running.as_mut().ok_or(OFF)?;
            live.invite = Some(Invite::new(&live.origin, full)?);
            live.setup = None;
        }
        Change::Cancel => net.running.as_mut().ok_or(OFF)?.invite = None,
        Change::Update { ref id, .. } | Change::Revoke { ref id } => {
            let profile = net.profile.as_mut().ok_or(OFF)?;
            let mut next = profile.devices.clone();
            let index = next
                .iter()
                .position(|c| c.device.id == *id)
                .ok_or("Device no longer paired.")?;
            if let Change::Update { permissions, .. } = change {
                if !(permissions.newspapers
                    || permissions.courses
                    || permissions.videos
                    || permissions.files
                    || permissions.clippings
                    || permissions.downloads)
                {
                    return Err("Choose content or download management, or revoke access.");
                }
                next[index].device.permissions = permissions;
            } else {
                next.remove(index);
            }
            profile.commit(&path, next)?;
        }
    }
    let profile = net.profile.as_ref();
    let setup = net
        .running
        .as_ref()
        .and_then(|r| r.setup.as_ref())
        .filter(|s| s.valid());
    let mut status = Status {
        adapters,
        address: profile.map(|p| p.ip),
        origin: net.running.as_ref().map(|r| r.origin.clone()),
        fingerprint: profile.map(Profile::fingerprint),
        setup_sha256: setup.map(|s| format!("{:X}", Sha256::digest(&s.bytes))),
        setup_until: setup.map(|s| s.expires),
        expires: profile.map(|p| p.expires),
        invite: net
            .running
            .as_ref()
            .and_then(|r| r.invite.as_ref())
            .filter(|i| i.valid())
            .cloned(),
        devices: profile
            .into_iter()
            .flat_map(|p| p.devices.iter())
            .filter(|d| d.device.expires > now())
            .map(|c| c.device.clone())
            .collect(),
    };
    drop(net);
    if let Some((name, label, extension, bytes)) = export {
        use tauri_plugin_dialog::DialogExt;
        let file = app
            .dialog()
            .file()
            .set_file_name(name)
            .add_filter(label, &[extension])
            .blocking_save_file();
        if let Some(file) = file {
            let dest = file.into_path().map_err(|_| "Choose a local file.")?;
            save_export(&dest, extension, &bytes)?;
            if extension == "cmd" {
                status.setup_sha256 = Some(format!("{:X}", Sha256::digest(&bytes)));
            }
        }
    }
    Ok(status)
}

// Only public data enters the script. All substitutions use shell-safe alphabets.
fn windows_setup(ip: Ipv4Addr, root: &[u8]) -> Result<Vec<u8>, &'static str> {
    if !ip.is_private() || root.is_empty() || root.len() > 2048 {
        return Err("Select a valid home network certificate.");
    }
    let script = include_str!("network/windows-setup.cmd")
        .replace("@IP@", &ip.to_string())
        .replace("@PORT@", &PORT.to_string())
        .replace("@ROOT@", &STANDARD.encode(root))
        .replace("@SHA256@", &format!("{:X}", Sha256::digest(root)))
        .replace("\r\n", "\n")
        .replace('\n', "\r\n");
    Ok(script.into_bytes())
}

fn save_export(dest: &Path, extension: &str, bytes: &[u8]) -> Result<(), &'static str> {
    use std::io::Write;
    if dest
        .extension()
        .is_none_or(|ext| !ext.eq_ignore_ascii_case(extension))
        || dest
            .file_name()
            .is_none_or(|name| name.to_string_lossy().contains(':'))
    {
        return Err("Keep the suggested file extension.");
    }
    // Publish only a complete file and never replace an existing script.
    let error = "Choose a new filename in a writable folder.";
    let parent = dest.parent().ok_or(error)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|_| error)?;
    temp.write_all(bytes).map_err(|_| error)?;
    temp.persist_noclobber(dest).map_err(|_| error)?;
    Ok(())
}
