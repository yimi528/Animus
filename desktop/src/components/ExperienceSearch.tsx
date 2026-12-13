import { useEffect, useRef, useState } from "react";
import type { AnimusClient, CharacterConfig } from "@animus/client";
import type { Locale } from "../i18n";

const labels = {
  zh: { title: "查找经历", search: "搜索本机记录", tags: "按标签筛选（空格或逗号分隔）", device: "来源设备 ID", more: "更早的记录", back: "返回搜索", open: "查看这段经历", empty: "没有符合条件的本机记录", user: "我", titleHit: "标题", close: "关闭", from: "开始日期", to: "结束日期", editTags: "编辑标签", saveTags: "保存标签" },
  en: { title: "History", search: "Search local history", tags: "Filter by tags (space or comma)", device: "Source device ID", more: "Older entries", back: "Back to search", open: "View experience", empty: "No matching local entries", user: "You", titleHit: "Title", close: "Close", from: "From", to: "Through", editTags: "Tags", saveTags: "Save tags" },
  ja: { title: "履歴検索", search: "ローカル履歴を検索", tags: "タグ絞り込み（空白またはカンマ区切り）", device: "端末 ID", more: "以前の記録", back: "検索に戻る", open: "この履歴を開く", empty: "該当する記録がありません", user: "自分", titleHit: "件名", close: "閉じる", from: "開始日", to: "終了日", editTags: "タグ", saveTags: "タグを保存" },
};
type Rows = Awaited<ReturnType<AnimusClient["searchExperiences"]>>;
const field = "min-w-0 border border-[var(--border)] rounded-md bg-[var(--bg)] px-2 py-1.5";

function parseTagInput(raw: string): string[] {
  return raw
    .split(/[\s,，]+/)
    .map((s) => s.trim().replace(/^#+/, "").toLowerCase())
    .filter(Boolean);
}

export function ExperienceSearch({ client, characters, selected, locale }: {
  client: AnimusClient;
  characters: CharacterConfig[];
  selected: string | null;
  locale: Locale;
}) {
  const t = labels[locale];
  const dialog = useRef<HTMLDialogElement>(null);
  const [character, choose] = useState("");
  const [text, setText] = useState("");
  const [tagFilter, setTagFilter] = useState("");
  const [device, setDevice] = useState("");
  const [start, setStart] = useState("");
  const [end, setEnd] = useState("");
  const [detail, setDetail] = useState<string>();
  const [detailTagsDraft, setDetailTagsDraft] = useState("");
  const [savingTags, setSavingTags] = useState(false);
  const [before, setBefore] = useState<[number, number]>();
  const [items, setItems] = useState<Rows>([]);
  const [more, setMore] = useState(false);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [reloadTick, setReloadTick] = useState(0);
  const charName = characters.find(c => c.character_id === character)?.display_name;

  function reset() {
    setBefore(undefined);
    setItems([]);
    setMore(false);
  }

  useEffect(() => {
    if (!character) return;
    let stale = false;
    setBusy(true);
    setError("");
    const timer = setTimeout(async () => {
      try {
        const parsedTags = detail ? [] : parseTagInput(tagFilter);
        const page = await client.searchExperiences(character, {
          query: detail ? "" : text,
          tags: parsedTags.length ? parsedTags : undefined,
          experience_id: detail,
          source_device_id: detail ? undefined : device.trim() || undefined,
          since: !detail && start ? new Date(start + "T00:00:00").getTime() : undefined,
          until: !detail && end ? new Date(end + "T23:59:59.999").getTime() : undefined,
          before,
          limit: 40,
        });
        if (stale) return;
        setItems(old => before ? [...old, ...page] : page);
        if (detail && !before && page[0]) {
          setDetailTagsDraft(page[0].tags.join(" "));
        }
        setMore(page.length === 40);
      } catch (e) {
        if (!stale) setError(String(e));
      } finally {
        if (!stale) setBusy(false);
      }
    }, 180);
    return () => { stale = true; clearTimeout(timer); };
  }, [client, character, detail, text, tagFilter, device, start, end, before, reloadTick]);

  async function handleSaveDetailTags() {
    if (!character || !detail) return;
    setSavingTags(true);
    setError("");
    try {
      const nextTags = parseTagInput(detailTagsDraft);
      const res = await client.updateExperienceTags(character, detail, nextTags);
      setDetailTagsDraft(res.tags.join(" "));
      reset();
      setReloadTick(n => n + 1);
    } catch (e) {
      setError(String(e));
    } finally {
      setSavingTags(false);
    }
  }

  return <>
    <button className="no-drag shrink-0 ml-auto mr-2 px-2 py-1 text-xs cursor-pointer rounded hover:bg-current/5"
      disabled={!selected} onClick={() => { choose(selected ?? ""); dialog.current?.showModal(); }}>
      {t.title}
    </button>
    <dialog ref={dialog} aria-label={t.title} onClose={() => { reset(); choose(""); setDetail(undefined); setDetailTagsDraft(""); }}
      className="no-drag m-auto rounded-xl w-[680px] max-w-[92vw] max-h-[82vh] bg-[var(--surface)] text-[var(--fg)] backdrop:bg-black/45 text-xs select-text">
      <header className="sticky top-0 bg-[var(--surface)] p-4 border-b border-[var(--border)] space-y-3">
        <div className="flex items-center justify-between">
          <strong>{t.title} · {charName}</strong>
          <button onClick={() => dialog.current?.close()} className="cursor-pointer">{t.close}</button>
        </div>
        {detail ? (
          <div className="space-y-2">
            <button className="cursor-pointer text-[var(--accent)]" onClick={() => { reset(); setDetail(undefined); setDetailTagsDraft(""); }}>← {t.back}</button>
            <div className="flex gap-2">
              <input className={field + " flex-1"} placeholder={t.editTags} value={detailTagsDraft}
                onChange={e => setDetailTagsDraft(e.target.value)} />
              <button type="button" disabled={savingTags} onClick={() => void handleSaveDetailTags()}
                className="shrink-0 px-3 py-1.5 rounded-md bg-[var(--accent-soft)] text-[var(--accent)] cursor-pointer disabled:opacity-50">
                {savingTags ? "…" : t.saveTags}
              </button>
            </div>
          </div>
        ) : (
          <div className="grid grid-cols-2 sm:grid-cols-4 gap-2">
            <input type="search" autoFocus maxLength={256} className={field + " col-span-2 sm:col-span-4"}
              placeholder={t.search} aria-label={t.search} value={text} onChange={e => { reset(); setText(e.target.value); }} />
            <input className={field + " col-span-2 sm:col-span-4"} maxLength={256}
              placeholder={t.tags} aria-label={t.tags} value={tagFilter} onChange={e => { reset(); setTagFilter(e.target.value); }} />
            <select className={field} value={character} onChange={e => { reset(); choose(e.target.value); }}>
              {characters.map(c => <option key={c.character_id} value={c.character_id}>{c.display_name}</option>)}
            </select>
            <input className={field} value={device} placeholder={t.device} aria-label={t.device}
              onChange={e => { reset(); setDevice(e.target.value); }} />
            <input className={field} type="date" aria-label={t.from} title={t.from} value={start} onChange={e => { reset(); setStart(e.target.value); }} />
            <input className={field} type="date" aria-label={t.to} title={t.to} value={end} onChange={e => { reset(); setEnd(e.target.value); }} />
          </div>
        )}
      </header>
      {error && <p role="alert" className="p-4 text-[var(--danger)]">{error}</p>}
      {!busy && !error && !items.length && <p className="text-center p-8">{t.empty}</p>}
      {items.map(row => <article key={row.event_id} className="border-b border-[var(--border)] p-4 space-y-2">
        <div className="flex items-center gap-2 flex-wrap text-[var(--fg-muted)]">
          <strong>{row.kind === "input_recorded" ? t.user : row.kind === "agent_step_completed" ? charName : t.titleHit}</strong>
          <time>{new Date(row.cursor[0]).toLocaleString(locale)}</time>
          <button className="truncate cursor-pointer" title={t.device} onClick={() => {
            if (detail || device !== row.source_device_id) { reset(); setDetail(undefined); setDevice(row.source_device_id); }
          }}>{row.source_device_id}</button>
          {row.tags.map(tag => (
            <button key={tag} type="button" className="px-1.5 py-0.5 rounded bg-[var(--surface-muted)] text-[10px] cursor-pointer hover:text-[var(--accent)]"
              onClick={() => { reset(); setDetail(undefined); setTagFilter(tag); }}>
              #{tag}
            </button>
          ))}
          {!detail && <button className="ml-auto shrink-0 cursor-pointer text-[var(--accent)]"
            onClick={() => { reset(); setDetail(row.experience_id); setDetailTagsDraft(row.tags.join(" ")); }}>{t.open}</button>}
        </div>
        <p className="whitespace-pre-wrap break-words leading-relaxed">{row.text}</p>
      </article>)}
      {(more || busy) && <button className="w-full py-3 cursor-pointer" disabled={busy}
        onClick={() => setBefore(items.at(-1)?.cursor)}>{busy ? "…" : t.more}</button>}
    </dialog>
  </>;
}
