import { cachedAnnotations, withDrafts } from "./annotations";
import { canAnnotate, noteKey, type Edition, type Library } from "./offline";
import type { Item } from "./home-api";
import type { Place } from "./book-api";

export const names = { note:"Note", clip:"Clip", highlight:"Highlight", bookmark:"Bookmark" };
export type Note = {
  id:string; item:Item; kind:keyof typeof names; location:string;
  quote:string; note:string; tags:string[]; collections:string[];
  status?:string;
};

export function placeLabel(item:Pick<Item,"fileType">, place:Place) {
  return (item.fileType==="pdf" ? "Page " : "Section ")+place.position+
    (place.block ? " · Paragraph "+(place.block+1) : "")+
    (place.offset ? " · "+Math.round(place.offset/10000)+"%" : "");
}

// Read the same cached annotations and pending edits as the reader. An
// unsent removal hides the saved copy, and an edit replaces it exactly once.
export async function savedNotes(data:Library,{item,pages}:Edition) {
  const book=noteKey(item);
  const results:Note[]=[];
  const {grant,annotationDrafts}=data;
  if (canAnnotate(book,grant)) {
    const saved=await cachedAnnotations(book);
    for (const {body,labels} of withDrafts(book,saved,annotationDrafts)) {
      const page=pages.find(p=>p.id===body.pageId);
      const draft=annotationDrafts?.get(body.id);
      results.push({
        id:"booknote."+book+"."+body.id, kind:body.kind,
        item:{...item,annotation:body.id,target:page?.id ?? null},
        location:page ? "Page "+page.pageNumber : placeLabel(item,body.place),
        quote:body.quote, note:body.noteMarkdown,
        tags:grant.viewLabels ? labels.tags : [], collections:grant.viewLabels ? labels.collections : [],
        status:draft?.error ? "Review needed" : draft ? "Waiting to sync" : undefined
      });
    }
  }
  if (grant.progress) {
    const mark={kind:"bookmark" as const,quote:"",note:"",tags:[],collections:[]};
    if (item.kind==="file") {
      for (const p of data.books?.get(item.id)?.places.bookmarks ?? []) {
        results.push({...mark,id:[book,p.position,p.block,p.offset].join("."),item:{...item,place:p},location:placeLabel(item,p)});
      }
    } else {
      const page=pages.find(p=>p.id===data.reading.get(item.id)?.bookmark);
      if (page) results.push({...mark,id:book,item:{...item,target:page.id},location:"Page "+page.pageNumber});
    }
  }
  return results;
}

export function clippingDrafts(data:Library):Note[] {
  if (!data.grant.createClippings) return [];
  return Array.from(data.drafts ?? [],([id,draft])=>{
    const {annotation}=draft.request;
    return {
      id,kind:"clip",location:"Clipping draft",quote:"",note:annotation?.noteMarkdown ?? "",
      tags:annotation?.tags ?? [],collections:annotation?.collections ?? [],
      item:{id,draft:id,title:draft.title,kind:"clipping",target:null,issue:null,partial:false,
        position:null,total:null,resumed:null,added:0},
      status:draft.error ? "Review needed" : draft.queued ? "Waiting to sync" : "Only on this browser"
    };
  });
}
