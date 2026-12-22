import { Fragment, memo, type ReactNode } from "react";

/**
 * Lightweight zero-dependency GFM Markdown renderer tailored for streaming chat output.
 * Handles fenced code (``` and ~~~), spaced-out & aligned tables with escaped/code pipes,
 * nested ul/ol/task lists, blockquotes, horizontal rules, h1-h6, links, strikethrough,
 * bold/italic (* and word-bounded _), and recursive inline formatting.
 */
function Markdown({ text }: { text: string }) {
  const normalized = text.replace(/\r\n?/g, "\n");
  const blocks = splitCodeFences(normalized);

  return (
    <div className="flex flex-col gap-2.5 text-[14px] leading-[1.65] text-text">
      {blocks.map((block, idx) =>
        block.type === "code" ? (
          <pre
            key={idx}
            className="overflow-x-auto rounded-lg border border-border bg-chrome px-3.5 py-2.5 font-mono-code text-[12.5px] leading-relaxed text-[#c9d4f7]"
          >
            {block.lang && (
              <div className="mb-1.5 text-[10.5px] uppercase tracking-wider text-text-muted">
                {block.lang}
              </div>
            )}
            <code>{block.content}</code>
          </pre>
        ) : (
          <ProseBlock key={idx} content={block.content} />
        )
      )}
    </div>
  );
}

interface Block {
  type: "text" | "code";
  lang?: string;
  content: string;
}

function splitCodeFences(raw: string): Block[] {
  const lines = raw.split("\n");
  const blocks: Block[] = [];
  let inCode = false;
  let fenceChar = "";
  let fenceLen = 0;
  let lang = "";
  let buf: string[] = [];

  for (const line of lines) {
    const trimmed = line.trimStart();
    if (!inCode) {
      const m = trimmed.match(/^(`{3,}|~{3,})(.*)$/);
      if (m) {
        if (buf.length > 0) {
          blocks.push({ type: "text", content: buf.join("\n") });
          buf = [];
        }
        fenceChar = m[1][0];
        fenceLen = m[1].length;
        lang = m[2].trim();
        inCode = true;
        continue;
      }
      buf.push(line);
    } else {
      const closeRe = new RegExp(`^${fenceChar}{${fenceLen},}\\s*$`);
      if (closeRe.test(trimmed)) {
        blocks.push({ type: "code", lang, content: buf.join("\n") });
        buf = [];
        lang = "";
        inCode = false;
        fenceChar = "";
        fenceLen = 0;
        continue;
      }
      buf.push(line);
    }
  }

  if (buf.length > 0) {
    blocks.push({ type: inCode ? "code" : "text", lang, content: buf.join("\n") });
  }
  return blocks;
}

type Align = "left" | "center" | "right" | undefined;

/** Split a table row on `|` while respecting `\|` escapes and inline `` `...` `` spans. */
function parseTableRow(line: string): string[] {
  let s = line.trim();
  if (s.startsWith("|")) s = s.slice(1);
  if (s.endsWith("|") && !s.endsWith("\\|")) s = s.slice(0, -1);

  const cells: string[] = [];
  let cur = "";
  let inCode = false;
  let codeTicks = 0;

  for (let i = 0; i < s.length; i++) {
    const ch = s[i];
    if (ch === "\\" && i + 1 < s.length && s[i + 1] === "|" && !inCode) {
      cur += "|";
      i += 1;
      continue;
    }
    if (ch === "`") {
      let run = 1;
      while (i + run < s.length && s[i + run] === "`") run += 1;
      if (!inCode) {
        inCode = true;
        codeTicks = run;
      } else if (run === codeTicks) {
        inCode = false;
        codeTicks = 0;
      }
      cur += s.slice(i, i + run);
      i += run - 1;
      continue;
    }
    if (ch === "|" && !inCode) {
      cells.push(cur.trim());
      cur = "";
      continue;
    }
    cur += ch;
  }
  cells.push(cur.trim());
  return cells;
}

function parseTableSeparator(line: string): Align[] | null {
  const t = line.trim();
  if (!t.includes("|") && !/^-+$/.test(t)) return null;
  const cells = parseTableRow(t);
  if (cells.length === 0) return null;
  const aligns: Align[] = [];
  for (const c of cells) {
    if (!/^:?-{1,}:?$/.test(c)) return null;
    if (c.startsWith(":") && c.endsWith(":")) aligns.push("center");
    else if (c.endsWith(":")) aligns.push("right");
    else if (c.startsWith(":")) aligns.push("left");
    else aligns.push(undefined);
  }
  return aligns;
}

function alignClass(align: Align): string {
  if (align === "center") return "text-center";
  if (align === "right") return "text-right";
  return "text-left";
}

function isHorizontalRule(trimmed: string): boolean {
  return /^(?:[-*_]\s*){3,}$/.test(trimmed);
}

interface ListItem {
  indent: number;
  ordered: boolean;
  checked?: boolean;
  text: string;
}

function matchListItem(line: string): ListItem | null {
  const expanded = line.replace(/\t/g, "  ");
  const taskMatch = expanded.match(/^(\s*)[-*+]\s+\[([ xX])\]\s+(.*)$/);
  if (taskMatch) {
    return {
      indent: taskMatch[1].length,
      ordered: false,
      checked: taskMatch[2].toLowerCase() === "x",
      text: taskMatch[3],
    };
  }
  const ulMatch = expanded.match(/^(\s*)[-*+]\s+(.*)$/);
  if (ulMatch) {
    return { indent: ulMatch[1].length, ordered: false, text: ulMatch[2] };
  }
  const olMatch = expanded.match(/^(\s*)\d+[.)]\s+(.*)$/);
  if (olMatch) {
    return { indent: olMatch[1].length, ordered: true, text: olMatch[2] };
  }
  return null;
}

function renderListItems(items: ListItem[], keyBase: string): ReactNode {
  if (items.length === 0) return null;
  const rootOrdered = items[0].ordered;
  const hasTasks = items.some((it) => it.checked !== undefined);
  const Tag = rootOrdered ? "ol" : "ul";
  const baseClass = rootOrdered
    ? "ml-5 flex list-decimal flex-col gap-1"
    : hasTasks
      ? "ml-1 flex list-none flex-col gap-1"
      : "ml-4 flex list-disc flex-col gap-1";

  const nodes: ReactNode[] = [];
  let i = 0;
  const baseIndent = Math.min(...items.map((it) => it.indent));

  while (i < items.length) {
    const item = items[i];
    const children: ListItem[] = [];
    let j = i + 1;
    while (j < items.length && items[j].indent > baseIndent) {
      children.push(items[j]);
      j += 1;
    }

    nodes.push(
      <li key={`${keyBase}-${i}`} className="pl-0.5">
        {item.checked !== undefined ? (
          <label className="inline-flex items-start gap-2">
            <input
              type="checkbox"
              checked={item.checked}
              readOnly
              className="mt-1 h-3.5 w-3.5 shrink-0 accent-cyan"
            />
            <span className={item.checked ? "text-text-muted line-through" : ""}>
              {renderInline(item.text)}
            </span>
          </label>
        ) : (
          renderInline(item.text)
        )}
        {children.length > 0 && (
          <div className="mt-1">{renderListItems(children, `${keyBase}-${i}-sub`)}</div>
        )}
      </li>
    );
    i = j;
  }

  return <Tag className={baseClass}>{nodes}</Tag>;
}

function headingClass(level: number): string {
  switch (level) {
    case 1:
      return "pt-1.5 text-[16.5px] font-semibold text-white";
    case 2:
      return "pt-1 text-[15.5px] font-semibold text-white";
    case 3:
      return "pt-1 text-[14.5px] font-semibold text-white";
    default:
      return "pt-0.5 text-[13.5px] font-semibold text-text";
  }
}

function ProseBlock({ content }: { content: string }) {
  const lines = content.split("\n");
  const out: ReactNode[] = [];
  let listBuf: ListItem[] = [];

  const flushList = (keyBase: number) => {
    if (listBuf.length === 0) return;
    // Split contiguous top-level list runs if their orderedness changes at base indent
    let start = 0;
    const baseIndent = listBuf[0].indent;
    for (let k = 1; k <= listBuf.length; k++) {
      const isBreak =
        k === listBuf.length ||
        (listBuf[k].indent <= baseIndent && listBuf[k].ordered !== listBuf[start].ordered);
      if (isBreak) {
        out.push(
          <Fragment key={`list-${keyBase}-${start}`}>
            {renderListItems(listBuf.slice(start, k), `l-${keyBase}-${start}`)}
          </Fragment>
        );
        start = k;
      }
    }
    listBuf = [];
  };

  let i = 0;
  while (i < lines.length) {
    const line = lines[i];
    const trimmed = line.trim();

    if (!trimmed) {
      flushList(i);
      i += 1;
      continue;
    }

    // Horizontal rule
    if (isHorizontalRule(trimmed)) {
      flushList(i);
      out.push(<hr key={`hr-${i}`} className="my-1 border-border/80" />);
      i += 1;
      continue;
    }

    // Blockquote (supports consecutive > lines)
    if (trimmed.startsWith(">")) {
      flushList(i);
      const quoteLines: string[] = [];
      let j = i;
      while (j < lines.length && lines[j].trim().startsWith(">")) {
        quoteLines.push(lines[j].trim().replace(/^>\s?/, ""));
        j += 1;
      }
      out.push(
        <blockquote
          key={`bq-${i}`}
          className="border-l-2 border-cyan/60 pl-3 text-text-secondary"
        >
          <ProseBlock content={quoteLines.join("\n")} />
        </blockquote>
      );
      i = j;
      continue;
    }

    // GFM Markdown table — allows optional blank lines between header, separator, and rows
    // (some models emit blank lines around table rows).
    if (trimmed.includes("|")) {
      let sepIdx = i + 1;
      while (sepIdx < lines.length && !lines[sepIdx].trim()) sepIdx += 1;
      const aligns = sepIdx < lines.length ? parseTableSeparator(lines[sepIdx]) : null;
      if (aligns) {
        flushList(i);
        const headers = parseTableRow(line);
        const colCount = Math.max(headers.length, aligns.length);
        const bodyRows: string[][] = [];
        let j = sepIdx + 1;
        while (j < lines.length) {
          const rt = lines[j].trim();
          if (!rt) {
            // Peek ahead: only continue if another table row follows
            let peek = j + 1;
            while (peek < lines.length && !lines[peek].trim()) peek += 1;
            if (peek < lines.length && lines[peek].trim().includes("|")) {
              j = peek;
              continue;
            }
            break;
          }
          if (!rt.includes("|")) break;
          bodyRows.push(parseTableRow(lines[j]));
          j += 1;
        }

        out.push(
          <div
            key={`tbl-${i}`}
            className="my-1 overflow-x-auto rounded-lg border border-border bg-chrome/60"
          >
            <table className="w-full border-collapse text-[13px]">
              <thead>
                <tr className="border-b border-border bg-surface/90">
                  {Array.from({ length: colCount }, (_, ci) => (
                    <th
                      key={ci}
                      className={`px-3 py-2 font-semibold text-white ${alignClass(aligns[ci])}`}
                    >
                      {renderInline(headers[ci] ?? "")}
                    </th>
                  ))}
                </tr>
              </thead>
              <tbody className="divide-y divide-border/70">
                {bodyRows.map((row, ri) => (
                  <tr key={ri} className="hover:bg-surface/40">
                    {Array.from({ length: colCount }, (_, ci) => (
                      <td
                        key={ci}
                        className={`px-3 py-2 align-top text-text-secondary ${alignClass(aligns[ci])}`}
                      >
                        {renderInline(row[ci] ?? "")}
                      </td>
                    ))}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        );
        i = j;
        continue;
      }
    }

    // Headings h1–h6
    const hMatch = trimmed.match(/^(#{1,6})\s+(.*)$/);
    if (hMatch) {
      flushList(i);
      const level = hMatch[1].length;
      const Tag = `h${Math.min(level, 6)}` as "h1" | "h2" | "h3" | "h4" | "h5" | "h6";
      out.push(
        <Tag key={`h-${i}`} className={headingClass(level)}>
          {renderInline(hMatch[2])}
        </Tag>
      );
      i += 1;
      continue;
    }

    // Lists (unordered, ordered, task, nested)
    const listItem = matchListItem(line);
    if (listItem) {
      listBuf.push(listItem);
      i += 1;
      continue;
    }

    flushList(i);
    out.push(<p key={`p-${i}`}>{renderInline(line)}</p>);
    i += 1;
  }

  flushList(lines.length);
  return <>{out}</>;
}

const INLINE_RE_SOURCE =
  "(`[^`]+`|\\[[^\\]]+\\]\\((https?:\\/\\/[^\\s)]+)\\)|\\*\\*[^*]+\\*\\*|__[^_]+__|~~[^~]+~~|\\*[^*\\s][^*]*\\*|\\*[^*\\s]\\*|(?<![\\w])_[^_\\s][^_]*_(?![\\w])|(?<![\\w])_[^_\\s]_(?![\\w]))";

function isSafeHttpUrl(url: string): boolean {
  try {
    const u = new URL(url);
    return u.protocol === "http:" || u.protocol === "https:";
  } catch {
    return false;
  }
}

function renderInline(line: string, depth = 0): ReactNode[] {
  if (depth > 4) return [line];
  // Local RegExp instance avoids shared `lastIndex` mutation during recursive calls (which caused OOM loops).
  const re = new RegExp(INLINE_RE_SOURCE, "g");
  const nodes: ReactNode[] = [];
  let lastIndex = 0;
  let match: RegExpExecArray | null;

  while ((match = re.exec(line)) !== null) {
    if (match[0].length === 0) {
      re.lastIndex += 1;
      continue;
    }
    if (match.index > lastIndex) {
      nodes.push(
        <Fragment key={`t-${lastIndex}`}>{line.slice(lastIndex, match.index)}</Fragment>
      );
    }
    const tok = match[0];
    const key = `m-${match.index}`;

    if (tok.startsWith("`") && tok.endsWith("`") && tok.length >= 2) {
      nodes.push(
        <code
          key={key}
          className="rounded bg-surface px-1.5 py-0.5 font-mono-code text-[12.5px] text-cyan"
        >
          {tok.slice(1, -1)}
        </code>
      );
    } else if (tok.startsWith("[")) {
      const linkMatch = tok.match(/^\[([^\]]+)\]\((https?:\/\/[^\s)]+)\)$/);
      if (linkMatch && isSafeHttpUrl(linkMatch[2])) {
        nodes.push(
          <a
            key={key}
            href={linkMatch[2]}
            target="_blank"
            rel="noreferrer"
            className="text-cyan underline decoration-cyan/40 underline-offset-2 hover:decoration-cyan"
          >
            {renderInline(linkMatch[1], depth + 1)}
          </a>
        );
      } else {
        nodes.push(<Fragment key={key}>{tok}</Fragment>);
      }
    } else if (
      (tok.startsWith("**") && tok.endsWith("**") && tok.length >= 4) ||
      (tok.startsWith("__") && tok.endsWith("__") && tok.length >= 4)
    ) {
      nodes.push(
        <strong key={key} className="font-semibold text-white">
          {renderInline(tok.slice(2, -2), depth + 1)}
        </strong>
      );
    } else if (tok.startsWith("~~") && tok.endsWith("~~") && tok.length >= 4) {
      nodes.push(
        <del key={key} className="text-text-muted line-through">
          {renderInline(tok.slice(2, -2), depth + 1)}
        </del>
      );
    } else if (
      (tok.startsWith("*") && tok.endsWith("*") && tok.length >= 2) ||
      (tok.startsWith("_") && tok.endsWith("_") && tok.length >= 2)
    ) {
      nodes.push(
        <em key={key} className="italic text-text-secondary">
          {renderInline(tok.slice(1, -1), depth + 1)}
        </em>
      );
    } else {
      nodes.push(<Fragment key={key}>{tok}</Fragment>);
    }

    lastIndex = match.index + tok.length;
  }

  if (lastIndex < line.length) {
    nodes.push(<Fragment key={`t-${lastIndex}`}>{line.slice(lastIndex)}</Fragment>);
  }
  return nodes;
}

export default memo(Markdown);
