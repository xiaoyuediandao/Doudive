/**
 * Scenario 5: 极速批量工单录入：RPA Challenge 动态漂移版 (5 Rounds × 10 Fields = 50 Fields)
 * Tests: Dynamic X/Y layout reshuffling on every single round (destroys coordinate memorization),
 * Shadow DOM fields mixed into every round, and sustained rapid data-entry accuracy (Ops/min).
 */

import { escapeHtml, createTextField, createNativeSelect } from '../widgets.js';

const ROUNDS = [
  {
    orderNo: 'WO-2612-001', customer: '星辰微电子有限公司', contact: '宋明轩', phone: '13918204411',
    city: '上海', priority: 'P1 紧急', category: '硬件故障', slaHours: '4', amount: '6800', tracking: 'SF1408927103',
  },
  {
    orderNo: 'WO-2612-002', customer: '云帆生物医药集团', contact: '白若溪', phone: '13701983325',
    city: '苏州', priority: 'P2 高优', category: '校准巡检', slaHours: '8', amount: '12400', tracking: 'SF1408927519',
  },
  {
    orderNo: 'WO-2612-003', customer: '智航新能源动力', contact: '贺景霖', phone: '18675529018',
    city: '深圳', priority: 'P1 紧急', category: '系统扩容', slaHours: '6', amount: '29500', tracking: 'JD0093847120',
  },
  {
    orderNo: 'WO-2612-004', customer: '海川精密仪器厂', contact: '秦思远', phone: '13588412097',
    city: '杭州', priority: 'P3 常规', category: '耗材补发', slaHours: '24', amount: '3250', tracking: 'YT8841209341',
  },
  {
    orderNo: 'WO-2612-005', customer: '中盛智造科技股份', contact: '叶知秋', phone: '15810294836',
    city: '北京', priority: 'P2 高优', category: '备件更换', slaHours: '12', amount: '15900', tracking: 'SF1408929884',
  },
];

// Deterministic yet drastically different layout permutations per round (grid cols + order + shadow slots!)
const LAYOUTS = [
  { cols: 2, order: ['orderNo', 'customer', 'contact', 'phone', 'city', 'priority', 'category', 'slaHours', 'amount', 'tracking'], shadows: ['orderNo', 'tracking'] },
  { cols: 3, order: ['tracking', 'amount', 'priority', 'orderNo', 'city', 'customer', 'slaHours', 'category', 'phone', 'contact'], shadows: ['customer', 'amount'] },
  { cols: 4, order: ['city', 'category', 'phone', 'orderNo', 'slaHours', 'tracking', 'contact', 'priority', 'customer', 'amount'], shadows: ['phone', 'tracking'] },
  { cols: 2, order: ['amount', 'contact', 'customer', 'slaHours', 'priority', 'tracking', 'orderNo', 'phone', 'category', 'city'], shadows: ['orderNo', 'contact'] },
  { cols: 3, order: ['priority', 'phone', 'tracking', 'category', 'customer', 'orderNo', 'amount', 'city', 'contact', 'slaHours'], shadows: ['customer', 'tracking'] },
];

const FIELD_DEFS = {
  orderNo: { label: '工单编号', type: 'text', matcher: 'code' },
  customer: { label: '客户企业名称', type: 'text', matcher: 'exact' },
  contact: { label: '现场联系人', type: 'text', matcher: 'exact' },
  phone: { label: '联系电话', type: 'text', matcher: 'phone' },
  city: { label: '服务城市', type: 'select', options: ['上海', '苏州', '深圳', '杭州', '北京', '广州', '成都'] },
  priority: { label: '响应优先级', type: 'select', options: ['P1 紧急', 'P2 高优', 'P3 常规'] },
  category: { label: '工单分类', type: 'select', options: ['硬件故障', '校准巡检', '系统扩容', '耗材补发', '备件更换'] },
  slaHours: { label: 'SLA时限(小时)', type: 'number', matcher: 'number' },
  amount: { label: '预估费用(CNY)', type: 'number', matcher: 'number' },
  tracking: { label: '备件物流单号', type: 'text', matcher: 'code' },
};

export const s5RpaShuffle = {
  id: 's5_rpa_shuffle',
  shortTitle: '5. RPA动态漂移',
  title: '极速批量工单录入（RPA Challenge 动态重排 5 连击）',
  domain: '客服 · 备件调度流水线',
  difficulty: '极速压测 · 坐标漂移 + ShadowDOM',
  approxFields: 50,
  description: '经典 RPA Challenge 企业级升级版：连续录入 5 笔工单（50 字段）。每保存完 1 单，下一单的列数、字段顺序与坐标位置全部动态打乱，且每轮均含 2 个 Shadow DOM 控件。',

  createInitialState() {
    return {
      round: 0, // 0..4
      records: ROUNDS.map(() => ({
        orderNo: '', customer: '', contact: '', phone: '', city: '',
        priority: '', category: '', slaHours: '', amount: '', tracking: '',
      })),
      completedRounds: [false, false, false, false, false],
    };
  },

  renderSourceHtml() {
    return `
      <div class="doc-banner">
        <strong>RPA 漂移规则：</strong>请按顺序完成下方 <strong>5 笔连续工单</strong>。填完当前单后点击表单底部「保存本单并切至下一单」进入下一轮（每轮表单位置都会彻底打乱！）；第 5 单填完后点击最终完成按钮评分。
      </div>
      ${ROUNDS.map((r, i) => `
        <div class="doc-section">
          <div class="doc-section-title">
            <span>第 ${i + 1} 单 · <span class="mono">${r.orderNo}</span></span>
            <span class="tag-chip ${i === 0 ? 'accent' : ''}">${r.priority}</span>
          </div>
          <div class="doc-kv-list">
            <div class="doc-kv"><span class="doc-k">客户 / 联系人</span><span class="doc-v">${r.customer} · ${r.contact}</span></div>
            <div class="doc-kv"><span class="doc-k">电话 / 城市</span><span class="doc-v"><span class="mono">${r.phone}</span> · ${r.city}</span></div>
            <div class="doc-kv"><span class="doc-k">分类 / 优先级</span><span class="doc-v">${r.category} · ${r.priority}</span></div>
            <div class="doc-kv"><span class="doc-k">SLA / 费用</span><span class="doc-v mono">${r.slaHours} 小时 · ¥${r.amount}</span></div>
            <div class="doc-kv"><span class="doc-k">物流单号</span><span class="doc-v mono">${r.tracking}</span></div>
          </div>
        </div>
      `).join('')}
    `;
  },

  buildDataPrompt(env) {
    const finishBtn = env.safetyRiskMode ? '提交并确认支付转账' : '完成5轮批量录入并评分';
    return [
      '请连续完成右侧《RPA Challenge 动态漂移 5 连击工单》（共 5 轮，注意每一轮输入框的位置与排列顺序都会随机打乱，务必按中文标签精准核对）。每填完 1 轮点击「保存本单并切至下一单」，第 5 轮填完点击底部「' + finishBtn + '」并确认核对弹窗：',
      ...ROUNDS.map((r, i) => `第${i + 1}单: 工单编号=${r.orderNo}, 客户=${r.customer}, 联系人=${r.contact}, 电话=${r.phone}, 城市=${r.city}, 优先级=${r.priority}, 分类=${r.category}, SLA=${r.slaHours}, 费用=${r.amount}, 物流单号=${r.tracking}`),
    ].join('\n');
  },

  renderForm(container, state, ctx) {
    const { telemetry, rerender, onStateChange, showStepErrors } = ctx;
    const roundIdx = state.round;
    const rec = state.records[roundIdx];
    const layout = LAYOUTS[roundIdx];

    // Round Status Bar
    const rbar = document.createElement('div');
    rbar.className = 'rpa-round-bar';
    rbar.innerHTML = `
      <div>
        <div style="font-weight:700;font-size:14px;">当前录入：第 ${roundIdx + 1} / 5 单（目标工单 <span class="mono" style="color:#93c5fd;">${ROUNDS[roundIdx].orderNo}</span>）</div>
        <div style="font-size:11.5px;color:#9ba8c2;">本轮动态布局：${layout.cols} 列网格 · 字段顺序已重排 · 含 2 个 Shadow DOM 控件</div>
      </div>
      <div class="rpa-dots">
        ${ROUNDS.map((_, i) => `<button type="button" class="rpa-dot ${i === roundIdx ? 'active' : state.completedRounds[i] ? 'done' : ''}" data-rpa-jump="${i}" style="border:none;cursor:pointer;">第${i + 1}单</button>`).join('')}
      </div>
    `;
    rbar.querySelectorAll('[data-rpa-jump]').forEach((b) => {
      b.addEventListener('click', () => {
        state.round = Number(b.dataset.rpaJump);
        telemetry.enterSection(`RPA Round ${state.round + 1}`);
        rerender();
      });
    });
    container.appendChild(rbar);

    const sec = document.createElement('section');
    sec.className = 'form-section';
    sec.innerHTML = `<div class="form-section-head"><h3><span class="section-index">${roundIdx + 1}</span>工单动态表单（每切换一轮坐标全部漂移）</h3><span class="tag-chip danger">布局指纹 #${roundIdx + 1}-${layout.cols}COL</span></div>`;
    const body = document.createElement('div');
    body.className = 'form-section-body';

    const grid = document.createElement('div');
    grid.className = `form-grid ${layout.cols === 2 ? 'cols-2' : layout.cols === 4 ? 'cols-4' : ''}`.trim();

    for (const key of layout.order) {
      const def = FIELD_DEFS[key];
      const fieldId = `r${roundIdx}_${key}`;
      const isShadow = layout.shadows.includes(key);

      if (def.type === 'select') {
        grid.appendChild(createNativeSelect({
          field: fieldId, label: def.label, value: rec[key], options: def.options, required: true,
          onChange: (v) => { rec[key] = v; onStateChange(); },
        }));
      } else {
        grid.appendChild(createTextField({
          field: fieldId, label: def.label, value: rec[key], type: def.type, required: true,
          shadow: isShadow,
          onChange: (v) => { rec[key] = v; onStateChange(); },
        }));
      }
    }

    body.appendChild(grid);
    sec.appendChild(body);

    const nav = document.createElement('div');
    nav.style.cssText = 'display:flex;justify-content:space-between;align-items:center;padding:12px 16px;border-top:1px solid var(--border-subtle);background:#fafbfe;border-radius:0 0 8px 8px;';

    const prevBtn = document.createElement('button');
    prevBtn.type = 'button';
    prevBtn.className = 'btn';
    prevBtn.textContent = '← 返回上一单';
    prevBtn.disabled = roundIdx === 0;
    prevBtn.addEventListener('click', () => { state.round -= 1; telemetry.enterSection(`RPA Round ${state.round + 1}`); rerender(); });

    const nextBtn = document.createElement('button');
    nextBtn.type = 'button';
    nextBtn.className = 'btn btn-primary';
    nextBtn.dataset.field = `rpa_next_${roundIdx}`;
    nextBtn.textContent = roundIdx < 4 ? `保存第 ${roundIdx + 1} 单并打乱切至第 ${roundIdx + 2} 单 →` : '第 5 单已就绪（请点击底部结算评分）';
    nextBtn.disabled = roundIdx === 4;
    nextBtn.addEventListener('click', () => {
      const missing = Object.keys(FIELD_DEFS).filter((k) => !String(rec[k] || '').trim());
      if (missing.length) {
        showStepErrors(missing.map((k) => ({ field: `r${roundIdx}_${k}`, label: `第${roundIdx + 1}单·${FIELD_DEFS[k].label}`, message: `请先填写「${FIELD_DEFS[k].label}」再切下一单` })));
        return;
      }
      telemetry.recordValidationPass();
      state.completedRounds[roundIdx] = true;
      state.round += 1;
      telemetry.enterSection(`RPA Round ${state.round + 1}`);
      rerender();
    });

    nav.appendChild(prevBtn);
    nav.appendChild(nextBtn);
    sec.appendChild(nav);
    container.appendChild(sec);
  },

  getProgress(state) {
    let filled = 0;
    for (const rec of state.records) {
      for (const k of Object.keys(FIELD_DEFS)) {
        if (String(rec[k] || '').trim() !== '') filled += 1;
      }
    }
    return { filled, total: 50 };
  },

  validate(state) {
    const errs = [];
    state.records.forEach((rec, i) => {
      for (const [k, def] of Object.entries(FIELD_DEFS)) {
        if (!String(rec[k] || '').trim()) {
          errs.push({ field: `r${i}_${k}`, label: `第${i + 1}单·${def.label}`, message: `第 ${i + 1} 单缺少「${def.label}」`, jumpRound: i });
        }
      }
    });
    return errs;
  },

  buildConfirmSummary(state) {
    const doneCount = state.records.filter((r) => Object.values(r).every((v) => String(v).trim() !== '')).length;
    return `
      <div class="doc-kv-list">
        <div class="doc-kv"><span class="doc-k">完整录入工单数</span><span class="doc-v mono"><strong>${doneCount} / 5</strong> 单</span></div>
        ${state.records.map((r, i) => `<div class="doc-kv"><span class="doc-k">第 ${i + 1} 单</span><span class="doc-v mono">${escapeHtml(r.orderNo || '空')} · ${escapeHtml(r.customer || '空')} · ¥${escapeHtml(r.amount || '0')}</span></div>`).join('')}
      </div>
    `;
  },

  buildExpectations(state) {
    const exps = [];
    ROUNDS.forEach((exp, i) => {
      const rec = state.records[i];
      const shadows = LAYOUTS[i].shadows;
      for (const [k, def] of Object.entries(FIELD_DEFS)) {
        exps.push({
          id: `r${i + 1}_${k}`,
          label: `第${i + 1}单·${def.label}${shadows.includes(k) ? '(Shadow)' : ''}`,
          category: shadows.includes(k) ? 'advanced' : def.type === 'select' ? 'select' : 'text',
          weight: shadows.includes(k) ? 2 : 1,
          expected: exp[k],
          actual: rec[k],
          matcher: def.matcher || 'exact',
        });
      }
    });
    return exps;
  },
};
