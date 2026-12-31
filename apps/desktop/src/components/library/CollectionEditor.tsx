import { LibraryTitle } from "../newspaper/EditionName";
import { useCallback, useState } from "react";
import { Plus, Trash2, X } from "lucide-react";
import { Button, Dialog, IconButton } from "../primitives";
import { sources } from "./home-api";
import { fields, type Change, type Collection, type Entry, type Field, type Rule } from "./collections-api";

const media = {...sources, newspaper:"Newspaper", clipping:"Clipping"};
const progress = {started:"Has a resume point", unstarted:"No resume point"};
const defaultRule: Rule = {field:"media", value:"newspaper"};

export function RuleSummary({collection}: {collection:Collection}) {
  const {rules} = collection;
  if (!rules.length) return null;
  return <details className="collection-hint">
    <summary>{rules.length===1 ? "Smart rule" : collection.any ? "Match any rule" : "Match all rules"}</summary>
    {rules.map(({field,value},i) => {
      const options: Record<string,string> = field==="media" ? media : field==="progress" ? progress : {};
      const label = Object.entries(options).find(([key]) => key===value)?.[1] ?? value;
      return <p key={i}>{fields[field]} · {label}</p>;
    })}
  </details>;
}

function Condition({rule, update, remove}: {rule: Rule; update: (next: Rule) => void; remove: () => void}) {
  const options = rule.field === "media" ? media : rule.field === "progress" ? progress : null;
  const name = fields[rule.field];
  return <div className="collection-rule">
    <select aria-label="Rule field" value={rule.field} onChange={event => {
      const field = event.target.value as Field;
      update(field === "days" ? {field,value:7} : {field,value:field === "media" ? "newspaper" : field === "progress" ? "started" : ""});
    }}>
      {Object.entries(fields).map(([key,label]) => <option key={key} value={key}>{label}</option>)}
    </select>
    {rule.field === "days" ?
      <input aria-label={name} required type="number" min={1} max={3650} value={rule.value || ""}
        onChange={e => update({field:"days",value:Number(e.target.value)})}/> :
      options ? <select aria-label={name} value={rule.value} onChange={e => update({...rule,value:e.target.value})}>
        {Object.entries(options).map(([key,label]) => <option key={key} value={key}>{label}</option>)}
      </select> : <input required aria-label={name} placeholder={rule.field === "tag" ? "Tag name" : "Words in title"}
        maxLength={rule.field === "tag" ? 64 : 128} value={rule.value} onChange={e => update({...rule,value:e.target.value})}/>}
    <IconButton type="button" aria-label="Remove rule" onClick={remove}><X/></IconButton>
  </div>;
}

export type Editing = {item:Entry} | {before?:Collection; parent:string|null};
export function CollectionEditor({editing, paths, submit, close}: {
  editing: Editing; paths: Map<string,string[]>; submit: (change: Change) => Promise<void>; close: () => void;
}) {
  const item = "item" in editing ? editing.item : undefined;
  const before = "before" in editing ? editing.before : undefined;
  const [name, setName] = useState(before?.name ?? "");
  const [parent, setParent] = useState("parent" in editing ? editing.parent : null);
  const [matchAny, setMatchAny] = useState(before?.any ?? false);
  const [rules, setRules] = useState(before?.rules ?? []);
  const [tags, setTags] = useState(item?.labels.tags.join(", ") ?? "");
  const [assigned, setAssigned] = useState(item?.labels.collections ?? []);
  const [deleting, setDeleting] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const dismiss = useCallback(() => { if (!busy) close(); }, [busy, close]);
  const title = item ? "Organize item" : deleting ? "Remove collection?" : before ? "Edit collection" : "New collection";
  async function save() {
    setBusy(true);
    setError("");
    const collection = {name:name.trim(),parent,any:matchAny,rules};
    try {
      if (item) {
        await submit({action:"assign",kind:item.kind,id:item.id,before:item.labels,labels:{
          tags:tags.split(/[,，]/).map(t => t.trim()).filter(Boolean), collections:assigned
        }});
      } else if (before) {
        await submit(deleting ? {action:"delete",before} : {action:"update",before,collection});
      } else await submit({action:"create",collection});
      close();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
      setBusy(false);
    }
  }
  return <Dialog open title={title} className="collection-dialog" onOpenChange={dismiss}>
    <form onSubmit={e => { e.preventDefault(); void save(); }}>
      <fieldset disabled={busy}>
        {item ? <>
          <strong><LibraryTitle item={item}/>{item.issue && " · " + item.issue}</strong>
          <label>Tags<input value={tags} onChange={e => setTags(e.target.value)} placeholder="Design, print, history"/></label>
          <small>Separate tags with commas.</small>
          <strong>Collections</strong>
          {paths.size === 0 && <p>Choose New collection in Collections to group items.</p>}
          <div className="collection-choices">
            {[...paths].map(([key,path]) => {
              const match = assigned.find(n => fold(n) === fold(key));
              return <label key={key}>
                <input type="checkbox" checked={!!match} onChange={() => setAssigned(match ? assigned.filter(n => n !== match) : [...assigned,key])}/>
                {path.join(" / ")}
              </label>;
            })}
          </div>
          {!!item.matches.length && <small>Also matched by rules in {item.matches.join(", ")}.</small>}
        </> : deleting ? <p>Remove “{name}” for everyone? Child collections move to the top level. Files, clippings and tags stay in your library.</p> : <>
          <label>Collection name<input required maxLength={64} value={name} onChange={e => setName(e.target.value)} placeholder="Reading list"/></label>
          <label>Parent collection<select value={parent ?? ""} onChange={e => setParent(e.target.value || null)}>
            <option value="">Top level</option>
            {[...paths].filter(([,path]) => !before || !path.includes(before.name)).map(([key,path]) =>
              <option key={key} value={key}>{path.join(" / ")}</option>)}
          </select></label>
          <div className="collection-line"><strong>Smart rules</strong>
            <Button type="button" variant="ghost" disabled={rules.length >= 12} onClick={() => setRules([...rules,defaultRule])}><Plus/>Add rule</Button>
          </div>
          {rules.length > 0 && <select aria-label="Match rules" value={matchAny ? "any" : "all"} onChange={e => setMatchAny(e.target.value === "any")}>
            <option value="all">Match all rules</option><option value="any">Match any rule</option>
          </select>}
          {rules.map((rule,i) => <Condition key={i} rule={rule} remove={() => setRules(rules.filter((_,j) => i!==j))}
            update={next => setRules(rules.map((r,j) => i===j ? next : r))}/>)}
          <small>Matching items appear automatically alongside items you add by hand.</small>
        </>}
        {error && <p role="alert">{error}</p>}
        <div className="collection-line">
          {before && !deleting ? <Button type="button" variant="ghost" onClick={() => setDeleting(true)}><Trash2/>Remove</Button>
            : <Button type="button" variant="ghost" onClick={deleting ? () => setDeleting(false) : dismiss}>Cancel</Button>}
          <Button type="submit" variant="primary" loading={busy}>{deleting ? "Confirm removal" : item ? "Save changes" : before ? "Save collection" : "Create collection"}</Button>
        </div>
      </fieldset>
    </form>
  </Dialog>;
}

// Match SQLite NOCASE, including clipping labels created offline.
export const fold = (value: string) => value.replace(/[A-Z]/g, c => c.toLowerCase());
