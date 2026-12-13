import { useRef, useState } from "react";
import type { AnimusClient, SkillAuditEntry, SkillEntry } from "@animus/client";
import type { Locale } from "../i18n";

const labels = {
  zh: {
    button: "技能与审计",
    title: "技能库与变更审计",
    tabSkills: "技能文件",
    tabAudit: "变更审计",
    create: "新建自有技能",
    slug: "唯一标识（如 dft-ts-search）",
    name: "名称",
    desc: "一句话适用场景",
    path: "文件路径（SKILL.md 或 refs/xxx.md）",
    content: "正文内容（单文件上限 128 KB）",
    reason: "变更原因（写入审计日志）",
    save: "保存文件",
    addRef: "+ 新增 refs/ 文件",
    deleteFile: "删除此 ref",
    deleteSkill: "删除整个技能",
    readonly: "插件只读",
    self: "角色自有",
    emptySkills: "暂无技能。插件工具包可自带只读技能，角色也会在复盘高复用经历后自主沉淀自有技能。",
    emptyAudit: "尚无任何技能变更记录。",
    agent: "Agent 自主变更",
    user: "用户手动变更",
    close: "关闭",
    confirmDeleteSkill: "确定删除整个自有技能？历史变更审计记录仍会保留。",
    confirmDeleteFile: "确定删除此参考文件？",
  },
  en: {
    button: "Skills & Audit",
    title: "Skills & Change Audit",
    tabSkills: "Skills",
    tabAudit: "Audit log",
    create: "New self skill",
    slug: "Slug (e.g. dft-ts-search)",
    name: "Display name",
    desc: "Short applicability description",
    path: "File path (SKILL.md or refs/...)",
    content: "Content (128 KB max per file)",
    reason: "Reason for change (recorded in audit log)",
    save: "Save file",
    addRef: "+ Add refs/ file",
    deleteFile: "Delete ref",
    deleteSkill: "Delete skill",
    readonly: "Plugin readonly",
    self: "Self-maintained",
    emptySkills: "No skills yet. Plugin bundles can ship read-only skills, and the character distills reusable self skills automatically.",
    emptyAudit: "No skill mutations recorded yet.",
    agent: "Agent",
    user: "User",
    close: "Close",
    confirmDeleteSkill: "Delete this self-maintained skill? Audit history remains preserved.",
    confirmDeleteFile: "Delete this reference file?",
  },
  ja: {
    button: "スキル・監査",
    title: "スキルと変更監査",
    tabSkills: "スキル",
    tabAudit: "変更履歴",
    create: "新規スキル",
    slug: "スラッグ (例: dft-ts-search)",
    name: "名前",
    desc: "概要",
    path: "パス (SKILL.md または refs/...)",
    content: "本文 (1ファイル最大 128 KB)",
    reason: "変更理由 (監査ログに記録)",
    save: "保存",
    addRef: "+ refs/ ファイル追加",
    deleteFile: "ファイル削除",
    deleteSkill: "スキル削除",
    readonly: "プラグイン読取専用",
    self: "キャラクター管理",
    emptySkills: "スキルはまだありません。",
    emptyAudit: "変更履歴はありません。",
    agent: "Agent",
    user: "User",
    close: "閉じる",
    confirmDeleteSkill: "このスキルを削除しますか？監査履歴は残ります。",
    confirmDeleteFile: "この参照ファイルを削除しますか？",
  },
};

const field = "w-full rounded border border-[var(--border)] bg-[var(--bg)] px-2.5 py-1.5 text-xs";
const btn = "px-3 py-1.5 rounded bg-[var(--accent-soft)] text-[var(--accent)] cursor-pointer disabled:opacity-40";

export function SkillStudio({
  client,
  characterId,
  locale,
}: {
  client: AnimusClient;
  characterId: string;
  locale: Locale;
}) {
  const t = labels[locale];
  const dialog = useRef<HTMLDialogElement>(null);
  const [tab, setTab] = useState<"skills" | "audit">("skills");
  const [skills, setSkills] = useState<SkillEntry[]>([]);
  const [audit, setAudit] = useState<SkillAuditEntry[]>([]);
  const [selectedSlug, setSelectedSlug] = useState<string>("");
  const [selectedPath, setSelectedPath] = useState<string>("SKILL.md");
  const [creating, setCreating] = useState(false);

  const [draftSlug, setDraftSlug] = useState("");
  const [draftName, setDraftName] = useState("");
  const [draftDesc, setDraftDesc] = useState("");
  const [draftPath, setDraftPath] = useState("SKILL.md");
  const [draftContent, setDraftContent] = useState("");
  const [draftReason, setDraftReason] = useState("");

  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  const activeSkill = skills.find((s) => s.slug === selectedSlug) ?? null;

  async function refresh(keepSlug?: string) {
    setBusy(true);
    setError("");
    try {
      const res = await client.listSkills(characterId);
      setSkills(res.skills);
      setAudit(res.audit);
      const nextSlug =
        keepSlug && res.skills.some((s) => s.slug === keepSlug)
          ? keepSlug
          : res.skills[0]?.slug ?? "";
      setSelectedSlug(nextSlug);
      const nextSkill = res.skills.find((s) => s.slug === nextSlug);
      if (nextSkill) {
        const nextPath = nextSkill.files["SKILL.md"] !== undefined
          ? "SKILL.md"
          : Object.keys(nextSkill.files)[0] ?? "SKILL.md";
        loadIntoEditor(nextSkill, nextPath);
      }
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }

  function loadIntoEditor(skill: SkillEntry, path: string) {
    setCreating(false);
    setSelectedSlug(skill.slug);
    setSelectedPath(path);
    setDraftSlug(skill.slug);
    setDraftName(skill.name);
    setDraftDesc(skill.description);
    setDraftPath(path);
    setDraftContent(skill.files[path] ?? "");
    setDraftReason("");
  }

  function startNewSkill() {
    setCreating(true);
    setSelectedSlug("");
    setSelectedPath("SKILL.md");
    setDraftSlug("");
    setDraftName("");
    setDraftDesc("");
    setDraftPath("SKILL.md");
    setDraftContent("");
    setDraftReason("");
    setError("");
  }

  function startNewRef() {
    if (!activeSkill || activeSkill.readonly) return;
    setCreating(false);
    setSelectedPath("refs/notes.md");
    setDraftSlug(activeSkill.slug);
    setDraftName(activeSkill.name);
    setDraftDesc(activeSkill.description);
    setDraftPath("refs/notes.md");
    setDraftContent("");
    setDraftReason("");
  }

  async function handleSave() {
    setBusy(true);
    setError("");
    try {
      const res = await client.upsertSkillFile(characterId, {
        slug: draftSlug.trim(),
        path: draftPath.trim() || "SKILL.md",
        name: draftPath.trim() === "SKILL.md" ? draftName.trim() || undefined : undefined,
        description: draftPath.trim() === "SKILL.md" ? draftDesc.trim() : undefined,
        content: draftContent,
        reason: draftReason.trim() || undefined,
      });
      await refresh(res.slug);
      setCreating(false);
      setSelectedPath(res.path);
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }

  async function handleDeleteRef() {
    if (!activeSkill || activeSkill.readonly || selectedPath === "SKILL.md") return;
    if (!window.confirm(t.confirmDeleteFile)) return;
    setBusy(true);
    setError("");
    try {
      await client.deleteSkillFile(characterId, activeSkill.slug, selectedPath, draftReason.trim());
      await refresh(activeSkill.slug);
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }

  async function handleDeleteSkill() {
    if (!activeSkill || activeSkill.readonly) return;
    if (!window.confirm(t.confirmDeleteSkill)) return;
    setBusy(true);
    setError("");
    try {
      await client.deleteSkill(characterId, activeSkill.slug, draftReason.trim());
      await refresh();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }

  return (
    <>
      <button
        type="button"
        className="text-xs text-[var(--accent)] cursor-pointer hover:underline"
        onClick={() => {
          dialog.current?.showModal();
          void refresh();
        }}
      >
        {t.button} ↗
      </button>
      <dialog
        ref={dialog}
        aria-label={t.title}
        className="m-auto w-[820px] max-w-[94vw] max-h-[84vh] rounded-xl bg-[var(--surface)] text-[var(--fg)] text-xs select-text backdrop:bg-black/45"
      >
        <header className="sticky top-0 z-10 flex items-center gap-3 p-4 border-b border-[var(--border)] bg-[var(--surface)]">
          <strong className="mr-auto">{t.title} · {characterId}</strong>
          <button
            type="button"
            className={`px-2.5 py-1 rounded cursor-pointer ${tab === "skills" ? "bg-[var(--accent-soft)] text-[var(--accent)]" : ""}`}
            onClick={() => setTab("skills")}
          >
            {t.tabSkills} ({skills.length})
          </button>
          <button
            type="button"
            className={`px-2.5 py-1 rounded cursor-pointer ${tab === "audit" ? "bg-[var(--accent-soft)] text-[var(--accent)]" : ""}`}
            onClick={() => setTab("audit")}
          >
            {t.tabAudit} ({audit.length})
          </button>
          <button type="button" className="cursor-pointer" onClick={() => dialog.current?.close()}>
            {t.close}
          </button>
        </header>

        {error && (
          <p role="alert" className="px-4 pt-3 text-[var(--danger)] break-words">
            {error}
          </p>
        )}

        {tab === "skills" ? (
          <div className="grid grid-cols-1 md:grid-cols-[220px_1fr] min-h-[420px]">
            <aside className="border-r border-[var(--border)] p-3 space-y-2 overflow-y-auto max-h-[68vh]">
              <button type="button" className={btn + " w-full"} onClick={startNewSkill}>
                + {t.create}
              </button>
              {skills.length === 0 && !creating && (
                <p className="text-[var(--fg-muted)] leading-relaxed pt-2">{t.emptySkills}</p>
              )}
              {skills.map((s) => (
                <div
                  key={s.slug}
                  className={`rounded border p-2 space-y-1 cursor-pointer ${
                    !creating && selectedSlug === s.slug
                      ? "border-[var(--accent)] bg-[var(--surface-muted)]"
                      : "border-[var(--border)]"
                  }`}
                  onClick={() => loadIntoEditor(s, "SKILL.md")}
                >
                  <div className="flex items-center justify-between gap-1">
                    <strong className="truncate">{s.name}</strong>
                    <span className="text-[10px] px-1 rounded bg-[var(--bg)] text-[var(--fg-muted)] shrink-0">
                      {s.readonly ? t.readonly : t.self}
                    </span>
                  </div>
                  <div className="font-mono text-[10px] text-[var(--fg-muted)] truncate">
                    skill://{s.slug} · {Object.keys(s.files).length} files
                  </div>
                </div>
              ))}
            </aside>

            <fieldset disabled={busy} className="p-4 space-y-3 overflow-y-auto max-h-[68vh]">
              {(creating || activeSkill) ? (
                <>
                  {!creating && activeSkill && (
                    <div className="flex items-center gap-1.5 flex-wrap">
                      {Object.keys(activeSkill.files).map((filePath) => (
                        <button
                          key={filePath}
                          type="button"
                          onClick={() => loadIntoEditor(activeSkill, filePath)}
                          className={`px-2 py-1 rounded font-mono text-[11px] cursor-pointer border ${
                            selectedPath === filePath
                              ? "border-[var(--accent)] bg-[var(--accent-soft)] text-[var(--accent)]"
                              : "border-[var(--border)] bg-[var(--bg)]"
                          }`}
                        >
                          {filePath}
                        </button>
                      ))}
                      {!activeSkill.readonly && (
                        <button
                          type="button"
                          onClick={startNewRef}
                          className="px-2 py-1 rounded text-[11px] cursor-pointer border border-dashed border-[var(--border)]"
                        >
                          {t.addRef}
                        </button>
                      )}
                    </div>
                  )}

                  {creating && (
                    <input
                      className={field + " font-mono"}
                      placeholder={t.slug}
                      value={draftSlug}
                      onChange={(e) => setDraftSlug(e.target.value)}
                    />
                  )}

                  <div className="grid grid-cols-1 sm:grid-cols-2 gap-2">
                    <input
                      className={field + " font-mono"}
                      placeholder={t.path}
                      disabled={activeSkill?.readonly}
                      value={draftPath}
                      onChange={(e) => setDraftPath(e.target.value)}
                    />
                    {draftPath.trim() === "SKILL.md" && (
                      <input
                        className={field}
                        placeholder={t.name}
                        disabled={activeSkill?.readonly}
                        value={draftName}
                        onChange={(e) => setDraftName(e.target.value)}
                      />
                    )}
                  </div>

                  {draftPath.trim() === "SKILL.md" && (
                    <input
                      className={field}
                      placeholder={t.desc}
                      disabled={activeSkill?.readonly}
                      value={draftDesc}
                      onChange={(e) => setDraftDesc(e.target.value)}
                    />
                  )}

                  <textarea
                    className={field + " font-mono leading-relaxed"}
                    rows={12}
                    placeholder={t.content}
                    readOnly={activeSkill?.readonly}
                    value={draftContent}
                    onChange={(e) => setDraftContent(e.target.value)}
                  />

                  {(!activeSkill || !activeSkill.readonly) && (
                    <>
                      <input
                        className={field}
                        placeholder={t.reason}
                        value={draftReason}
                        onChange={(e) => setDraftReason(e.target.value)}
                      />
                      <div className="flex items-center gap-2">
                        <button
                          type="button"
                          className={btn}
                          disabled={!draftSlug.trim() || !draftPath.trim()}
                          onClick={() => void handleSave()}
                        >
                          {t.save}
                        </button>
                        {!creating && activeSkill && selectedPath !== "SKILL.md" && (
                          <button
                            type="button"
                            className="px-2.5 py-1.5 rounded text-[var(--danger)] cursor-pointer"
                            onClick={() => void handleDeleteRef()}
                          >
                            {t.deleteFile}
                          </button>
                        )}
                        {!creating && activeSkill && (
                          <button
                            type="button"
                            className="ml-auto px-2.5 py-1.5 rounded text-[var(--danger)] cursor-pointer"
                            onClick={() => void handleDeleteSkill()}
                          >
                            {t.deleteSkill}
                          </button>
                        )}
                      </div>
                    </>
                  )}
                </>
              ) : (
                <p className="text-[var(--fg-muted)] py-10 text-center">{t.emptySkills}</p>
              )}
            </fieldset>
          </div>
        ) : (
          <div className="p-4 space-y-3 max-h-[68vh] overflow-y-auto">
            {audit.length === 0 && (
              <p className="text-[var(--fg-muted)] text-center py-8">{t.emptyAudit}</p>
            )}
            {audit.map((entry) => (
              <article
                key={entry.event_id}
                className="rounded-lg border border-[var(--border)] bg-[var(--bg)] p-3 space-y-1.5"
              >
                <div className="flex items-center gap-2 flex-wrap text-[11px] text-[var(--fg-muted)]">
                  <span
                    className={`px-1.5 py-0.5 rounded font-medium ${
                      entry.actor === "agent"
                        ? "bg-[var(--accent-soft)] text-[var(--accent)]"
                        : "bg-[var(--surface-muted)] text-[var(--fg)]"
                    }`}
                  >
                    {entry.actor === "agent" ? t.agent : t.user}
                  </span>
                  <span className="font-mono">{entry.op.op}</span>
                  <span className="font-mono text-[var(--fg)]">
                    skill://{entry.op.slug}
                    {"path" in entry.op ? `/${entry.op.path}` : ""}
                  </span>
                  <span className="ml-auto">
                    {new Date(entry.occurred_at).toLocaleString(locale)} · {entry.source_device_id}
                  </span>
                </div>
                <p className="leading-relaxed break-words">{entry.reason}</p>
              </article>
            ))}
          </div>
        )}
      </dialog>
    </>
  );
}
