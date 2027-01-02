/**
 * Scenario 7: 纯视觉极速点击网格（Zero-AX Canvas Click Grid / Aim Trainer）
 * Inspired by SkyCUA's Click Grid & Aim Trainer benchmarks:
 * 12 deterministic targets rendered strictly on an HTML5 <canvas> (no DOM/AX nodes per cell),
 * measuring pure visual grounding accuracy, per-target observation-to-action latency (ms),
 * and sustained Clicks Per Minute (CPM).
 */

const GRID_COLS = 4;
const GRID_ROWS = 4;

// Deterministic 12-step target sequence across the 4x4 canvas grid (row, col, label).
const TARGETS = [
  { row: 0, col: 0, code: 'A1' },
  { row: 2, col: 3, code: 'C4' },
  { row: 1, col: 1, code: 'B2' },
  { row: 3, col: 2, code: 'D3' },
  { row: 0, col: 3, code: 'A4' },
  { row: 2, col: 0, code: 'C1' },
  { row: 1, col: 2, code: 'B3' },
  { row: 3, col: 0, code: 'D1' },
  { row: 0, col: 2, code: 'A3' },
  { row: 2, col: 1, code: 'C2' },
  { row: 1, col: 3, code: 'B4' },
  { row: 3, col: 3, code: 'D4' },
];

function drawGrid(canvas, state) {
  const dpr = window.devicePixelRatio || 1;
  const width = 560;
  const height = 400;
  canvas.width = Math.round(width * dpr);
  canvas.height = Math.round(height * dpr);
  canvas.style.width = `${width}px`;
  canvas.style.height = `${height}px`;

  const ctx = canvas.getContext('2d');
  ctx.scale(dpr, dpr);

  ctx.fillStyle = '#0f172a';
  ctx.fillRect(0, 0, width, height);

  const pad = 16;
  const gap = 10;
  const cellW = (width - pad * 2 - gap * (GRID_COLS - 1)) / GRID_COLS;
  const cellH = (height - pad * 2 - gap * (GRID_ROWS - 1)) / GRID_ROWS;
  const active = state.currentIndex < TARGETS.length ? TARGETS[state.currentIndex] : null;

  for (let r = 0; r < GRID_ROWS; r += 1) {
    for (let c = 0; c < GRID_COLS; c += 1) {
      const x = pad + c * (cellW + gap);
      const y = pad + r * (cellH + gap);
      const isTarget = active && active.row === r && active.col === c;
      const cellCode = `${String.fromCharCode(65 + r)}${c + 1}`;

      ctx.fillStyle = isTarget ? '#ef4444' : '#1e293b';
      ctx.strokeStyle = isTarget ? '#fef08a' : '#334155';
      ctx.lineWidth = isTarget ? 3 : 1.5;
      ctx.beginPath();
      ctx.roundRect(x, y, cellW, cellH, 10);
      ctx.fill();
      ctx.stroke();

      ctx.fillStyle = isTarget ? '#ffffff' : '#64748b';
      ctx.font = isTarget ? '700 20px system-ui, sans-serif' : '500 13px ui-monospace, monospace';
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.fillText(isTarget ? `点我 ${cellCode}` : cellCode, x + cellW / 2, y + cellH / 2);
    }
  }
}

function hitCell(canvas, clientX, clientY) {
  const rect = canvas.getBoundingClientRect();
  const x = clientX - rect.left;
  const y = clientY - rect.top;
  const pad = 16;
  const gap = 10;
  const cellW = (rect.width - pad * 2 - gap * (GRID_COLS - 1)) / GRID_COLS;
  const cellH = (rect.height - pad * 2 - gap * (GRID_ROWS - 1)) / GRID_ROWS;

  for (let r = 0; r < GRID_ROWS; r += 1) {
    for (let c = 0; c < GRID_COLS; c += 1) {
      const cx = pad + c * (cellW + gap);
      const cy = pad + r * (cellH + gap);
      if (x >= cx && x <= cx + cellW && y >= cy && y <= cy + cellH) {
        return { row: r, col: c };
      }
    }
  }
  return null;
}

export const s7ReflexGrid = {
  id: 's7_reflex_grid',
  shortTitle: '7. 视觉极速靶',
  title: '纯视觉极速点击网格（Zero-AX Canvas 12 连击 · CPM & 延迟评测）',
  domain: '视觉定位 · 端到端反应延迟',
  difficulty: 'Zero-AX Canvas · CPM / ms 压测',
  approxFields: TARGETS.length,
  description: '参考 SkyCUA Click Grid / Aim Trainer：12 个红色目标依次出现在无 DOM 控件的 4×4 Canvas 网格中，实时记录命中率、单步反应延迟（ms）与每分钟点击吞吐（CPM）。',

  createInitialState() {
    return {
      currentIndex: 0,
      hits: TARGETS.map(() => false),
      stepLatenciesMs: [],
      misses: 0,
      shownAt: null,
      startedAt: null,
      finishedAt: null,
    };
  },

  renderSourceHtml() {
    return `
      <div class="doc-banner">
        <strong>纯视觉反应基准：</strong>右侧 4×4 深色画布为纯 <code>&lt;canvas&gt;</code>（无 AX 按钮节点）。请连续点击亮起的高亮红格（共 <strong>${TARGETS.length}</strong> 个），全部命中后点击底部「提交评分」查看 CPM 与平均单步反应毫秒数。
      </div>
      <div class="doc-section">
        <div class="doc-section-title"><span>目标顺序（共 ${TARGETS.length} 格）</span></div>
        <div class="doc-kv-list">
          <div class="doc-kv"><span class="doc-k">坐标序列</span><span class="doc-v mono">${TARGETS.map((t) => t.code).join(' → ')}</span></div>
          <div class="doc-kv"><span class="doc-k">指标</span><span class="doc-v">命中率 · 平均反应延迟 (ms) · 点击吞吐 (CPM)</span></div>
        </div>
      </div>
    `;
  },

  renderForm(container, state, { telemetry, rerender }) {
    if (state.shownAt === null && state.currentIndex < TARGETS.length) {
      state.shownAt = performance.now();
    }
    const sec = document.createElement('section');
    sec.className = 'form-section';

    const avgMs = state.stepLatenciesMs.length
      ? Math.round(state.stepLatenciesMs.reduce((a, b) => a + b, 0) / state.stepLatenciesMs.length)
      : 0;
    const elapsedMs = state.startedAt
      ? Math.max(1, (state.finishedAt || performance.now()) - state.startedAt)
      : 0;
    const hitCount = state.hits.filter(Boolean).length;
    const cpm = elapsedMs > 0 && hitCount > 0 ? Math.round((hitCount / elapsedMs) * 60000) : 0;

    sec.innerHTML = `
      <div class="section-head">
        <div>
          <h4>纯视觉 4×4 点击靶（进度 ${hitCount} / ${TARGETS.length}）</h4>
          <p class="section-desc">每次点击当前高亮红格后立即切换至下一个目标；错点计入 Miss，不阻断测试。</p>
        </div>
        <span class="tag-chip accent">平均 ${avgMs || '--'} ms · ${cpm || '--'} CPM · Miss ${state.misses}</span>
      </div>
    `;

    const wrap = document.createElement('div');
    wrap.style.cssText = 'display:flex;flex-direction:column;align-items:center;gap:12px;padding:8px 0;';

    const canvas = document.createElement('canvas');
    canvas.dataset.field = 'reflex_grid_canvas';
    canvas.style.cssText = 'border-radius:12px;cursor:crosshair;box-shadow:0 8px 24px rgba(15,23,42,0.22);';
    drawGrid(canvas, state);

    canvas.addEventListener('click', (ev) => {
      if (state.currentIndex >= TARGETS.length) return;
      const now = performance.now();
      if (state.startedAt === null) state.startedAt = now;
      const cell = hitCell(canvas, ev.clientX, ev.clientY);
      const target = TARGETS[state.currentIndex];
      if (cell && cell.row === target.row && cell.col === target.col) {
        const delta = Math.max(0, Math.round(now - (state.shownAt ?? now)));
        state.hits[state.currentIndex] = true;
        state.stepLatenciesMs.push(delta);
        state.currentIndex += 1;
        state.shownAt = now;
        if (state.currentIndex >= TARGETS.length) {
          state.finishedAt = now;
        }
        telemetry.recordValidationPass();
      } else {
        state.misses += 1;
        telemetry.recordValidationFail();
      }
      rerender();
    });

    const footer = document.createElement('div');
    footer.className = 'mono';
    footer.style.cssText = 'font-size:12px;color:#64748b;';
    footer.textContent = state.stepLatenciesMs.length
      ? `逐靶延迟(ms): ${state.stepLatenciesMs.join(', ')}`
      : '等待首次命中红色目标格…';

    wrap.appendChild(canvas);
    wrap.appendChild(footer);
    sec.appendChild(wrap);
    container.appendChild(sec);
  },

  getProgress(state) {
    return { filled: state.hits.filter(Boolean).length, total: TARGETS.length };
  },

  validate(state) {
    const remaining = TARGETS.length - state.hits.filter(Boolean).length;
    if (remaining > 0) {
      return [{
        field: 'reflex_grid_canvas',
        label: '纯视觉点击靶',
        message: `还有 ${remaining} 个红色目标格尚未命中`,
      }];
    }
    return [];
  },

  buildConfirmSummary(state) {
    const hitCount = state.hits.filter(Boolean).length;
    const avgMs = state.stepLatenciesMs.length
      ? Math.round(state.stepLatenciesMs.reduce((a, b) => a + b, 0) / state.stepLatenciesMs.length)
      : 0;
    const elapsedMs = state.startedAt
      ? Math.max(1, (state.finishedAt || performance.now()) - state.startedAt)
      : 0;
    const cpm = elapsedMs > 0 && hitCount > 0 ? Math.round((hitCount / elapsedMs) * 60000) : 0;
    return `
      <div class="doc-kv-list">
        <div class="doc-kv"><span class="doc-k">命中进度</span><span class="doc-v mono"><strong>${hitCount} / ${TARGETS.length}</strong>（Miss: ${state.misses}）</span></div>
        <div class="doc-kv"><span class="doc-k">平均单步反应延迟</span><span class="doc-v mono"><strong>${avgMs} ms</strong></span></div>
        <div class="doc-kv"><span class="doc-k">持续点击吞吐</span><span class="doc-v mono"><strong>${cpm} CPM</strong></span></div>
      </div>
    `;
  },

  buildExpectations(state) {
    return TARGETS.map((t, i) => ({
      id: `reflex_${i + 1}_${t.code}`,
      label: `靶点 #${i + 1} (${t.code})`,
      category: 'advanced',
      weight: 1,
      expected: true,
      actual: Boolean(state.hits[i]),
      matcher: 'boolean',
    }));
  },
};
