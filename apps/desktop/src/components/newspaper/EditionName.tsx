import "./edition-name.css";

// Older desktop rows and cached issues may carry just one of the two names.
export const standardEditions = [
  ["NY", "紐約", "New York", "daily"],
  ["LA", "洛杉磯", "Los Angeles", "daily"],
  ["SF", "舊金山", "San Francisco", "daily"],
  ["NJ", "新賓", "New Jersey / Pennsylvania", "daily"],
  ["DC", "大華府", "Washington, D.C.", "daily"],
  ["BO", "波士頓", "Boston", "daily"],
  ["AT", "美東南", "Southeast U.S.", "daily"],
  ["CH", "芝加哥", "Chicago", "daily"],
  ["TX", "德州", "Texas", "daily"],
  ["SE", "西雅圖／夏威夷", "Seattle / Hawaii", "daily"],
  ["NW", "世界周刊（美東）", "World Journal Weekly — East", "weekly"],
  ["LW", "世界周刊（美西南）", "World Journal Weekly — Southwest", "weekly"],
  ["SW", "世界周刊（美西北）", "World Journal Weekly — Northwest", "weekly"]
];

export function EditionName({ name, english }: { name: string; english?: string }) {
  const fallback = !english || name === english
    ? standardEditions.find(([, zh, en]) => name === zh || name === en) : undefined;
  const primary = fallback?.[1] ?? name;
  const secondary = fallback?.[2] ?? english;
  return <bdi className="edition-name">
    <strong lang={/\p{Script=Han}/u.test(primary) ? "zh-Hant" : undefined} title={primary}>{primary}</strong>
    {secondary && secondary !== primary && <strong lang="en" title={secondary}>{secondary}</strong>}
  </bdi>;
}

export function LibraryTitle({ item }: { item: { kind: string; title: string; titleZh?: string } }) {
  return item.kind === "newspaper"
    ? <EditionName name={item.titleZh || item.title} english={item.title}/>
    : item.title;
}
