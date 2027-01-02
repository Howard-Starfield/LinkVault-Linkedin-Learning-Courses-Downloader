// The Rust test owns the loopback listener and generates a disposable certificate.
import { checkBooks, checkOfflineBooks, checkAnnotations, checkOcr, rejectBlobWrites } from "./verify-library-books.mjs";
import assert from "node:assert/strict";
import { createHash, X509Certificate } from "node:crypto";
import { readFile } from "node:fs/promises";
import { chromium } from "playwright";

const url = new URL(process.env.LIBRARY_TEST_URL);
assert.equal(url.hostname, "127.0.0.1");
assert.equal(url.protocol, "https:");
const cert = new X509Certificate(Buffer.from(process.env.LIBRARY_TEST_CERT, "base64"));
const pin = createHash("sha256").update(cert.publicKey.export({format:"der",type:"spki"})).digest("base64");
const shots = process.env.LIBRARY_SCREENSHOTS;
const browser = await chromium.launch({
  channel:process.env.PLAYWRIGHT_CHANNEL || "chrome",
  args:["--ignore-certificate-errors-spki-list=" + pin]
});
try {
  const phone = await browser.newPage({viewport:{width:390,height:844},hasTouch:true});
  phone.setDefaultTimeout(90000);
  // Optional independent decode of the exact SVG supplied to the desktop.
  if (process.env.LIBRARY_QR_CHECK) {
    await phone.addScriptTag({path:process.env.LIBRARY_QR_CHECK});
    const svg = await readFile(process.env.LIBRARY_TEST_QR,"base64");
    const scanned = await phone.evaluate(async data => {
      const image = new Image();
      image.src = "data:image/svg+xml;base64," + data;
      await image.decode();
      const canvas = document.createElement("canvas");
      canvas.width = canvas.height = 174;
      const ctx = canvas.getContext("2d");
      ctx.drawImage(image,0,0,174,174);
      return window.jsQR(ctx.getImageData(0,0,174,174).data,174,174)?.data;
    }, svg);
    assert.ok(scanned === url.href, "QR did not decode to the invitation");
    console.log("Decoded the generated SVG at its desktop display size.");
  }

  const guest = await browser.newPage({viewport:{width:320,height:700},hasTouch:true});
  guest.setDefaultTimeout(90000);
  await guest.route("**/api/library/home",route=>route.abort(),{times:1});
  const landing=await guest.goto(url.origin);
  assert.equal(landing.status(),200,"HTTPS pairing page");
  await guest.getByLabel("Device name").waitFor({timeout:20000}).catch(async error => {
    console.error("Guest pairing failed",await guest.evaluate(()=>({
      title:document.title,heading:document.querySelector("h1")?.textContent,
      assets:performance.getEntriesByType("resource").map(row=>[new URL(row.name).pathname,row.responseStatus])
    })));
    throw error;
  });
  assert.equal(await guest.getByLabel("Device name").inputValue(), "");
  await guest.goto("about:blank");
  await guest.goto(url.origin + "/#windows-setup");
  assert.equal(await guest.getByLabel("Device name").inputValue(), "Windows PC");
  assert.equal(new URL(guest.url()).hash, "");
  assert.ok(await guest.getByLabel("Pairing code").evaluate(el => document.activeElement === el));
  assert.ok(await guest.getByRole("button",{name:"Pair device"}).isDisabled());
  await guest.getByLabel("Pairing code").fill("1234 5678");
  assert.ok(await guest.getByRole("button",{name:"Pair device"}).isEnabled());
  await guest.getByLabel("Device name").fill("Guest");
  await guest.getByLabel(/Remember this browser/).uncheck();
  await guest.getByText(/Session only/).waitFor();
  assert.equal(await guest.getByLabel("Pairing code").inputValue(),"12345678");
  assert.ok(await guest.locator(".pair-screen").evaluate(el => el.scrollWidth <= el.clientWidth));
  if (shots) await guest.screenshot({path:shots+"/pair-code.png"});
  // A browser origin rejection must not be shown as a mistyped invitation.
  await guest.route("**/api/library/pair",route=>route.fulfill({status:403}),{times:1});
  await guest.getByRole("button",{name:"Pair device"}).click();
  await guest.getByText(/before checking the code/).waitFor();
  await guest.getByLabel("Pairing code").fill("12345678");

  const errors = [];
  phone.on("pageerror", e => errors.push(e.message));
  phone.on("request", req => {
    if (req.url().includes(url.hash.slice(6))) errors.push("Invitation leaked");
  });
  await phone.goto(url.href);
  await phone.getByLabel("Device name").waitFor();
  assert.equal(new URL(phone.url()).hash,"");
  assert.equal(await phone.getByLabel("Pairing code").count(),0);
  if (shots) await phone.screenshot({path:shots+"/pair-phone.png"});
  await phone.getByLabel("Device name").fill("Phone");
  // Phone cameras can reopen the existing tab with just a new URL fragment.
  await phone.evaluate(()=>{location.hash="pair="+"Z".repeat(43)});
  await phone.waitForFunction(()=>!location.hash);
  const stale=phone.waitForResponse(r=>r.url().endsWith("/api/library/pair"));
  await phone.getByRole("button",{name:"Pair device"}).tap();
  const rejected=await stale;
  assert.equal(rejected.status(),422);
  assert.equal(await rejected.request().headerValue("origin"),url.origin);
  assert.equal(await rejected.request().headerValue("referer"),url.origin+"/");
  await phone.getByText(/QR code is out of date/).waitFor();
  await phone.evaluate(fragment=>{location.hash=fragment},url.hash);
  await phone.getByText("Invitation scanned").waitFor();
  assert.equal(new URL(phone.url()).hash,"");
  // Exercise actual frames and decoder without asking for access to a physical camera.
  await phone.getByRole("button",{name:"Use pairing code"}).tap();
  await phone.evaluate(async svg => {
    const image = new Image();
    image.src = "data:image/svg+xml;base64,"+svg;
    await image.decode();
    const canvas = document.createElement("canvas");
    canvas.width = canvas.height = 480;
    const ctx = canvas.getContext("2d");
    ctx.drawImage(image,0,0,480,480);
    window.cameraTracks=[];
    let tries=0;
    navigator.mediaDevices.getUserMedia=async options=>{
      if(options.audio!==false) throw Error("Audio requested");
      if(++tries===1) throw new DOMException("Test denial","NotAllowedError");
      const stream=canvas.captureStream(10);
      window.cameraTracks.push(...stream.getTracks());
      // captureStream needs fresh frames after the stream starts.
      const timer=setInterval(()=>{
        if(!stream.active) clearInterval(timer);
        else ctx.drawImage(image,0,0,480,480);
      },100);
      return stream;
    };
  },await readFile(process.env.LIBRARY_TEST_QR,"base64"));
  const scan=phone.getByRole("button",{name:"Scan QR code"});
  await scan.tap();
  await phone.getByRole("alert").filter({hasText:"Camera unavailable"}).waitFor();
  await phone.getByLabel("Pairing code").waitFor();
  await scan.tap();
  await phone.getByText("Invitation scanned").waitFor({timeout:15000});
  assert.ok(await phone.evaluate(()=>window.cameraTracks.length===1 && window.cameraTracks[0].readyState==="ended"));
  assert.equal(new URL(phone.url()).hash,"");
  assert.equal(await phone.getByLabel("Pairing code").count(),0);
  // Simulate a dropped request before it reaches the host. The invitation stays usable.
  await phone.route("**/api/library/pair",route=>route.abort(),{times:1});
  await phone.getByRole("button",{name:"Pair device"}).click();
  await phone.getByText(/Pairing wasn’t confirmed/).waitFor();
  await phone.getByText("Invitation scanned").waitFor();
  await phone.getByRole("button",{name:"Pair device"}).click();
  const first = phone.locator('[data-shelf="newspapers"] .library-open').first();
  await first.waitFor();
  const replay = await browser.newPage({viewport:{width:390,height:844},hasTouch:true});
  await replay.goto(url.href);
  await replay.getByLabel("Device name").fill("Second phone");
  await replay.getByRole("button",{name:"Pair device"}).click();
  await replay.getByText(/Request a new pairing code/).waitFor();
  assert.equal(await replay.locator(".library-open").count(),0);
  await replay.close();
  console.log("QR camera, manual fallback, interrupted pairing and replay denial passed.");
  const phoneSearch = phone.getByLabel("Search home");
  await phoneSearch.fill("Ocean typography");
  await phone.getByRole("button",{name:"Search all titles"}).tap();
  await phone.getByText("0 matches",{exact:true}).waitFor();
  await phoneSearch.clear();
  const cookie = (await phone.context().cookies())[0];
  assert.ok(cookie?.httpOnly && cookie.secure && cookie.sameSite === "Strict" && cookie.expires > Date.now()/1000);
  assert.equal(await phone.evaluate(() => document.cookie), "");
  assert.equal(await phone.getByRole("button",{name:"Customize home"}).count(),0);
  assert.equal(await phone.getByRole("button",{name:"Downloads"}).count(),0);
  assert.equal(await phone.getByRole("button",{name:"Send to PC"}).count(),0);
  await phone.waitForFunction(() => document.querySelector(".library-face img")?.naturalWidth > 0);
  await phone.setViewportSize({width:820,height:1024});
  await first.click();
  await phone.locator(".newspaper-reader-identity > div").getByText(/ · A01/).waitFor();
  await phone.waitForFunction(() => document.querySelector('[data-testid="newspaper-reader-page-image"]')?.naturalWidth === 480);
  const pageText=phone.getByRole("dialog",{name:"Page text"});
  await phone.getByRole("button",{name:"Reader tools"}).tap();
  await phone.getByRole("button",{name:"Page text"}).tap();
  await pageText.getByText(/Local reading only/).waitFor();
  assert.equal(await pageText.getByRole("button",{name:"Scan all pages"}).count(),0);
  assert.equal(await pageText.getByRole("button",{name:"Notes and clips"}).count(),0);
  await pageText.getByRole("button",{name:"Close page text"}).tap();
  const saved = phone.waitForResponse(r => r.url().endsWith("/sync") && r.request().method()==="PUT" && r.ok());
  await phone.getByLabel("Select newspaper page").selectOption("1");
  await phone.locator(".newspaper-reader-identity > div").getByText(/ · A02/).waitFor();
  await saved;
  const tap = name => phone.getByRole("button",{name,exact:true}).click();
  assert.equal(await phone.getByTestId("newspaper-reader-clip").count(),0);
  await tap("Reading places");
  await phone.getByText("Available offline",{exact:true}).waitFor({timeout:30000}).catch(async error => {
    console.error(await phone.locator(".reading-places").textContent(), errors);
    throw error;
  });
  await tap("Pin edition");
  await phone.getByText("Unpin edition").waitFor();
  await tap("Close reading places");
  await phone.waitForFunction(()=>!!navigator.serviceWorker.controller);
  assert.equal(await phone.evaluate(async () => !!await caches.match("/api/library/home")),false);
  console.log("Whole edition and app shell ready.");
  await phone.getByRole("button",{name:"Back to library"}).click();
  await first.waitFor();
  await phone.reload();
  await first.click();
  await phone.locator(".newspaper-reader-identity > div").getByText(/ · A02/).waitFor();
  await tap("Back to library");
  await first.waitFor();
  await phone.setViewportSize({width:390,height:844});
  await phone.context().setOffline(true);
  await phone.reload();
  await phone.getByText("Reading offline",{exact:true}).waitFor({timeout:15000});
  if (shots) await phone.screenshot({path:shots+"/offline-home.png"});
  await phoneSearch.fill("Offline note");
  assert.equal(await phone.getByRole("button",{name:"Search this device"}).count(),0);
  await phoneSearch.clear();
  await first.click();
  const header = phone.locator(".newspaper-reader-identity > div");
  await header.getByText(/ · A02/).waitFor();
  await phone.getByLabel("Select newspaper page").selectOption("0");
  await header.getByText(/ · A01/).waitFor();
  await phone.waitForFunction(()=>document.querySelector('[data-testid="newspaper-reader-page-image"]')?.naturalWidth===480);
  await tap("Bookmark A01");
  await tap("Reading places");
  await phone.getByText(/Go to bookmark/).waitFor();
  await phone.getByText(/Furthest page · A02/).waitFor();
  if (shots) await phone.screenshot({path:shots+"/offline-places.png"});
  await tap("Close reading places");
  await tap("Back to library");
  await phone.getByText("Waiting to sync",{exact:true}).waitFor();
  await phone.reload();
  await tap("Notebook");
  await tap("Bookmarks");
  const paperMark=phone.locator(".notebook-entry").filter({hasText:"Page A01"});
  await paperMark.getByRole("button",{name:/Open source/}).click();
  await header.getByText(/ · A01/).waitFor();
  // Hold one real reply to simulate a second offline edit before acknowledgment.
  await phone.evaluate(() => {
    const send = window.fetch;
    const gate = new Promise(resolve => { window.releaseReadingReply = resolve; });
    window.fetch = async (url, options) => {
      const response = await send(url, options);
      if (String(url).endsWith("/sync") && options?.method==="PUT" && response.ok) {
        window.fetch = send;
        await gate;
      }
      return response;
    };
  });
  // The fixture only has two pages. Move away and back on another paired device
  // to produce a new PC revision at page two after the phone's last sync.
  const route = url.origin+"/api/library/editions/issue/";
  const pc = await browser.newPage({ viewport:{width:390,height:844},hasTouch:true });
  pc.setDefaultTimeout(90000);
  pc.on("pageerror", e=>errors.push(e.message));
  // A missing optional language pack must not make offline installation fail.
  let missingPack=false;
  await pc.context().route("**/assets/chi_sim.traineddata.gz",route=>{
    missingPack=true;
    return route.fulfill({status:503});
  });
  const [pcName, pcKey] = process.env.LIBRARY_TEST_VIEWER.split("=");
  await pc.context().addCookies([{name:pcName,value:pcKey,url:url.origin,secure:true,httpOnly:true,sameSite:"Strict"}]);
  await pc.goto(url.origin);
  const getState = () => pc.evaluate(async base => (await fetch(base+"sync")).json(),route);
  const prior = await getState();
  assert.equal(prior.progress.lastPageId,"issue-A02");
  await new Promise(resolve=>setTimeout(resolve,1100));
  for(const pageId of ["issue-A01","issue-A02"]) {
    assert.ok(await pc.evaluate(async ({route,pageId}) => (await fetch(route+"progress",{
      method:"PUT",headers:{"Content-Type":"application/json"},body:JSON.stringify({pageId})
    })).ok,{route,pageId}));
  }
  const merged = phone.waitForResponse(r=>r.url()===route+"sync" && r.request().method()==="PUT" && r.ok());
  await phone.context().setOffline(false);
  await merged;
  await tap("Remove bookmark");
  await tap("Bookmark A01");
  await tap("Reading places");
  await phone.getByText(/Go to bookmark/).waitFor();
  await tap("Close reading places");
  const latest = phone.waitForResponse(r=>r.url()===route+"sync" && r.request().method()==="PUT" && r.ok());
  await phone.evaluate(() => window.releaseReadingReply());
  await latest;
  await phone.getByText("Resume from Phone · A01").waitFor();
  const state = await getState();
  assert.equal(state.progress.lastPageId,"issue-A02");
  assert.equal(state.bookmark,"issue-A01");
  assert.equal(state.offer.pageId,"issue-A01");
  await phone.reload();
  await tap("Notebook");
  await paperMark.waitFor();
  assert.equal(await phone.locator(".notebook-entry").count(),1,"Reading permission must not expose clips or notes");
  await tap("Back to Home");
  await first.click();
  await header.getByText(/ · A02/).waitFor();
  await phone.getByText("Resume from Phone · A01").waitFor();
  if(shots) await phone.screenshot({path:shots+"/offline-conflict.png"});
  await pc.reload();
  await pc.locator('[data-shelf="newspapers"] .library-open').first().click();
  await pc.locator(".newspaper-reader-identity > div").getByText(/ · A02/).waitFor();
  await pc.getByRole("button",{name:"Resume from Phone · A01"}).click();
  await pc.locator(".newspaper-reader-identity > div").getByText(/ · A01/).waitFor();
  assert.equal((await getState()).offer,null);
  await tap("Back to library");
  await phone.getByRole("button",{name:/Offline editions/}).click();
  await phone.getByLabel("Keep for (days)").fill("1");
  await phone.getByLabel("Limit (MB)").fill("1");
  await tap("Apply");
  await phone.getByText(/of 1 MB/).waitFor();
  await phone.locator(".offline-copy").getByText(/Pinned/).waitFor();
  if(shots) await phone.screenshot({path:shots+"/offline-settings.png"});
  await tap("Close Offline editions");
  await phone.reload();
  await first.click();
  await header.getByText(/ · A01/).waitFor();
  assert.equal(await phone.getByText(/Resume from Phone/).count(),0);
  await tap("Reading places");
  await phone.getByText(/Furthest page · A02/).waitFor();
  await tap("Go to bookmark · A01");
  await tap("Back to library");
  // The phone still has A02, but the PC no longer has a completed copy.
  // Queue a bookmark and a valid visit together, then reconnect.
  await first.click();
  await header.getByText(/ · A01/).waitFor();
  await phone.context().setOffline(true);
  await phone.getByLabel("Select newspaper page").selectOption("1");
  await phone.getByRole("button",{name:"Move bookmark to A02"}).waitFor();
  await phone.evaluate(() => window.dispatchEvent(new Event("blur")));
  await tap("Move bookmark to A02");
  await phone.getByRole("button",{name:"Remove bookmark",exact:true}).waitFor();
  await phone.getByLabel("Select newspaper page").selectOption("0");
  await header.getByText(/ · A01/).waitFor();
  await tap("Back to library");
  await phone.getByText("Waiting to sync",{exact:true}).waitFor();
  const attempts = [];
  await phone.route(route+"sync", async handler => {
    if (handler.request().method() !== "PUT") return handler.continue();
    const edit = handler.request().postDataJSON();
    attempts.push(edit);
    if (edit.bookmark === "issue-A02" || edit.visited.includes("issue-A02")) {
      return handler.fulfill({status:400});
    }
    return handler.continue();
  });
  const serverPages = await pc.evaluate(async base => (await fetch(base+"pages")).json(),route);
  await phone.route(route+"pages", handler => handler.fulfill({
    json:serverPages.map(p=>p.id==="issue-A02" ? {...p,status:"failed"} : p)
  }));
  await phone.context().setOffline(false);
  await phone.getByText("Waiting to sync",{exact:true}).waitFor({state:"hidden",timeout:10000});
  assert.equal(attempts.length,2);
  assert.equal(attempts[0].bookmark,"issue-A02");
  assert.deepEqual(attempts[0].visited,["issue-A02","issue-A01"]);
  assert.equal(attempts[1].eventId,attempts[0].eventId);
  assert.deepEqual(attempts[1].base,attempts[0].base);
  assert.deepEqual(attempts[1].visited,["issue-A01"]);
  assert.ok(!("bookmark" in attempts[1]),"A stale bookmark must not clear the PC bookmark");
  assert.equal((await getState()).bookmark,"issue-A01");
  await phone.unroute(route+"sync");
  await phone.unroute(route+"pages");
  console.log("Stale offline bookmark did not block valid progress or erase the PC bookmark.");
  const copies = n => phone.getByRole("button",{name:"Offline editions · " + n,exact:true});
  const other = phone.locator('[data-shelf="newspapers"] .library-open').nth(1);
  const broken = "**/editions/other/pages/other-A02*";
  await phone.route(broken, route => route.fulfill({status:503}));
  await other.click();
  await tap("Reading places");
  await phone.getByText("Offline copy unavailable",{exact:true}).waitFor();
  await tap("Close reading places");
  await tap("Back to library");
  await copies(1).waitFor();
  await phone.unroute(broken);
  // Pad a valid fixture PNG beyond the per-browser budget.
  const png = await pc.evaluate(async base =>
    Array.from(new Uint8Array(await (await fetch(base+"pages/issue-A01?v=1")).arrayBuffer())),route);
  await phone.route(broken, req => req.fulfill({contentType:"image/png",
    body:Buffer.concat([Buffer.from(png), Buffer.alloc(1024*1024)])}));
  await other.click();
  await tap("Reading places");
  await phone.getByText("Increase the offline storage limit.").waitFor();
  await tap("Close reading places");
  await tap("Back to library");
  await copies(1).waitFor();
  await phone.unroute(broken);
  await other.click();
  await tap("Reading places");
  await phone.getByText("Available offline",{exact:true}).waitFor();
  await tap("Close reading places");
  await tap("Back to library");
  await copies(2).waitFor();
  await phone.clock.setFixedTime(new Date(Date.now()+2*86400000));
  await phone.reload();
  await copies(1).click();
  await phone.locator(".offline-copy").getByText(/Pinned/).waitFor();
  assert.equal(await phone.getByLabel("Limit (MB)").inputValue(),"1");
  await tap("Close Offline editions");
  await checkClipping(pc).catch(async error => {
    if (shots) await pc.screenshot({path:shots+"/clip-failed.png"});
    console.error(errors);
    throw error;
  });
  assert.ok(missingPack,"Expected to simulate an unavailable language pack");
  await checkOfflineSections(pc,png);
  await pc.close();
  await phone.context().clearCookies();
  await phone.reload();
  await phone.getByLabel("Pairing code").waitFor();
  await phone.context().setOffline(true);
  await phone.reload();
  await phone.getByText("Waiting for your library").waitFor();
  assert.equal(await phone.locator(".library-open").count(),0);
  console.log("Offline reload, bookmark, furthest page, pin, expiry, size limit, partial failure, denial and one-time conflict passed.");
  await guest.getByRole("button",{name:"Pair device"}).click();
  await guest.getByText(/Request a new pairing code/).waitFor();
  await guest.reload();
  await guest.getByLabel("Pairing code").waitFor();
  // A previously paired browser from this isolated Rust fixture has broader grants.
  const [name,value] = process.env.LIBRARY_TEST_DEVICE.split("=");
  const admin = await browser.newPage({viewport:{width:390,height:844},hasTouch:true});
  admin.on("pageerror", e=>errors.push(e.message));
  await admin.context().addCookies([{name,value,url:url.origin,secure:true,httpOnly:true,sameSite:"Strict"}]);
  const button = name => admin.getByRole("button",{name,exact:true});
  await admin.goto(url.origin);
  await button("Send to PC").waitFor();
  for (const width of [320,560,1024,390]) {
    await admin.setViewportSize({width,height:844});
    const send = await button("Send to PC").boundingBox();
    const downloads = await button("Downloads").boundingBox();
    assert.ok(send.x >= downloads.x + downloads.width || send.y + send.height <= downloads.y,
      "Send to PC overlaps Downloads at " + width);
  }
  await button("Send to PC").click();
  const dialog = admin.getByRole("dialog",{name:"Downloads on your PC"});
  await dialog.getByLabel("Video, course or newspaper link").fill("https://www.linkedin.com/learning/editorial-layout");
  await button("Download on PC").click();
  await dialog.getByText("Added to the PC’s download queue.").waitFor();
  const job=dialog.locator("article").filter({hasText:"editorial-layout"});
  await job.getByRole("button",{name:"Pause"}).click();
  await job.getByRole("button",{name:"Resume"}).waitFor();
  if(shots) await admin.screenshot({path:shots+"/queue.png"});
  await job.getByRole("button",{name:"Resume"}).click();
  await job.getByRole("button",{name:"Pause"}).waitFor();
  await job.getByRole("button",{name:"Cancel",exact:true}).click();
  await job.getByRole("button",{name:"Confirm cancellation"}).click();
  await job.getByText(/cancelled/).waitFor();
  await admin.keyboard.press("Escape");
  console.log("A granted browser queued, paused, resumed and cancelled a fixture job.");
  if (process.env.LIBRARY_TEST_CLIP) {
    await button("Shared files").tap();
    await admin.getByLabel("Filter shared files").fill("Review");
    assert.equal(await admin.getByText("001.md",{exact:true}).count(),0);
    await button("Review.md").tap();
    await admin.getByText("Bookbinding with linen",{exact:true}).waitFor();
    await admin.keyboard.press("Escape");
    const adminSearch=admin.getByLabel("Search home");
    await adminSearch.fill('"Ocean typography"');
    await button("Search all downloads").tap();
    await admin.locator(".library-match mark").filter({hasText:"Ocean typography"}).waitFor();
    await admin.locator(".library-match").tap();
    await admin.waitForFunction(()=>document.querySelector("video")?.readyState>=1);
    await button("Back to library").click();
    await adminSearch.clear();
    const openCourse=async (page,title)=>{
      const search=page.getByLabel("Search home");
      await search.fill(title);
      await page.locator(".library-results button").first().click();
      const video=page.locator("video");
      await video.waitFor();
      await page.waitForFunction(()=>document.querySelector("video")?.readyState>=1);
      return video;
    };
    const second=await browser.newPage();
    const other=process.env.LIBRARY_TEST_VIEWER.split("=")[1];
    assert.ok(other && other!==value, "Expected two different paired browsers");
    await second.context().addCookies([{name,value:other,url:url.origin,secure:true,httpOnly:true,sameSite:"Strict"}]);
    await second.setViewportSize({width:1280,height:800});
    await second.goto(url.origin);
    await checkBooks(admin,second).then(()=>checkOfflineBooks(admin,second)).then(()=>checkAnnotations(admin,second)).then(()=>checkOcr(admin,second)).catch(async error=>{
      if(shots) await Promise.all([admin.screenshot({path:shots+"/book-failed.png"}),second.screenshot({path:shots+"/book-wide-failed.png"})]);
      console.error(errors);
      throw error;
    });
    await checkCollections(admin,second).catch(async error=>{
      if (shots) await admin.screenshot({path:shots+"/collections-failed.png"});
      console.error(errors);
      throw error;
    });
    for (const title of ["design","Typography","Video 1","Printing.mp4"]) {
      const video=await openCourse(admin,title);
      if (title==="Video 1") assert.equal(await video.locator("track").count(),1);
      await video.evaluate(el=>{el.currentTime=2.5;});
      await button("Bookmark this time").tap();
      await admin.getByLabel("Note (optional)").fill("Listen again · "+title);
      await button("Save bookmark").click();
      await admin.getByRole("dialog").waitFor({state:"hidden"});
      if(title==="Typography") {
        await admin.route("**/api/library/play/linkedin/*",route=>route.request().method()==="PUT"
          ? route.fulfill({status:503}) : route.fallback());
      }
      await video.evaluate(async el=>{el.currentTime=25; await el.play();});
      await admin.waitForFunction(()=>document.querySelector("video")?.currentTime>25.25);
      await video.evaluate(el=>el.pause());
      if (shots && title==="design") await admin.screenshot({path:shots+"/player.png"});
      if(title==="Typography") {
        await admin.getByText(/Progress couldn’t sync/).waitFor();
        await button("Back to library").click();
        await button("Retry save").waitFor();
        await admin.unroute("**/api/library/play/linkedin/*");
        await button("Retry save").click();
        await button("Retry save").waitFor({state:"hidden"});
      }
      await button("Back to library").click();
      await admin.getByLabel("Search home").waitFor();
      await second.goto(url.origin);
      await second.getByLabel("Search home").waitFor();
      assert.equal(await second.getByRole("button",{name:"Downloads"}).count(),0);
      await checkTimestamp(second,title);
      // A timestamp preview must not replace the last real playback position.
      const resumed=await openCourse(second,title);
      await second.waitForFunction(()=>document.querySelector("video")?.currentTime>=25);
      assert.ok(await resumed.evaluate(el=>el.paused && el.duration>40));
      const before=await resumed.evaluate(el=>el.currentTime);
      await resumed.evaluate(el=>el.play());
      await second.waitForFunction(t => document.querySelector("video")?.currentTime>t+0.3,before);
      await resumed.evaluate(el=>el.pause());
      if(shots && title==="Typography") await second.screenshot({path:shots+"/wide-player.png"});
      await second.getByRole("button",{name:"Back to library"}).click();
    }
    console.log("YouTube and both course providers resumed on a separately paired viewer.");
  }
  assert.deepEqual(errors, []);
  console.log("Paired over HTTPS, loaded real images and resumed on page two. A separate browser still needs a code.");
} finally { await browser.close(); }


async function checkTimestamp(page,title) {
  const click = name=>page.getByRole("button",{name,exact:true}).click();
  const search=page.getByLabel("Search notebook");
  await click("Notebook");
  await search.fill('"Listen again · '+title+'"');
  const entry=page.locator(".notebook-entry").filter({hasText:"Listen again · "+title});
  await entry.getByRole("button",{name:/Play at 0:02/}).click();
  await page.waitForFunction(()=>Math.abs(document.querySelector("video")?.currentTime-2.5)<0.05);
  assert.ok(await page.locator("video").evaluate(el=>el.paused));
  await click("Back to library");
  await entry.getByRole("button",{name:/Edit bookmark/}).click();
  await page.getByLabel("Note (optional)").fill("Reviewed "+title);
  await click("Save changes");
  await page.getByRole("dialog").waitFor({state:"hidden"});
  await search.fill("Reviewed");
  const reviewed=page.locator(".notebook-entry").filter({hasText:"Reviewed "+title});
  await reviewed.getByRole("button",{name:/Edit bookmark/}).click();
  await click("Remove");
  await click("Remove bookmark");
  await reviewed.waitFor({state:"hidden"});
  await click("Back to Home");
}

async function checkClipping(page) {
  const click = name => page.getByRole("button",{name,exact:true}).click();
  const client = await page.context().newCDPSession(page);
  const touch = (type,x,y) => client.send("Input.dispatchTouchEvent",{
    type, touchPoints:type==="touchEnd" ? [] : [{x,y,id:1}]
  });
  await click("Reading places");
  await page.getByText("Available offline",{exact:true}).waitFor();
  await click("Close reading places");
  await page.context().setOffline(true);
  await page.reload();
  await page.locator('[data-shelf="newspapers"] .library-open').first().click();
  await page.waitForFunction(()=>document.querySelector('[data-testid="newspaper-reader-page-image"]')?.naturalWidth===480);
  await page.getByTestId("newspaper-reader-clip").tap();
  const image = await page.getByTestId("newspaper-reader-page-image").first().boundingBox();
  const x = image.x + image.width*0.2, y = image.y + image.height*0.15;
  await touch("touchStart", x,y);
  await touch("touchMove",x+148,y+145);
  await page.locator(".clip-lens").waitFor({timeout:12000});
  await touch("touchEnd");
  const bottom = page.getByLabel("Adjust bottom right corner");
  await bottom.waitFor();
  const handle = await bottom.boundingBox();
  assert.ok(handle.width>=44 && handle.height>=44);
  const selection = page.locator(".newspaper-clipping-selection");
  const before = await selection.boundingBox();
  await touch("touchStart",handle.x+22,handle.y+22);
  await touch("touchMove",handle.x+62,handle.y+52);
  await page.locator(".clip-lens").waitFor();
  await page.waitForFunction(w=>document.querySelector(".newspaper-clipping-selection").getBoundingClientRect().width>w+20,before.width);
  if(shots) await page.screenshot({path:shots+"/clip-adjust.png"});
  await touch("touchEnd");
  await bottom.press("Shift+ArrowLeft");
  const adjusted = await selection.boundingBox();
  assert.ok(adjusted.width>before.width && adjusted.width<before.width+39);
  const cx = adjusted.x + adjusted.width / 2, cy = adjusted.y + adjusted.height / 2;
  await touch("touchStart",cx,cy);
  await touch("touchMove",cx+24,cy+35);
  await touch("touchEnd");
  const moved = await selection.boundingBox();
  assert.ok(Math.abs(moved.x-adjusted.x-24)<1 && Math.abs(moved.y-adjusted.y-35)<1);
  assert.ok(Math.abs(moved.width-adjusted.width)<1 && Math.abs(moved.height-adjusted.height)<1);
  if(shots) await page.screenshot({path:shots+"/clip-moved.png"});
  await click("Notes & tags");
  await page.getByLabel("Note",{exact:true}).fill("First draft");
  await page.getByLabel("Tags",{exact:true}).fill("Design, 排版");
  await page.getByLabel("Collections",{exact:true}).fill("Reading, Research");
  if(shots) await page.screenshot({path:shots+"/clip-details.png"});
  await click("Keep draft");
  console.log("Keeping the clipping draft.");
  await page.getByTestId("newspaper-clipping-confirm").waitFor({state:"hidden"});
  await page.reload();
  await page.getByLabel("Search home").fill('"First draft"');
  await click("Search this device");
  await page.locator(".library-match").filter({hasText:"Clipping draft"}).tap();
  assert.equal(await page.getByLabel("Note",{exact:true}).inputValue(),"First draft");
  await click("Done");
  await click("Notebook");
  await page.locator(".notebook-entry").filter({hasText:"First draft"}).getByRole("button",{name:/Open draft/}).tap();
  await click("Done");
  await click("Back to Home");
  await page.getByRole("button",{name:/Offline library/}).click();
  await click("Edit");
  await page.waitForFunction(()=>document.querySelector(".clip-draft-page img")?.naturalWidth===480);
  if(shots) await page.screenshot({path:shots+"/clip-review.png"});
  await page.getByLabel("Adjust bottom right corner").press("Shift+ArrowRight");
  assert.equal(await page.getByLabel("Note",{exact:true}).inputValue(),"First draft");
  await page.getByLabel("Note",{exact:true}).fill("Offline revision");
  await click("Done");
  await click("Send to PC");
  await page.locator(".offline-draft").getByText("Waiting to sync").waitFor();
  if(shots) await page.screenshot({path:shots+"/clip-drafts.png"});
  await page.reload();
  // Lose the first acknowledgement after the PC commits the crop.
  await page.evaluate(() => {
    const send = window.fetch;
    window.fetch = async (url, options) => {
      const response = await send(url, options);
      if (String(url).endsWith("/clippings") && response.ok) await new Promise(() => {});
      return response;
    };
  });
  const submission = () => page.waitForResponse(r=>r.url().endsWith("/issue/clippings") && r.request().method()==="POST");
  const sent = submission();
  await page.context().setOffline(false);
  const result = await sent;
  assert.equal(result.status(),200);
  const body = result.request().postDataJSON();
  assert.equal(body.pageId,"issue-A01");
  assert.deepEqual(body.annotation,{noteMarkdown:"Offline revision",tags:["Design","排版"],collections:["Reading","Research"]});
  assert.ok(Math.abs(body.rect.width-adjusted.width/image.width-10/480)<0.01);
  await page.context().setOffline(true);
  await page.reload();
  await page.getByRole("button",{name:/Offline library/}).click();
  await click("View");
  assert.equal(await page.getByLabel("Note",{exact:true}).isEditable(),false);
  await click("Close clipping details");
  await click("Close Offline library");
  const retry = submission();
  await page.context().setOffline(false);
  const confirmed = await retry;
  assert.equal(confirmed.status(),200);
  assert.deepEqual(confirmed.request().postDataJSON(),body);
  await page.getByText(/clipping draft/).waitFor({state:"hidden"});
  console.log("Touch handles, magnification, keyboard adjustment, offline draft edit and lost-reply retry passed.");
}


async function checkOfflineSections(page,png) {
  const click=name=>page.getByRole("button",{name,exact:true}).click();
  const search=page.getByLabel("Search home");
  // Make a long edition with a single repeated image in a disposable browser.
  const pages=Array.from({length:52},(_,i)=>({
    id:i<2 ? "other-A0"+(i+1) : "supplement-"+i,pageNumber:"S"+(i+1),sectionName:"Weekend supplement",
    status:"completed",mediaVersion:1,pixelWidth:480,pixelHeight:640
  }));
  await page.route("**/editions/other/pages",route=>route.fulfill({json:pages}));
  await page.route("**/editions/other/pages/*",route=>route.fulfill({contentType:"image/png",body:Buffer.from(png)}));
  await page.reload();
  await rejectBlobWrites(page);
  await page.locator('[data-shelf="newspapers"] .library-open').nth(1).click();
  await click("Reading places");
  await page.getByText("Available offline",{exact:true}).waitFor();
  assert.equal(await page.evaluate(()=>window.byteCopies),pages.length);
  await click("Close reading places");
  await click("Back to library");
  await page.unroute("**/editions/other/pages");
  await page.unroute("**/editions/other/pages/*");
  await page.context().setOffline(true);
  await page.reload();
  const sent=[];
  page.on("request",r=>{ if (r.url().endsWith("/search")) sent.push(r.url()); });
  await search.fill('"City desk"');
  await click("Search this device");
  await page.getByText("2 matches",{exact:true}).waitFor();
  await search.fill('"Weekend supplement"');
  await click("Search this device");
  await click("Load more matches");
  await page.getByText("52 matches",{exact:true}).waitFor();
  const rows=await page.locator(".library-match > span:last-child > small").allTextContents();
  assert.deepEqual(rows.map(s=>s.split(" · ").at(-1)),pages.map(p=>"Page "+p.pageNumber),
    "Lost, reordered or duplicated a page across offline result batches");
  await page.locator(".library-match").last().click();
  await page.locator(".newspaper-reader-identity > div").getByText(/ · S52/).waitFor();
  await page.waitForFunction(()=>document.querySelector('[data-testid="newspaper-reader-page-image"]')?.naturalWidth===480);
  await click("Back to library");
  await page.context().setOffline(false);
  await page.getByRole("button",{name:"Search all downloads"}).waitFor();
  assert.deepEqual(sent,[],"Reconnect must not submit a local query");
  console.log("Offline search survived a missing OCR pack, paged through 52 sections and kept the query on this device.");
}

async function checkCollections(admin,second) {
  admin.setDefaultTimeout(90000);
  second.setDefaultTimeout(90000);
  const click = name => admin.getByRole("button",{name,exact:true}).click();
  const changed = async name => {
    const reply=admin.waitForResponse(r=>r.url().endsWith("/collections") && r.request().method()==="PUT");
    await click(name);
    const response=await reply;
    assert.equal(response.status(),200);
    await admin.getByRole("dialog").waitFor({state:"hidden"});
    return response.json();
  };
  await click("Open collections");
  await click("New collection");
  await admin.getByLabel("Collection name").fill("Weekend");
  await changed("Create collection");
  await click("New collection");
  assert.equal(await admin.getByLabel("Parent collection").inputValue(),"Weekend");
  await admin.getByLabel("Collection name").fill("Watch and study");
  await click("Add rule");
  await admin.getByLabel("Media type").selectOption("youtube");
  await click("Add rule");
  await admin.getByLabel("Rule field").last().selectOption("tag");
  await admin.getByLabel("Has tag").fill("集錦");
  await admin.getByLabel("Match rules").selectOption("any");
  await changed("Create collection");
  await admin.locator(".collection-item").filter({hasText:"Video 1"}).first().waitFor();
  await admin.getByLabel("Select collection").selectOption("");
  await admin.getByRole("button",{name:/Organize New York/}).first().click();
  await admin.getByLabel("Tags",{exact:true}).fill("Press，集錦");
  await admin.getByLabel("Weekend",{exact:true}).check();
  const catalog=await changed("Save changes");
  const edition=catalog.items.find(item=>item.kind==="newspaper" && item.labels.tags.includes("Press"));
  assert.ok(edition.matches.includes("Watch and study"));
  assert.deepEqual(edition.labels.collections,["Weekend"]);
  assert.ok(!catalog.items.some(item=>item.kind==="clipping"));
  await second.goto(url.origin);
  await second.getByRole("button",{name:"Notebook",exact:true}).click();
  await second.locator(".notebook-entry").filter({hasText:"Study this article"}).waitFor();
  await second.getByRole("button",{name:"Back to Home"}).click();
  await second.getByRole("button",{name:"Open collections",exact:true}).click();
  await second.getByRole("navigation",{name:"Your collections"}).getByRole("button",{name:/Weekend/}).click();
  const results=second.locator(".collection-item");
  await results.filter({hasText:"New York"}).first().waitFor();
  await results.filter({hasText:"Video 1"}).first().waitFor();
  assert.equal(await results.filter({hasText:"New York"}).count(),1,"parent and child matches must not duplicate items");
  if(shots) await second.screenshot({path:shots+"/shared.png"});
  await admin.getByLabel("Select collection").selectOption("Watch and study");
  await click("Edit collection");
  await admin.getByLabel("Collection name").fill("Watch");
  await admin.getByLabel("Match rules").selectOption("all");
  await changed("Save collection");
  assert.equal(await admin.locator(".collection-item").count(),0);
  await click("Edit collection");
  await click("Remove");
  const deleted=await changed("Confirm removal");
  assert.ok(!deleted.collections.some(node=>node.name==="Watch"));
  assert.equal(deleted.items.length,catalog.items.length);
  await click("All shelves");
  console.log("Cross-device nested collections, mixed items, tags, rule updates and non-destructive removal passed.");
}
