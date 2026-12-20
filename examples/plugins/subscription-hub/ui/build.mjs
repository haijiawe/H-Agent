// 由 catalog.json 生成静态面板 ui/index.html（沙箱 iframe 不能读宿主，也不能 fetch 相对文件时，
// 把 31 条线路直接内嵌到页面里最稳）。改完 catalog.json 后运行：node ui/build.mjs
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const catalog = JSON.parse(fs.readFileSync(path.join(root, 'catalog.json'), 'utf8'));

const json = JSON.stringify(catalog)
  .replace(/</g, '\\u003c')
  .replace(/\u2028/g, '\\u2028')
  .replace(/\u2029/g, '\\u2029');

const html = `<!doctype html>
<html lang="zh-CN">
  <head>
    <meta charset="utf-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1" />
    <title>订阅服务</title>
    <style>
      :root {
        color-scheme: light dark;
        --bg: #f6f7f9;
        --panel: #ffffff;
        --panel-2: #f1f3f6;
        --line: #e1e5ea;
        --line-strong: #cbd1d9;
        --text: #1c2430;
        --text-2: #55606e;
        --text-3: #8490a0;
        --accent: #b7791f;
        --accent-soft: rgba(183, 121, 31, 0.12);
        --sub: #2b6cb0;
        --sub-soft: rgba(43, 108, 176, 0.12);
        --key: #2f855a;
        --key-soft: rgba(47, 133, 90, 0.12);
        --local: #6b46c1;
        --local-soft: rgba(107, 70, 193, 0.12);
        --shadow: 0 12px 32px rgba(15, 23, 42, 0.08);
      }
      @media (prefers-color-scheme: dark) {
        :root {
          --bg: #12151a;
          --panel: #1a1e25;
          --panel-2: #21262f;
          --line: #2b323c;
          --line-strong: #3a4350;
          --text: #e8ecf1;
          --text-2: #aeb8c5;
          --text-3: #758091;
          --accent: #e0b25c;
          --accent-soft: rgba(224, 178, 92, 0.14);
          --sub: #7fb3e8;
          --sub-soft: rgba(127, 179, 232, 0.14);
          --key: #7fd1a5;
          --key-soft: rgba(127, 209, 165, 0.14);
          --local: #b79cf0;
          --local-soft: rgba(183, 156, 240, 0.14);
          --shadow: 0 16px 40px rgba(0, 0, 0, 0.35);
        }
      }
      * { box-sizing: border-box; }
      html, body { margin: 0; }
      body {
        font-family: system-ui, -apple-system, "Segoe UI", "PingFang SC", "Microsoft YaHei", sans-serif;
        background: var(--bg);
        color: var(--text);
        font-size: 13px;
        line-height: 1.55;
      }
      .wrap { max-width: 1120px; margin: 0 auto; padding: 20px 18px 28px; }
      header.hero {
        display: flex;
        flex-wrap: wrap;
        align-items: flex-end;
        justify-content: space-between;
        gap: 12px;
        margin-bottom: 16px;
      }
      .brand { display: flex; align-items: center; gap: 12px; }
      .mark {
        display: grid;
        place-items: center;
        width: 40px;
        height: 40px;
        border-radius: 11px;
        background: var(--accent-soft);
        color: var(--accent);
        font-size: 20px;
        font-weight: 700;
        border: 1px solid var(--accent-soft);
      }
      h1 { margin: 0; font-size: 20px; letter-spacing: 0.01em; }
      .sub { margin: 2px 0 0; color: var(--text-2); font-size: 12px; }
      .source-badge {
        display: inline-flex;
        align-items: center;
        gap: 6px;
        padding: 4px 9px;
        border: 1px solid var(--line);
        border-radius: 999px;
        color: var(--text-2);
        background: var(--panel);
        font-size: 11px;
        white-space: nowrap;
      }
      .stats {
        display: grid;
        grid-template-columns: repeat(4, minmax(0, 1fr));
        gap: 10px;
        margin-bottom: 14px;
      }
      .stat {
        padding: 10px 12px;
        border: 1px solid var(--line);
        border-radius: 10px;
        background: var(--panel);
      }
      .stat .num { font-size: 20px; font-weight: 650; line-height: 1.2; }
      .stat .lbl { color: var(--text-3); font-size: 11px; margin-top: 1px; }
      .boundary {
        margin: 0 0 14px;
        padding: 9px 12px;
        border: 1px solid var(--line);
        border-left: 3px solid var(--accent);
        border-radius: 8px;
        background: var(--panel);
        color: var(--text-2);
        font-size: 12px;
      }
      .toolbar {
        display: flex;
        flex-wrap: wrap;
        align-items: center;
        gap: 8px;
        margin-bottom: 14px;
      }
      .search {
        position: relative;
        flex: 1 1 220px;
        min-width: 180px;
      }
      .search input {
        width: 100%;
        height: 34px;
        padding: 0 10px 0 30px;
        border: 1px solid var(--line-strong);
        border-radius: 9px;
        background: var(--panel);
        color: var(--text);
        font: inherit;
        outline: none;
      }
      .search input:focus { border-color: var(--accent); box-shadow: 0 0 0 3px var(--accent-soft); }
      .search::before {
        content: "⌕";
        position: absolute;
        left: 10px;
        top: 50%;
        transform: translateY(-52%);
        color: var(--text-3);
        font-size: 16px;
        pointer-events: none;
      }
      .chips { display: flex; flex-wrap: wrap; gap: 6px; }
      .chip {
        height: 30px;
        padding: 0 11px;
        border: 1px solid var(--line);
        border-radius: 999px;
        background: var(--panel);
        color: var(--text-2);
        font: inherit;
        font-size: 12px;
        cursor: pointer;
        white-space: nowrap;
      }
      .chip:hover { border-color: var(--line-strong); color: var(--text); }
      .chip[aria-pressed="true"] {
        border-color: var(--accent);
        background: var(--accent-soft);
        color: var(--accent);
        font-weight: 600;
      }
      .layout {
        display: grid;
        grid-template-columns: minmax(0, 1.15fr) minmax(300px, 0.85fr);
        gap: 14px;
        align-items: start;
      }
      .list {
        display: grid;
        grid-template-columns: repeat(2, minmax(0, 1fr));
        gap: 9px;
        min-width: 0;
      }
      .card {
        display: flex;
        flex-direction: column;
        gap: 7px;
        padding: 11px 12px;
        border: 1px solid var(--line);
        border-radius: 11px;
        background: var(--panel);
        color: inherit;
        text-align: left;
        cursor: pointer;
        font: inherit;
        transition: border-color 120ms ease, transform 120ms ease, box-shadow 120ms ease;
      }
      .card:hover { border-color: var(--line-strong); transform: translateY(-1px); box-shadow: var(--shadow); }
      .card[aria-pressed="true"] { border-color: var(--accent); box-shadow: 0 0 0 2px var(--accent-soft); }
      .card-top { display: flex; align-items: flex-start; justify-content: space-between; gap: 8px; }
      .card-name { font-size: 13px; font-weight: 650; color: var(--text); }
      .card-id { margin-top: 1px; color: var(--text-3); font-family: ui-monospace, SFMono-Regular, Consolas, monospace; font-size: 10.5px; word-break: break-all; }
      .pill {
        flex: 0 0 auto;
        padding: 1px 7px;
        border-radius: 999px;
        font-size: 10.5px;
        font-weight: 600;
        line-height: 1.65;
      }
      .pill.subscription { background: var(--sub-soft); color: var(--sub); }
      .pill.api-key { background: var(--key-soft); color: var(--key); }
      .pill.local { background: var(--local-soft); color: var(--local); }
      .card-auth { color: var(--text-2); font-size: 11.5px; }
      .card-summary { color: var(--text-3); font-size: 11.5px; display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden; }
      .empty { grid-column: 1 / -1; padding: 26px 12px; text-align: center; color: var(--text-3); border: 1px dashed var(--line-strong); border-radius: 11px; }
      .detail {
        position: sticky;
        top: 12px;
        border: 1px solid var(--line);
        border-radius: 12px;
        background: var(--panel);
        box-shadow: var(--shadow);
        overflow: hidden;
      }
      .detail-head { padding: 14px 15px 11px; border-bottom: 1px solid var(--line); background: var(--panel-2); }
      .detail-title { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
      .detail-title h2 { margin: 0; font-size: 16px; }
      .detail-id { margin-top: 3px; color: var(--text-3); font-family: ui-monospace, SFMono-Regular, Consolas, monospace; font-size: 11px; }
      .detail-body { padding: 13px 15px 15px; display: flex; flex-direction: column; gap: 10px; }
      .kv { display: grid; grid-template-columns: 74px minmax(0, 1fr); gap: 5px 10px; font-size: 12px; }
      .kv dt { color: var(--text-3); }
      .kv dd { margin: 0; color: var(--text); word-break: break-word; }
      .kv code, .snippet {
        font-family: ui-monospace, SFMono-Regular, Consolas, monospace;
      }
      .snippet-box {
        position: relative;
        border: 1px solid var(--line);
        border-radius: 9px;
        background: var(--panel-2);
        padding: 9px 10px;
      }
      .snippet-label { display: flex; align-items: center; justify-content: space-between; gap: 8px; margin-bottom: 6px; color: var(--text-3); font-size: 10.5px; }
      .snippet {
        display: block;
        margin: 0;
        white-space: pre-wrap;
        word-break: break-all;
        color: var(--text-2);
        font-size: 11px;
        line-height: 1.6;
      }
      .copy-btn {
        border: 1px solid var(--line);
        border-radius: 6px;
        background: var(--panel);
        color: var(--text-2);
        font: inherit;
        font-size: 10.5px;
        padding: 2px 7px;
        cursor: pointer;
        white-space: nowrap;
      }
      .copy-btn:hover { border-color: var(--accent); color: var(--accent); }
      .tools-note { margin: 0; padding: 9px 10px; border-radius: 9px; background: var(--accent-soft); color: var(--text-2); font-size: 11.5px; }
      .tools-note code { color: var(--accent); font-family: ui-monospace, SFMono-Regular, Consolas, monospace; font-size: 11px; }
      footer { margin-top: 16px; color: var(--text-3); font-size: 11px; text-align: center; }
      footer a { color: inherit; }
      @media (max-width: 860px) {
        .layout { grid-template-columns: 1fr; }
        .detail { position: static; }
      }
      @media (max-width: 620px) {
        .stats { grid-template-columns: repeat(2, minmax(0, 1fr)); }
        .list { grid-template-columns: 1fr; }
      }
    </style>
  </head>
  <body>
    <div class="wrap">
      <header class="hero">
        <div class="brand">
          <div class="mark" aria-hidden="true">订</div>
          <div>
            <h1>订阅服务</h1>
            <p class="sub">DSH 订阅线路中心 · H-Agent 插件版</p>
          </div>
        </div>
        <span class="source-badge" id="source-badge"></span>
      </header>

      <section class="stats" id="stats" aria-label="线路统计"></section>

      <p class="boundary" id="scope"></p>

      <div class="toolbar">
        <label class="search">
          <span class="sr-only" hidden>搜索线路</span>
          <input id="search" type="search" placeholder="搜索名称、id、登录方式或说明…" autocomplete="off" />
        </label>
        <div class="chips" id="chips" role="group" aria-label="线路分类"></div>
      </div>

      <div class="layout">
        <div class="list" id="list" aria-live="polite"></div>
        <aside class="detail" id="detail" aria-live="polite"></aside>
      </div>

      <footer>
        线路目录移植自 <a href="https://github.com/Aa728848/dsh-chatgpt-subscription" target="_blank" rel="noreferrer">dsh-chatgpt-subscription</a>（MIT）。
        面板运行在沙箱 iframe 中，只做只读展示；配置与探测请交回对话里的 agent。
      </footer>
    </div>

    <script>
      const CATALOG = ${json};
      const LINES = CATALOG.lines;
      const CATEGORY_LABELS = { subscription: '订阅', 'api-key': 'API Key', local: '本地登录态' };
      const state = { category: 'all', query: '', selected: LINES[0] ? LINES[0].id : null };

      function el(tag, className, text) {
        const node = document.createElement(tag);
        if (className) node.className = className;
        if (text !== undefined && text !== null) node.textContent = text;
        return node;
      }

      function filtered() {
        const query = state.query.trim().toLowerCase();
        return LINES.filter((line) => {
          if (state.category !== 'all' && line.category !== state.category) return false;
          if (!query) return true;
          return [line.id, line.name, line.auth, line.summary, CATEGORY_LABELS[line.category]]
            .join(' ')
            .toLowerCase()
            .includes(query);
        });
      }

      function renderStats() {
        const counts = { all: LINES.length, subscription: 0, 'api-key': 0, local: 0 };
        for (const line of LINES) counts[line.category] += 1;
        const box = document.getElementById('stats');
        box.textContent = '';
        const cards = [
          ['线路总数', counts.all],
          ['订阅账号', counts.subscription],
          ['API Key', counts['api-key']],
          ['本地登录态', counts.local],
        ];
        for (const [label, value] of cards) {
          const stat = el('div', 'stat');
          stat.append(el('div', 'num', String(value)), el('div', 'lbl', label));
          box.append(stat);
        }
        document.getElementById('source-badge').textContent =
          'v' + CATALOG.source.version + ' · ' + CATALOG.source.license + ' · ' + LINES.length + ' 条线路';
        document.getElementById('scope').textContent = CATALOG.scope;
      }

      function renderChips() {
        const box = document.getElementById('chips');
        box.textContent = '';
        const options = [['all', '全部'], ['subscription', '订阅'], ['api-key', 'API Key'], ['local', '本地登录态']];
        for (const [value, label] of options) {
          const chip = el('button', 'chip', label);
          chip.type = 'button';
          chip.setAttribute('aria-pressed', String(state.category === value));
          chip.addEventListener('click', () => {
            state.category = value;
            renderChips();
            renderList();
          });
          box.append(chip);
        }
      }

      function renderList() {
        const box = document.getElementById('list');
        box.textContent = '';
        const lines = filtered();
        if (lines.length === 0) {
          box.append(el('div', 'empty', '没有匹配的线路。试试清空搜索词或换一个分类。'));
          return;
        }
        for (const line of lines) {
          const card = el('button', 'card');
          card.type = 'button';
          card.setAttribute('aria-pressed', String(state.selected === line.id));
          const top = el('div', 'card-top');
          const nameBox = el('div');
          nameBox.append(el('div', 'card-name', line.name), el('div', 'card-id', line.id));
          top.append(nameBox, el('span', 'pill ' + line.category, CATEGORY_LABELS[line.category]));
          card.append(
            top,
            el('div', 'card-auth', '登录：' + line.auth),
            el('div', 'card-summary', line.summary),
          );
          card.addEventListener('click', () => {
            state.selected = line.id;
            renderList();
            renderDetail();
          });
          box.append(card);
        }
      }

      function snippetFor(line, shell) {
        if (shell === 'bash') {
          return [
            "export H_AGENT_BASE_URL='<OpenAI 兼容 Base URL>'",
            "export H_AGENT_API_KEY='<你的 API Key>'",
            "h-agent chat --model '<model-id>'",
          ].join('\\n');
        }
        return [
          "$env:H_AGENT_BASE_URL='<OpenAI 兼容 Base URL>'",
          "$env:H_AGENT_API_KEY='<你的 API Key>'",
          "h-agent chat --model '<model-id>'",
        ].join('\\n');
      }

      function makeSnippetBox(label, text) {
        const wrap = el('div', 'snippet-box');
        const top = el('div', 'snippet-label');
        const btn = el('button', 'copy-btn', '复制');
        btn.type = 'button';
        btn.addEventListener('click', () => {
          const done = () => {
            btn.textContent = '已复制';
            setTimeout(() => { btn.textContent = '复制'; }, 1200);
          };
          if (navigator.clipboard && navigator.clipboard.writeText) {
            navigator.clipboard.writeText(text).then(done, fallback);
          } else {
            fallback();
          }
          function fallback() {
            const area = document.createElement('textarea');
            area.value = text;
            area.style.position = 'fixed';
            area.style.opacity = '0';
            document.body.append(area);
            area.select();
            try { document.execCommand('copy'); done(); } catch (_) {}
            area.remove();
          }
        });
        top.append(el('span', '', label), btn);
        const pre = el('pre', 'snippet', text);
        wrap.append(top, pre);
        return wrap;
      }

      function renderDetail() {
        const box = document.getElementById('detail');
        const line = LINES.find((item) => item.id === state.selected) || filtered()[0] || LINES[0];
        if (!line) return;
        if (state.selected !== line.id) state.selected = line.id;
        box.textContent = '';
        const head = el('div', 'detail-head');
        const title = el('div', 'detail-title');
        title.append(el('h2', '', line.name), el('span', 'pill ' + line.category, CATEGORY_LABELS[line.category]));
        head.append(title, el('div', 'detail-id', line.id));
        const body = el('div', 'detail-body');

        const kv = el('dl', 'kv');
        const rows = [
          ['登录方式', line.auth],
          ['说明', line.summary],
          ['DSH 路由', line.route || '—'],
        ];
        for (const [k, v] of rows) {
          const dt = el('dt', '', k);
          const dd = el('dd');
          if (k === 'DSH 路由') dd.append(el('code', '', v)); else dd.textContent = v;
          kv.append(dt, dd);
        }
        body.append(kv);

        body.append(makeSnippetBox('H-Agent 接入示例（PowerShell）', snippetFor(line, 'powershell')));
        body.append(makeSnippetBox('H-Agent 接入示例（bash）', snippetFor(line, 'bash')));

        const note = el('p', 'tools-note');
        note.append('在对话里让 agent 用 ');
        for (const tool of ['list_lines', 'get_line', 'configure_line', 'probe_line', 'export_env']) {
          note.append(el('code', '', 'subscription-hub.' + tool), ' ');
        }
        note.append('管理真实配置、探测 /models 连通性并导出带真实 baseUrl 的命令。每个线路的 DSH 路由只表示它在原插件里的位置；H-Agent 通过 H_AGENT_BASE_URL 指向任意 OpenAI 兼容端点。');
        body.append(note);

        box.append(head, body);
      }

      const searchInput = document.getElementById('search');
      searchInput.addEventListener('input', () => {
        state.query = searchInput.value;
        renderList();
      });

      renderStats();
      renderChips();
      renderList();
      renderDetail();
    </script>
  </body>
</html>
`;

fs.writeFileSync(path.join(here, 'index.html'), html, 'utf8');
console.log('subscription-hub ui: wrote ui/index.html (' + catalog.lines.length + ' lines)');