import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { preview } from "vite";
import { chromium } from "playwright";

const path = process.env.LIBRARY_TEST_CLIP;
assert.ok(path, "Set LIBRARY_TEST_CLIP to a disposable 45-second MP4.");
const clip = await readFile(path);
const server = await preview({ preview:{ host:"127.0.0.1",port:0 } });
const browser = await chromium.launch({channel:process.env.PLAYWRIGHT_CHANNEL || "chrome"});
const shots = process.env.LIBRARY_SCREENSHOTS;
try {
  const page = await browser.newPage({viewport:{width:844,height:390},hasTouch:true});
  page.setDefaultTimeout(10000);
  const item = {id:"field",title:"Design workshop",kind:"coursera",added:1,issue:null,
    target:null,total:null,position:null,resumed:null,partial:false};
  const tracks = ["Working with long titles and responsive typography in a landscape composition for mobile screens", "Line height and spacing"]
    .map((title,i)=>({id:"part"+i,title,chapter:"Design",src:"/api/library/stream/"+i,position:0,completed:false,captions:null}));
  const notes = [];
  let rejectNotes = false;
  const errors = [];
  page.on("pageerror",error=>errors.push(error.message));
  await page.route("**/api/library/**", route => {
    const request = route.request();
    const url = new URL(request.url()).pathname;
    if (url.endsWith("/home")) return route.fulfill({json:{items:[item],sections:["courses"]}});
    if (url.includes("/stream/")) {
      const range = request.headers().range;
      const start = Number(range?.match(/bytes=(\d+)-/)?.[1] ?? 0);
      return route.fulfill({status:range?206:200,contentType:"video/mp4",body:clip.subarray(start),
        headers:{"Accept-Ranges":"bytes",...(range?{"Content-Range":`bytes ${start}-${clip.length-1}/${clip.length}`}:{})}});
    }
    if (request.method()==="PUT") {
      if (url.endsWith("/notebook")) {
        if (rejectNotes) return route.fulfill({status:503});
        notes.push(request.postDataJSON());
      }
      return route.fulfill({status:204});
    }
    if (url.includes("/play/")) return route.fulfill({json:{tracks,resume:null}});
    return route.fulfill({status:404});
  });
  await page.goto(server.resolvedUrls.local[0]);
  await page.locator(".library-open").first().tap();
  const video = page.locator("video");
  const warning = page.getByRole("button",{name:"Cancel autoplay"});
  const field = page.getByRole("textbox",{name:/Quick note/i});
  await page.waitForFunction(()=>document.querySelector("video")?.readyState>=1);
  await page.locator(".web-track-art span").last().waitFor();
  assert.equal(await page.getByRole("button",{name:"Save note",exact:true}).count(),0);
  for (const [width,height] of [[667,375],[932,430],[844,390]]) {
    await page.setViewportSize({width,height});
    if (shots) await page.screenshot({path:shots+"/video-"+width+".png"});
    const title = page.locator("nav").getByText(tracks[0].title,{exact:true}).first();
    const box = await title.boundingBox();
    const media = await video.boundingBox();
    const input = await field.boundingBox();
    assert.ok(box.x>=media.x+media.width-1 && box.height<=2*await title.evaluate(el=>parseFloat(getComputedStyle(el).lineHeight))+1);
    assert.ok(input.y>=media.y+media.height-1 && input.y+input.height<=height+1,JSON.stringify({input,media,width,height}));
    assert.equal(await page.locator(".web-stage h1").isVisible(),false);
  }
  await video.evaluate(el=>{el.currentTime=5;});
  await field.fill("\u754c".repeat(3000));
  await page.getByText(/This note is too long/).waitFor();
  assert.equal(notes.length,0);
  await field.fill("Check the line spacing");
  const saved = page.getByRole("button",{name:"New note"});
  await saved.waitFor();
  const moment = {kind:item.kind,source:item.id,track:"part0",at:5000};
  assert.deepEqual(notes,[{moment,before:null,note:"Check the line spacing"}]);
  await video.evaluate(el=>{el.currentTime=8;});
  await field.fill("Check the line spacing again");
  await saved.waitFor();
  assert.deepEqual(notes.at(-1),{moment,before:"Check the line spacing",note:"Check the line spacing again"});
  await page.evaluate(()=>document.documentElement.dataset.theme="dark");
  for (const [width,height] of [[390,844],[1366,768],[844,390]]) {
    await page.setViewportSize({width,height});
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
    if (shots) await page.waitForTimeout(300);
    if (shots) await page.screenshot({path:shots+"/player-dark-"+width+".png"});
  }
  await saved.tap();
  assert.equal(await field.inputValue(),"");
  rejectNotes = true;
  await field.fill("Keep this draft");
  await page.locator("nav button").last().tap();
  await page.getByText(/Not saved/).waitFor();
  assert.equal(await video.getAttribute("src"),tracks[0].src);
  assert.equal(await field.inputValue(),"Keep this draft");
  rejectNotes = false;
  await field.fill("Keep this draft too");
  await saved.waitFor();
  await saved.tap();
  await field.fill("Second thought on the paused frame");
  await saved.waitFor();
  assert.equal(notes.at(-1).moment.at,8001);
  await saved.tap();
  async function finish() {
    await field.blur();
    await video.evaluate(async el=>{
      el.addEventListener("ended",()=>{window.endedAt=performance.now();},{once:true});
      el.muted=true;el.currentTime=el.duration-.35;await el.play();});
    await warning.waitFor();
  }
  await finish();
  const overlay = await warning.boundingBox();
  const bounds = await video.boundingBox();
  assert.ok(overlay.y>=bounds.y && overlay.y+overlay.height<=bounds.y+bounds.height);
  if (shots) await page.screenshot({path:shots+"/video-next.png"});
  await warning.tap();
  await page.waitForTimeout(2200);
  assert.equal(await video.getAttribute("src"),tracks[0].src);
  await finish();
  await video.evaluate(el=>{el.currentTime=12;});
  await warning.waitFor({state:"hidden"});
  await finish();
  await page.getByRole("button",{name:"Bookmark this time"}).tap();
  await warning.waitFor({state:"hidden"});
  await page.keyboard.press("Escape");
  await field.fill("Draft for the first lesson");
  await finish();
  await page.getByText(/Next video starts in 1 second/).waitFor();
  await page.waitForFunction(src=>document.querySelector("video")?.getAttribute("src")===src,tracks[1].src);
  assert.ok(await page.evaluate(()=>performance.now()-window.endedAt)>=1950,"Playlist advanced too early");
  await page.waitForFunction(()=>{const video=document.querySelector("video");return !video.paused && video.currentTime>0;});
  assert.equal(await field.inputValue(),"");
  await video.evaluate(el=>{el.currentTime=el.duration-.25;});
  await page.waitForFunction(()=>document.querySelector("video")?.ended);
  await page.waitForTimeout(350);
  assert.equal(await warning.count(),0,"Last item should end without a countdown");
  await page.locator("nav button").first().tap();
  await page.waitForFunction(()=>document.querySelector(".web-stage textarea")?.value==="Draft for the first lesson");
  await field.fill("Final edit before leaving");
  await page.getByRole("button",{name:"Back to library"}).tap();
  await video.waitFor({state:"detached"});
  assert.equal(notes.at(-1).note,"Final edit before leaving");
  assert.equal(notes.at(-1).before,"Draft for the first lesson");
  assert.deepEqual(errors,[]);
  console.log("Landscape title, timestamped note, countdown, cancellation and next-track playback passed.");
} finally { await browser.close(); await server.close(); }
