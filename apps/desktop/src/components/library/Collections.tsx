import { LibraryTitle } from "../newspaper/EditionName";
import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { ChevronLeft, Folder, FolderOpen, FolderPlus, Hash, Library, ListFilter, Pencil, Tags } from "lucide-react";
import { Button, IconButton } from "../primitives";
import { type Item, sources } from "./home-api";
import { catalog, type Catalog, type Change, type Collection, type Entry } from "./collections-api";
import { CollectionEditor, RuleSummary, fold, type Editing } from "./CollectionEditor";
import "./collections.css";

function indexOfLibrary({items,collections}:Catalog) {
  const nodes = new Map(collections.map(c => [c.name,c]));
  const paths = new Map<string,string[]>();
  for (const node of collections) {
    const path = [node.name];
    let parent = node.parent;
    while (parent && !path.includes(parent)) {
      path.unshift(parent);
      parent = nodes.get(parent)?.parent ?? null;
    }
    paths.set(node.name,path);
  }
  const ordered = [...paths].sort(([,a],[,b]) => {
    for (let i=0; i<Math.min(a.length,b.length); i++) {
      if (a[i] !== b[i]) return a[i].localeCompare(b[i]);
    }
    return a.length-b.length;
  });
  const tags = new Map<string,string>();
  const groups = new Map<string,Set<Entry>>();
  for (const item of items) {
    for (const tag of item.labels.tags) tags.set(fold(tag),tag);
    for (const name of [...item.labels.collections,...item.matches]) {
      const key = nodes.has(name) ? name : collections.find(c => fold(c.name) === fold(name))?.name;
      for (const ancestor of paths.get(key ?? "") ?? []) {
        const members = groups.get(ancestor) ?? new Set<Entry>();
        members.add(item);
        groups.set(ancestor,members);
      }
    }
  }
  return {nodes,paths:new Map(ordered),groups,tags:[...tags.values()].sort((a,b)=>a.localeCompare(b))};
}

const empty: Catalog = {items:[],collections:[]};
type Props = {
  revision:number; query:string; editable:boolean; initial:Item|null; close:()=>void;
  open:(item:Item,button:HTMLElement)=>void; cover:(item:Item)=>ReactNode;
};

export default function Collections({revision,query,editable,initial,close,open,cover}: Props) {
  const [data,setData] = useState<Catalog>();
  const [selected,setSelected] = useState("");
  const [tag,setTag] = useState("");
  const [limit,setLimit] = useState(40);
  const [error,setError] = useState("");
  const [editing,setEditing] = useState<Editing>();
  const pending = useRef(initial);
  const sequence = useRef(0);
  const dismiss = useCallback(() => setEditing(undefined), []);
  const {nodes,paths,groups,tags} = useMemo(() => indexOfLibrary(data ?? empty),[data]);
  const current = nodes.get(selected);
  const activeTag = tags.find(t => fold(t)===fold(tag));

  useEffect(() => {
    const request = ++sequence.current;
    catalog().then(next => {
      if (request !== sequence.current) return;
      setError("");
      setData(next);
      const target = pending.current;
      if (target) {
        pending.current = null;
        const item = next.items.find(i => i.id===target.id && i.kind===target.kind);
        if (item && editable) setEditing({item});
      }
    }).catch(e => {
      if (request === sequence.current) { setData(undefined); setError(e instanceof Error ? e.message : String(e)); }
    });
    return () => { sequence.current++; };
  },[revision,editable]);

  function choose(name:string) { setSelected(name); setTag(""); setLimit(40); }
  async function submit(change:Change) {
    const next = await catalog(change);
    sequence.current++;
    setData(next);
    if (change.action !== "assign") choose(change.action === "delete" ? change.before.parent ?? "" : change.collection.name);
  }
  const contents = current ? [...(groups.get(current.name) ?? [])] : data?.items ?? [];
  const results = contents.filter(item =>
    (!activeTag || item.labels.tags.some(t=>fold(t)===fold(activeTag))) &&
    (!query || [item.title,item.titleZh,item.issue,sources[item.kind],...item.labels.tags].join(" ").toLocaleLowerCase().includes(query))
  );
  const tree = [...paths];
  const edit = (before?:Collection) => setEditing({before,parent:before ? before.parent : current?.name ?? null});
  return <section className="collection-view" data-shelf="collections" aria-label="Collections">
    <div className="collection-line">
      <Button variant="ghost" onClick={close}><ChevronLeft/>All shelves</Button>
      {editable && data && <Button onClick={() => edit()}><FolderPlus/>New collection</Button>}
    </div>
    {error ? <p role="alert">{error}</p> : !data ? <p role="status">Loading collections…</p> :
    <div className="collection-layout">
      <nav aria-label="Your collections">
        <button aria-current={!current || undefined} onClick={()=>choose("")}><Library/>All items<small>{data.items.length}</small></button>
        {tree.map(([key,path]) => {
          const Icon = nodes.get(key)?.rules.length ? ListFilter : key===current?.name ? FolderOpen : Folder;
          return <button key={key} aria-current={current?.name===key || undefined} title={path.join(" / ")}
            style={{paddingLeft:12+Math.min(5,path.length-1)*15}} onClick={()=>choose(key)}>
            <Icon/><span>{key}</span><small>{groups.get(key)?.size ?? 0}</small>
          </button>;
        })}
      </nav>
      <select className="collection-picker" aria-label="Select collection" value={current?.name ?? ""} onChange={e=>choose(e.target.value)}>
        <option value="">All items</option>
        {tree.map(([key,path])=><option key={key} value={key}>{path.join(" / ")}</option>)}
      </select>
      <div className="collection-content">
        {current?.parent && <button className="collection-up" onClick={()=>choose(current.parent ?? "")}><ChevronLeft/>{current.parent}</button>}
        <div className="collection-line">
          <h2>{current?.name ?? "All items"}</h2>
          {editable && current && <IconButton title="Edit collection" aria-label="Edit collection" onClick={()=>edit(current)}><Pencil/></IconButton>}
        </div>
        {current && <RuleSummary key={current.name} collection={current}/>}
        <div className="collection-line collection-count">
          <small role="status">{results.length} {results.length===1 ? "item" : "items"}</small>
          {tags.length>0 && <label><Hash/><select aria-label="Filter by tag" value={activeTag ?? ""} onChange={e=>{setTag(e.target.value);setLimit(40);}}>
            <option value="">All tags</option>
            {tags.map(t=><option key={t} value={t}>{t}</option>)}
          </select></label>}
        </div>
        {!results.length && <p className="collection-hint">{query || activeTag ? "No items match these filters." :
          current && editable ? "Choose All items and use Organize to add something here." : "No available items."}</p>}
        {results.slice(0,limit).map(item => <article key={item.kind+":"+item.id}>
          <button className="collection-item" onClick={e => open(item,e.currentTarget)}>
            {cover(item)}
            <span><strong><LibraryTitle item={item}/></strong><small>{[sources[item.kind],item.issue,...item.labels.tags.map(t=>"#"+t)].filter(Boolean).join(" · ")}</small></span>
          </button>
          {editable && <IconButton title="Organize" aria-label={"Organize "+item.title+(item.issue ? " "+item.issue : "")} onClick={()=>setEditing({item})}><Tags/></IconButton>}
        </article>)}
        {results.length>limit && <Button onClick={()=>setLimit(limit+40)}>Show more</Button>}
      </div>
    </div>}
    {editing && editable && data && <CollectionEditor editing={editing} paths={paths} submit={submit} close={dismiss}/>}
  </section>;
}
