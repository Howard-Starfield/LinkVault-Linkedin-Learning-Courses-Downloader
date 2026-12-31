import assert from "node:assert/strict";

const shots = process.env.LIBRARY_SCREENSHOTS;
const button = (page,name) => page.getByRole("button",{name,exact:true});
const click = (page,name) => button(page,name).click();

async function openNewspaperText(page) {
  if (await button(page,"Reader tools").isVisible()) await click(page,"Reader tools");
  await click(page,"Page text");
}
// Reproduce the IndexedDB error seen in an ephemeral WebKit profile.
// The override lasts only until this test tab reloads.
export function rejectBlobWrites(page) {
  return page.evaluate(()=>{
    window.byteCopies=0;
    const put=IDBObjectStore.prototype.put;
    IDBObjectStore.prototype.put=function(value,...args) {
      if (value instanceof Blob) throw new DOMException("Error preparing Blob/File data to be stored in object store","UnknownError");
      if (value?.bytes instanceof ArrayBuffer) window.byteCopies++;
      return put.call(this,value,...args);
    };
  });
}
async function open(page,title) {
  await page.getByLabel("Search home").fill(title);
  await page.locator(".library-results button").filter({hasText:title}).click();
  await page.locator(".book-nav, .book-reader [role=alert]").first().waitFor();
  assert.equal(await page.locator(".book-reader [role=alert]").count(),0,title);
  assert.ok(await page.locator(".book-bar").evaluate(el=>el.scrollWidth<=el.clientWidth));
}
async function back(page) {
  await click(page,"Back to library");
  const search=page.getByLabel("Search home");
  await search.waitFor();
  await search.press("Escape");
  assert.equal(await search.inputValue(),"");
}
async function findOffline(page,query) {
  const input=page.getByLabel("Search home");
  await input.fill(query);
  await click(page,"Search this device");
  const results=page.locator(".library-search");
  await results.getByRole("heading",{name:"On this device"}).waitFor();
  await page.waitForFunction(()=>{
    const status=document.querySelector(".library-search [role=status]");
    return status && !status.textContent.includes("Searching");
  });
  assert.equal(await results.getByRole("alert").count(),0);
  assert.ok(await results.evaluate(el=>el.scrollWidth<=el.clientWidth+1),"Offline results overflow");
  return results.locator(".library-match");
}
async function pdf(page,n) {
  await page.locator(".book-text").getByText("Atlas - page "+n,{exact:true}).waitFor();
  assert.equal(await page.getByLabel("Go to page").inputValue(),String(n));
  await page.waitForFunction(()=>{
    const canvas=document.querySelector(".book-page canvas[data-ready]");
    if (!canvas) return false;
    const {data}=canvas.getContext("2d").getImageData(0,0,canvas.width,canvas.height);
    return data.some((v,i)=>i%4===0 && v<100) && data.some((v,i)=>i%4===0 && v>245);
  });
}
function paragraph(page) {
  return page.evaluate(()=>{
    const top=document.querySelector(".book-scroll").getBoundingClientRect().top;
    return [...document.querySelectorAll(".book-prose p")].find(el=>el.getBoundingClientRect().bottom>top+2)?.textContent;
  });
}

export async function checkBooks(phone,wide) {
  const blocked=[];
  await phone.route("https://invalid.example/**",route=>{ blocked.push(route.request().url()); return route.abort(); });
  await open(phone,"Atlas.pdf");
  await pdf(phone,1);
  await click(phone,"Next page");
  await pdf(phone,2);
  await click(phone,"Add bookmark");
  await button(phone,"Remove bookmark").waitFor();
  await click(phone,"Zoom in");
  await pdf(phone,2);
  if(shots) await phone.screenshot({path:shots+"/book-pdf.png"});
  await back(phone);
  await open(wide,"Atlas.pdf");
  await pdf(wide,2);
  await button(wide,"Remove bookmark").waitFor();
  await open(phone,"Atlas.pdf");
  await click(wide,"Next page");
  await pdf(wide,3);
  await back(wide);
  await click(phone,"Previous page");
  await click(phone,"Use saved place");
  await pdf(phone,3);
  await click(phone,"Bookmarks and contents");
  await click(phone,"Page 2");
  await pdf(phone,2);
  await click(phone,"Remove bookmark");
  await button(phone,"Add bookmark").waitFor();
  await back(phone);
  await open(wide,"Atlas.pdf");
  await pdf(wide,2);
  await click(wide,"Bookmarks and contents");
  await button(wide,"Furthest · Page 3").waitFor();
  assert.equal(await button(wide,"Page 2").count(),0);
  await wide.keyboard.press("Escape");
  await back(wide);

  await open(phone,"Dispatches.epub");
  await phone.locator(".book-prose h2").getByText("Morning edition").waitFor();
  await click(phone,"Increase text size");
  if(shots) await phone.screenshot({path:shots+"/book-epub.png"});
  await phone.locator(".book-scroll").hover();
  await phone.mouse.wheel(0,1560);
  await phone.waitForFunction(()=>document.querySelector(".book-scroll").scrollTop>=1559);
  const first=await paragraph(phone);
  assert.match(first,/Passage [1-9]/);
  await click(phone,"Add bookmark");
  await button(phone,"Remove bookmark").waitFor();
  await back(phone);
  assert.equal(await phone.evaluate(()=>window.badBook),undefined);
  assert.deepEqual(blocked,[]);
  await open(wide,"Dispatches.epub");
  assert.equal(await paragraph(wide),first);
  await click(wide,"Next section");
  await wide.locator(".book-prose h2").getByText("The night shift").waitFor();
  await click(wide,"Bookmarks and contents");
  if(shots) await wide.screenshot({path:shots+"/book-places.png"});
  await wide.getByRole("button",{name:/^Section 1 · Paragraph/}).click();
  assert.equal(await paragraph(wide),first);
  await back(wide);
  console.log("PDF rendering, EPUB spine and isolation, cross-device paragraph, conflict, furthest and bookmarks passed.");
}

// Plain PalmDOC with two text sections, no third-party book or remote fixture.
export async function checkDesktopBook(page) {
  await page.evaluate(()=>{
    const body="<html><body><h1>Paper and ink</h1><p>This was the first proof.</p><mbp:pagebreak/><h1>Second proof</h1></body></html>";
    const bytes=new Uint8Array(364+body.length);
    const view=new DataView(bytes.buffer);
    const str=(offset,text)=>bytes.set(new TextEncoder().encode(text),offset);
    str(60,"BOOKMOBI");
    view.setUint16(76,2);
    view.setUint32(78,96);
    view.setUint32(86,364);
    view.setUint16(96,1);
    view.setUint32(100,body.length);
    view.setUint16(104,1);
    view.setUint16(106,4096);
    str(112,"MOBI");
    view.setUint32(116,240);
    view.setUint32(124,65001);
    view.setUint32(132,6);
    view.setUint32(224,64);
    str(352,"EXTH");
    view.setUint32(356,12);
    str(364,body);
    const saved={last:null,furthest:null,bookmarks:[],total:0,revision:0,conflict:false};
    const annotations=new Map();
    const original=window.__TAURI_INTERNALS__.invoke;
    window.__TAURI_INTERNALS__.invoke=async(command,args)=>{
      if(command==="get_library_home"){
        const home=await original(command,args);
        return {...home,items:[...home.items,{...home.items[0],id:"proof",title:"Typesetting.mobi",kind:"file",
          fileType:"mobi",resumed:null,total:null,position:null}]};
      }
      if(command==="open_library_book" && args.id==="proof") return bytes.slice().buffer;
      if(command==="book_annotations" && args.id==="proof"){
        const edit=args.change;
        if(edit?.next) annotations.set(edit.id,edit.next);
        else if(edit) annotations.delete(edit.id);
        return structuredClone([...annotations.values()]);
      }
      if(command==="book_places" && args.id==="proof"){
        const edit=args.edit;
        if(edit?.action==="bookmark") saved.bookmarks=edit.add?[edit.place]:[];
        if(edit?.action==="progress" && edit.revision===saved.revision){
          saved.last=edit.place; saved.furthest=edit.place; saved.total=edit.total; saved.revision++;
        }
        return structuredClone(saved);
      }
      return original(command,args);
    };
  });
  await click(page,"Refresh library");
  await open(page,"Typesetting.mobi");
  await page.locator(".book-prose h2").getByText("Paper and ink").waitFor();
  for(const width of [1440,768,390,320]) {
    await page.setViewportSize({width,height:850});
    await page.waitForTimeout(350);
    assert.ok(await page.locator(".book-bar").evaluate(el=>el.scrollWidth<=el.clientWidth),"Desktop book overflow at "+width);
    assert.ok(await page.locator(".book-name strong").evaluate(el=>el.clientWidth>=90),"Desktop book title too narrow at "+width);
    if(shots) await page.screenshot({path:shots+"/book-native-"+width+".png"});
  }
  await selectText(page,".book-prose p","first proof");
  await click(page,"Highlight");
  await details(page,"Desktop annotation","Type","History");
  await highlighted(page,"first proof");
  await click(page,"Increase text size");
  await highlighted(page,"first proof");
  await click(page,"Next section");
  await click(page,"Add bookmark");
  await back(page);
  await open(page,"Typesetting.mobi");
  await page.locator(".book-prose h2").getByText("Second proof").waitFor();
  await button(page,"Remove bookmark").waitFor();
  await back(page);
  await open(page,"Typesetting.mobi");
  await click(page,"Notes and clips");
  await page.getByText("Desktop annotation",{exact:true}).waitFor();
  await page.locator(".book-note-open").click();
  await highlighted(page,"first proof");
  await click(page,"Notes and clips");
  await click(page,"Remove");
  await click(page,"Confirm removal");
  await page.locator(".book-note-open").waitFor({state:"hidden"});
  await click(page,"Close Notes and clips");
  await back(page);
  console.log("Desktop MOBI resume, bookmarks, highlights, notes, labels and removal passed.");
}

export async function checkOfflineBooks(phone,wide) {
  phone.setDefaultTimeout(45000);
  wide.setDefaultTimeout(45000);
  // The earlier wide-screen test turned a section and back. Refresh the
  // phone's revision so only the PDF has a competing edit in this scenario.
  await rejectBlobWrites(phone);
  await open(phone,"Dispatches.epub");
  assert.equal(await phone.evaluate(()=>window.byteCopies),1);
  await button(phone,"Remove bookmark").waitFor();
  await back(phone);
  await click(phone,"Offline library · 2");
  await click(phone,"Pin Atlas.pdf");
  await button(phone,"Unpin Atlas.pdf").waitFor();
  await click(phone,"Close Offline library");
  await phone.waitForFunction(()=>!!navigator.serviceWorker.controller);
  const context=phone.context();
  await context.setOffline(true);
  await phone.reload();
  await phone.getByText("Reading offline",{exact:true}).waitFor();
  const requests=[];
  const watch=req=>{ if (/\/api\/library\/(search|ocr|notebook)|traineddata|ocr-worker/.test(req.url())) requests.push(req.url()); };
  phone.on("request",watch);
  assert.equal(await (await findOffline(phone,".*")).count(),0,"Search must be literal");
  const pdfHit=await findOffline(phone,'"ＡＴＬＡＳ - page 3"');
  assert.equal(await pdfHit.count(),1);
  await pdfHit.click();
  await pdf(phone,3);
  await phone.waitForFunction(()=>CSS.highlights.get("book-find")?.size===1);
  await back(phone);
  const section=await findOffline(phone,'Dispatches "THE   PRESSES"');
  assert.equal(await section.count(),1);
  if(shots) await phone.screenshot({path:shots+"/offline-search.png"});
  await section.click();
  await phone.locator(".book-prose h2").getByText("The night shift").waitFor();
  await phone.waitForFunction(()=>CSS.highlights.get("book-find")?.size===1);
  await back(phone);
  const across=await findOffline(phone,'"shift at midnight"');
  await across.click();
  await phone.locator(".book-prose h2").getByText("The night shift").waitFor();
  assert.equal(await phone.evaluate(()=>[...CSS.highlights.get("book-find") ?? []][0]?.toString()),
    "shiftAt midnight","Quoted phrases spanning paragraphs should select both parts");
  await back(phone);
  await click(phone,"Notebook");
  await click(phone,"Bookmarks");
  const sectionMark=phone.locator(".notebook-entry").filter({hasText:"Dispatches.epub"});
  await sectionMark.getByText(/Section 1 · Paragraph/).waitFor();
  await sectionMark.getByRole("button",{name:/Open source/}).tap();
  await button(phone,"Remove bookmark").waitFor();
  await click(phone,"Back to library");
  await click(phone,"Back to Home");
  assert.deepEqual(requests,[]);
  phone.off("request",watch);
  console.log("Offline PDF and ebook search passed with phrases, literal punctuation, exact reader targets and no automatic recognition.");
  await open(phone,"Dispatches.epub");
  await click(phone,"Remove bookmark");
  await click(phone,"Next section");
  await click(phone,"Add bookmark");
  await button(phone,"Remove bookmark").waitFor();
  await back(phone);
  await open(phone,"Atlas.pdf");
  await pdf(phone,2);
  await click(phone,"Previous page");
  await pdf(phone,1);
  await click(phone,"Add bookmark");
  await back(phone);
  await phone.reload();
  await phone.getByText("Waiting to sync",{exact:true}).waitFor();
  await click(phone,"Offline library · 2");
  await button(phone,"Unpin Atlas.pdf").waitFor();
  if (shots) await phone.screenshot({path:shots+"/books-offline.png"});
  await click(phone,"Close Offline library");
  await open(phone,"Atlas.pdf");
  await pdf(phone,1);
  await button(phone,"Remove bookmark").waitFor();
  await back(phone);
  await open(phone,"Dispatches.epub");
  await phone.locator(".book-prose h2").getByText("The night shift").waitFor();
  await button(phone,"Remove bookmark").waitFor();
  await back(phone);

  await open(wide,"Atlas.pdf");
  await click(wide,"Next page");
  await pdf(wide,3);
  await click(wide,"Add bookmark");
  await back(wide);
  // Drop one successful reply. A retry must replay the same event.
  await phone.evaluate(()=>{
    const send=window.fetch;
    window.fetch=async (...args)=>{
      const response=await send(...args);
      if (String(args[0]).endsWith("/places") && args[1]?.body && JSON.parse(args[1].body).action==="merge"){
        window.fetch=send;
        window.lostBookEvent=JSON.parse(args[1].body).event;
        throw new TypeError("Simulated lost book reply");
      }
      return response;
    };
  });
  const merges=[];
  phone.on("request",req=>{
    if (req.method()==="PUT" && req.url().endsWith("/places") && req.postDataJSON().action==="merge")
      merges.push(req.postDataJSON());
  });
  await context.setOffline(false);
  await phone.waitForFunction(()=>!!window.lostBookEvent);
  const lost=await phone.evaluate(()=>window.lostBookEvent);
  await phone.locator(".offline-shelf").getByText("Waiting to sync",{exact:true}).waitFor({state:"hidden"});
  const replay=merges.filter(e=>e.event===lost);
  assert.ok(replay.length>=2);
  assert.deepEqual(replay[0],replay[1]);
  await open(wide,"Atlas.pdf");
  await pdf(wide,3);
  await button(wide,"Remove bookmark").waitFor();
  if (shots) await wide.screenshot({path:shots+"/books-conflict.png"});
  await click(wide,"Resume from offline device");
  await pdf(wide,1);
  await button(wide,"Remove bookmark").waitFor();
  await back(wide);
  await open(phone,"Atlas.pdf");
  await pdf(phone,1);
  assert.equal(await button(phone,"Resume from offline device").count(),0);
  await back(phone);
  await open(wide,"Dispatches.epub");
  await wide.locator(".book-prose h2").getByText("The night shift").waitFor();
  await button(wide,"Remove bookmark").waitFor();
  await click(wide,"Bookmarks and contents");
  assert.equal(await wide.getByRole("button",{name:/^Delete bookmark/}).count(),1);
  await wide.keyboard.press("Escape");
  await back(wide);
  await click(phone,"Offline library · 2");
  await click(phone,"Remove offline copy Dispatches.epub");
  await button(phone,"Unpin Atlas.pdf").waitFor();
  await click(phone,"Close Offline library");
  await button(phone,"Offline library · 1").waitFor();
  // Simulate a Home refresh after the owner disables book access. The Rust
  // fixture separately checks authorization on the real routes.
  await phone.evaluate(()=>{
    const send=window.fetch;
    window.fetch=async (...args)=>{
      const response=await send(...args);
      if (!String(args[0]).endsWith("/home")) return response;
      const data=await response.json();
      data.permissions.books=false;
      return Response.json(data);
    };
  });
  await click(phone,"Refresh library");
  await button(phone,"Offline editions · 0").waitFor();
  await context.setOffline(true);
  await phone.reload();
  await phone.getByText("Reading offline",{exact:true}).waitFor();
  assert.equal(await phone.getByText("Atlas.pdf",{exact:true}).count(),0);
  await context.setOffline(false);
  await button(phone,"Offline library · 0").waitFor();
  await phone.getByLabel("Search home").press("Escape");
  console.log("Offline PDF and EPUB reload, pin, removal, revocation, bookmark edits, lost reply and PC conflict passed.");
}

async function selectText(page,selector,text) {
  const block=page.locator(selector).filter({hasText:text}).first();
  await block.evaluate((element,value)=>{
    const walker=document.createTreeWalker(element,NodeFilter.SHOW_TEXT);
    while(walker.nextNode()){
      const start=walker.currentNode.textContent.indexOf(value);
      if(start<0) continue;
      const range=document.createRange();
      range.setStart(walker.currentNode,start);
      range.setEnd(walker.currentNode,start+value.length);
      window.getSelection().removeAllRanges();
      window.getSelection().addRange(range);
      return;
    }
    throw new Error("Text unavailable");
  },text);
}
async function highlighted(page,text){
  await page.waitForFunction(value=>[...(CSS.highlights.get("book-ink")??[])].some(r=>r.toString()===value),text);
}
async function details(page,note,tags,collection) {
  const dialog=page.locator(".clip-annotation");
  await dialog.getByLabel("Note",{exact:true}).fill(note);
  await dialog.getByLabel("Tags",{exact:true}).fill(tags);
  await dialog.getByLabel("Collections",{exact:true}).fill(collection);
  assert.ok(await dialog.evaluate(el=>el.scrollWidth<=el.clientWidth+1));
  await dialog.getByRole("button",{name:"Save",exact:true}).click();
  await dialog.waitFor({state:"hidden"});
}
export async function checkAnnotations(phone,wide) {
  await open(phone,"Dispatches.epub");
  await phone.locator(".book-prose h2").getByText("The night shift").waitFor();
  await selectText(phone,".book-prose p","the presses");
  await click(phone,"Highlight");
  await details(phone,"First impression","Printing","Margins");
  await highlighted(phone,"the presses");
  await click(phone,"Notes and clips");
  await phone.getByText("First impression",{exact:true}).waitFor();
  await phone.locator(".book-notes [role=status]").waitFor({state:"hidden"});
  await click(phone,"Close Notes and clips");
  await back(phone);
  await open(phone,"Atlas.pdf");
  await pdf(phone,1);
  await back(phone);
  const context=phone.context();
  await context.setOffline(true);
  await phone.reload();
  await phone.getByText("Reading offline",{exact:true}).waitFor();
  await open(phone,"Atlas.pdf");
  await pdf(phone,1);
  await selectText(phone,".book-text","Atlas");
  await click(phone,"Highlight");
  await details(phone,"Map title","Atlas","Margins");
  await highlighted(phone,"Atlas");
  await click(phone,"Zoom in");
  await pdf(phone,1);
  await highlighted(phone,"Atlas");
  await click(phone,"Notes and clips");
  await click(phone,"Clip area");
  const handle=phone.getByLabel("Adjust bottom right corner");
  await handle.press("ArrowLeft");
  if(shots) await phone.screenshot({path:shots+"/pdf-crop.png"});
  await details(phone,"Map excerpt","Atlas, Art","Margins");
  await back(phone);
  await open(phone,"Dispatches.epub");
  await highlighted(phone,"the presses");
  await click(phone,"Notes and clips");
  await click(phone,"Edit");
  await details(phone,"Offline revision","Printing","Margins");
  await selectText(phone,".book-prose p","midnight");
  await button(phone,"Clip text").tap();
  await details(phone,"Night shift excerpt","Work","Margins");
  await click(phone,"Notes and clips");
  await click(phone,"Add note");
  await details(phone,"Standalone note","Work","Margins");
  await back(phone);
  await phone.reload();
  await phone.getByText("Waiting to sync",{exact:true}).waitFor();
  assert.equal(await (await findOffline(phone,'"First impression"')).count(),0,"A pending edit must replace the old note");
  const edited=await findOffline(phone,'"Offline revision"');
  await edited.filter({hasText:"Dispatches.epub"}).click();
  await phone.locator(".book-notes").getByText("Offline revision",{exact:true}).waitFor();
  await click(phone,"Close Notes and clips");
  await back(phone);
  await click(phone,"Notebook");
  const entries=phone.locator(".notebook-entry");
  await entries.filter({hasText:"Offline revision"}).waitFor();
  assert.equal(await entries.filter({hasText:"First impression"}).count(),0);
  await click(phone,"Notes");
  await phone.getByLabel("Search notebook").fill("Margins");
  assert.equal(await entries.count(),5);
  assert.equal(await entries.filter({hasText:"Waiting to sync"}).count(),5);
  await click(phone,"Clips");
  assert.equal(await entries.count(),2);
  if (shots) await phone.screenshot({path:shots+"/offline-notebook.png"});
  await entries.filter({hasText:"Map excerpt"}).getByRole("button",{name:/Open source/}).tap();
  await phone.locator(".book-notes").getByText("Map excerpt",{exact:true}).waitFor();
  await click(phone,"Close Notes and clips");
  await click(phone,"Back to library");
  assert.equal(await phone.getByLabel("Search notebook").inputValue(),"Margins");
  await click(phone,"Back to Home");
  await open(phone,"Dispatches.epub");
  await highlighted(phone,"midnight");
  if(shots) await phone.screenshot({path:shots+"/ebook-highlight.png"});
  await click(phone,"Notes and clips");
  await phone.getByText("Standalone note",{exact:true}).waitFor();
  await phone.getByText("Offline revision",{exact:true}).waitFor();
  if(shots) await phone.screenshot({path:shots+"/ebook-notes.png"});
  await click(phone,"Close Notes and clips");
  await back(phone);

  await open(wide,"Dispatches.epub");
  await click(wide,"Notes and clips");
  await wide.getByText("First impression",{exact:true}).waitFor();
  await click(wide,"Edit");
  const edit=wide.waitForResponse(r=>r.url().endsWith("/annotations") && r.request().method()==="PUT" && r.ok());
  await details(wide,"Desktop revision","Printing","Margins");
  await edit;
  await back(wide);
  await phone.evaluate(()=>{
    const send=window.fetch;
    window.fetch=async (...args)=>{
      const response=await send(...args);
      if (response.ok && args[1]?.method==="PUT" && String(args[0]).endsWith("/annotations")) {
        window.fetch=send;
        window.lostAnnotation=args[1].body;
        throw new TypeError("Simulated lost annotation reply");
      }
      return response;
    };
  });
  const changes=[];
  phone.on("request",r=>{
    if (r.method()==="PUT" && r.url().endsWith("/annotations")) changes.push(r.postData());
  });
  await context.setOffline(false);
  await phone.waitForFunction(()=>!!window.lostAnnotation);
  const lost=await phone.evaluate(()=>window.lostAnnotation);
  await phone.evaluate(()=>window.dispatchEvent(new Event("focus")));
  await phone.getByText("Review needed",{exact:true}).waitFor();
  assert.ok(changes.filter(body=>body===lost).length>=2);
  await open(phone,"Dispatches.epub");
  await click(phone,"Notes and clips");
  await click(phone,"Save as copy");
  await phone.getByText("Desktop revision",{exact:true}).waitFor();
  await phone.getByText("Offline revision",{exact:true}).waitFor();
  await phone.locator(".book-notes [role=status]").waitFor({state:"hidden"});
  await click(phone,"Close Notes and clips");
  await back(phone);

  await wide.reload();
  await click(wide,"Open collections");
  await wide.getByRole("navigation",{name:"Your collections"}).getByRole("button",{name:/Margins/}).click();
  const rows=wide.locator(".collection-item");
  await rows.filter({hasText:"midnight"}).waitFor();
  assert.equal(await rows.count(),6);
  await wide.getByLabel("Filter by tag").selectOption("Art");
  assert.equal(await rows.count(),1);
  await rows.first().click();
  await pdf(wide,1);
  await wide.getByText("Map excerpt",{exact:true}).waitFor();
  await wide.waitForFunction(()=>{
    const img=document.querySelector(".book-note-open img");
    if (!img?.naturalWidth) return false;
    const canvas=document.createElement("canvas");
    canvas.width=img.naturalWidth;
    canvas.height=img.naturalHeight;
    const ctx=canvas.getContext("2d");
    ctx.drawImage(img,0,0);
    return ctx.getImageData(0,0,canvas.width,canvas.height).data.some(v=>v<100);
  });
  if(shots) await wide.screenshot({path:shots+"/pdf-annotations.png"});
  await click(wide,"Close Notes and clips");
  await click(wide,"Back to library");
  await wide.reload();
  await phone.reload();
  await phone.getByLabel("Search home").waitFor();
  console.log("Offline PDF highlights and area clips, EPUB notes and passages, conflict copies and shared collection tags passed.");
}

export async function checkOcr(phone,wide) {
  const external=[];
  const origin=new URL(phone.url()).origin;
  phone.on("request",r=>{
    const url=new URL(r.url());
    if (url.protocol.startsWith("http") && url.origin!==origin) external.push(url.origin);
  });
  const scan=async (page,action,expected)=>{
    await click(page,action);
    const info=page.locator(".ocr-status");
    await page.waitForFunction(()=>{
      const line=document.querySelector(".ocr-status");
      return line && (line.role==="alert" || /saved for|scanned|no text found|recognized on/i.test(line.textContent));
    },null,{timeout:120000});
    assert.match(await info.textContent(),expected);
  };
  async function search(term,filename) {
    await wide.getByLabel("Search home").fill(term);
    await click(wide,"Search all downloads");
    await wide.locator(".library-match").filter({hasText:filename}).filter({hasText:"OCR"}).first().click();
    await wide.locator(".ocr-text").filter({hasText:term}).waitFor();
    await wide.waitForFunction(()=>!!CSS.highlights.get("ocr-find")?.size);
  }
  await open(phone,"Clarity.pdf");
  assert.equal(await phone.locator(".book-text span").count(),0);
  for (const width of [1280,768,320,390]) {
    await phone.setViewportSize({width,height:844});
    const clear=await phone.locator(".book-reader").evaluate(reader=>{
      const controls=[...reader.querySelectorAll(".book-nav button,.book-nav label,.book-notes-button")];
      const rects=controls.map(c=>c.getBoundingClientRect()).sort((a,b)=>a.left-b.left);
      return rects.every((r,i)=>r.left>=0 && r.right<=innerWidth && (!i || r.left>=rects[i-1].right-1));
    });
    assert.ok(clear,"PDF page and annotation controls collided at "+width);
    if(shots && (width===1280 || width===320)) await phone.screenshot({path:shots+"/scan-controls-"+width+".png"});
  }
  await click(phone,"Page text");
  await scan(phone,"Scan all pages",/2 scanned/);
  await phone.getByText(/Botanical gardens/).first().waitFor();
  await scan(phone,"Scan all pages",/0 scanned · 2 skipped/);
  assert.equal(await phone.getByLabel("Go to page").inputValue(),"1");
  await click(phone,"Next text page");
  await phone.locator(".ocr-text").filter({hasText:"Coastal lighthouse"}).waitFor();
  await selectText(phone,".ocr-text","lighthouse");
  await click(phone,"Highlight");
  await details(phone,"Navigation","Coast","Scans");
  await highlighted(phone,"lighthouse");
  await click(phone,"Notes and clips");
  await phone.locator(".book-notes [role=status]").waitFor({state:"hidden"});
  await click(phone,"Close Notes and clips");
  if(shots) await phone.screenshot({path:shots+"/ocr-pdf.png"});
  await click(phone,"Close page text");
  assert.equal(await phone.getByLabel("Go to page").inputValue(),"2");
  await back(phone);
  await open(wide,"Clarity.pdf");
  assert.equal(await wide.getByLabel("Go to page").inputValue(),"2","Deliberate OCR page turns should sync");
  await back(wide);
  await search("lighthouse","Clarity.pdf");
  await highlighted(wide,"lighthouse");
  assert.equal(await wide.getByLabel("Find on this page").inputValue(),"lighthouse");
  if (shots) await wide.screenshot({path:shots+"/ocr-hit.png"});
  await wide.keyboard.press("Escape");
  await back(wide);
  console.log("Raster PDF scan, paired search and saved highlight passed.");

  await open(phone,"Mixed.pdf");
  await phone.locator(".book-text").filter({hasText:"native text layer"}).waitFor();
  await click(phone,"Page text");
  await scan(phone,"Scan all pages",/1 scanned · 1 skipped/);
  assert.equal(await phone.locator(".ocr-text").textContent(),"");
  await click(phone,"Next text page");
  await phone.locator(".ocr-text").filter({hasText:"Coastal lighthouse"}).waitFor();
  await click(phone,"Previous text page");
  await click(phone,"Close page text");
  await phone.locator(".book-text").filter({hasText:"native text layer"}).waitFor();
  await back(phone);
  console.log("Mixed PDF retained native text and recognized its image page.");

  const issue=phone.locator('[data-shelf="newspapers"] .library-open').first();
  await issue.click();
  await phone.getByLabel("Select newspaper page").selectOption("0");
  await phone.locator(".newspaper-reader-identity > div").getByText(/ · A01/).waitFor();
  await openNewspaperText(phone);
  await phone.getByLabel("Recognition language").selectOption("eng");
  await scan(phone,"Scan page",/Saved for/);
  await selectText(phone,".ocr-text","chronicle");
  await button(phone,"Clip text").tap();
  await details(phone,"City report","Press","Scans");
  await highlighted(phone,"chronicle");
  if (shots) await phone.screenshot({path:shots+"/ocr-paper.png"});
  await click(phone,"Notes and clips");
  await phone.locator(".book-notes [role=status]").waitFor({state:"hidden"});
  await phone.keyboard.press("Escape");
  await phone.locator(".book-notes").waitFor({state:"hidden"});
  await phone.locator(".ocr-text").waitFor();
  await click(phone,"Close page text");
  await back(phone);
  await search("chronicle","New York");
  await highlighted(wide,"chronicle");
  await click(wide,"Close page text");
  await back(wide);
  console.log("Newspaper scan, paired search and saved clipping passed.");
  await wide.reload();
  await click(wide,"Open collections");
  await wide.getByRole("navigation",{name:"Your collections"}).getByRole("button",{name:/Scans/}).click();
  await wide.locator(".collection-item").filter({hasText:"lighthouse"}).click();
  await wide.getByText("Navigation",{exact:true}).waitFor();
  await click(wide,"Close Notes and clips");
  await highlighted(wide,"lighthouse");
  await click(wide,"Close page text");
  await click(wide,"Back to library");
  await wide.locator(".collection-item").filter({hasText:"chronicle"}).click();
  await wide.getByText("City report",{exact:true}).waitFor();
  await click(wide,"Close Notes and clips");
  await highlighted(wide,"chronicle");
  await click(wide,"Close page text");
  await click(wide,"Back to library");
  await wide.reload();
  await phone.context().setOffline(true);
  await phone.reload();
  await phone.getByText("Reading offline",{exact:true}).waitFor();
  await open(phone,"Clarity.pdf");
  await click(phone,"Page text");
  await highlighted(phone,"lighthouse");
  await selectText(phone,".ocr-text","journey");
  await click(phone,"Clip text");
  await details(phone,"Offline PDF excerpt","Travel","Scans");
  await click(phone,"Close page text");
  await back(phone);
  await issue.click();
  await phone.getByLabel("Select newspaper page").selectOption("0");
  await openNewspaperText(phone);
  await highlighted(phone,"chronicle");
  await phone.getByLabel("Recognition language").selectOption("eng");
  await scan(phone,"Rescan page",/Recognized on/);
  await selectText(phone,".ocr-text","afternoon");
  await click(phone,"Highlight");
  await details(phone,"Afternoon timetable","Rail","Scans");
  await click(phone,"Close page text");
  await back(phone);
  const hits=await findOffline(phone,'"afternoon train"');
  assert.ok(await hits.filter({hasText:"OCR"}).count()>=2);
  await hits.filter({hasText:"New York"}).filter({hasText:"OCR"}).first().click();
  await phone.locator(".ocr-text").filter({hasText:"afternoon train"}).waitFor();
  await phone.waitForFunction(()=>CSS.highlights.get("ocr-find")?.size===1);
  await click(phone,"Close page text");
  await back(phone);
  const saved=await findOffline(phone,'"Offline PDF excerpt"');
  await saved.click();
  await phone.locator(".book-notes").getByText("Offline PDF excerpt",{exact:true}).waitFor();
  await click(phone,"Close Notes and clips");
  await click(phone,"Close page text");
  await back(phone);
  await click(phone,"Notebook");
  await click(phone,"Highlights");
  const paperNote=phone.locator(".notebook-entry").filter({hasText:"Afternoon timetable"});
  await paperNote.getByRole("button",{name:/Open source/}).click();
  await phone.locator(".book-notes").getByText("Afternoon timetable",{exact:true}).waitFor();
  await click(phone,"Close Notes and clips");
  await click(phone,"Close page text");
  await click(phone,"Back to library");
  await click(phone,"Back to Home");
  await phone.context().setOffline(false);
  await phone.locator(".offline-shelf").getByText("Waiting to sync",{exact:true}).waitFor({state:"hidden"});
  await search("chronicle","New York");
  await highlighted(wide,"afternoon");
  await click(wide,"Close page text");
  await back(wide);
  await search("lighthouse","Clarity.pdf");
  await highlighted(wide,"journey");
  assert.deepEqual(external,[]);
  await click(wide,"Close page text");
  await back(wide);
  await click(wide,"Notebook");
  await wide.getByLabel("Search notebook").fill("Scans");
  await wide.locator(".notebook-entry").filter({hasText:"Afternoon timetable"}).waitFor();
  await wide.locator(".notebook-entry").filter({hasText:"Offline PDF excerpt"}).waitFor();
  await wide.getByLabel("Search notebook").press("Escape");
  if (shots) await wide.screenshot({path:shots+"/notebook-joined.png"});
  await click(wide,"Back to Home");
  await phone.reload();
  await wide.reload();
  await phone.getByLabel("Search home").waitFor();
  console.log("Local OCR scanned image-only PDFs and newspaper pages, saved searchable text, restored annotations offline and synced clips and highlights.");
}

export async function checkDesktopScan(page) {
  await page.evaluate(()=>{
    const image=document.createElement("canvas");
    image.width=1280; image.height=1800;
    const ctx=image.getContext("2d");
    ctx.fillStyle="white";ctx.fillRect(0,0,image.width,image.height);
    ctx.fillStyle="black";ctx.font='56px "Microsoft JhengHei",sans-serif';
    for (const [n,line] of ["世界日報文化新聞","圖書館和城市生活","今日天氣溫暖晴朗"].entries()) ctx.fillText(line,125,170+105*n);
    ctx.font='32px "Microsoft YaHei",sans-serif';
    for (const [n,line] of ["世界日报文化新闻","图书馆和城市生活","今日天气温暖晴朗"].entries()) ctx.fillText(line,125,630+65*n);
    const old=window.__TAURI_INTERNALS__.invoke;
    const cache=new Map();
    window.__TAURI_INTERNALS__.invoke=async(command,args)=>{
      if (command==="get_newspaper_reader_manifest") {
        const pages=await old(command,args);
        return pages.map(p=>({...p,mediaUrl:image.toDataURL()}));
      }
      if (command==="library_ocr") {
        const {source,save}=args.request;
        if (source.pageId==="page-1") return {language:"eng",
          text:"In the park, beside the river. ".repeat(60)+"Silver maples. "+"Through the garden. ".repeat(40)};
        if (save) cache.set(source.pageId,save);
        return save?null:cache.get(source.pageId)??null;
      }
      if (command==="book_annotations") return [];
      return old(command,args);
    };
  });
  await page.locator('[data-shelf="newspapers"] .library-open').first().click();
  await page.getByLabel("Select newspaper page").selectOption("1");
  await page.locator(".newspaper-reader-identity > div").getByText(/ · A02/).waitFor();
  await openNewspaperText(page);
  await page.locator(".ocr-view").waitFor();
  try {
    for (const width of [1440,760,390,320]) {
      await page.setViewportSize({width,height:820});
      assert.ok(await page.locator(".ocr-view").evaluate(el=>el.scrollWidth<=el.clientWidth+1));
    }
    // A disconnected PC still has the local writer. Browser offline grants
    // and the Windows network indicator must not disable native saves.
    await page.evaluate(()=>Object.defineProperty(navigator,"onLine",{value:false,configurable:true}));
    for (const [language,expected] of [["chi_tra","圖書館和城市生活"],["chi_sim","图书馆和城市生活"]]) {
      await page.getByLabel("Recognition language").selectOption(language);
      await page.getByRole("button",{name:/^(Re)?[Ss]can page$/i}).click();
      await page.locator(".ocr-status").filter({hasText:/Saved for library search|No text found|Scan incomplete/}).waitFor();
      const recognized=await page.locator(".ocr-text").textContent();
      assert.ok(recognized.includes(expected),language+" OCR returned "+recognized);
      if (shots) await page.screenshot({path:shots+"/paper-"+language+".png"});
    }
    // Stall one real worker after model initialization to exercise Stop scan
    // independently of machine speed. No canceled text may overwrite the page.
    const prior=await page.locator(".ocr-text").textContent();
    await page.evaluate(()=>{
      delete navigator.onLine;
      const send=Worker.prototype.postMessage;
      Worker.prototype.postMessage=function(message,...args) {
        if (message.action==="recognize") {
          Worker.prototype.postMessage=send;
          window.recognitionStarted=true;
          return;
        }
        return send.call(this,message,...args);
      };
    });
    await click(page,"Rescan page");
    await page.waitForFunction(()=>window.recognitionStarted);
    await click(page,"Stop scan");
    await page.getByText("Scan stopped",{exact:true}).waitFor({timeout:5000});
    assert.equal(await page.locator(".ocr-text").textContent(),prior);
    await page.getByLabel("Find on this page").fill("世界");
    await page.waitForFunction(()=>!!CSS.highlights.get("ocr-find")?.size);
    // Chromium's native search field consumes the first Escape to clear its value.
    await page.keyboard.press("Escape");
    assert.equal(await page.getByLabel("Find on this page").inputValue(),"");
    await click(page,"Previous text page");
    await page.locator(".ocr-text").filter({hasText:"Silver maples"}).waitFor();
    await page.setViewportSize({width:1440,height:900});
    await page.getByLabel("Find on this page").fill("maples");
    for (const width of [1440,320,768]) {
      await page.setViewportSize({width,height:820});
      await page.waitForFunction(()=>{
        const match=[...(CSS.highlights.get("ocr-find")??[])][0];
        const root=document.querySelector(".ocr-text");
        if (!match || !root?.scrollTop) return false;
        const rect=match.getBoundingClientRect();
        const view=root.getBoundingClientRect();
        return rect.top>=view.top && rect.bottom<=view.bottom;
      },null,{timeout:5000});
    }
    await page.keyboard.press("Escape");
    await page.keyboard.press("Escape");
    await page.locator(".ocr-view").waitFor({state:"hidden"});
    await back(page);
    console.log("Desktop newspaper OCR with both Chinese language packs, offline saves, cancellation and page search passed.");
  } catch (error) {
    if (shots) await page.screenshot({path:shots+"/ocr-error.png"});
    throw error;
  }
}
