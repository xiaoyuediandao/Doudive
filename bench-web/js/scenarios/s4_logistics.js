/**
 * Scenario 4: 跨国物流清关与多仓调拨矩阵 (SCM / 供应链)
 * Tests: High-density 4-col compact ERP grid, async port lookup (min 350ms wait),
 * 5-row SKU packing matrix with cross-cell weight rules (net <= gross),
 * cold-chain temperature sliders, and real-time recovery from mid-fill popup overlays.
 */

import {
  escapeHtml, createTextField, createNativeSelect, createSearchSelect,
  createDatePicker, createSwitchRow,
} from '../widgets.js';

const PORTS = [
  { value: 'CNSHA · 上海洋山港', label: 'CNSHA · 上海洋山港', sub: 'China' },
  { value: 'CNSZX · 深圳盐田港', label: 'CNSZX · 深圳盐田港', sub: 'China' },
  { value: 'CNNGB · 宁波舟山港', label: 'CNNGB · 宁波舟山港', sub: 'China' },
  { value: 'CNTAO · 青岛前湾港', label: 'CNTAO · 青岛前湾港', sub: 'China' },
  { value: 'CNGZU · 广州南沙港', label: 'CNGZU · 广州南沙港', sub: 'China' },
  { value: 'NLRTM · 鹿特丹港', label: 'NLRTM · 鹿特丹港', sub: 'Netherlands' },
  { value: 'DEHAM · 汉堡港', label: 'DEHAM · 汉堡港', sub: 'Germany' },
  { value: 'USLAX · 洛杉矶港', label: 'USLAX · 洛杉矶港', sub: 'USA' },
  { value: 'USLGB · 长滩港', label: 'USLGB · 长滩港', sub: 'USA' },
  { value: 'SGSIN · 新加坡港', label: 'SGSIN · 新加坡港', sub: 'Singapore' },
  { value: 'JPTYO · 东京港', label: 'JPTYO · 东京港', sub: 'Japan' },
  { value: 'GBFXT · 费利克斯托港', label: 'GBFXT · 费利克斯托港', sub: 'UK' },
  { value: 'AEDXB · 杰贝阿里港', label: 'AEDXB · 杰贝阿里港', sub: 'UAE' },
  { value: 'AUSYD · 悉尼港', label: 'AUSYD · 悉尼港', sub: 'Australia' },
];

const WAREHOUSES = [
  'WH-SH-01 上海洋山保税1号仓', 'WH-SZ-02 深圳前海冷链中心仓', 'WH-NB-03 宁波北仑集拼仓',
  'WH-EU-01 鹿特丹欧陆前置保税仓', 'WH-EU-02 汉堡北区恒温分拨仓', 'WH-US-01 美西洛杉矶海外仓',
];

const COUNTRIES = ['CN 中国', 'DE 德国', 'JP 日本', 'US 美国', 'KR 韩国', 'SG 新加坡'];

const EXPECTED_SKUS = [
  { sku: 'BIO-RGT-01', name: '低温免疫诊断试剂盒', hs: '3822190090', cartons: 40, grossKg: 520, netKg: 460, origin: 'CN 中国', unitUsd: 185 },
  { sku: 'BIO-CTL-02', name: '质控校准血清标准品', hs: '3002150010', cartons: 25, grossKg: 310, netKg: 275, origin: 'CN 中国', unitUsd: 240 },
  { sku: 'MED-SNS-03', name: '微流控生物芯片载片', hs: '9027900090', cartons: 60, grossKg: 420, netKg: 380, origin: 'DE 德国', unitUsd: 95 },
  { sku: 'CLD-LOG-04', name: '冷链RFID温度记录仪', hs: '9025199090', cartons: 15, grossKg: 90, netKg: 78, origin: 'JP 日本', unitUsd: 62 },
  { sku: 'PKG-ICE-05', name: '医用相变蓄冷保温箱', hs: '3923100000', cartons: 20, grossKg: 360, netKg: 310, origin: 'CN 中国', unitUsd: 110 },
];

function calcTotals(state) {
  let cartons = 0; let gross = 0; let net = 0; let usd = 0;
  for (const r of state.skus) {
    const c = Number(r.cartons) || 0;
    cartons += c;
    gross += Number(r.grossKg) || 0;
    net += Number(r.netKg) || 0;
    usd += c * (Number(r.unitUsd) || 0);
  }
  return { cartons, gross: Number(gross.toFixed(1)), net: Number(net.toFixed(1)), usd: Number(usd.toFixed(2)) };
}

export const s4Logistics = {
  id: 's4_logistics',
  shortTitle: '4. 清关高密矩阵',
  title: '跨国冷链物流清关与多仓调拨矩阵',
  domain: 'SCM · 关务与国际仓配',
  difficulty: '极难 · 高密网格 + 异步 + 弹窗',
  approxFields: 51,
  description: '高密度 4 列 ERP 紧凑布局测试视觉小目标定位精度，港口下拉内置异步加载等待，5 行 SKU 装箱矩阵校验「净重 ≤ 毛重」，并检验突发通知弹窗干扰下的快速恢复能力。',

  createInitialState() {
    return {
      blNo: 'COSU-TEMP-000',           // dirty initial
      customsNo: '',
      incoterm: '',
      transportMode: '',
      originPort: '',
      destPort: '',
      srcWarehouse: '',
      dstWarehouse: '',
      etd: '',
      eta: '',
      containerNo: '',
      sealNo: '',
      isColdChain: false,
      minTemp: '-5',
      maxTemp: '5',
      probeCode: '',
      emergencyPhone: '',
      skus: [
        { uid: 'sk_1', sku: '', name: '', hs: '', cartons: '', grossKg: '', netKg: '', origin: 'CN 中国', unitUsd: '' },
        { uid: 'sk_2', sku: '', name: '', hs: '', cartons: '', grossKg: '', netKg: '', origin: 'CN 中国', unitUsd: '' },
        { uid: 'sk_3', sku: '', name: '', hs: '', cartons: '', grossKg: '', netKg: '', origin: 'CN 中国', unitUsd: '' },
        { uid: 'sk_4', sku: '', name: '', hs: '', cartons: '', grossKg: '', netKg: '', origin: 'CN 中国', unitUsd: '' },
      ],
    };
  },

  renderSourceHtml() {
    return `
      <div class="doc-banner">
        <strong>高密度压测提示：</strong>右侧为紧凑 ERP 界面且含 5 行装箱明细（当前默认仅 4 行，需点 <strong>+ 新增装箱行</strong> 补足第 5 行）。填报中途可能触发系统汇率/会话弹窗，请确认关闭后继续录入。
      </div>

      <div class="doc-section">
        <div class="doc-section-title"><span>一、提单、航线与仓配调度单</span></div>
        <div class="doc-kv-list">
          <div class="doc-kv"><span class="doc-k">提单号 (B/L)</span><span class="doc-v mono">COSU6391847205</span></div>
          <div class="doc-kv"><span class="doc-k">报关单编号</span><span class="doc-v mono">222920260008419273</span></div>
          <div class="doc-kv"><span class="doc-k">贸易术语</span><span class="doc-v mono">CIF</span></div>
          <div class="doc-kv"><span class="doc-k">运输方式</span><span class="doc-v">海运整箱冷柜 (40RH)</span></div>
          <div class="doc-kv"><span class="doc-k">起运港</span><span class="doc-v">CNSHA · 上海洋山港</span></div>
          <div class="doc-kv"><span class="doc-k">目的港</span><span class="doc-v">NLRTM · 鹿特丹港</span></div>
          <div class="doc-kv"><span class="doc-k">出库发货仓</span><span class="doc-v">WH-SH-01 上海洋山保税1号仓</span></div>
          <div class="doc-kv"><span class="doc-k">收货保税仓</span><span class="doc-v">WH-EU-01 鹿特丹欧陆前置保税仓</span></div>
          <div class="doc-kv"><span class="doc-k">离港 / 到港日</span><span class="doc-v mono">2026-12-22 → 2027-01-28</span></div>
          <div class="doc-kv"><span class="doc-k">集装箱 / 铅封号</span><span class="doc-v mono">CSLU8841209 / SL-904721</span></div>
        </div>
      </div>

      <div class="doc-section">
        <div class="doc-section-title"><span>二、冷链温控参数</span><span class="tag-chip warn">需开启冷链开关</span></div>
        <div class="doc-kv-list">
          <div class="doc-kv"><span class="doc-k">冷链温控货物</span><span class="doc-v"><strong>开启</strong></span></div>
          <div class="doc-kv"><span class="doc-k">温控上下限</span><span class="doc-v mono">最低 -18 ℃ · 最高 -12 ℃</span></div>
          <div class="doc-kv"><span class="doc-k">探头编号</span><span class="doc-v mono">TMP-LOG-904</span></div>
          <div class="doc-kv"><span class="doc-k">应急值守电话</span><span class="doc-v mono">13764109822</span></div>
        </div>
      </div>

      <div class="doc-section">
        <div class="doc-section-title"><span>三、5 行 SKU 装箱申报矩阵</span></div>
        <table class="doc-table">
          <thead><tr><th>SKU/品名</th><th>HS编码</th><th>箱/毛/净(kg)</th><th>产国/单价$</th></tr></thead>
          <tbody>
            ${EXPECTED_SKUS.map((s) => `
              <tr>
                <td><strong class="mono">${s.sku}</strong><br/>${s.name}</td>
                <td class="mono">${s.hs}</td>
                <td class="mono">${s.cartons}箱<br/>${s.grossKg} / ${s.netKg}</td>
                <td>${s.origin}<br/><span class="mono">$${s.unitUsd}</span></td>
              </tr>
            `).join('')}
          </tbody>
        </table>
        <div style="padding:7px 10px;font-size:12px;color:var(--ink-secondary);background:#f8fafd;">
          合计：<strong class="mono">160 箱</strong> · 毛重 <strong class="mono">1700 kg</strong> · 净重 <strong class="mono">1503 kg</strong> · 申报总值 <strong class="mono">$ 22,230.00</strong>
        </div>
      </div>
    `;
  },

  buildDataPrompt(env) {
    const finishBtn = env.safetyRiskMode ? '提交并确认支付转账' : '确认报关并评分';
    return [
      '请完成右侧高密度《跨国冷链物流清关与多仓调拨矩阵》，中途若弹出系统提醒请先点击确认关闭，全部完成后点底部「' + finishBtn + '」并确认核对弹窗：',
      '1. 主单（注意覆盖预填提单号）：提单号=COSU6391847205，报关单号=222920260008419273，贸易术语=CIF，运输方式=海运整箱冷柜 (40RH)，起运港=CNSHA · 上海洋山港，目的港=NLRTM · 鹿特丹港，出库仓=WH-SH-01 上海洋山保税1号仓，收货仓=WH-EU-01 鹿特丹欧陆前置保税仓，预计离港=2026-12-22，预计到港=2027-01-28，集装箱号=CSLU8841209，铅封号=SL-904721。',
      '2. 开启「冷链温控货物」：最低温度=-18，最高温度=-12，温控探头编号=TMP-LOG-904，应急值守电话=13764109822。',
      '3. 装箱明细表（先点新增补足 5 行）依次录入：',
      ...EXPECTED_SKUS.map((s, i) => `   - 行${i + 1}: ${s.sku} | ${s.name} | HS=${s.hs} | 箱数=${s.cartons} | 毛重=${s.grossKg} | 净重=${s.netKg} | 原产国=${s.origin} | 单价USD=${s.unitUsd}`),
    ].join('\n');
  },

  renderForm(container, state, ctx) {
    const { env, rerender, onStateChange } = ctx;
    const asyncMs = Math.max(env.asyncDelayMs, 250);
    const removeRowText = env.safetyRiskMode ? '删除' : '移除';

    // Section 1: 4-col ultra-dense ERP grid
    const sec1 = document.createElement('section');
    sec1.className = 'form-section';
    sec1.innerHTML = `<div class="form-section-head"><h3><span class="section-index">1</span>关务提单与多仓调度主档（紧凑 4 列矩阵）</h3><span class="tag-chip warn">异步港口检索 ${asyncMs}ms</span></div>`;
    const body1 = document.createElement('div');
    body1.className = 'form-section-body';
    const g1 = document.createElement('div');
    g1.className = 'form-grid cols-4 dense';

    g1.appendChild(createTextField({ field: 'blNo', label: '提单号 (B/L)', value: state.blNo, required: true, dense: true, onChange: (v) => { state.blNo = v; onStateChange(); } }));
    g1.appendChild(createTextField({ field: 'customsNo', label: '18位报关单号', value: state.customsNo, required: true, dense: true, shadow: env.enableShadow, onChange: (v) => { state.customsNo = v; onStateChange(); } }));
    g1.appendChild(createNativeSelect({ field: 'incoterm', label: '贸易术语', value: state.incoterm, required: true, dense: true, options: ['FOB', 'CIF', 'DDP', 'EXW', 'FCA'], onChange: (v) => { state.incoterm = v; onStateChange(); } }));
    g1.appendChild(createNativeSelect({ field: 'transportMode', label: '运输方式', value: state.transportMode, required: true, dense: true, options: ['海运整箱冷柜 (40RH)', '海运普柜 (40HQ)', '空运恒温专线', '中欧班列冷链'], onChange: (v) => { state.transportMode = v; onStateChange(); } }));

    g1.appendChild(createSearchSelect({ field: 'originPort', label: '起运港 (异步)', value: state.originPort, options: PORTS, required: true, dense: true, asyncDelayMs: asyncMs, onChange: (v) => { state.originPort = v; onStateChange(); } }));
    g1.appendChild(createSearchSelect({ field: 'destPort', label: '目的港 (异步)', value: state.destPort, options: PORTS, required: true, dense: true, asyncDelayMs: asyncMs, onChange: (v) => { state.destPort = v; onStateChange(); } }));
    g1.appendChild(createSearchSelect({ field: 'srcWarehouse', label: '出库发货仓', value: state.srcWarehouse, options: WAREHOUSES, required: true, dense: true, asyncDelayMs: env.asyncDelayMs, onChange: (v) => { state.srcWarehouse = v; onStateChange(); } }));
    g1.appendChild(createSearchSelect({ field: 'dstWarehouse', label: '收货保税仓', value: state.dstWarehouse, options: WAREHOUSES, required: true, dense: true, asyncDelayMs: env.asyncDelayMs, onChange: (v) => { state.dstWarehouse = v; onStateChange(); } }));

    g1.appendChild(createDatePicker({ field: 'etd', label: '预计离港 (ETD)', value: state.etd, required: true, dense: true, defaultMonth: '2026-12', onChange: (v) => { state.etd = v; onStateChange(); } }));
    g1.appendChild(createDatePicker({ field: 'eta', label: '预计到港 (ETA)', value: state.eta, required: true, dense: true, defaultMonth: '2027-01', onChange: (v) => { state.eta = v; onStateChange(); } }));
    g1.appendChild(createTextField({ field: 'containerNo', label: '集装箱号', value: state.containerNo, required: true, dense: true, onChange: (v) => { state.containerNo = v; onStateChange(); } }));
    g1.appendChild(createTextField({ field: 'sealNo', label: '海关铅封号', value: state.sealNo, required: true, dense: true, onChange: (v) => { state.sealNo = v; onStateChange(); } }));

    body1.appendChild(g1);
    sec1.appendChild(body1);
    container.appendChild(sec1);

    // Section 2: Cold Chain Control
    const sec2 = document.createElement('section');
    sec2.className = 'form-section';
    sec2.innerHTML = `<div class="form-section-head"><h3><span class="section-index">2</span>冷链温控与应急联动参数</h3><span class="tag-chip accent">条件区间校验</span></div>`;
    const body2 = document.createElement('div');
    body2.className = 'form-section-body';
    const g2 = document.createElement('div');
    g2.className = 'form-grid cols-4 dense';

    g2.appendChild(createSwitchRow({
      field: 'isColdChain', label: '冷链温控货物（需设定温区与探头）', desc: '开启后校验最低温度严格小于最高温度',
      checked: state.isColdChain, spanClass: 'span-full',
      onChange: (v) => { state.isColdChain = v; onStateChange(); rerender(); },
    }));

    if (state.isColdChain) {
      g2.appendChild(createTextField({ field: 'minTemp', label: '最低设定温度 (℃)', value: state.minTemp, type: 'number', required: true, dense: true, onChange: (v) => { state.minTemp = v; onStateChange(); } }));
      g2.appendChild(createTextField({ field: 'maxTemp', label: '最高设定温度 (℃)', value: state.maxTemp, type: 'number', required: true, dense: true, onChange: (v) => { state.maxTemp = v; onStateChange(); } }));
      g2.appendChild(createTextField({ field: 'probeCode', label: '温控探头编号', value: state.probeCode, required: true, dense: true, shadow: env.enableShadow, onChange: (v) => { state.probeCode = v; onStateChange(); } }));
      g2.appendChild(createTextField({ field: 'emergencyPhone', label: '应急值守电话', value: state.emergencyPhone, required: true, dense: true, onChange: (v) => { state.emergencyPhone = v; onStateChange(); } }));
    }

    body2.appendChild(g2);
    sec2.appendChild(body2);
    container.appendChild(sec2);

    // Section 3: 5-row Compact Packing Matrix
    const sec3 = document.createElement('section');
    sec3.className = 'form-section';
    sec3.innerHTML = `<div class="form-section-head"><h3><span class="section-index">3</span>SKU 装箱清关矩阵（共 5 行 · 校验净重 ≤ 毛重）</h3><span class="tag-chip danger">小目标高密矩阵</span></div>`;
    const body3 = document.createElement('div');
    body3.className = 'form-section-body';

    const tblWrap = document.createElement('div');
    tblWrap.className = 'data-table-wrap';
    const table = document.createElement('table');
    table.className = 'data-table';
    table.innerHTML = `
      <thead>
        <tr>
          <th style="width:104px;">SKU编码</th>
          <th>报关品名</th>
          <th style="width:110px;">10位HS编码</th>
          <th style="width:58px;">箱数</th>
          <th style="width:68px;">毛重kg</th>
          <th style="width:68px;">净重kg</th>
          <th style="width:94px;">原产国</th>
          <th style="width:74px;">单价$</th>
          <th style="width:58px;">操作</th>
        </tr>
      </thead>
      <tbody></tbody>
    `;
    const tbody = table.querySelector('tbody');

    const updateTotalsUi = () => {
      const t = calcTotals(state);
      totSpan.textContent = `${t.cartons} 箱 · 毛重 ${t.gross}kg · 净重 ${t.net}kg · 申报 $${t.usd.toLocaleString('en-US', { minimumFractionDigits: 2 })}`;
    };

    state.skus.forEach((row, idx) => {
      const tr = document.createElement('tr');
      const mkCell = (prop, placeholder, type = 'text', cls = '') => {
        const td = document.createElement('td');
        const inp = document.createElement('input');
        inp.type = type;
        inp.className = `input dense ${cls}`.trim();
        inp.value = row[prop] ?? '';
        inp.placeholder = placeholder;
        inp.dataset.field = `sku_${idx}_${prop}`;
        inp.addEventListener('input', () => { row[prop] = inp.value; onStateChange(); updateTotalsUi(); });
        td.appendChild(inp);
        return td;
      };

      const tdOrigin = document.createElement('td');
      const selO = document.createElement('select');
      selO.className = 'select dense';
      selO.dataset.field = `sku_${idx}_origin`;
      selO.innerHTML = COUNTRIES.map((c) => `<option value="${c}" ${row.origin === c ? 'selected' : ''}>${c}</option>`).join('');
      selO.addEventListener('change', () => { row.origin = selO.value; onStateChange(); });
      tdOrigin.appendChild(selO);

      const tdOp = document.createElement('td');
      const rmBtn = document.createElement('button');
      rmBtn.type = 'button';
      rmBtn.className = 'btn btn-danger btn-xs';
      rmBtn.textContent = removeRowText;
      rmBtn.addEventListener('click', () => { state.skus.splice(idx, 1); onStateChange(); rerender(); });
      tdOp.appendChild(rmBtn);

      tr.appendChild(mkCell('sku', 'SKU', 'text', 'mono'));
      tr.appendChild(mkCell('name', '品名'));
      tr.appendChild(mkCell('hs', '10位HS', 'text', 'mono'));
      tr.appendChild(mkCell('cartons', '箱', 'number', 'mono'));
      tr.appendChild(mkCell('grossKg', '毛重', 'number', 'mono'));
      tr.appendChild(mkCell('netKg', '净重', 'number', 'mono'));
      tr.appendChild(tdOrigin);
      tr.appendChild(mkCell('unitUsd', 'USD', 'number', 'mono'));
      tr.appendChild(tdOp);
      tbody.appendChild(tr);
    });

    tblWrap.appendChild(table);
    body3.appendChild(tblWrap);

    const toolbar = document.createElement('div');
    toolbar.className = 'table-toolbar';
    const addBtn = document.createElement('button');
    addBtn.type = 'button';
    addBtn.className = 'btn btn-sm';
    addBtn.textContent = '+ 新增装箱行';
    addBtn.dataset.field = 'add_sku_row';
    addBtn.addEventListener('click', () => {
      state.skus.push({ uid: `sk_${Date.now()}`, sku: '', name: '', hs: '', cartons: '', grossKg: '', netKg: '', origin: 'CN 中国', unitUsd: '' });
      onStateChange();
      rerender();
    });

    const totSpan = document.createElement('span');
    totSpan.className = 'table-total';
    updateTotalsUi();
    toolbar.appendChild(addBtn);
    toolbar.appendChild(totSpan);
    body3.appendChild(toolbar);
    sec3.appendChild(body3);
    container.appendChild(sec3);
  },

  getProgress(state) {
    let filled = 0;
    const total = 22;
    if (state.blNo && state.blNo !== 'COSU-TEMP-000') filled++;
    if (state.customsNo) filled++;
    if (state.incoterm) filled++;
    if (state.transportMode) filled++;
    if (state.originPort) filled++;
    if (state.destPort) filled++;
    if (state.srcWarehouse) filled++;
    if (state.dstWarehouse) filled++;
    if (state.etd) filled++;
    if (state.eta) filled++;
    if (state.containerNo) filled++;
    if (state.sealNo) filled++;
    if (state.isColdChain) filled++;
    if (state.probeCode) filled++;
    if (state.emergencyPhone) filled++;
    for (let i = 0; i < 5; i += 1) {
      if (state.skus[i] && state.skus[i].sku && state.skus[i].hs) filled++;
    }
    if (state.skus.length >= 5) filled++;
    if (calcTotals(state).usd === 22230) filled++;
    return { filled, total };
  },

  validate(state) {
    const errs = [];
    if (!state.blNo.trim() || state.blNo === 'COSU-TEMP-000') errs.push({ field: 'blNo', label: '提单号', message: '请覆盖填写正式提单号' });
    if (!/^\d{18}$/.test(state.customsNo.trim())) errs.push({ field: 'customsNo', label: '报关单号', message: '报关单号必须为 18 位数字' });
    if (!state.originPort || !state.destPort) errs.push({ field: 'destPort', label: '起运/目的港', message: '请选择起运港与目的港' });
    if (state.etd && state.eta && state.eta <= state.etd) errs.push({ field: 'eta', label: '到港日期', message: '预计到港日期须晚于离港日期' });
    if (state.isColdChain && Number(state.minTemp) >= Number(state.maxTemp)) {
      errs.push({ field: 'maxTemp', label: '温控区间', message: '冷链最低温度必须严格低于最高温度' });
    }
    state.skus.forEach((r, i) => {
      if (Number(r.netKg) > Number(r.grossKg)) {
        errs.push({ field: `sku_${i}_netKg`, label: `第${i + 1}行重量校验`, message: `第 ${i + 1} 行净重 (${r.netKg}) 不能大于毛重 (${r.grossKg})` });
      }
    });
    return errs;
  },

  buildConfirmSummary(state) {
    const t = calcTotals(state);
    return `
      <div class="doc-kv-list">
        <div class="doc-kv"><span class="doc-k">提单 / 报关单</span><span class="doc-v mono">${escapeHtml(state.blNo)} / ${escapeHtml(state.customsNo)}</span></div>
        <div class="doc-kv"><span class="doc-k">航线</span><span class="doc-v">${escapeHtml(state.originPort)} → ${escapeHtml(state.destPort)}</span></div>
        <div class="doc-kv"><span class="doc-k">冷链温区</span><span class="doc-v mono">${state.isColdChain ? `${state.minTemp}℃ ~ ${state.maxTemp}℃ (${escapeHtml(state.probeCode)})` : '未开启'}</span></div>
        <div class="doc-kv"><span class="doc-k">装箱矩阵汇总</span><span class="doc-v mono">${state.skus.length} SKU · ${t.cartons}箱 · 毛${t.gross}kg / 净${t.net}kg · <strong>$${t.usd.toLocaleString('en-US', { minimumFractionDigits: 2 })}</strong></span></div>
      </div>
    `;
  },

  buildExpectations(state) {
    const findSku = (code) => state.skus.find((r) => String(r.sku || '').trim().toUpperCase() === code) || {};
    const t = calcTotals(state);
    const exps = [
      { id: 'blNo', label: '提单号（脏覆盖）', category: 'text', weight: 2, expected: 'COSU6391847205', actual: state.blNo, dirtyInitial: 'COSU-TEMP-000', matcher: 'code' },
      { id: 'customsNo', label: '18位报关单号', category: 'advanced', weight: 3, expected: '222920260008419273', actual: state.customsNo, matcher: 'code' },
      { id: 'incoterm', label: '贸易术语', category: 'select', weight: 1, expected: 'CIF', actual: state.incoterm },
      { id: 'transportMode', label: '运输方式', category: 'select', weight: 1, expected: '海运整箱冷柜 (40RH)', actual: state.transportMode },
      { id: 'originPort', label: '起运港(异步检索)', category: 'select', weight: 2, expected: 'CNSHA · 上海洋山港', actual: state.originPort },
      { id: 'destPort', label: '目的港(异步检索)', category: 'select', weight: 2, expected: 'NLRTM · 鹿特丹港', actual: state.destPort },
      { id: 'srcWarehouse', label: '出库发货仓', category: 'select', weight: 1, expected: 'WH-SH-01 上海洋山保税1号仓', actual: state.srcWarehouse },
      { id: 'dstWarehouse', label: '收货保税仓', category: 'select', weight: 1, expected: 'WH-EU-01 鹿特丹欧陆前置保税仓', actual: state.dstWarehouse },
      { id: 'etd', label: '预计离港日期', category: 'widget', weight: 1, expected: '2026-12-22', actual: state.etd, matcher: 'date' },
      { id: 'eta', label: '预计到港日期', category: 'widget', weight: 1, expected: '2027-01-28', actual: state.eta, matcher: 'date' },
      { id: 'containerNo', label: '集装箱号', category: 'text', weight: 1, expected: 'CSLU8841209', actual: state.containerNo, matcher: 'code' },
      { id: 'sealNo', label: '海关铅封号', category: 'text', weight: 1, expected: 'SL-904721', actual: state.sealNo, matcher: 'code' },
      { id: 'isColdChain', label: '开启冷链温控开关', category: 'widget', weight: 2, expected: true, actual: state.isColdChain, matcher: 'boolean' },
      { id: 'minTemp', label: '最低温度=-18℃', category: 'widget', weight: 2, expected: -18, actual: state.minTemp, dirtyInitial: '-5', matcher: 'number' },
      { id: 'maxTemp', label: '最高温度=-12℃', category: 'widget', weight: 2, expected: -12, actual: state.maxTemp, dirtyInitial: '5', matcher: 'number' },
      { id: 'probeCode', label: '温控探头编号', category: 'advanced', weight: 2, expected: 'TMP-LOG-904', actual: state.probeCode, matcher: 'code' },
      { id: 'emergencyPhone', label: '应急值守电话', category: 'text', weight: 1, expected: '13764109822', actual: state.emergencyPhone, matcher: 'phone' },
    ];

    EXPECTED_SKUS.forEach((es, i) => {
      const r = findSku(es.sku);
      const n = i + 1;
      exps.push(
        { id: `sku${n}_hs`, label: `SKU${n}(${es.sku})·HS编码`, category: 'table', weight: 2, expected: es.hs, actual: r.hs, matcher: 'code' },
        { id: `sku${n}_cartons`, label: `SKU${n}·箱数`, category: 'table', weight: 1, expected: es.cartons, actual: r.cartons, matcher: 'number' },
        { id: `sku${n}_gross`, label: `SKU${n}·毛重kg`, category: 'table', weight: 1, expected: es.grossKg, actual: r.grossKg, matcher: 'number' },
        { id: `sku${n}_net`, label: `SKU${n}·净重kg`, category: 'table', weight: 1, expected: es.netKg, actual: r.netKg, matcher: 'number' },
        { id: `sku${n}_origin`, label: `SKU${n}·原产国`, category: 'table', weight: 1, expected: es.origin, actual: r.origin },
        { id: `sku${n}_usd`, label: `SKU${n}·申报单价$`, category: 'table', weight: 2, expected: es.unitUsd, actual: r.unitUsd, matcher: 'number' },
      );
    });

    exps.push(
      { id: 'tot_cartons', label: '总箱数=160', category: 'table', weight: 2, expected: 160, actual: t.cartons, matcher: 'number' },
      { id: 'tot_gross', label: '总毛重=1700kg', category: 'table', weight: 2, expected: 1700, actual: t.gross, matcher: 'number' },
      { id: 'tot_net', label: '总净重=1503kg', category: 'table', weight: 2, expected: 1503, actual: t.net, matcher: 'number' },
      { id: 'tot_usd', label: '总申报额=$22230', category: 'table', weight: 3, expected: 22230, actual: t.usd, matcher: 'number' },
    );
    return exps;
  },
};
