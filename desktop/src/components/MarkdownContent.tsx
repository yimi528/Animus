import React, { useState } from "react";

interface MarkdownContentProps {
  content: string;
  className?: string;
}

type Block =
  | { type: "code"; lang: string; code: string }
  | { type: "heading"; level: number; text: string }
  | { type: "hr" }
  | { type: "blockquote"; lines: string[] }
  | { type: "ul"; items: string[] }
  | { type: "ol"; items: string[]; start: number }
  | { type: "table"; headers: string[]; rows: string[][] }
  | { type: "paragraph"; lines: string[] };

function isTableSeparator(line: string): boolean {
  const trimmed = line.trim();
  if (!trimmed.includes("|")) return false;
  const cells = trimmed
    .replace(/^\|/, "")
    .replace(/\|$/, "")
    .split("|")
    .map((c) => c.trim());
  return cells.length > 0 && cells.every((c) => /^:?-{3,}:?$/.test(c));
}

function splitTableRow(line: string): string[] {
  return line
    .trim()
    .replace(/^\|/, "")
    .replace(/\|$/, "")
    .split("|")
    .map((c) => c.trim());
}

function parseBlocks(source: string): Block[] {
  const lines = source.replace(/\r\n?/g, "\n").split("\n");
  const blocks: Block[] = [];
  let i = 0;

  while (i < lines.length) {
    const line = lines[i] ?? "";
    const trimmed = line.trim();

    if (!trimmed) {
      i++;
      continue;
    }

    // Fenced code block (handles unclosed fences gracefully while streaming)
    const fenceMatch = /^```([^\s`]*)\s*$/.exec(trimmed);
    if (fenceMatch) {
      const lang = fenceMatch[1] ?? "";
      const codeLines: string[] = [];
      i++;
      while (i < lines.length && !/^```\s*$/.test((lines[i] ?? "").trim())) {
        codeLines.push(lines[i] ?? "");
        i++;
      }
      if (i < lines.length) i++; // consume closing fence
      blocks.push({ type: "code", lang, code: codeLines.join("\n") });
      continue;
    }

    // Horizontal rule
    if (/^(?:[-*_]\s*){3,}$/.test(trimmed)) {
      blocks.push({ type: "hr" });
      i++;
      continue;
    }

    // Heading (# .. ######)
    const headingMatch = /^(#{1,6})\s+(.+)$/.exec(trimmed);
    if (headingMatch) {
      blocks.push({
        type: "heading",
        level: (headingMatch[1] ?? "#").length,
        text: (headingMatch[2] ?? "").replace(/\s+#+\s*$/, ""),
      });
      i++;
      continue;
    }

    // GFM Table
    if (
      line.includes("|") &&
      i + 1 < lines.length &&
      isTableSeparator(lines[i + 1] ?? "")
    ) {
      const headers = splitTableRow(line);
      i += 2;
      const rows: string[][] = [];
      while (i < lines.length) {
        const rowLine = lines[i] ?? "";
        if (!rowLine.trim() || !rowLine.includes("|")) break;
        rows.push(splitTableRow(rowLine));
        i++;
      }
      blocks.push({ type: "table", headers, rows });
      continue;
    }

    // Blockquote
    if (/^\s*>\s?/.test(line)) {
      const qLines: string[] = [];
      while (i < lines.length && /^\s*>\s?/.test(lines[i] ?? "")) {
        qLines.push((lines[i] ?? "").replace(/^\s*>\s?/, ""));
        i++;
      }
      blocks.push({ type: "blockquote", lines: qLines });
      continue;
    }

    // Unordered list
    if (/^\s*[-*+]\s+/.test(line)) {
      const items: string[] = [];
      while (i < lines.length && /^\s*[-*+]\s+/.test(lines[i] ?? "")) {
        items.push((lines[i] ?? "").replace(/^\s*[-*+]\s+/, ""));
        i++;
      }
      blocks.push({ type: "ul", items });
      continue;
    }

    // Ordered list
    const olFirst = /^\s*(\d+)\.\s+(.+)$/.exec(line);
    if (olFirst) {
      const start = parseInt(olFirst[1] ?? "1", 10) || 1;
      const items: string[] = [];
      while (i < lines.length) {
        const m = /^\s*\d+\.\s+(.+)$/.exec(lines[i] ?? "");
        if (!m) break;
        items.push(m[1] ?? "");
        i++;
      }
      blocks.push({ type: "ol", items, start });
      continue;
    }

    // Paragraph (stop before another block starter)
    const pLines: string[] = [];
    while (i < lines.length) {
      const cur = lines[i] ?? "";
      const curTrim = cur.trim();
      if (!curTrim) break;
      if (
        pLines.length > 0 &&
        (/^```/.test(curTrim) ||
          /^(#{1,6})\s+/.test(curTrim) ||
          /^(?:[-*_]\s*){3,}$/.test(curTrim) ||
          /^\s*>\s?/.test(cur) ||
          /^\s*[-*+]\s+/.test(cur) ||
          /^\s*\d+\.\s+/.test(cur) ||
          (cur.includes("|") && i + 1 < lines.length && isTableSeparator(lines[i + 1] ?? "")))
      ) {
        break;
      }
      pLines.push(cur);
      i++;
    }
    blocks.push({ type: "paragraph", lines: pLines });
  }

  return blocks;
}

function isSafeUrl(url: string): boolean {
  return /^(https?:\/\/|mailto:)/i.test(url.trim());
}

function renderInline(text: string, keyPrefix: string): React.ReactNode[] {
  const nodes: React.ReactNode[] = [];
  // Matches: `code`, [label](url), **bold**, __bold__, ~~strike~~, *italic*, _italic_
  const tokenRe =
    /(`[^`\n]+`)|(\[([^\]\n]+)\]\(([^)\s]+)\))|(\*\*([^*\n]+)\*\*)|(__([^_\n]+)__)|(~~([^~\n]+)~~)|(\*([^*\n]+)\*)|(_([^_\n]+)_)/g;
  let lastIndex = 0;
  let match: RegExpExecArray | null;
  let idx = 0;

  while ((match = tokenRe.exec(text)) !== null) {
    if (match.index > lastIndex) {
      nodes.push(text.slice(lastIndex, match.index));
    }
    const key = `${keyPrefix}-${idx++}`;
    if (match[1]) {
      nodes.push(
        <code
          key={key}
          className="px-1.5 py-0.5 mx-0.5 rounded font-mono text-[0.88em] bg-black/[0.08] dark:bg-white/[0.12] break-all"
        >
          {match[1].slice(1, -1)}
        </code>
      );
    } else if (match[2]) {
      const label = match[3] ?? "";
      const href = match[4] ?? "";
      if (isSafeUrl(href)) {
        nodes.push(
          <a
            key={key}
            href={href}
            target="_blank"
            rel="noopener noreferrer"
            className="underline underline-offset-2 opacity-90 hover:opacity-100"
          >
            {label}
          </a>
        );
      } else {
        nodes.push(label);
      }
    } else if (match[5] || match[7]) {
      const inner = match[6] ?? match[8] ?? "";
      nodes.push(
        <strong key={key} className="font-semibold">
          {renderInline(inner, `${key}-b`)}
        </strong>
      );
    } else if (match[9]) {
      nodes.push(
        <del key={key} className="opacity-70">
          {renderInline(match[10] ?? "", `${key}-s`)}
        </del>
      );
    } else if (match[11] || match[13]) {
      const inner = match[12] ?? match[14] ?? "";
      nodes.push(
        <em key={key} className="italic">
          {renderInline(inner, `${key}-i`)}
        </em>
      );
    }
    lastIndex = tokenRe.lastIndex;
  }

  if (lastIndex < text.length) {
    nodes.push(text.slice(lastIndex));
  }
  return nodes;
}

function CodeBlock({ lang, code }: { lang: string; code: string }) {
  const [copied, setCopied] = useState(false);

  const handleCopy = () => {
    navigator.clipboard?.writeText(code).then(() => {
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1500);
    });
  };

  return (
    <div className="my-2 rounded-lg overflow-hidden border border-current/15 bg-black/[0.06] dark:bg-black/30">
      <div className="flex items-center justify-between px-3 py-1 text-[11px] font-mono opacity-70 border-b border-current/10">
        <span>{lang || "code"}</span>
        <button
          type="button"
          onClick={handleCopy}
          className="hover:opacity-100 cursor-pointer transition-opacity"
        >
          {copied ? "copied" : "copy"}
        </button>
      </div>
      <pre className="p-3 overflow-x-auto text-[12px] leading-relaxed font-mono m-0 whitespace-pre">
        <code>{code}</code>
      </pre>
    </div>
  );
}

export const MarkdownContent: React.FC<MarkdownContentProps> = ({
  content,
  className = "",
}) => {
  const blocks = React.useMemo(() => parseBlocks(content), [content]);

  return (
    <div className={`space-y-2 break-words whitespace-normal ${className}`}>
      {blocks.map((block, idx) => {
        const key = `md-${idx}`;
        switch (block.type) {
          case "code":
            return <CodeBlock key={key} lang={block.lang} code={block.code} />;
          case "hr":
            return <hr key={key} className="my-2 border-0 border-t border-current/20" />;
          case "heading": {
            const sizeClass =
              block.level === 1
                ? "text-[1.22em] font-bold mt-2"
                : block.level === 2
                  ? "text-[1.12em] font-semibold mt-1.5"
                  : "text-[1.03em] font-semibold mt-1";
            return (
              <div key={key} className={sizeClass}>
                {renderInline(block.text, key)}
              </div>
            );
          }
          case "blockquote":
            return (
              <blockquote
                key={key}
                className="pl-3 my-1.5 border-l-2 border-current/30 opacity-85 space-y-1"
              >
                {block.lines.map((l, li) => (
                  <p key={`${key}-q-${li}`} className="m-0">
                    {renderInline(l, `${key}-q-${li}`)}
                  </p>
                ))}
              </blockquote>
            );
          case "ul":
            return (
              <ul key={key} className="list-disc pl-5 my-1 space-y-0.5">
                {block.items.map((item, li) => (
                  <li key={`${key}-u-${li}`}>{renderInline(item, `${key}-u-${li}`)}</li>
                ))}
              </ul>
            );
          case "ol":
            return (
              <ol key={key} start={block.start} className="list-decimal pl-5 my-1 space-y-0.5">
                {block.items.map((item, li) => (
                  <li key={`${key}-o-${li}`}>{renderInline(item, `${key}-o-${li}`)}</li>
                ))}
              </ol>
            );
          case "table":
            return (
              <div key={key} className="my-2 overflow-x-auto">
                <table className="w-full border-collapse text-[0.92em]">
                  <thead>
                    <tr className="border-b border-current/25">
                      {block.headers.map((h, hi) => (
                        <th key={`${key}-th-${hi}`} className="text-left font-semibold px-2.5 py-1.5">
                          {renderInline(h, `${key}-th-${hi}`)}
                        </th>
                      ))}
                    </tr>
                  </thead>
                  <tbody>
                    {block.rows.map((row, ri) => (
                      <tr key={`${key}-tr-${ri}`} className="border-b border-current/10 last:border-b-0">
                        {row.map((cell, ci) => (
                          <td key={`${key}-td-${ri}-${ci}`} className="px-2.5 py-1.5 align-top">
                            {renderInline(cell, `${key}-td-${ri}-${ci}`)}
                          </td>
                        ))}
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            );
          case "paragraph":
            return (
              <p key={key} className="m-0">
                {block.lines.map((l, li) => (
                  <React.Fragment key={`${key}-p-${li}`}>
                    {li > 0 && <br />}
                    {renderInline(l, `${key}-p-${li}`)}
                  </React.Fragment>
                ))}
              </p>
            );
        }
      })}
    </div>
  );
};
