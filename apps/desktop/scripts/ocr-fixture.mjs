// Generate actual image-only material in the integration test's private temp directories.
import { chromium } from "playwright";
import { writeFile } from "node:fs/promises";
import { dirname, join } from "node:path";

const browser = await chromium.launch({channel:process.env.PLAYWRIGHT_CHANNEL || "chrome"});
try {
  const page = await browser.newPage();
  await page.setContent(`<style>@page {size:480px 750px;margin:0}body{margin:0}canvas{display:block;width:480px;height:750px}</style>
    <canvas width="480" height="750"></canvas><canvas width="480" height="750"></canvas>`);
  const png = await page.evaluate(()=>{
    const canvases = [...document.querySelectorAll("canvas")];
    const draw=(canvas,word)=>{
      const ctx=canvas.getContext("2d");
      ctx.fillStyle="white";
      ctx.fillRect(0,0,480,750);
      ctx.fillStyle="black";
      ctx.font="bold 32px Arial";
      ctx.fillText(word,38,110);
      ctx.font="23px Arial";
      ctx.fillText("A journey through the city",38,164);
      ctx.fillText("The afternoon train leaves at five.",38,206);
    };
    draw(canvases[0],"Morning chronicle");
    const image=canvases[0].toDataURL().split(",")[1];
    draw(canvases[0],"Botanical gardens");
    draw(canvases[1],"Coastal lighthouse");
    return image;
  });
  await writeFile(process.argv[2],Buffer.from(png,"base64"));
  await page.pdf({path:process.argv[3],preferCSSPageSize:true,printBackground:true});
  await page.evaluate(()=>{
    const paragraph=document.createElement("p");
    paragraph.style.cssText="margin:0;height:750px";
    paragraph.textContent="This first page contains a native text layer and must stay directly selectable.";
    document.querySelector("canvas").replaceWith(paragraph);
  });
  await page.pdf({path:join(dirname(process.argv[3]),"Mixed.pdf"),preferCSSPageSize:true,printBackground:true});
} finally { await browser.close(); }
