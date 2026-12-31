import { useCallback, useEffect, useState, type FormEvent } from "react";
import { ChevronRight, Library, LockKeyhole, Monitor, QrCode, ScanLine, Smartphone, Wifi } from "lucide-react";
import { InvitationScanner, type ScanResult } from "./InvitationScanner";
import { Button, Dialog, IconButton, Input } from "../primitives";
import { invitation, invitationCode, libraryRequest, windowsSetup } from "./browser-session";
import { libraryBrowser, libraryNetwork, permissionLabels, type Device, type NetworkChange, type NetworkStatus, type Permissions } from "./home-api";
import "./browser-access.css";

export function PairDevice() {
  const [qr, setQr] = useState(invitation);
  const [scanning, setScanning] = useState(false);
  const [name, setName] = useState(windowsSetup ? "Windows PC" : "");
  const [code, setCode] = useState("");
  const [remember, setRemember] = useState(true);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const finish = useCallback((result: ScanResult) => {
    setScanning(false);
    if (result && "token" in result) {
      setQr(result.token);
      setCode("");
    }
    setError(result && "error" in result ? result.error : "");
  }, []);

  // A phone's camera can reopen a new invitation in the same browser tab.
  useEffect(() => {
    const receive = () => {
      const token = invitationCode(location.href);
      if (!token) return;
      history.replaceState(null, "", location.pathname);
      finish({ token });
    };
    receive();
    window.addEventListener("hashchange", receive);
    return () => window.removeEventListener("hashchange", receive);
  }, [finish]);

  async function pair(event: FormEvent) {
    event.preventDefault();
    if (busy || scanning || !name.trim() || (!qr && code.length !== 8)) return;
    setBusy(true);
    setError("");
    try {
      const result = await libraryRequest("/api/library/pair", {
        method: "POST", headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ name: name.trim(), code: qr ?? code, remember }),
        signal: AbortSignal.timeout(20000)
      });
      if (result.status === 204) {
        location.reload();
        return;
      }
      if (result.status >= 500) throw new Error("Pairing unavailable");
      setQr(undefined);
      setCode("");
      setError(result.status === 409 ? "Device limit reached. Revoke an old device on the PC, then request a new code." :
        result.status === 403 ? "The PC rejected the browser request before checking the code. Open the exact HTTPS address from Browser access in Chrome or Safari." :
        result.status === 422 ? (qr ? "This QR code is out of date. Scan the QR currently on the PC." : "The eight digits didn’t match. Check the code on the PC and try again.") :
        result.status === 400 ? "Check the device name and enter the code again." :
        "Request a new pairing code on the PC. Each invitation expires after five minutes or one use.");
    } catch {
      // A lost response can still have set the cookie. Never replay a one-use code automatically.
      const session = await libraryRequest("/api/library/home", { signal: AbortSignal.timeout(5000) }).catch(() => null);
      if (session?.ok) {
        location.reload();
        return;
      }
      setError("Pairing wasn’t confirmed. Check Wi-Fi and sharing on the PC. If the code disappeared, request a new one.");
    }
    setBusy(false);
  }

  return <div className="pair-screen">
    <div className="library-brand"><Library/> LinkedVault</div>
    <form className="pair-form" onSubmit={pair}>
      <h1>{scanning ? "Scan the invitation" : "Pair this device"}</h1>
      {scanning ? <InvitationScanner finish={finish}/> : <>
        {qr ? <>
          <p className="pair-verified" role="status"><ScanLine/>Invitation scanned</p>
          <Button type="button" disabled={busy} onClick={() => { setQr(undefined); setError(""); }}>Use pairing code</Button>
        </> : <>
          <p>On the host PC, open Home → Browser access → Pair device. Use a fresh invitation for each device.</p>
          {typeof navigator.mediaDevices?.getUserMedia === "function" && <Button type="button" disabled={busy} onClick={() => { setError(""); setScanning(true); }}>
            <QrCode/>Scan QR code
          </Button>}
          <label>Pairing code
            <Input className="pair-code" inputMode="numeric" autoComplete="one-time-code" placeholder="0000 0000" autoFocus={windowsSetup}
              value={code} onChange={event => setCode(event.target.value.replace(/\D/g, "").slice(0, 8))} required/>
          </label>
        </>}
        <label>Device name
          <Input placeholder="My iPad" value={name} onChange={event => setName(event.target.value)} maxLength={48} required/>
        </label>
        <label className="pair-check"><input type="checkbox" checked={remember} onChange={event => setRemember(event.target.checked)}/>
          Remember this browser for up to 180 days</label>
        {!remember && <small>Session only, up to eight hours</small>}
        {error && <p role="alert">{error}</p>}
        <Button type="submit" variant="primary" disabled={!name.trim() || (!qr && code.length !== 8)} loading={busy}>Pair device</Button>
        <small>Pair only with a PC you trust.</small>
      </>}
    </form>
  </div>;
}

type Apply = (change: NetworkChange) => Promise<void>;

function DeviceRow({ device, apply, busy }: { device: Device; apply: Apply; busy: boolean }) {
  const [permissions, setPermissions] = useState(device.permissions);
  const [confirm, setConfirm] = useState(false);
  const keys = Object.keys(permissionLabels) as (keyof Permissions)[];
  const valid = permissions.newspapers || permissions.courses || permissions.videos || permissions.clippings || permissions.files || permissions.downloads;
  const changed = keys.some(key => permissions[key] !== device.permissions[key]);
  return <details className="access-device" onToggle={e => { if (!e.currentTarget.open) setConfirm(false); }}>
    <summary><Smartphone size={18}/><strong>{device.name} <small>· {device.id.slice(0, 5)}</small></strong>
      <small>Until {new Date(device.expires * 1000).toLocaleDateString()}</small><ChevronRight size={16}/></summary>
    <fieldset disabled={busy}>
      {keys.map(key => <label className="pair-check" key={key}>
        <input type="checkbox" checked={!!permissions[key]} disabled={(key === "manageCollections" && !permissions.collections) || (key === "books" && !permissions.files) || (key === "annotations" && !permissions.books)
          || (key === "paperNotes" && !permissions.newspapers) || (key === "saveOcr" && !permissions.searchContent)
          || (key === "mediaNotes" && !permissions.playback) || (key === "clippingNotes" && !permissions.clippings)}
          onChange={event => setPermissions({ ...permissions, [key]: event.target.checked,
            ...(key === "files" && !event.target.checked ? { books: false, annotations: false } : {}),
            ...(key === "books" && !event.target.checked ? { annotations: false } : {}),
            ...(key === "newspapers" && !event.target.checked ? { paperNotes: false } : {}),
            ...(key === "searchContent" && !event.target.checked ? { saveOcr: false } : {}),
            ...(key === "playback" && !event.target.checked ? { mediaNotes: false } : {}),
            ...(key === "clippings" && !event.target.checked ? { clippingNotes: false } : {}),
            ...(key === "collections" && !event.target.checked ? { manageCollections: false } : {}) })}/>
        {permissionLabels[key]}
      </label>)}
      {!valid && <p>Allow content or download management, or revoke access.</p>}
      {confirm ? <>
        <p>Revoke access for {device.name}? It will need to pair again.</p>
        <div className="access-row">
          <Button onClick={() => setConfirm(false)}>Cancel</Button>
          <Button variant="danger" onClick={() => void apply({ action: "revoke", id: device.id })}>Confirm revoke</Button>
        </div>
      </> : <div className="access-row">
        <Button variant="ghost" onClick={() => setConfirm(true)}>Revoke access</Button>
        <Button variant="primary" disabled={!valid || !changed}
          onClick={() => void apply({ action: "update", id: device.id, permissions })}>Save permissions</Button>
      </div>}
    </fieldset>
  </details>;
}

function NewInvitation({ apply, busy }: { apply: Apply; busy: boolean }) {
  const [full, setFull] = useState(true);
  return <>
    <div>
      <label className="pair-check">
        <input type="checkbox" checked={full} disabled={busy} onChange={event => setFull(event.target.checked)}/>
        Full library access
      </label>
      <p>{full
        ? "Only pair a trusted device. It can read shared files, edit notes, collections and Home, and start or cancel downloads using this PC’s accounts and disk space."
        : "This device can only read newspapers and sync reading progress."}</p>
    </div>
    <Button disabled={busy} variant="primary" onClick={() => void apply({ action: "invite", full })}><QrCode/>Pair device</Button>
  </>;
}

function NetworkPanel({ status, apply, busy }: { status: NetworkStatus; apply: Apply; busy: boolean }) {
  const { origin, devices, invite, address, fingerprint, adapters, expires } = status;
  const [selected, setSelected] = useState("");
  const [reset, setReset] = useState(false);
  const ip = selected || (adapters.some(a => a.ip === address) ? address : "") || (adapters.length === 1 ? adapters[0].ip : "");
  const replace = address && ip && (ip !== address || (expires && expires * 1000 <= Date.now()));
  return <div className="access-network">
    <div className="access-row">
      <h3><Wifi size={18}/>Home network</h3>
      {origin && <Button disabled={busy} size="sm" onClick={() => void apply({action:"stop"})}>Stop sharing</Button>}
    </div>
    {origin ? <p className="access-address">{origin}</p> :
      <><p>Share only on a trusted private network. Access stops when you quit LinkedVault.</p>
        {adapters.length ? <div className="access-row">
          <select aria-label="Home network adapter" value={ip} onChange={event => { setSelected(event.target.value); setReset(false); }} disabled={busy}>
            <option value="" disabled>Choose an adapter</option>
            {adapters.map(a => <option key={a.ip} value={a.ip}>{a.ip} · {a.name}</option>)}
          </select>
          {!replace && <Button variant="primary" disabled={busy || !ip} onClick={() => void apply({action:"start",ip})}>Start sharing</Button>}
        </div> : <p>Connect to a private IPv4 network, then reopen Browser access.</p>}
        {replace && !reset && <Button disabled={busy} onClick={() => setReset(true)}>Replace certificate</Button>}
        {reset && replace && <><p>Changing address or renewing the certificate removes all paired devices. Remove the old certificate from your devices and trust the new one.</p>
          <div className="access-row"><Button onClick={() => setReset(false)}>Cancel</Button>
            <Button variant="danger" disabled={busy} onClick={() => void apply({action:"reset",ip})}>Reset all access</Button></div></>}
      </>}
    {origin && fingerprint && !invite && <div className="access-setup">
      <h3><Monitor size={18}/>Another Windows PC</h3>
      {status.setupUntil ? <>
        <p>Type this address on the other PC before {new Date(status.setupUntil * 1000).toLocaleTimeString()}. It downloads one file. Never enter a code on HTTP.</p>
        <code className="access-address">{origin.replace(/^https:/, "http:")}/</code>
        <Button size="sm" disabled={busy} onClick={() => void apply({action:"stopSetup"})}>Stop setup download</Button>
      </> : <>
        <p>Share just the setup file over HTTP on your trusted home network, or save it to a USB drive. Pairing and library access use HTTPS.</p>
        <div className="access-row">
          <Button disabled={busy} onClick={() => void apply({action:"shareSetup"})}>Share setup for 5 minutes</Button>
          <Button variant="ghost" disabled={busy} onClick={() => void apply({action:"windowsSetup"})}>Save Windows setup</Button>
        </div>
      </>}
      {status.setupSha256 && <div className="setup-check" role="status">
        <strong>{status.setupUntil ? "Verify the file before opening it" : "Setup file saved"}</strong>
        <p>On the other PC, open PowerShell in the download folder and run</p>
        <code>{String.raw`(Get-FileHash .\LinkedVault-Setup.cmd).Hash`}</code>
        <p>Run only the exact file you checked, and only if all 64 characters match this SHA-256 on the host.</p>
        <code>{status.setupSha256}</code>
        <p>After setup opens HTTPS, choose Pair device here. Pairing stops the setup download.</p>
      </div>}
    </div>}
    {fingerprint && <details className="access-cert">
      <summary><LockKeyhole size={16}/>Certificate and manual setup<ChevronRight size={16}/></summary>
      <p>Export the public certificate and transfer it privately. Verify its SHA-256 fingerprint before trusting it on your device. Never bypass a browser warning.</p>
      <code>{fingerprint.match(/.{1,4}/g)?.join(" ")}</code>
      <p>On iPhone or iPad, install the profile, then enable trust under Settings → General → About → Certificate Trust Settings.</p>
      <Button disabled={busy} onClick={() => void apply({action:"export"})}>Export certificate</Button>
    </details>}
    {origin && (invite ? <div className="access-invite">
      <img src={invite.qr} alt="Scan to pair with LinkedVault"/>
      <div><strong>Scan to pair</strong>
        <p>{invite.full ? "Full library access including downloads" : "Newspapers and reading progress only"}</p>
        <p>Or open the address above and enter</p>
        <output>{invite.code.slice(0,4)} {invite.code.slice(4)}</output>
        <small>Single use · Expires {new Date(invite.expires * 1000).toLocaleTimeString()}</small>
        {invite.attempts < 5 && <p role="status">{invite.attempts} {invite.attempts === 1 ? "attempt" : "attempts"} left. Use the QR or code shown here.</p>}
        <p>For another device, choose Pair device again after this one connects.</p>
        <Button size="sm" disabled={busy} onClick={() => void apply({action:"cancel"})}>Cancel pairing</Button>
      </div>
    </div> : <NewInvitation apply={apply} busy={busy}/>)}
    {!!devices.length && <div className="access-devices">
      <h3>Paired devices</h3>
      <p>Select a device to change its permissions or revoke access.</p>
      {devices.map(device => <DeviceRow key={device.id} device={device} apply={apply} busy={busy}/>)}
    </div>}
  </div>;
}

export function BrowserControl() {
  const [show, setShow] = useState(false);
  const [busy, setBusy] = useState(false);
  const [local, setLocal] = useState(false);
  const [network, setNetwork] = useState<NetworkStatus>();
  const [error, setError] = useState("");
  const close = useCallback(() => setShow(false), []);

  useEffect(() => {
    let live = true;
    void libraryBrowser("status").then(active => { if (live) setLocal(active); }).catch(() => {});
    void libraryNetwork({ action: "status" }).then(status => { if (live) setNetwork(status); })
      .catch(() => { if (live && show) setError("Couldn’t load home network settings."); });
    return () => { live = false; };
  }, [show]);

  useEffect(() => {
    if (!show || busy || !(network?.invite || network?.setupUntil)) return;
    let live = true;
    let checking = false;
    const refresh = () => {
      // WebView2 may suspend timers while the window is covered or minimized.
      if (document.hidden || checking) return;
      checking = true;
      void libraryNetwork({ action: "status" }).then(status => {
        if (live) { setNetwork(status); setError(""); }
      }).catch(() => {
        if (live) setError("Can’t refresh pairing. Retrying…");
      }).finally(() => { checking = false; });
    };
    const timer = window.setInterval(refresh, 2500);
    window.addEventListener("focus", refresh);
    document.addEventListener("visibilitychange", refresh);
    return () => {
      live = false;
      window.clearInterval(timer);
      window.removeEventListener("focus", refresh);
      document.removeEventListener("visibilitychange", refresh);
    };
  }, [show, busy, network]);

  async function apply(change: NetworkChange | "open" | "stop") {
    setBusy(true);
    setError("");
    try {
      if (typeof change === "string") setLocal(await libraryBrowser(change));
      else setNetwork(await libraryNetwork(change));
    } catch (e) {
      setError(typeof e === "string" ? e : "Couldn’t change browser access. Try again.");
    } finally { setBusy(false); }
  }

  return <>
    <IconButton aria-label="Browser access" title="Browser access" className="library-browser"
      data-active={local || !!network?.origin} onClick={() => { setShow(true); setError(""); }}><Monitor/></IconButton>
    <Dialog open={show} title="Browser access" className="access-dialog" onOpenChange={close}>
      <div className="access-row">
        <div><h3><Monitor size={18}/>This PC</h3>
          <p role="status">{local ? "Local browser access is on." : network?.origin ? "Local browser access is off." : "Browser access is off."}</p>
        </div>
        {local && <Button disabled={busy} onClick={() => void apply("stop")}>Stop access</Button>}
        <Button disabled={busy} onClick={() => void apply("open")}>Open in browser</Button>
      </div>
      {error && <p role="alert">{error}</p>}
      {network && <NetworkPanel status={network} apply={apply} busy={busy}/>}
    </Dialog>
  </>;
}
