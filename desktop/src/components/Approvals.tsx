import { useEffect, useRef, useState } from "react";
import type { AnimusClient } from "@animus/client";
import type { Locale } from "../i18n";

const labels = {
  zh: { title: "操作审批", strict: "所有 Shell、写入、编辑和停止任务均需审批", once: "仅允许一次", grant: "相同操作允许 5 分钟", deny: "拒绝", none: "暂无待审批操作", clear: "撤销临时授权", history: "审批记录", close: "关闭", high: "高风险", actions: ["已申请","已拒绝","已批准一次","已临时授权","使用临时授权","已过期","工具已返回","工具报错"] },
  ja: { title: "操作の承認", strict: "シェル、書込、編集、タスク停止を毎回確認", once: "一度だけ許可", grant: "同じ操作を5分間許可", deny: "拒否", none: "保留中の操作なし", clear: "一時許可を取り消す", history: "履歴", close: "閉じる", high: "高リスク", actions: ["申請","拒否","一度許可","一時許可","一時許可を使用","期限切れ","応答","失敗"] },
  en: { title: "Approvals", strict: "Review all shell, write, edit and task stop operations", once: "Allow once", grant: "Allow identical calls for 5 min", deny: "Deny", none: "No pending requests", clear: "Revoke temporary grants", history: "Audit log", close: "Close", high: "High risk", actions: ["Requested","Denied","Approved once","Granted","Temporary grant used","Expired","Tool returned","Tool error"] },
};
const actions = ["requested","denied","approved","granted","temporary","expired","returned","failed"];

export function Approvals({ client, locale, online }: { client: AnimusClient; locale: Locale; online: boolean }) {
  const t = labels[locale];
  const dialog = useRef<HTMLDialogElement>(null);
  const [data, setData] = useState<Awaited<ReturnType<AnimusClient["approvals"]>>>();
  const [revision, reload] = useState(0);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [readError, setReadError] = useState("");
  const count = data?.requests.length ?? 0;

  useEffect(() => {
    if (!online) { setData(undefined); return; }
    let stale = false;
    let timer: number;
    async function refresh() {
      try {
        const latest = await client.approvals();
        if (!stale) { setData(latest); setReadError(""); }
      } catch (e) {
        if (!stale) { setReadError(String(e)); setData(undefined); }
      }
      if (!stale) timer = window.setTimeout(refresh, 2500);
    }
    void refresh();
    return () => { stale = true; window.clearTimeout(timer); };
  }, [client, online, revision]);

  async function act(fn: () => Promise<unknown>) {
    setBusy(true);
    setError("");
    try { await fn(); }
    catch (e) { setError(String(e)); }
    finally { setBusy(false); reload(n => n + 1); }
  }

  return <>
    <button type="button" className="cursor-pointer px-3 py-2 flex gap-2 text-xs items-center justify-between"
      onClick={() => { dialog.current?.showModal(); reload(n => n + 1); }}>
      {t.title}
      {count > 0 && <strong className="rounded-full px-2 bg-[var(--accent-soft)] text-[var(--accent)]">{count}</strong>}
    </button>
    <dialog ref={dialog} aria-label={t.title} className="m-auto w-[620px] max-w-[90vw] max-h-[80vh] rounded-xl text-xs bg-[var(--surface)] text-[var(--fg)] backdrop:bg-black/45 select-text">
      <header className="flex justify-between p-4 sticky top-0 bg-[var(--surface)]">
        <strong>{t.title} · {count}</strong>
        <button className="cursor-pointer" onClick={() => dialog.current?.close()}>{t.close}</button>
      </header>
      {(readError || error) && <p className="text-[var(--danger)] px-4" role="alert">{readError || error}</p>}
      {data && <fieldset disabled={busy} className="p-4 space-y-4">
        <label className="flex gap-2">
          <input type="checkbox" checked={data.review_all} onChange={e => {
            const review_all_mutations = e.target.checked;
            void act(() => client.patchConfig({ bash: { review_all_mutations } }));
          }} />{t.strict}
        </label>
        {data.temporary > 0 && <button className="cursor-pointer underline" onClick={() => void act(() => client.clearApprovals())}>{t.clear} ({data.temporary})</button>}
        {!count && <p className="text-center p-4 text-[var(--fg-muted)]">{t.none}</p>}
        {data.requests.map(r => <article className="border border-[var(--border)] rounded-lg p-3 space-y-3" key={r.id}>
          <div className="flex flex-wrap gap-2">
            <strong>{r.tool} · {r.device} · {r.character}</strong>
            {r.high_risk && <b className="text-[var(--danger)]">{t.high}</b>}
            <span className="ml-auto">{Math.max(0, Math.ceil((r.expires_at - Date.now()) / 1000))} s</span>
          </div>
          {r.requester && <p className="font-mono break-all">{r.requester}</p>}
          <pre className="whitespace-pre-wrap break-all p-3 bg-[var(--bg)] rounded">{JSON.stringify(r.arguments, null, 2)}</pre>
          <div className="flex gap-4 flex-wrap justify-end">
            <button className="mr-auto cursor-pointer text-[var(--danger)]" onClick={() => void act(() => client.decideApproval(r.id, "deny"))}>{t.deny}</button>
            {!r.high_risk && <button className="cursor-pointer" onClick={() => void act(() => client.decideApproval(r.id, "five_minutes"))}>{t.grant}</button>}
            <button className="px-3 py-2 cursor-pointer rounded bg-[var(--accent-soft)] text-[var(--accent)]" onClick={() => void act(() => client.decideApproval(r.id, "once"))}>{t.once}</button>
          </div>
        </article>)}
        <details>
          <summary className="cursor-pointer py-1">{t.history}</summary>
          {data.history.map((row, i) => <div key={row.id + row.action + i} className="border-t border-[var(--border)] py-2 space-y-1">
            <div className="flex gap-3">
              <time>{new Date(row.time).toLocaleString(locale)}</time>
              <strong>{row.tool} · {row.character}</strong>
              <span className="ml-auto">{t.actions[actions.indexOf(row.action)] ?? row.action}</span>
            </div>
            <div className="text-[var(--fg-muted)] break-all">{row.id} · {row.device} {row.requester} {row.actor}</div>
          </div>)}
        </details>
      </fieldset>}
    </dialog>
  </>;
}
