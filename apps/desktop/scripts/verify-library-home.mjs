import { checkDesktopBook, checkDesktopScan } from "./verify-library-books.mjs";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { preview } from "vite";
import { chromium } from "playwright";

const base = { added: 17000, issue: null, target: null, total: null, position: null, resumed: null, partial: false };
const papers = ["New York", "Los Angeles", "San Francisco", "New Jersey / Pennsylvania", "Chicago", "Seattle / Hawaii", "World Journal Weekly — East"];
const chinese = ["紐約", "洛杉磯", "舊金山", "新賓", "芝加哥", "西雅圖／夏威夷", "世界周刊（美東）"];
const items = [
  ...papers.map((title, i) => ({ ...base, id: "p" + i, kind: "newspaper", title, titleZh:chinese[i], issue: "2026-12-21",
    added: 16000 - i, total: 24, partial: i === 3, position: i === 0 ? 2 : null, resumed: i === 0 ? 99 : null })),
  { ...base, id: "design", title: "The Art of Editorial Design", kind: "linkedin", target: "lesson", resumed: 98, position: 247, total: 480 },
  { ...base, id: "field", title: "A Field Guide to Typography", kind: "coursera" },
  { ...base, id: "film", title: "Inside the Modern Print Shop", kind: "youtube", resumed: 97, position: 365, total: 1200 },
  { ...base, id: "crop", title: "Sunday book review", kind: "clipping" }
];
// Older issues arrive out of order, with a gap and more than twelve editions.
const homeItems = [...items, ...["16","18","20"].flatMap(day =>
  items.slice(0,7).map(item => ({...item, id:item.id+"-"+day, issue:"2026-12-"+day,
    position:null, resumed:null, added:1000})))];
const blank={quote:"",note:"",tags:[],collections:[]};
const notes=[
  {...blank,id:"story",kind:"highlight",item:{...items[0],target:"page-1"},location:"Page A01",
    quote:"The first train arrived before sunrise, bringing the morning papers down from the city.",
    note:"Compare the opening with Sunday’s edition.",tags:["Print","Rail"],collections:["Morning reading"]},
  {...blank,id:"library.moment."+"b".repeat(64),kind:"bookmark",item:items.at(-4),location:"Type and rhythm",
    note:"Look at the space between the headline and the first column.",at:24500},
  {...blank,id:"crop",kind:"clip",item:items.at(-1),location:"Page B05",note:"A short history of the hand press.",tags:["History"]},
  {...blank,id:"library.moment."+"a".repeat(64),kind:"bookmark",item:{...items.at(-3),target:"lecture"},location:"Book covers",at:3600000},
  {...blank,id:"book",kind:"note",item:{...base,kind:"file",id:"atlas",fileType:"pdf",title:"A printer’s atlas"},
    place:{position:16,block:0,offset:0},location:"",note:"The type foundry ".repeat(48)}
];
const matches = {hits:[
  {item:items.at(-3),source:"Type · Letter spacing · en.vtt",before:"Adjust the space between letter pairs with ",matched:"kerning",after:" before you set the line length."},
  {item:items.at(-2),source:"Captions · A tour of the type foundry",before:"In metal type, ",matched:"kerning",after:" began with the shape of the letters."},
  {item:items.at(-1),source:"Clipping note",before:"Compare ",matched:"kerning",after:" across newspaper headlines."}
],next:null,skipped:0};
const catalog = {
  collections:[
    {name:"Reading",parent:null,any:false,rules:[]},
    {name:"Design",parent:"Reading",any:false,rules:[{field:"tag",value:"Print"}]},
    {name:"Watch later",parent:null,any:false,rules:[]}
  ],
  items:items.map(item=>({...item,labels:{
    tags:["p0","design","crop"].includes(item.id)?["Print","排版"]:[],
    collections:item.id==="film"?["Reading","Watch later"]:[]
  },matches:["p0","design","crop"].includes(item.id)?["Design"]:[]}))
};
const manifest = [1,2,3].map(i => ({
  id: "page-" + i, jobId:"p0", pageNumber:"A0" + i, canonicalIndex:i-1,
  status:"completed", pixelWidth:450, pixelHeight:630, mediaVersion:1, mediaUrl:"/api/library/editions/p0/pages/" + i
}));
const browser = await chromium.launch({ channel: process.env.PLAYWRIGHT_CHANNEL || "chrome" });
const server = await preview({ preview: { host:"127.0.0.1", port:0 } });
const url = server.resolvedUrls.local[0];
const shots = process.env.LIBRARY_SCREENSHOTS;

async function check(native) {
  const page = await browser.newPage({viewport:{width:1440,height:900},hasTouch:!native});
  page.setDefaultTimeout(90000);
  const errors = [];
  page.on("pageerror", e => errors.push(e.message));
  let sections = null;
  let newspaperDays;
  const saved = [];
  await page.route("**/api/library/**", route => {
    const req = route.request();
    const path = new URL(req.url()).pathname;
    if (path.endsWith("/home")) return route.fulfill({json:{items:homeItems,sections,newspaperDays}});
    if (path.endsWith("/notebook")) return route.fulfill({json:notes});
    if (path.endsWith("/search")) {
      assert.equal(req.method(),"POST");
      assert.equal(req.postDataJSON().query,"kerning");
      const {offset,skip}=req.postDataJSON();
      if (offset===0) return route.fulfill({json:{hits:[],next:[1,0],skipped:0}});
      assert.deepEqual([offset,skip],[1,0]);
      return route.fulfill({json:matches});
    }
    if (path.endsWith("/collections")) return route.fulfill({json:catalog});
    if (path.endsWith("/sections")) {
      ({sections,newspaperDays} = req.postDataJSON());
      return route.fulfill({status:204});
    }
    if (path.endsWith("/pages")) return route.fulfill({json:manifest});
    if (path.endsWith("/progress")) {
      saved.push(req.postDataJSON().pageId);
      return route.fulfill({json:{lastPageId:req.postDataJSON().pageId,lastPageIndex:1,furthestPageIndex:1,readPageCount:1,updatedAt:100}});
    }
    const index = Number(path.match(/p(\d+)/)?.[1]) || 0;
    const ink = ["#296a80","#a05039","#526949","#365579","#b5853b","#473659","#475e67"][index];
    const lines = Array.from({length:12},(_,n) => '<path d="M24 '+(425+14*n)+'h125m12 0h125m12 0h125" stroke="#746e65" stroke-width="4"/>').join("");
    const art = '<svg xmlns="http://www.w3.org/2000/svg" width="450" height="630"><rect width="450" height="630" fill="#fffdf6"/><text x="24" y="82" font-family="KaiTi,serif" font-weight="bold" font-size="74" fill="#8f291f">世界日報</text><path stroke="#352e26" stroke-width="4" d="M24 108H425"/><text x="24" y="149" font-family="Georgia" font-size="32">World Journal</text><rect x="24" y="174" width="400" height="222" fill="'+ink+'"/><circle cx="'+(99+index*36)+'" cy="260" r="61" fill="#eed7a4"/><path fill="#243442" d="M24 396V314l155 42 65-44 180 36v48Z"/>'+lines+'</svg>';
    return route.fulfill({ contentType:"image/svg+xml",body:art });
  });
  if (native) await page.addInitScript(({ items, manifest, qr, catalog, matches, notes }) => {
    const network = {adapters:[{name:"Wi-Fi",ip:"192.168.1.23"}],devices:[],invite:null,origin:null,address:null};
    const device = {name:"Kitchen iPad", id:"rWj81", expires:Date.now()/1000+86400*180,
      permissions:{newspapers:true, progress:true, layout:false, videos:false, courses:false, clippings:false,clippingNotes:false,mediaNotes:false,createClippings:false,collections:false,files:false,books:false,annotations:false,paperNotes:false,saveOcr:false,searchContent:false,manageCollections:false,playback:false,downloads:false}};
    let folders=[], files=[];
    const copy=(id,name,digest,state="accepted",candidate=null)=>({
      id,name,relative:name,folder:1,digest,itemId:digest,bytes:id===3?45800000:24380000,state,candidate,preferred:false,missing:false
    });
    window.addEventListener("test-pair", () => { network.invite=null; network.devices=[device]; });
    window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
    window.__TAURI_INTERNALS__ = {
      metadata:{currentWindow:{label:"main"},currentWebview:{label:"main",windowLabel:"main"}},
      transformCallback:()=> 1, unregisterCallback:()=>{},
      invoke: async (command, args) => {
        switch(command) {
          case "style_main_window":sessionStorage.setItem("test.titlebar",JSON.stringify(args));return;
          case "bootstrap_state":return {browser_sources:[],has_saved_token:true,persisted_jobs:[],recent_events:[],download_history:[]};
          case "get_library_home":return {items, ...JSON.parse(localStorage.getItem("test.layout") || '{"sections":null}')};
          case "search_library":return args.request.query==="kerning" ? matches : null;
          case "library_notebook":
            if (args.change) sessionStorage.setItem("mock.moment",JSON.stringify(args.change));
            return notes;
          case "library_collections":return catalog;
          case "library_discovery": {
            const edit=args.change;
            const item=files.find(f=>f.id===edit.id);
            if(edit.action==="add"){
              folders=[{id:1,path:"D:\\Reading\\Design workshops",shared:false,scanned:1798502000,skipped:2,...edit}];
              files=[copy(1,"Printmaking 720p.mp4","print"),copy(2,"Workshop copy.mp4","print"),
                copy(3,"Printmaking 1080p.mp4","print-hd","review",1),copy(4,"001.pdf","notes","review"),copy(5,"Booklet.pdf","notes","review")];
            }
            if(edit.action==="link") Object.assign(item,{state:"accepted",candidate:null,itemId:files.find(f=>f.id===edit.candidate).itemId});
            if(edit.action==="separate") Object.assign(item,{itemId:item.digest,preferred:false});
            if(edit.action==="ignore") item.state="ignored";
            if(edit.action==="accept") item.state="accepted";
            if(edit.action==="configure") Object.assign(folders[0],edit);
            if(edit.action==="prefer"){item.preferred=true;files.sort((a,b)=>Number(b.preferred)-Number(a.preferred));}
            if(edit.action==="remove"){folders=[];files=[];}
            return {folders,files};
          }
          case "library_network": {
            const {action,ip,id,permissions} = args.change;
            if (action==="windowsSetup") return {...structuredClone(network),setupSha256:"D345".repeat(16)};
            if (action==="shareSetup") Object.assign(network,{setupSha256:"C215".repeat(16),setupUntil:Date.now()/1000+300});
            if (["stopSetup","stop","invite"].includes(action)) Object.assign(network,{setupSha256:null,setupUntil:null});
            if (action==="start") Object.assign(network,{origin:"https://"+ip+":43621",address:ip,fingerprint:"A1C25FC00E7BB325".repeat(4),expires:Date.now()/1000+31536000});
            if (action==="stop") network.origin=null;
            if (action==="invite") network.invite={code:"01234567",qr,expires:Date.now()/1000+300,full:args.change.full,attempts:4};
            if (action==="cancel") network.invite=null;
            if (action==="update" && id===device.id) device.permissions=permissions;
            if (action==="revoke" && id===device.id) network.devices=[];
            return structuredClone(network);
          }
          case "library_browser":
            if (args.bookmark) sessionStorage.setItem("test.jump",args.bookmark);
            if (args.action !== "status") sessionStorage.setItem("test.browser", args.action);
            return sessionStorage.getItem("test.browser") === "open";
          case "save_library_sections":localStorage.setItem("test.layout",JSON.stringify(args));return;
          case "get_newspaper_cover":return "/api/library/editions/"+args.jobId+"/cover";
          case "get_newspaper_library_item":return {jobId:args.jobId,editionName:"New York",publicationDate:"2026-12-21",lastPageId:"page-2"};
          case "get_newspaper_reader_manifest":return manifest;
          case "newspaper_reading_state": {
            if (args.change?.bookmark === "") sessionStorage.removeItem("mark");
            else if (args.change?.bookmark) sessionStorage.setItem("mark",args.change.bookmark);
            return {bookmark:sessionStorage.getItem("mark"),offer:null,progress:null};
          }
          case "save_newspaper_reading_progress":
            sessionStorage.setItem("saved",args.pageId);
            return {lastPageId:args.pageId,furthestPageIndex:manifest.findIndex(p=>p.id===args.pageId)};
          case "get_newspaper_activity_snapshot":return {jobs:[],batches:[],schedules:[],hasLiveActivity:false,revision:1};
          case "open_coursera_download_folder":sessionStorage.setItem("courseFolder",args.jobId);return "";
          case "list_youtube_history":case "linkedin_list_catalog":return [];
          case "list_youtube_run_videos":sessionStorage.setItem("video",args.request.runId);return [];
          case "linkedin_open_course":sessionStorage.setItem("course",args.courseSlug);throw new Error("Test missing file");
          case "plugin:event|listen":return 1;
          default:return null;
        }
      }
    };
  }, {items:homeItems,manifest,catalog,matches,notes,qr:process.env.LIBRARY_SAMPLE_QR ?
    "data:image/svg+xml;base64,"+await readFile(process.env.LIBRARY_SAMPLE_QR,"base64") :
    "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='174' height='174'/%3E"});
  const button = name => page.getByRole("button",{name,exact:true});
  const order = () => page.locator("[data-shelf]").evaluateAll(els => els.map(el=>el.dataset.shelf));
  await page.goto(url);
  const first = page.locator('[data-shelf="newspapers"] .library-open').first();
  await first.waitFor();
  await page.waitForFunction(() => document.querySelector(".library-paper + img")?.naturalWidth > 0);
  const days = page.locator(".library-day");
  assert.deepEqual(await first.locator(".library-caption strong").allTextContents(),["紐約","New York"]);
  await page.getByLabel("Search home").fill("洛杉磯");
  assert.equal(await page.locator(".library-results button").count(),4);
  assert.deepEqual(await page.locator(".library-results button").first().locator(":scope > span:last-child .edition-name strong").allTextContents(),["洛杉磯","Los Angeles"]);
  await page.getByLabel("Search home").clear();
  assert.deepEqual(await days.locator("h3").allTextContents(), [
    "Monday, Dec 21, 2026NEW","Sunday, Dec 20, 2026","Friday, Dec 18, 2026"
  ]);
  assert.deepEqual(await days.evaluateAll(rows=>rows.map(row=>row.querySelectorAll(".library-open").length)), [7,7,7]);
  const second = days.nth(1);
  await second.locator("h3 button").click();
  assert.equal(await second.locator(".library-open").count(),0);
  await second.locator("h3 button").click();
  assert.equal(await second.locator(".library-open").count(),7);
  if (native) {
    for (let index=0;index<2;index++) {
      await page.waitForFunction(() => {
        const caption=JSON.parse(sessionStorage.getItem("test.titlebar"));
        const style=getComputedStyle(document.documentElement);
        return caption?.section==="" && caption.dark===(document.documentElement.dataset.theme==="dark")
          && caption.colors?.map(rgb=>"rgb("+rgb.join(", ")+")").join("|")===[style.backgroundColor,style.color].join("|");
      });
      await button(/Switch to (day|night) mode/).click();
    }
    await page.emulateMedia({forcedColors:"active"});
    await page.waitForFunction(()=>JSON.parse(sessionStorage.getItem("test.titlebar")).colors===null);
    await page.emulateMedia({forcedColors:"none"});
    await page.waitForFunction(()=>JSON.parse(sessionStorage.getItem("test.titlebar")).colors?.length===2);
  }
  if (!native) {
    const refresh = page.waitForResponse("**/api/library/home");
    await page.evaluate(() => window.dispatchEvent(new Event("focus")));
    await refresh;
  }
  assert.deepEqual(await order(),["newspapers","continue","recent","courses","videos","collections"]);
  for(const width of (native ? [1440,1280,390] : [1440,1024,768,320,390])) {
    await page.setViewportSize({width,height:width===1280 ? 720 : 900});
    await page.evaluate(async () => { await document.fonts.ready; await Promise.all([...document.images].filter(i=>i.getBoundingClientRect().x < innerWidth).map(i=>i.decode().catch(()=>{}))); });
    if (native && width===390) await page.waitForSelector('.lv-shell[data-sidebar-state="collapsed"]');
    await page.waitForTimeout(450);
    assert.ok(await page.locator(".library-home").evaluate(el=>el.scrollWidth<=el.clientWidth+1), "Overflow at "+width);
    if (!native && width < 1024) {
      assert.deepEqual(await order(),["newspapers"]);
      assert.equal(await page.locator('[data-expanded="true"] .library-open').count(),28);
      assert.equal(await page.locator(".library-search-bar button").count(),2);
      assert.equal(await days.count(),0);
      const tabs = page.locator(".library-tabs > div");
      assert.ok(await tabs.evaluate(nav=>nav.scrollHeight === nav.clientHeight), "Shelf tabs must stay inline");
      if (width === 390) {
        const cdp = await page.context().newCDPSession(page);
        async function swipe(from,to,y) {
          for (let i=0;i<=8;i++) await cdp.send("Input.dispatchTouchEvent", {
            type:i ? "touchMove" : "touchStart",touchPoints:[{x:from+(to-from)*i/8,y,id:1}]
          });
          await cdp.send("Input.dispatchTouchEvent",{type:"touchEnd",touchPoints:[]});
        }
        const box = await tabs.boundingBox();
        const drawer = page.getByRole("dialog",{name:"Library menu"});
        await swipe(330,55,box.y+box.height/2);
        await page.waitForFunction(()=>document.querySelector(".library-tabs > div").scrollLeft>80,null,{timeout:3000});
        await swipe(55,330,box.y+box.height/2);
        assert.ok(!await drawer.isVisible(),"Tab swipes must not open the menu");
        await swipe(24,245,320);
        await drawer.waitFor({timeout:3000});
        if (shots) await page.screenshot({path:shots+"/mobile-drawer.png",animations:"disabled"});
        await swipe(224,48,420);
        await drawer.waitFor({state:"hidden",timeout:3000});
        await button("Open library menu").click();
        await drawer.getByRole("button",{name:/^Videos/}).click();
        assert.deepEqual(await order(),["videos"]);
        await drawer.waitFor({state:"hidden"});
        await cdp.detach();
      }
      await button("Courses").click();
      assert.deepEqual(await order(),["courses"]);
      await button("Newspapers").click();
    } else {
      assert.ok(await days.first().locator(".library-caption strong").evaluateAll(labels =>
        labels.every(el=>el.scrollWidth<=el.clientWidth+1 && el.scrollHeight<=el.clientHeight+1)), "Clipped edition name at "+width);
      assert.ok(await days.first().locator(".library-caption .edition-name").evaluateAll(names =>
        names.length === 7 && names.every(name => {
          const [zh,en] = name.children;
          return en.getClientRects()[0].left > zh.getBoundingClientRect().right &&
            parseFloat(getComputedStyle(en).fontSize) < parseFloat(getComputedStyle(zh).fontSize);
        })), "Expected smaller English names to the right at "+width);
      assert.ok(await page.locator(".library-browse").evaluateAll(titles=>titles.every(title=>title.clientHeight<=46)), "Wrapped shelf heading at "+width);
    }
    if(shots) await page.screenshot({path:shots+"/"+(native ? "desktop":"web")+"-"+width+".png",timeout:120000});
    if (!native && (width===1440 || width===390)) {
      for (const theme of ["light","dark"]) {
        assert.equal(await page.locator("html").getAttribute("data-theme"),theme);
        const contrast=await page.evaluate(()=>{
          const style=getComputedStyle(document.documentElement);
          const luminance=name=>{
            const rgb=style.getPropertyValue(name).trim().match(/[a-f0-9]{2}/gi).map(hex=>parseInt(hex,16)/255);
            return rgb.reduce((sum,v,i)=>sum+[.2126,.7152,.0722][i]*(v<=.04045?v/12.92:((v+.055)/1.055)**2.4),0);
          };
          const ratio=(a,b)=>(Math.max(a,b)+.05)/(Math.min(a,b)+.05);
          return ["--text-main","--text-muted","--accent"].map(key=>ratio(luminance(key),luminance("--workspace-bg")));
        });
        assert.ok(contrast.every(v=>v>=4.5),theme+" text contrast "+contrast);
        if (shots && theme==="dark") await page.screenshot({path:shots+"/web-dark-"+width+".png",animations:"disabled"});
        await button("Switch theme").click();
      }
    }
    if (!native && width >= 1024) {
      const nav = page.getByRole("navigation", {name:"Library shelves"});
      assert.deepEqual(await nav.locator("button").evaluateAll(nodes=>nodes.slice(1,4).map(b=>b.textContent.replace(/\d+$/, ""))),["Continue","Collections","Newspapers"]);
      await nav.getByRole("button", {name:/^Courses/}).click();
      assert.deepEqual(await order(), ["courses"]);
      await nav.getByRole("button", {name:"Home"}).click();
    }
  }
  if (!native) {
    await page.setViewportSize({width:1024,height:900});
    await button("Home").click();
  }
  const more = days.first().getByRole("button",{name:/^More /});
  await more.click();
  await page.waitForFunction(()=>document.querySelector(".library-day .library-rail").scrollLeft>20);
  assert.equal(await second.locator(".library-rail").evaluate(rail=>rail.scrollLeft),0);
  await button("View Newspapers shelf").click();
  assert.deepEqual(await order(), ["newspapers"]);
  assert.equal(await page.locator(".library-open").count(),28);
  const grid = page.locator('[data-expanded="true"] .library-rail');
  assert.ok(await grid.evaluate(el => el.scrollWidth <= el.clientWidth + 1));
  if (shots && !native) await page.screenshot({path:shots+"/web-shelf.png"});
  await button("All shelves").click();
  if (!native) await page.setViewportSize({width:390,height:900});
  await button(native ? "View Collections shelf" : "Collections").click();
  const rows=page.locator(".collection-content article");
  await rows.first().waitFor();
  assert.equal(await rows.count(),items.length);
  await page.getByLabel("Select collection").selectOption("Reading");
  assert.equal(await rows.count(),4);
  await page.getByLabel("Filter by tag").selectOption("Print");
  assert.equal(await rows.count(),3);
  await page.getByLabel("Search collections").fill("review");
  assert.equal(await rows.count(),1);
  await page.getByLabel("Search collections").fill("");
  await page.getByLabel("Filter by tag").selectOption("");
  for(const width of [320,768,1440]) {
    await page.setViewportSize({width,height:880});
    await page.waitForTimeout(350);
    assert.ok(await page.locator(".library-home").evaluate(el=>el.scrollWidth<=el.clientWidth+1),"Collection overflow at "+width);
    if(shots) await page.screenshot({path:shots+"/"+(native?"native":"web")+"-collections-"+width+".png"});
  }
  await page.getByRole("navigation",{name:"Your collections"}).getByRole("button",{name:/Design/}).click();
  assert.equal(await rows.count(),3);
  await button("New collection").click();
  assert.equal(await page.getByLabel("Parent collection").inputValue(),"Design");
  await page.getByLabel("Collection name").fill("Essays");
  await button("Add rule").click();
  await button("Add rule").click();
  await page.getByLabel("Rule field").last().selectOption("title");
  await page.getByLabel("Title contains").fill("Transit");
  for(const width of [1440,320,390]) {
    await page.setViewportSize({width,height:900});
    const dialog=page.getByRole("dialog");
    assert.ok(await dialog.evaluate(el=>el.scrollWidth<=el.clientWidth+1),"Rule editor overflow at "+width);
    if(shots && !native) await page.screenshot({path:shots+"/rules-"+width+".png"});
  }
  await button("Cancel").click();
  await button("All shelves").click();
  await page.locator('[data-shelf="newspapers"] .library-preview').first().click();
  await button("Organize").click();
  await page.getByRole("dialog",{name:"Organize item"}).waitFor();
  assert.equal(await page.getByLabel("Tags",{exact:true}).inputValue(),"Print, 排版");
  if(shots && !native) await page.screenshot({path:shots+"/organize.png"});
  await button("Cancel").click();
  await button("All shelves").click();
  console.log("Collections, nested membership, tags, rules and preview passed",native?"desktop":"web");
  if (native) {
    await button("Library folders").click();
    const panel=page.locator(".folder-page");
    const tab=name=>panel.getByRole("button",{name});
    await tab("Add folder").click();
    assert.ok(!await page.getByLabel("Automatically add recognized files").isChecked());
    await page.getByLabel("Automatically add recognized files").check();
    await button("Choose folder and scan").click();
    await panel.getByText(/Desktop only/).waitFor();
    await tab("Settings").click();
    assert.ok(!await page.getByLabel("Show this folder on the web").isChecked());
    await page.getByLabel("Show this folder on the web").check();
    await button("Save settings").click();
    await panel.getByText(/Shared on web/).waitFor();
    await tab("Scan now").click();
    await tab(/Review Inbox 3/).click();
    await panel.getByText(/2 identical copies found/).first().waitFor();
    for(const width of [320,768,1440]){
      await page.setViewportSize({width,height:840});
      await page.waitForTimeout(450);
      assert.ok(await panel.evaluate(el=>el.scrollWidth<=el.clientWidth+1),"Inbox overflow at "+width);
      if(shots) await page.screenshot({path:shots+"/review-"+width+".png"});
    }
    await tab("Link versions").click();
    await tab("Ignore").filter({hasText:/^Ignore$/}).first().click();
    await tab("Add to library").click();
    await panel.getByText("Nothing to review").waitFor();
    await tab(/Ignored 1/).click();
    await tab("Add to library").click();
    await tab(/Copies 2/).click();
    const versions=panel.locator("article").filter({hasText:"720p"});
    await versions.getByText("Linked versions · 3").waitFor();
    await versions.locator(".folder-row").filter({hasText:"1080p"}).getByRole("button",{name:"Use this copy"}).click();
    await versions.locator(".folder-row").first().getByText("Printmaking 1080p.mp4",{exact:true}).waitFor();
    if(shots) await page.screenshot({path:shots+"/copies.png"});
    await tab("Unlink version").click();
    await versions.getByText("Identical copies · 2").waitFor();
    await tab(/Files 3/).click();
    await button("Read").click();
    await page.getByRole("alert").filter({hasText:"Couldn’t open this book"}).waitFor();
    await button("Show in folder").waitFor();
    await button("Back to library").click();
    await button("Read").waitFor();
    await tab(/Folders 1/).click();
    await tab("Settings").click();
    await button("Remove folder").click();
    await button("Confirm removal").click();
    await panel.getByText("Choose your first folder").waitFor();
    await tab("Home").click();
    console.log("Folder controls, Review Inbox, preferred copies, ignored files and safe removal passed");
    await button("Browser access").click();
    await button("Open in browser").click();
    await button("Stop access").click();
    await page.getByText("Browser access is off.").waitFor();
    assert.equal(await page.evaluate(()=>sessionStorage.getItem("test.browser")), "stop");
    const dialog = page.getByRole("dialog");
    assert.ok(await dialog.evaluate(el=>el.scrollWidth <= el.clientWidth+1));
    assert.equal(await button("Save Windows setup").count(),0);
    assert.equal(await button("Share setup for 5 minutes").count(),0);
    await button("Start sharing").click();
    await button("Share setup for 5 minutes").click();
    await dialog.getByText("http://192.168.1.23:43621/",{exact:true}).waitFor();
    await dialog.getByText("C215".repeat(16)).waitFor();
    await dialog.getByText(/Get-FileHash/).waitFor();
    assert.ok(await dialog.evaluate(el=>el.scrollWidth <= el.clientWidth+1));
    if (shots) await page.screenshot({path:shots+"/network-share-setup.png"});
    await button("Stop setup download").click();
    assert.equal(await dialog.getByText(/^http:\/\//).count(),0);
    await button("Save Windows setup").click();
    await dialog.getByText("Setup file saved").waitFor();
    await dialog.getByText("D345".repeat(16)).waitFor();
    assert.ok(await dialog.evaluate(el=>el.scrollWidth <= el.clientWidth+1));
    await dialog.getByText("Certificate and manual setup").click();
    await button("Export certificate").waitFor();
    assert.ok(await dialog.evaluate(el=>el.scrollWidth <= el.clientWidth+1));
    await dialog.getByText("Certificate and manual setup").click();
    await page.setViewportSize({width:1280,height:720});
    if (shots) await page.screenshot({path:shots+"/network-setup.png"});
    const fullAccess = dialog.getByLabel("Full library access");
    assert.ok(await fullAccess.isChecked());
    await dialog.getByText(/start or cancel downloads/).waitFor();
    await button("Share setup for 5 minutes").click();
    await button("Pair device").click();
    await page.getByText("0123 4567").waitFor();
    await dialog.getByText(/4 attempts left/).waitFor();
    await dialog.getByText("Full library access including downloads").waitFor();
    assert.equal(await button("Stop setup download").count(),0);
    assert.equal(await button("Save Windows setup").count(),0);
    await page.getByAltText("Scan to pair with LinkedVault").evaluate(el=>el.decode());
    if (shots) await page.screenshot({path:shots+"/network-invite.png"});
    await button("Cancel pairing").click();
    await fullAccess.uncheck();
    await button("Pair device").click();
    await dialog.getByText("Newspapers and reading progress only").waitFor();
    await button("Cancel pairing").waitFor();
    await page.evaluate(()=>{
      window.dispatchEvent(new Event("test-pair"));
      window.dispatchEvent(new Event("focus"));
    });
    await button("Cancel pairing").waitFor({state:"hidden",timeout:1800});
    await page.getByText(/Kitchen iPad/).click();
    assert.ok(await fullAccess.isChecked());
    assert.ok(!await page.getByLabel(/Add and manage downloads/).isChecked());
    await page.getByLabel("Browse courses").check();
    assert.ok(await page.getByLabel(/Manage shared collections/).isDisabled());
    assert.ok(!await page.getByLabel(/Search downloaded text/).isChecked());
    await page.getByLabel(/Search downloaded text/).check();
    assert.ok(await page.getByLabel(/Read shared PDFs/).isDisabled());
    await page.getByLabel(/Browse files in shared folders/).check();
    await page.getByLabel(/Read shared PDFs/).check();
    await page.getByLabel(/Read and edit book highlights/).check();
    await page.getByLabel(/Read and edit newspaper text/).check();
    await page.getByLabel(/Save and replace recognized/).check();
    await page.getByLabel(/Browse shared collections/).check();
    await page.getByLabel(/Manage shared collections/).check();
    await page.getByLabel(/Sync reading/).uncheck();
    await button("Save permissions").click();
    await page.waitForFunction(()=>document.querySelector(".access-device button:last-child")?.disabled);
    if (shots) await page.screenshot({path:shots+"/network-permissions.png"});
    await button("Stop sharing").click();
    await page.keyboard.press("Escape");
    await button("Browser access").click();
    await page.getByText(/Kitchen iPad/).click();
    assert.ok(await page.getByLabel("Browse courses").isChecked());
    assert.ok(await page.getByLabel(/Manage shared collections/).isChecked());
    assert.ok(await page.getByLabel(/Search downloaded text/).isChecked());
    assert.ok(await page.getByLabel(/Browse files in shared folders/).isChecked());
    assert.ok(await page.getByLabel(/Read shared PDFs/).isChecked());
    assert.ok(await page.getByLabel(/Read and edit book highlights/).isChecked());
    assert.ok(await page.getByLabel(/Read and edit newspaper text/).isChecked());
    assert.ok(await page.getByLabel(/Save and replace recognized/).isChecked());
    assert.ok(!await page.getByLabel(/Sync reading/).isChecked());
    await button("Revoke access").click();
    await button("Confirm revoke").click();
    await page.getByText(/Kitchen iPad/).waitFor({state:"hidden"});
    await page.setViewportSize({width:390,height:900});
    await page.keyboard.press("Escape");
  } else {
    await button("Switch theme").click();
    const theme = await page.locator("html").getAttribute("data-theme");
    await page.reload();
    await first.waitFor();
    assert.equal(await page.locator("html").getAttribute("data-theme"), theme);
    await button("Switch theme").click();
  }
  await page.emulateMedia({reducedMotion:"reduce"});
  await first.focus();
  assert.equal(await first.locator(".library-face").evaluate(el=>getComputedStyle(el).transform),"none");
  await page.locator('[data-shelf="newspapers"] .library-preview').first().click();
  await page.getByRole("dialog").waitFor();
  await page.keyboard.press("Escape");
  assert.deepEqual(saved,[]);
  assert.equal(await page.evaluate(()=>sessionStorage.getItem("saved")),null);
  await first.click();
  await page.locator(".newspaper-reader").waitFor();
  await page.locator(".newspaper-reader-identity > div").getByText(/ · A02/).waitFor({timeout:15000}).catch(async error => {
    console.error({native, header:await page.locator(".newspaper-reader-header").textContent(), errors});
    throw error;
  });
  assert.deepEqual(await page.locator(".newspaper-reader-identity > div .edition-name strong").allTextContents(),["紐約","New York"]);
  const slider = page.getByRole("slider", {name:"Jump to newspaper page"});
  if (native) {
    const viewport=page.viewportSize();
    await page.evaluate(() => window.dispatchEvent(new Event("blur")));
    await page.waitForFunction(() => sessionStorage.getItem("saved") === "page-2");
    await button("Bookmark A02").click();
    assert.equal(await button("Remove bookmark").getAttribute("data-marked"), "true");
    assert.equal(await page.locator(".reading-places[open]").count(), 0);
    await button("Remove bookmark").click();
    assert.equal(await button("Bookmark A02").getAttribute("data-marked"), "false");
    assert.equal(await page.evaluate(()=>sessionStorage.getItem("mark")), null);
    const selectPage = page.getByLabel("Select newspaper page");
    await selectPage.selectOption("0");
    await button("Bookmark A01").click();
    await button("Remove bookmark").waitFor();
    await selectPage.selectOption("1");
    await page.evaluate(() => window.dispatchEvent(new Event("blur")));
    await page.waitForFunction(() => sessionStorage.getItem("saved") === "page-2");
    await button("Move bookmark to A02").click();
    await button("Remove bookmark").waitFor();
    await button("Reading places").click();
    assert.deepEqual(await page.locator(".reading-places .edition-name strong").allTextContents(),["紐約","New York"]);
    await button("Go to bookmark · A02").waitFor();
    // Bookmark responses omit the newer page progress in this fixture.
    await button("Furthest page · A02").waitFor({timeout:5000});
    for (const width of [320,768,1440]) {
      await page.setViewportSize({width,height:800});
      assert.ok(await page.locator(".reading-places").evaluate(el=>el.scrollWidth<=el.clientWidth+1));
      assert.ok(await page.locator(".newspaper-reader-header").evaluate(el=>el.scrollWidth<=el.clientWidth+1));
    }
    await page.setViewportSize(viewport);
    await page.keyboard.press("Escape");
    assert.equal(await page.evaluate(()=>sessionStorage.getItem("mark")),"page-2");
  } else {
    const viewport=page.viewportSize();
    for (const width of [320,390,768,1280]) {
      await page.setViewportSize({width,height:844});
      const header=page.locator(".newspaper-reader-header");
      assert.ok(await header.evaluate(el=>el.scrollWidth<=el.clientWidth+1),"Touch reader overflow at "+width);
      const size=await button(width<=1000?"Reader tools":"Page text").boundingBox();
      await page.waitForFunction(() => {
        const page = document.querySelector(".newspaper-reader-page");
        const canvas = document.querySelector(".newspaper-reader-canvas");
        const active = canvas.querySelector('[data-index="1"]');
        return active && Math.abs(active.getBoundingClientRect().top - canvas.getBoundingClientRect().top) < 2
          && Math.abs(page.clientWidth - (canvas.clientWidth - 16)) < 2
          && Math.abs(canvas.scrollTop - (page.clientWidth * 1.4 + 2)) < 3;
      }, null, {timeout:5000}).catch(async error => {
        console.error("Reader resize",width,await page.locator(".newspaper-reader-canvas").evaluate(el=>({
          width:el.clientWidth,height:el.clientHeight,scroll:el.scrollTop,total:el.scrollHeight,
          header:document.querySelector(".newspaper-reader-identity").innerText,
          pages:[...el.querySelectorAll(".newspaper-reader-page")].map(p=>[p.clientWidth,p.getBoundingClientRect().y])
        })));
        throw error;
      });
      assert.match(await page.locator(".newspaper-reader-identity").innerText(), /A02/, "Rotation changed the reading position");
      if (width===390) {
        if (shots) await page.screenshot({path:shots+"/reader-mobile.png"});
        const image = page.locator('.newspaper-reader-page[data-index="1"] img');
        const initial = await image.boundingBox();
        const layer = page.locator(".newspaper-reader-virtual");
        const x = 291, y = 192;
        await page.emulateMedia({reducedMotion:"no-preference"});
        // Start in the pointer event so a delayed test runner cannot miss the transition.
        const samples = await image.evaluateHandle((img, {initial,x,y}) => {
          const frames = [];
          const sample = () => {
            const box = img.getBoundingClientRect();
            const scale = box.width / initial.width;
            frames.push([scale, box.x + (x-initial.x)*scale - x, box.y + (y-initial.y)*scale - y]);
            if (img.closest(".newspaper-reader-virtual").getAnimations().length && frames.length < 180) {
              requestAnimationFrame(sample);
            }
          };
          window.addEventListener("pointerup", () => requestAnimationFrame(sample), {once:true});
          return frames;
        }, {initial,x,y});
        await page.touchscreen.tap(x,y);
        await layer.evaluate(el=>Promise.all(el.getAnimations().map(a=>a.finished)));
        const frames = await samples.jsonValue();
        await samples.dispose();
        assert.ok(frames.some(([scale])=>scale>1 && scale<2),"Tap zoom skipped the transition");
        assert.ok(frames.every(([,dx,dy])=>Math.hypot(dx,dy)<3),JSON.stringify(frames));
        assert.ok(Math.abs((await image.boundingBox()).width / initial.width - 2)<.01);
        await page.emulateMedia({reducedMotion:"reduce"});
        await page.touchscreen.tap(x,y);
        assert.equal(await layer.evaluate(el=>el.getAnimations().length),0);
        assert.ok(Math.abs((await image.boundingBox()).width - initial.width)<1);
        const cdp = await page.context().newCDPSession(page);
        const track = await slider.boundingBox();
        const touch = (type, fraction) => cdp.send("Input.dispatchTouchEvent", {type,
          touchPoints:fraction == null ? [] : [{x:track.x + track.width/2, y:track.y + track.height*fraction}]});
        await touch("touchStart", .5);
        await touch("touchMove", .96);
        await slider.locator("output").filter({hasText:"A03"}).waitFor({timeout:3000});
        if (shots) await page.screenshot({path:shots+"/reader-scrub.png"});
        assert.equal(await page.getByLabel("Select newspaper page").inputValue(), "1", "Preview moved the reader");
        await touch("touchCancel");
        await slider.locator("output").waitFor({state:"detached",timeout:3000});
        await cdp.detach();
        await button("Reader tools").tap();
        await button("Page text").waitFor();
        if (shots) await page.screenshot({path:shots+"/reader-mobile-tools.png"});
        await page.keyboard.press("Escape");
        await button("Page text").waitFor({state:"hidden"});
        assert.ok(await header.isVisible(),"Dismissing tools must keep the reader open");
      }
      assert.ok(size.width>=40 && size.height>=40,"Reader tool touch target at "+width);
      assert.ok((await header.boundingBox()).height<=64,"Reader controls should fit one row at "+width);
    }
    await page.setViewportSize(viewport);
  }
  await button("Back to library").click();
  await first.waitFor();
  if (native) assert.equal(await page.evaluate(()=>sessionStorage.getItem("saved")), "page-2");
  else assert.deepEqual(saved, ["page-2"]);
  await page.waitForFunction(()=>document.activeElement === document.querySelector('[data-shelf="newspapers"] .library-open'));
  if (!native) {
    // Hold the first reply while the user moves back a page, blurs and closes.
    await page.setViewportSize({width:1280,height:720});
    const reply = Promise.withResolvers();
    const writes = [];
    await page.route("**/editions/p0/progress", async route => {
      writes.push(route.request().postDataJSON().pageId);
      if (writes.length > 1) return route.fallback();
      await reply.promise;
      return route.fulfill({status:503});
    });
    const pending = page.waitForRequest("**/editions/p0/progress");
    await first.click();
    await pending;
    await page.getByLabel("Select newspaper page").selectOption("0");
    await page.locator(".newspaper-reader-identity > div").getByText(/ · A01/).waitFor({timeout:8000});
    await page.evaluate(() => window.dispatchEvent(new Event("blur")));
    await button("Back to library").click();
    assert.deepEqual(writes, ["page-2"], "newer page overtook an outstanding save");
    assert.equal(await page.locator(".newspaper-reader").count(), 1, "close skipped the outstanding save");
    reply.resolve();
    await first.waitFor();
    assert.deepEqual(writes, ["page-2", "page-2", "page-1"]);
  }
  // Select another page between manifest render and the first resume frame.
  await first.evaluate(button => {
    const observer = new MutationObserver(() => {
      const select = document.querySelector(".newspaper-reader-page-select");
      if (select?.value !== "1" || !select.options[2]) return;
      observer.disconnect();
      select.value = "2";
      select.dispatchEvent(new Event("change", {bubbles:true}));
    });
    observer.observe(document.body, {childList:true, subtree:true});
    button.click();
  });
  await page.waitForFunction(() => {
    const image = document.querySelector('img[alt="Page A03"]');
    return image?.naturalWidth > 0 && image.getBoundingClientRect().top < innerHeight / 2;
  });
  await page.locator(".newspaper-reader-identity > div").getByText(/ · A03/).waitFor();
  await button("Back to library").click();
  await first.waitFor();
  assert.equal(native ? await page.evaluate(()=>sessionStorage.getItem("saved")) : saved.at(-1), "page-3");
  await page.getByLabel("Search home").fill("typography");
  assert.equal(await page.locator(".library-results button").count(),1);
  const searchBox=page.getByLabel("Search home");
  await searchBox.fill("kerning");
  assert.equal(await page.locator(".library-match").count(),0);
  if(native) await searchBox.press("Enter");
  else await button("Search all downloads").click();
  await page.locator(".library-match").first().waitFor();
  assert.deepEqual(await page.locator(".library-match mark").allTextContents(), ["kerning","kerning","kerning"]);
  for (const width of [320,768,1440]) {
    await page.setViewportSize({width,height:850});
    await page.waitForTimeout(450);
    assert.ok(await page.locator(".library-home").evaluate(el=>el.scrollWidth<=el.clientWidth+1),"Search overflow at "+width);
    if (!native && width===320) assert.ok(await searchBox.evaluate(input=>input.clientWidth>=180), "Narrow search field at "+width);
    if(shots) await page.screenshot({path:shots+"/"+(native?"native":"web")+"-search-"+width+".png"});
  }
  await button("Back to Home matches").click();
  assert.equal(await searchBox.inputValue(),"kerning");
  await searchBox.press("Escape");
  await first.waitFor();
  await button("Notebook").click();
  const entry=page.locator(".notebook-entry");
  await page.getByText("5 entries",{exact:true}).waitFor();
  for (const width of [320,390,768,1280,1440]) {
    await page.setViewportSize({width,height:850});
    await page.waitForTimeout(380);
    assert.ok(await page.locator(".library-home, .notebook, .notebook-entry").evaluateAll(els=>
      els.every(el=>el.scrollWidth<=el.clientWidth+1)),"Notebook overflow at "+width);
    if (shots) await page.screenshot({path:shots+"/"+(native?"desktop":"web")+"-notebook-"+width+".png"});
    if (!native && [390,1280].includes(width)) {
      await button("Switch theme").click();
      if (shots) await page.screenshot({path:shots+"/dark-notebook-"+width+".png",animations:"disabled"});
      await button("Switch theme").click();
    }
  }
  await button("Show more").click();
  await button("Show less").click();
  await page.locator(".notebook-filters").getByText("Notes",{exact:true}).click();
  assert.equal(await entry.count(),4);
  const filter=page.getByLabel("Search notebook");
  await filter.fill('Rail "morning papers"');
  assert.equal(await entry.count(),1);
  const prior=native ? await page.evaluate(()=>sessionStorage.getItem("saved")) : saved.length;
  await entry.getByRole("button",{name:/Open source/}).click();
  await page.locator(".newspaper-reader-identity > div").getByText(/ · A01/).waitFor();
  await button("Back to library").click();
  await filter.waitFor();
  assert.equal(native ? await page.evaluate(()=>sessionStorage.getItem("saved")) : saved.length,prior);
  await filter.fill(".*");
  assert.equal(await entry.count(),0);
  await filter.press("Escape");
  await button("Bookmarks").click();
  assert.equal(await entry.count(),2);
  if (native) {
    await page.getByRole("button",{name:/Play in browser at 1:00:00/}).click();
    await page.waitForFunction(()=>!!sessionStorage.getItem("test.jump"));
    assert.equal(await page.evaluate(()=>sessionStorage.getItem("test.jump")),notes[3].id);
  }
  await button("Back to Home").click();
  await first.waitFor();
  await page.getByLabel("Search home").clear();
  if (!native) await page.setViewportSize({width:320,height:640});
  await button("Customize home").click();
  await button("Move Continue up").click();
  const newspaperToggle = page.getByRole("checkbox",{name:"Newspapers",exact:true});
  await newspaperToggle.uncheck();
  assert.ok(await page.getByLabel("Newspaper view").isDisabled());
  await newspaperToggle.check();
  await page.getByLabel("Newspaper view").selectOption("2");
  assert.ok(await page.getByRole("dialog").evaluate(el=>el.scrollWidth<=el.clientWidth+1));
  if (shots) await page.screenshot({path:shots+"/"+(native?"desktop":"web")+"-customize.png"});
  await page.getByRole("checkbox",{name:"Videos"}).uncheck();
  const layoutReply = Promise.withResolvers();
  if (!native) await page.route("**/library/sections", async route => {
    await layoutReply.promise;
    return route.fallback();
  }, {times:1});
  await button("Save layout").click();
  if (!native) {
    await page.keyboard.press("Escape");
    assert.ok(await page.getByRole("dialog").isVisible(), "dismissed a layout while saving");
    layoutReply.resolve();
  }
  await page.getByRole("dialog").waitFor({state:"hidden"});
  await page.reload();
  await first.waitFor();
  if (!native) {
    assert.deepEqual(await order(),["newspapers"]);
    assert.equal(await button("Videos").count(),0);
    await page.setViewportSize({width:1440,height:900});
    await days.first().waitFor();
  }
  assert.deepEqual(await order(),["continue","newspapers","recent","courses","collections"]);
  assert.equal(await days.count(),2);
  await button("Customize home").click();
  await page.getByLabel("Newspaper view").selectOption("0");
  await button("Save layout").click();
  await page.getByRole("dialog").waitFor({state:"hidden"});
  assert.equal(await days.count(),0);
  assert.equal(await page.locator('[data-shelf="newspapers"] .library-open').count(),12);
  await button("Customize home").click();
  await button("Restore defaults").click();
  await button("Save layout").click();
  await page.getByRole("dialog").waitFor({state:"hidden"});
  assert.equal(await days.count(),3);
  if (!native) await page.setViewportSize({width:1440,height:900});
  assert.deepEqual(await order(),["newspapers","continue","recent","courses","videos","collections"]);
  if (native) {
    await page.setViewportSize({width:1440,height:900});
    await checkDesktopBook(page);
    await checkDesktopScan(page);
    await page.setViewportSize({width:1440,height:900});
    // Route directly by stable IDs. Unavailable media must leave the sidebar usable.
    await page.locator('[data-shelf="courses"]').getByRole("button",{name:/^Open A Field/}).click();
    await page.waitForFunction(()=>sessionStorage.getItem("courseFolder")==="field");
    await page.locator('[data-shelf="continue"]').getByRole("button",{name:/^Open Inside/}).click();
    await page.waitForFunction(()=>sessionStorage.getItem("video")==="film");
    await button("Home").click();
    await page.locator('[data-shelf="continue"]').getByRole("button",{name:/^Open The Art/}).click();
    await page.waitForFunction(()=>sessionStorage.getItem("course")==="design");
    await button("Home").click();
    await page.evaluate(() => {
      const original = window.__TAURI_INTERNALS__.invoke;
      const reply = Promise.withResolvers();
      window.releaseSave = reply.resolve;
      window.lessonWrites = [];
      window.__TAURI_INTERNALS__.invoke = async (command, args) => {
        if (command === "linkedin_open_course") return {
          course:"design", title:"Design", chapters:[{title:"Basics",videos:[{
            video:"lesson", title:"Lesson", durationMs:120000, mediaUrl:"/test.mp4",
            progress:{positionMs:0,durationMs:120000,completedAt:null}
          }]}]
        };
        if (command !== "linkedin_save_progress") return original(command, args);
        window.lessonWrites.push(args.tick.positionMs);
        if (window.lessonWrites.length === 1) await reply.promise;
        return {...args.tick, completedAt:null};
      };
    });
    await page.locator('[data-shelf="continue"]').getByRole("button",{name:/^Open The Art/}).click();
    const player = page.locator(".linkedin-player-video");
    await player.evaluate(media => {
      Object.defineProperty(media, "duration", {value:120});
      Object.defineProperty(media, "currentTime", {value:0,writable:true});
      media.play = async () => {};
      media.dispatchEvent(new Event("loadedmetadata"));
      for (const time of [20, 10]) {
        media.currentTime = time;
        media.dispatchEvent(new Event("pause"));
      }
    });
    await page.locator(".linkedin-player-back").click();
    assert.deepEqual(await page.evaluate(()=>window.lessonWrites), [20000], "overlapping lesson saves");
    assert.equal(await player.count(), 1, "Back did not wait for progress");
    await page.evaluate(()=>window.releaseSave());
    await player.waitFor({state:"detached"});
    assert.deepEqual(await page.evaluate(()=>window.lessonWrites), [20000, 10000]);
    await button("Home").click();
    await button("Notebook").click();
    await page.getByRole("button",{name:/Play at 0:24/}).click();
    assert.equal(await player.evaluate(media=>{
      Object.defineProperty(media,"duration",{value:120});
      Object.defineProperty(media,"currentTime",{value:0,writable:true});
      media.play=async()=>{ window.lessonWrites.push(-1); };
      media.dispatchEvent(new Event("loadedmetadata"));
      media.dispatchEvent(new Event("timeupdate"));
      return media.currentTime;
    }),24.5);
    await button("Bookmark this time").click();
    await page.getByLabel("Note (optional)").fill("Keep this detail");
    await button("Save bookmark").click();
    await page.getByRole("dialog").waitFor({state:"hidden"});
    assert.deepEqual(await page.evaluate(()=>JSON.parse(sessionStorage.getItem("mock.moment"))),
      {moment:{kind:"linkedin",source:"design",track:"lesson",at:24500},before:null,note:"Keep this detail"});
    await page.locator(".linkedin-player-back").click();
    await player.waitFor({state:"detached"});
    assert.deepEqual(await page.evaluate(()=>window.lessonWrites),[20000,10000],"A preview overwrote the lesson position");
    await button("Home").click();
    await page.evaluate(item=>{
      const invoke=window.__TAURI_INTERNALS__.invoke;
      window.videoWrites=[];
      window.__TAURI_INTERNALS__.invoke=async (command,args)=>{
        if (command==="library_notebook" && !args.change) return [item];
        if (command==="list_youtube_run_videos") return [{
          occurrenceId:"scene",ordinal:0,title:"Intro",videoId:"print",mediaUrl:"/test.mp4",subtitlesUrl:null,
          available:true,unavailableReason:null,positionSeconds:40,durationSeconds:120,completed:false
        }];
        if (command==="save_youtube_playback_progress") window.videoWrites.push(args.request.positionSeconds);
        return invoke(command,args);
      };
    },{...notes[1],item:{...items.at(-2),target:"scene"},at:0});
    await button("Notebook").click();
    await page.getByRole("button",{name:/Play at 0:00/}).click();
    assert.equal(await player.evaluate(media=>{
      Object.defineProperty(media,"readyState",{value:2});
      Object.defineProperty(media,"duration",{value:120});
      Object.defineProperty(media,"currentTime",{value:40,writable:true});
      media.play=async()=>{ window.videoWrites.push(-1); };
      media.dispatchEvent(new Event("loadedmetadata"));
      media.dispatchEvent(new Event("timeupdate"));
      return media.currentTime;
    }),0);
    await button("Bookmark this time").click();
    await page.getByLabel("Note (optional)").fill("Do not save");
    await page.keyboard.press("Escape");
    await page.getByRole("dialog").waitFor({state:"hidden"});
    await button("Close player").click();
    await player.waitFor({state:"detached"});
    assert.deepEqual(await page.evaluate(()=>window.videoWrites),[],"YouTube bookmark preview must not autoplay or write");
    await button("Home").click();
    await button("Add").click();
    await page.getByRole("dialog").getByRole("button",{name:"World Journal"}).click();
    await page.locator(".newspaper-download").waitFor();
  } else {
    assert.equal(await page.locator(".lv-sidebar").count(),0);
    await page.route("**/api/library/home", route => route.fulfill({json:{items:[],sections:null}}));
    await page.reload();
    await page.getByText("Your library starts here").waitFor();
    await button("Open collections").waitFor();
    assert.equal(await page.locator("[data-shelf]").count(),0);
    await page.unroute("**/api/library/home");
    // A read-only browser must not even attempt progress saves on close.
    const before = saved.length;
    let allowCollections=true, allowCrop=false;
    await page.route("**/api/library/home", route => route.fulfill({json:{
      items:[{...items[0], titleZh:undefined, position:null, resumed:null}],sections:["newspapers"],
      permissions:{newspapers:true,layout:false,progress:false,videos:false,courses:false,clippings:false,clippingNotes:false,mediaNotes:false,createClippings:allowCrop,collections:allowCollections,files:false,books:false,annotations:false,paperNotes:false,saveOcr:false,searchContent:false,manageCollections:false,playback:false,downloads:false}
    }}));
    await page.setViewportSize({width:390,height:844});
    await page.reload();
    await searchBox.fill("New York");
    await button("Search all titles").waitFor();
    assert.equal(await button("Search all downloads").count(),0);
    await searchBox.clear();
    await button("Open collections").click();
    await page.getByLabel("Select collection").selectOption("Design");
    await page.getByText("Smart rule",{exact:true}).click();
    await page.getByText("Has tag · Print",{exact:true}).waitFor();
    assert.equal(await button("New collection").count(),0);
    assert.equal(await button("Edit collection").count(),0);
    assert.equal(await page.locator(".collection-content article > button[title='Organize']").count(),0);
    allowCollections=false;
    await page.reload();
    await first.waitFor();
    assert.equal(await button("Open collections").count(),0);
    await first.click();
    await page.locator(".newspaper-reader-identity > div").getByText(/ · A01/).waitFor();
    assert.equal(await page.getByTestId("newspaper-reader-clip").count(),0);
    assert.equal(await page.locator(".paper-rail button").count(), 0);
    await button("Next page").tap();
    await page.locator(".newspaper-reader-identity > div").getByText(/ · A02/).waitFor();
    await button("Previous page").tap();
    await page.locator(".newspaper-reader-identity > div").getByText(/ · A01/).waitFor();
    const track = await slider.boundingBox();
    await slider.tap({position:{x:track.width/2,y:track.height-2}});
    await page.locator(".newspaper-reader-identity > div").getByText(/ · A03/).waitFor();
    await button("Back to library").click();
    await first.waitFor();
    assert.equal(saved.length,before);
    assert.equal(await button("Customize home").count(),0);
    allowCrop=true;
    await page.reload();
    await first.click();
    const crop = page.getByTestId("newspaper-reader-clip");
    await page.locator(".paper-rail").waitFor();
    const firstImage = page.locator('.newspaper-reader-page[data-index="0"] img');
    await firstImage.waitFor();
    assert.ok(Math.abs((await firstImage.boundingBox()).y) < 1, "Mobile reader left a gap above the first image");
    if (shots) await page.screenshot({path:shots+"/reader-crop.png"});
    const cdp = await page.context().newCDPSession(page);
    const swipe = (type, y) => cdp.send("Input.dispatchTouchEvent", {
      type, touchPoints:y ? [{x:190, y, id:1}] : []
    });
    // Momentum scrolling can tuck the toolbar again after a tap.
    await page.locator(".newspaper-reader-canvas").evaluate(canvas => {
      canvas.addEventListener("scrollend", () => { canvas.dataset.swipeEnded = "true"; }, {once:true});
    });
    await swipe("touchStart", 390);
    await swipe("touchMove", 310);
    const identity = page.locator(".newspaper-reader-identity");
    await identity.waitFor({state:"hidden", timeout:3000});
    await swipe("touchEnd");
    await page.locator('.newspaper-reader-canvas[data-swipe-ended="true"]').waitFor({timeout:5000});
    assert.ok(await page.locator(".newspaper-reader-canvas").evaluate(canvas => canvas.scrollTop > 10));
    await page.touchscreen.tap(74, 24);
    await identity.waitFor({state:"visible", timeout:3000});
    await page.locator('.newspaper-reader-header[data-tucked="false"]').waitFor({timeout:3000});
    assert.equal(await page.locator(".newspaper-reader-zoom output").textContent(), "100%");
    await cdp.detach();
    await crop.tap();
    assert.equal(await crop.getAttribute("aria-pressed"), "true");
    assert.equal(await slider.count(),0);
    assert.equal(await page.locator(".newspaper-reader-pagination").isVisible(),false);
    await crop.tap();
    await slider.waitFor();
    await page.getByLabel("Select newspaper page").waitFor();
    await identity.waitFor({state:"visible", timeout:3000});
    await button("Back to library").click();
    await page.unroute("**/api/library/home");
    await page.unroute("**/api/library/**");
    await page.reload();
    await page.getByText("Waiting for your library").waitFor();
    assert.equal(await page.locator(".library-volume").count(),0);
  }
  assert.deepEqual(errors,[]);
  await page.close();
}
try {
  await check(false);
  await check(true);
  console.log("Home parity, adaptive layout, preview, resume, return focus, search, saved sections and disconnected web passed.");
} finally { await browser.close(); await server.close(); }
