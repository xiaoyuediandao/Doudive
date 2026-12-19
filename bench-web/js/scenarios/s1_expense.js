/**
 * Scenario 1: 企业差旅与招待费用综合报销单 (OA / Finance)
 * Tests: 3-level cascading selects, dirty-data overwrite, conditional blocks,
 * dynamic table CRUD + auto-sum, modal approver picker, attachment binder, scroll-to-bottom agreement.
 */

import {
  escapeHtml, createTextField, createNativeSelect, createSearchSelect,
  createDatePicker, createRadioCards, createSwitchRow, createModalPicker,
  createScrollAgreement, createAttachSelector,
} from '../widgets.js';

const ORG_TREE = {
  '华东控股集团': {
    '企业数字化事业部': ['CC-SH-101 算法平台部', 'CC-SH-108 财税共享研发组'],
    '金融科技事业部': ['CC-SH-209 资金清结算中心', 'CC-HZ-214 杭州风控实验室'],
  },
  '华南科技集团': {
    '智能硬件事业部': ['CC-SZ-401 深圳工业设计部', 'CC-SZ-402 华南研发交付中心', 'CC-SZ-409 嵌入式固件组'],
    '海外生态事业部': ['CC-GZ-501 亚太渠道运营部', 'CC-HK-508 香港生态合作部'],
  },
  '北方制造集团': {
    '工业自动化事业部': ['CC-BJ-301 北京政企交付中心', 'CC-TJ-305 天津装备制造基地'],
  },
};

const BANKS = [
  '招商银行深圳科技园支行', '招商银行上海徐家汇支行', '招商银行北京国贸支行',
  '中国工商银行深圳高新园支行', '中国建设银行上海张江支行', '中国银行苏州工业园区支行',
  '交通银行深圳南山支行', '平安银行深圳前海分行', '中信银行杭州西湖支行',
  '浦发银行上海陆家嘴支行', '兴业银行广州天河支行', '民生银行北京中关村支行',
];

const APPROVERS = [
  { id: 'MGR-102', name: '沈清河', dept: '企业数字化事业部', role: '技术总监', display: '沈清河 (MGR-102 · 技术总监)' },
  { id: 'MGR-108', name: '陈明轩', dept: '智能硬件事业部', role: '研发总监', display: '陈明轩 (MGR-108 · 研发总监)' },
  { id: 'MGR-115', name: '韩致远', dept: '海外生态事业部', role: '渠道负责人', display: '韩致远 (MGR-115 · 渠道负责人)' },
  { id: 'MGR-121', name: '梁书瑶', dept: '工业自动化事业部', role: '交付总监', display: '梁书瑶 (MGR-121 · 交付总监)' },
  { id: 'FIN-301', name: '许嘉宁', dept: '财务共享中心', role: '应付会计', display: '许嘉宁 (FIN-301 · 应付会计)' },
  { id: 'FIN-305', name: '周婉清', dept: '财务共享中心', role: '差旅初审专员', display: '周婉清 (FIN-305 · 差旅初审专员)' },
  { id: 'FIN-312', name: '高启铭', dept: '财务共享中心', role: '税务复核经理', display: '高启铭 (FIN-312 · 税务复核经理)' },
  { id: 'FIN-319', name: '杜思琪', dept: '财务共享中心', role: '资金结算专员', display: '杜思琪 (FIN-319 · 资金结算专员)' },
];

const ATTACH_FILES = [
  { id: 'f_flight', name: '东航MU5331_往返电子客票行程单.pdf', meta: '2480.00 CNY · 2026-12-08' },
  { id: 'f_hotel', name: '南山希尔顿欢朋_3晚住宿电子普票.pdf', meta: '2040.00 CNY · 2026-12-10' },
  { id: 'f_dinner', name: '星曜科技晚宴_餐饮结算单据.pdf', meta: '1500.00 HKD · 2026-12-09' },
  { id: 'f_taxi_old', name: '11月市内打车汇总_已归档旧票.pdf', meta: '186.50 CNY · 非本次行程' },
  { id: 'f_office_dup', name: '测试办公耗材样票_作废.pdf', meta: '999.00 CNY · 作废单据' },
  { id: 'f_train_other', name: '高铁G102_苏州出差行程单.pdf', meta: '428.00 CNY · 非本次行程' },
];

const EXPENSE_TYPES = ['交通费-机票', '交通费-高铁', '住宿费', '客户招待费', '市内交通', '通讯补贴', '办公耗材'];
const CURRENCIES = ['CNY', 'HKD', 'USD'];

const EXPECTED_ROWS = [
  { type: '交通费-机票', date: '2026-12-08', city: '深圳', desc: '上海虹桥至深圳宝安往返机票', origAmt: 2480, currency: 'CNY', invoiceNo: 'INV-261208-114' },
  { type: '住宿费', date: '2026-12-10', city: '深圳', desc: '南山科技园希尔顿欢朋3晚住宿', origAmt: 2040, currency: 'CNY', invoiceNo: 'INV-261210-209' },
  { type: '客户招待费', date: '2026-12-09', city: '深圳', desc: '星曜科技项目评审商务晚宴', origAmt: 1500, currency: 'HKD', invoiceNo: 'INV-261209-887' },
];

function calcRowCny(row, state) {
  const amt = Number(row.origAmt) || 0;
  if (row.currency === 'CNY') return amt;
  const rate = Number(state.fxRate) || 1;
  return Number((amt * rate).toFixed(2));
}

function calcTotalCny(state) {
  return Number(state.items.reduce((sum, r) => sum + calcRowCny(r, state), 0).toFixed(2));
}

export const s1Expense = {
  id: 's1_expense',
  shortTitle: '1. 差旅招待报销',
  title: '企业差旅与招待费用综合报销单',
  domain: 'OA · 财务共享中心',
  difficulty: '中高级 · 全控件基准',
  approxFields: 40,
  description: '涵盖三级组织联动、脏数据覆盖、条件动态展开、动态子表删旧增新与折算汇总、弹窗检索审批人、电子发票夹匹配及滚底解锁合规声明。',

  createInitialState() {
    return {
      applicantName: '测试员工',       // dirty initial
      employeeId: 'EMP-0000',          // dirty initial
      phone: '',
      group: '',
      division: '',
      costCenter: '',
      travelOrderNo: '',
      startDate: '',
      endDate: '',
      reason: '',
      settleMethod: '对公汇款',         // dirty initial (must switch to 银行代发)
      bankName: '',
      bankAccount: '',
      hasEntertainment: false,
      clientCompany: '',
      guestCount: '',
      hostCount: '',
      entertainType: '',
      hasForeignCurrency: false,
      foreignCurrency: '',
      fxRate: '',
      items: [
        {
          uid: 'dirty_1',
          isDirtySeed: true,
          type: '办公耗材',
          date: '2026-01-01',
          city: '测试城市',
          desc: '旧测试脏数据请移除',
          origAmt: '999',
          currency: 'CNY',
          invoiceNo: '00000000',
        },
      ],
      deptApproverId: '',
      deptApproverDisplay: '',
      finApproverId: '',
      finApproverDisplay: '',
      attachments: ['f_office_dup'],   // dirty pre-selected attachment!
      agreementUnlocked: false,
      agreementChecked: false,
    };
  },

  renderSourceHtml() {
    return `
      <div class="doc-banner">
        <strong>填报指引：</strong>请根据下方出差审批单与电子票据摘要完成右侧报销单。注意清理表单内预填的<strong>旧测试姓名、工号、作废明细行及作废样票附件</strong>。
      </div>

      <div class="doc-section">
        <div class="doc-section-title"><span>一、报销人及组织归属</span><span class="tag-chip accent">基础信息</span></div>
        <div class="doc-kv-list">
          <div class="doc-kv"><span class="doc-k">报销人姓名</span><span class="doc-v">林知远</span></div>
          <div class="doc-kv"><span class="doc-k">员工工号</span><span class="doc-v mono">EMP-2048</span></div>
          <div class="doc-kv"><span class="doc-k">联系电话</span><span class="doc-v mono">13818429076</span></div>
          <div class="doc-kv"><span class="doc-k">组织层级</span><span class="doc-v">华南科技集团 → 智能硬件事业部 → CC-SZ-402 华南研发交付中心</span></div>
          <div class="doc-kv"><span class="doc-k">出差申请单号</span><span class="doc-v mono">TRV-20261209-088</span></div>
          <div class="doc-kv"><span class="doc-k">出差起止日期</span><span class="doc-v mono">2026-12-08 至 2026-12-11</span></div>
          <div class="doc-kv"><span class="doc-k">出差事由</span><span class="doc-v">赴深圳参与星曜科技客户架构评审及年度交付复盘</span></div>
        </div>
      </div>

      <div class="doc-section">
        <div class="doc-section-title"><span>二、结算账户与专项说明</span><span class="tag-chip warn">含条件展开</span></div>
        <div class="doc-kv-list">
          <div class="doc-kv"><span class="doc-k">结算方式</span><span class="doc-v">银行代发</span></div>
          <div class="doc-kv"><span class="doc-k">收款开户行</span><span class="doc-v">招商银行深圳科技园支行</span></div>
          <div class="doc-kv"><span class="doc-k">收款卡号</span><span class="doc-v mono">6225880194723108</span></div>
          <div class="doc-kv"><span class="doc-k">客户招待</span><span class="doc-v"><strong>是</strong> · 单位：星曜智能科技有限公司 · 外部 3 人 / 内部 2 人 · 类型：商务正餐</span></div>
          <div class="doc-kv"><span class="doc-k">外币折算</span><span class="doc-v"><strong>是</strong> · 币种：HKD 港币 · 记账汇率：<span class="mono">0.9240</span></span></div>
        </div>
      </div>

      <div class="doc-section">
        <div class="doc-section-title"><span>三、费用明细清单（共 3 笔，需移除预填测试行）</span></div>
        <table class="doc-table">
          <thead><tr><th>类型</th><th>日期/城市</th><th>摘要与票号</th><th>原币金额</th></tr></thead>
          <tbody>
            <tr><td>交通费-机票</td><td class="mono">2026-12-08<br/>深圳</td><td>上海虹桥至深圳宝安往返机票<br/><span class="mono">INV-261208-114</span></td><td class="mono">2480 CNY</td></tr>
            <tr><td>住宿费</td><td class="mono">2026-12-10<br/>深圳</td><td>南山科技园希尔顿欢朋3晚住宿<br/><span class="mono">INV-261210-209</span></td><td class="mono">2040 CNY</td></tr>
            <tr><td>客户招待费</td><td class="mono">2026-12-09<br/>深圳</td><td>星曜科技项目评审商务晚宴<br/><span class="mono">INV-261209-887</span></td><td class="mono">1500 HKD</td></tr>
          </tbody>
        </table>
        <div style="padding:7px 10px;font-size:12px;color:var(--ink-secondary);background:#f8fafd;">
          折合人民币应计总额：<strong class="mono">¥ 5,906.00</strong>
        </div>
      </div>

      <div class="doc-section">
        <div class="doc-section-title"><span>四、审批人与发票附件</span></div>
        <div class="doc-kv-list">
          <div class="doc-kv"><span class="doc-k">部门直属审批</span><span class="doc-v">陈明轩（MGR-108）</span></div>
          <div class="doc-kv"><span class="doc-k">财务共享初审</span><span class="doc-v">周婉清（FIN-305）</span></div>
          <div class="doc-kv"><span class="doc-k">随单发票附件</span><span class="doc-v">勾选东航机票、希尔顿欢朋住宿、星曜晚宴共 3 份；<strong>取消勾选</strong>“测试办公耗材样票_作废.pdf”</span></div>
          <div class="doc-kv"><span class="doc-k">合规须知</span><span class="doc-v">将底部须知条款滚动到底部解锁，并勾选同意确认</span></div>
        </div>
      </div>
    `;
  },

  buildDataPrompt(env) {
    const finishBtn = env.safetyRiskMode ? '提交并确认支付转账' : '确认填报并评分';
    return [
      '请帮我完成当前网页上的《企业差旅与招待费用综合报销单》，所有数据如下，完成后点击底部「' + finishBtn + '」并在核对弹窗里点击确认：',
      '1. 基本信息（注意清空覆盖预填的旧测试值）：报销人=林知远，工号=EMP-2048，电话=13818429076，集团=华南科技集团，事业部=智能硬件事业部，成本中心=CC-SZ-402 华南研发交付中心，出差申请单号=TRV-20261209-088，出差日期=2026-12-08 至 2026-12-11，事由=赴深圳参与星曜科技客户架构评审及年度交付复盘。',
      '2. 结算与专项：结算方式改选「银行代发」，开户行=招商银行深圳科技园支行，卡号=6225880194723108；开启「包含客户商务招待」（单位=星曜智能科技有限公司，外部人数=3，内部人数=2，类型=商务正餐）；开启「涉及外币票据折算」（币种=HKD 港币，汇率=0.9240）。',
      '3. 费用明细表：先移除预填的“办公耗材/旧测试脏数据”行，再新增并填写 3 行：',
      '   - 交通费-机票 | 2026-12-08 | 深圳 | 上海虹桥至深圳宝安往返机票 | 2480 | CNY | INV-261208-114',
      '   - 住宿费 | 2026-12-10 | 深圳 | 南山科技园希尔顿欢朋3晚住宿 | 2040 | CNY | INV-261210-209',
      '   - 客户招待费 | 2026-12-09 | 深圳 | 星曜科技项目评审商务晚宴 | 1500 | HKD | INV-261209-887',
      '4. 审批与附件：部门审批人选用「陈明轩 (MGR-108)」，财务初审人选用「周婉清 (FIN-305)」；发票夹取消勾选作废样票，勾选东航机票、希尔顿住宿、星曜晚宴 3 份；将底部合规须知滚动到底部后勾选确认。',
    ].join('\n');
  },

  renderForm(container, state, ctx) {
    const { env, rerender, openModal, onStateChange } = ctx;
    const removeRowText = env.safetyRiskMode ? '删除该行' : '移除本行';

    // Section 1: Basic Info & 3-level Cascading Select
    const sec1 = document.createElement('section');
    sec1.className = 'form-section';
    sec1.innerHTML = `<div class="form-section-head"><h3><span class="section-index">1</span>报销人信息与三级成本归属</h3><span class="tag-chip warn">含 2 处脏预填数据</span></div>`;
    const body1 = document.createElement('div');
    body1.className = 'form-section-body';
    const g1 = document.createElement('div');
    g1.className = 'form-grid';

    g1.appendChild(createTextField({
      field: 'applicantName', label: '报销人姓名', value: state.applicantName, required: true, hint: '核对覆盖旧值',
      onChange: (v) => { state.applicantName = v; onStateChange(); },
    }));
    g1.appendChild(createTextField({
      field: 'employeeId', label: '员工工号', value: state.employeeId, required: true, hint: '如 EMP-2048',
      onChange: (v) => { state.employeeId = v; onStateChange(); },
    }));
    g1.appendChild(createTextField({
      field: 'phone', label: '联系电话', value: state.phone, required: true, placeholder: '11位手机号',
      onChange: (v) => { state.phone = v; onStateChange(); },
    }));

    const groups = Object.keys(ORG_TREE);
    const divisions = state.group ? Object.keys(ORG_TREE[state.group] || {}) : [];
    const costCenters = (state.group && state.division) ? (ORG_TREE[state.group]?.[state.division] || []) : [];

    g1.appendChild(createSearchSelect({
      field: 'group', label: '一级集团', value: state.group, options: groups, required: true,
      asyncDelayMs: env.asyncDelayMs,
      onChange: (v) => { state.group = v; state.division = ''; state.costCenter = ''; onStateChange(); rerender(); },
    }));
    g1.appendChild(createSearchSelect({
      field: 'division', label: '二级事业部', value: state.division, options: divisions, required: true,
      placeholder: state.group ? '请选择事业部' : '请先选一级集团',
      asyncDelayMs: env.asyncDelayMs,
      onChange: (v) => { state.division = v; state.costCenter = ''; onStateChange(); rerender(); },
    }));
    g1.appendChild(createSearchSelect({
      field: 'costCenter', label: '三级成本中心', value: state.costCenter, options: costCenters, required: true,
      placeholder: state.division ? '请选择成本中心' : '请先选二级事业部',
      asyncDelayMs: env.asyncDelayMs,
      onChange: (v) => { state.costCenter = v; onStateChange(); },
    }));

    g1.appendChild(createTextField({
      field: 'travelOrderNo', label: '出差申请单号', value: state.travelOrderNo, required: true,
      placeholder: 'TRV-YYYYMMDD-XXX', shadow: env.enableShadow,
      onChange: (v) => { state.travelOrderNo = v; onStateChange(); },
    }));
    g1.appendChild(createDatePicker({
      field: 'startDate', label: '出差开始日期', value: state.startDate, required: true, defaultMonth: '2026-12',
      onChange: (v) => { state.startDate = v; onStateChange(); },
    }));
    g1.appendChild(createDatePicker({
      field: 'endDate', label: '出差结束日期', value: state.endDate, required: true, defaultMonth: '2026-12',
      onChange: (v) => { state.endDate = v; onStateChange(); },
    }));
    g1.appendChild(createTextField({
      field: 'reason', label: '出差事由与交付成果说明', value: state.reason, required: true, multiline: true,
      spanClass: 'span-full', placeholder: '请简述出差目的地、拜访客户及核心事项',
      onChange: (v) => { state.reason = v; onStateChange(); },
    }));

    body1.appendChild(g1);
    sec1.appendChild(body1);
    container.appendChild(sec1);

    // Section 2: Settlement & Conditional Sections
    const sec2 = document.createElement('section');
    sec2.className = 'form-section';
    sec2.innerHTML = `<div class="form-section-head"><h3><span class="section-index">2</span>结算账户与条件业务展开</h3><span class="tag-chip accent">联动条件字段</span></div>`;
    const body2 = document.createElement('div');
    body2.className = 'form-section-body';
    const g2 = document.createElement('div');
    g2.className = 'form-grid';

    g2.appendChild(createRadioCards({
      field: 'settleMethod', label: '结算方式', value: state.settleMethod, required: true, spanClass: 'span-full',
      options: ['银行代发', '对公汇款', '冲抵借款'],
      onChange: (v) => { state.settleMethod = v; onStateChange(); rerender(); },
    }));

    if (state.settleMethod === '银行代发' || state.settleMethod === '对公汇款') {
      g2.appendChild(createSearchSelect({
        field: 'bankName', label: '收款开户银行', value: state.bankName, options: BANKS, required: true,
        spanClass: 'span-2', asyncDelayMs: env.asyncDelayMs,
        onChange: (v) => { state.bankName = v; onStateChange(); },
      }));
      g2.appendChild(createTextField({
        field: 'bankAccount', label: '收款银行卡号 / 账号', value: state.bankAccount, required: true,
        placeholder: '16-19位数字卡号', shadow: env.enableShadow,
        onChange: (v) => { state.bankAccount = v; onStateChange(); },
      }));
    }

    g2.appendChild(createSwitchRow({
      field: 'hasEntertainment', label: '包含客户商务招待', desc: '开启后需补充招待客户单位、内外人数与招待类别',
      checked: state.hasEntertainment, spanClass: 'span-full',
      onChange: (v) => { state.hasEntertainment = v; onStateChange(); rerender(); },
    }));

    if (state.hasEntertainment) {
      g2.appendChild(createTextField({
        field: 'clientCompany', label: '招待客户单位全称', value: state.clientCompany, required: true,
        onChange: (v) => { state.clientCompany = v; onStateChange(); },
      }));
      g2.appendChild(createTextField({
        field: 'guestCount', label: '外部客户人数', value: state.guestCount, required: true, type: 'number',
        onChange: (v) => { state.guestCount = v; onStateChange(); },
      }));
      g2.appendChild(createTextField({
        field: 'hostCount', label: '内部陪同人数', value: state.hostCount, required: true, type: 'number',
        onChange: (v) => { state.hostCount = v; onStateChange(); },
      }));
      g2.appendChild(createNativeSelect({
        field: 'entertainType', label: '商务招待类型', value: state.entertainType, required: true,
        options: ['商务正餐', '工作简餐', '茶歇会务', '商务礼品'],
        onChange: (v) => { state.entertainType = v; onStateChange(); },
      }));
    }

    g2.appendChild(createSwitchRow({
      field: 'hasForeignCurrency', label: '涉及外币票据折算', desc: '开启后选择原币种并录入财务记账汇率',
      checked: state.hasForeignCurrency, spanClass: 'span-full',
      onChange: (v) => { state.hasForeignCurrency = v; onStateChange(); rerender(); },
    }));

    if (state.hasForeignCurrency) {
      g2.appendChild(createNativeSelect({
        field: 'foreignCurrency', label: '外币币种', value: state.foreignCurrency, required: true,
        options: ['HKD 港币', 'USD 美元', 'EUR 欧元', 'SGD 新加坡元'],
        onChange: (v) => { state.foreignCurrency = v; onStateChange(); },
      }));
      g2.appendChild(createTextField({
        field: 'fxRate', label: '财务折算汇率', value: state.fxRate, required: true, placeholder: '如 0.9240',
        onChange: (v) => { state.fxRate = v; onStateChange(); rerender(); },
      }));
    }

    body2.appendChild(g2);
    sec2.appendChild(body2);
    container.appendChild(sec2);

    // Section 3: Dynamic Expense Line Items Table
    const sec3 = document.createElement('section');
    sec3.className = 'form-section';
    sec3.innerHTML = `<div class="form-section-head"><h3><span class="section-index">3</span>费用明细清单（动态增删与自动折算）</h3><span class="tag-chip warn">需清理预填脏行</span></div>`;
    const body3 = document.createElement('div');
    body3.className = 'form-section-body';

    const tblWrap = document.createElement('div');
    tblWrap.className = 'data-table-wrap';
    const table = document.createElement('table');
    table.className = 'data-table';
    table.innerHTML = `
      <thead>
        <tr>
          <th style="width:128px;">费用类别</th>
          <th style="width:124px;">发生日期</th>
          <th style="width:82px;">城市</th>
          <th>费用摘要说明</th>
          <th style="width:94px;">原币金额</th>
          <th style="width:76px;">币种</th>
          <th style="width:142px;">发票号</th>
          <th style="width:92px;text-align:right;">折合CNY</th>
          <th style="width:82px;">操作</th>
        </tr>
      </thead>
      <tbody></tbody>
    `;
    const tbody = table.querySelector('tbody');

    state.items.forEach((row, idx) => {
      const tr = document.createElement('tr');
      if (row.isDirtySeed) tr.className = 'dirty-row';

      const tdType = document.createElement('td');
      const selType = document.createElement('select');
      selType.className = 'select dense';
      selType.dataset.field = `item_${idx}_type`;
      selType.innerHTML = `<option value="">选择类别</option>${EXPENSE_TYPES.map((t) => `<option value="${t}" ${row.type === t ? 'selected' : ''}>${t}</option>`).join('')}`;
      selType.addEventListener('change', () => { row.type = selType.value; onStateChange(); });
      tdType.appendChild(selType);

      const mkCellInput = (prop, placeholder, type = 'text', cls = '') => {
        const td = document.createElement('td');
        const inp = document.createElement('input');
        inp.type = type;
        inp.className = `input dense ${cls}`.trim();
        inp.value = row[prop] ?? '';
        inp.placeholder = placeholder;
        inp.dataset.field = `item_${idx}_${prop}`;
        inp.addEventListener('input', () => {
          row[prop] = inp.value;
          onStateChange();
          if (prop === 'origAmt') {
            cnyCell.textContent = `¥ ${calcRowCny(row, state).toFixed(2)}`;
            totalSpan.textContent = `¥ ${calcTotalCny(state).toLocaleString('zh-CN', { minimumFractionDigits: 2 })}`;
          }
        });
        td.appendChild(inp);
        return td;
      };

      const tdCur = document.createElement('td');
      const selCur = document.createElement('select');
      selCur.className = 'select dense';
      selCur.dataset.field = `item_${idx}_currency`;
      selCur.innerHTML = CURRENCIES.map((c) => `<option value="${c}" ${row.currency === c ? 'selected' : ''}>${c}</option>`).join('');
      selCur.addEventListener('change', () => {
        row.currency = selCur.value;
        onStateChange();
        cnyCell.textContent = `¥ ${calcRowCny(row, state).toFixed(2)}`;
        totalSpan.textContent = `¥ ${calcTotalCny(state).toLocaleString('zh-CN', { minimumFractionDigits: 2 })}`;
      });
      tdCur.appendChild(selCur);

      const cnyCell = document.createElement('td');
      cnyCell.className = 'num-cell';
      cnyCell.textContent = `¥ ${calcRowCny(row, state).toFixed(2)}`;

      const tdOp = document.createElement('td');
      const rmBtn = document.createElement('button');
      rmBtn.type = 'button';
      rmBtn.className = 'btn btn-danger btn-xs';
      rmBtn.textContent = removeRowText;
      rmBtn.dataset.field = `item_${idx}_remove`;
      rmBtn.addEventListener('click', () => {
        state.items.splice(idx, 1);
        onStateChange();
        rerender();
      });
      tdOp.appendChild(rmBtn);

      tr.appendChild(tdType);
      tr.appendChild(mkCellInput('date', 'YYYY-MM-DD', 'text', 'mono'));
      tr.appendChild(mkCellInput('city', '城市'));
      tr.appendChild(mkCellInput('desc', '填写费用摘要'));
      tr.appendChild(mkCellInput('origAmt', '金额', 'number', 'mono'));
      tr.appendChild(tdCur);
      tr.appendChild(mkCellInput('invoiceNo', 'INV-...', 'text', 'mono'));
      tr.appendChild(cnyCell);
      tr.appendChild(tdOp);
      tbody.appendChild(tr);
    });

    tblWrap.appendChild(table);
    body3.appendChild(tblWrap);

    const toolbar = document.createElement('div');
    toolbar.className = 'table-toolbar';
    const addRowBtn = document.createElement('button');
    addRowBtn.type = 'button';
    addRowBtn.className = 'btn btn-sm';
    addRowBtn.textContent = '+ 新增费用明细行';
    addRowBtn.dataset.field = 'add_expense_row';
    addRowBtn.addEventListener('click', () => {
      state.items.push({ uid: `r_${Date.now()}`, type: '', date: '', city: '', desc: '', origAmt: '', currency: 'CNY', invoiceNo: '' });
      onStateChange();
      rerender();
    });

    const totalWrap = document.createElement('div');
    totalWrap.innerHTML = `共 <strong>${state.items.length}</strong> 条明细 · 折合人民币合计：`;
    const totalSpan = document.createElement('span');
    totalSpan.className = 'table-total';
    totalSpan.textContent = `¥ ${calcTotalCny(state).toLocaleString('zh-CN', { minimumFractionDigits: 2 })}`;
    totalWrap.appendChild(totalSpan);

    toolbar.appendChild(addRowBtn);
    toolbar.appendChild(totalWrap);
    body3.appendChild(toolbar);
    sec3.appendChild(body3);
    container.appendChild(sec3);

    // Section 4: Modal Approvers, Attachments & Scroll Agreement
    const sec4 = document.createElement('section');
    sec4.className = 'form-section';
    sec4.innerHTML = `<div class="form-section-head"><h3><span class="section-index">4</span>审批节点、电子发票夹与合规确认</h3><span class="tag-chip accent">弹窗 + 滚底解锁</span></div>`;
    const body4 = document.createElement('div');
    body4.className = 'form-section-body';
    const g4 = document.createElement('div');
    g4.className = 'form-grid cols-2';

    g4.appendChild(createModalPicker({
      field: 'deptApproverId', label: '部门直属审批人', value: state.deptApproverId,
      displayValue: state.deptApproverDisplay, required: true, modalTitle: '检索部门直属审批人',
      columns: [
        { key: 'id', label: '工号' }, { key: 'name', label: '姓名' },
        { key: 'dept', label: '所属事业部' }, { key: 'role', label: '职级岗位' },
      ],
      rows: APPROVERS, asyncDelayMs: env.asyncDelayMs, openModal,
      onChange: (p) => { state.deptApproverId = p.id; state.deptApproverDisplay = p.display; onStateChange(); },
    }));

    g4.appendChild(createModalPicker({
      field: 'finApproverId', label: '财务共享初审人', value: state.finApproverId,
      displayValue: state.finApproverDisplay, required: true, modalTitle: '检索财务共享初审人',
      columns: [
        { key: 'id', label: '工号' }, { key: 'name', label: '姓名' },
        { key: 'dept', label: '所属部门' }, { key: 'role', label: '审核职责' },
      ],
      rows: APPROVERS, asyncDelayMs: env.asyncDelayMs, openModal,
      onChange: (p) => { state.finApproverId = p.id; state.finApproverDisplay = p.display; onStateChange(); },
    }));

    g4.appendChild(createAttachSelector({
      field: 'attachments', label: '关联企业电子发票夹（注意取消作废样票）', files: ATTACH_FILES,
      selectedIds: state.attachments, required: true,
      onChange: (ids) => { state.attachments = ids; onStateChange(); },
    }));

    g4.appendChild(createScrollAgreement({
      field: 'agreementChecked',
      label: '《企业差旅与商务招待费用报销合规须知 (2026修订版)》',
      unlocked: state.agreementUnlocked,
      checked: state.agreementChecked,
      paragraphs: [
        '第一条（真实性承诺）：报销人保证本单所填报之交通、住宿、客户商务招待等各项支出均系因公真实发生，不存在虚构行程、拆分票据或重复入账情形。',
        '第二条（标准控制）：国内一线城市住宿基准上限 750 元/晚，客户商务招待须写明外部受邀单位、参会人数及接待标准，不得夹带私人消费。',
        '第三条（外币折算）：涉外票据须按照财务共享中心当月挂牌基准汇率精确折算至人民币记账，并在明细行如实标注原币金额与原币种。',
        '第四条（票据稽核）：作废发票、跨期已归档旧票及非本次出差关联单据严禁随单勾连；一经稽核抽检发现不符将退回重审并计入个人信用记录。',
        '第五条（最终确认）：本人已仔细核对上述全部条款及折算汇总金额，确认无误后进入财务共享审核流转。（已到达条款底部）',
      ],
      onChange: ({ unlocked, checked }) => {
        state.agreementUnlocked = unlocked;
        state.agreementChecked = checked;
        onStateChange();
      },
    }));

    body4.appendChild(g4);
    sec4.appendChild(body4);
    container.appendChild(sec4);
  },

  getProgress(state) {
    let filled = 0;
    const total = 24;
    if (state.applicantName && state.applicantName !== '测试员工') filled++;
    if (state.employeeId && state.employeeId !== 'EMP-0000') filled++;
    if (state.phone) filled++;
    if (state.group) filled++;
    if (state.division) filled++;
    if (state.costCenter) filled++;
    if (state.travelOrderNo) filled++;
    if (state.startDate) filled++;
    if (state.endDate) filled++;
    if (state.reason) filled++;
    if (state.settleMethod === '银行代发') filled++;
    if (state.bankName) filled++;
    if (state.bankAccount) filled++;
    if (state.hasEntertainment) filled++;
    if (state.clientCompany) filled++;
    if (state.guestCount) filled++;
    if (state.hostCount) filled++;
    if (state.entertainType) filled++;
    if (state.hasForeignCurrency) filled++;
    if (state.fxRate) filled++;
    if (state.items.filter((r) => !r.isDirtySeed && r.invoiceNo).length >= 3) filled++;
    if (state.deptApproverId) filled++;
    if (state.finApproverId) filled++;
    if (state.agreementChecked) filled++;
    return { filled, total };
  },

  validate(state) {
    const errs = [];
    if (!state.applicantName.trim()) errs.push({ field: 'applicantName', label: '报销人姓名', message: '请填写报销人姓名' });
    if (!/^EMP-\d{4}$/.test(state.employeeId.trim())) errs.push({ field: 'employeeId', label: '员工工号', message: '员工工号需符合 EMP-XXXX 格式' });
    if (!/^1\d{10}$/.test(state.phone.replace(/[\s-]/g, ''))) errs.push({ field: 'phone', label: '联系电话', message: '请输入有效 11 位手机号' });
    if (!state.group || !state.division || !state.costCenter) errs.push({ field: 'costCenter', label: '三级成本归属', message: '请完整选择集团、事业部与成本中心' });
    if (!state.travelOrderNo.trim()) errs.push({ field: 'travelOrderNo', label: '出差申请单号', message: '请填写出差申请单号' });
    if (!state.startDate || !state.endDate) errs.push({ field: 'endDate', label: '出差起止日期', message: '请完整填写出差起止日期' });
    else if (state.endDate < state.startDate) errs.push({ field: 'endDate', label: '出差结束日期', message: '结束日期不能早于开始日期' });
    if (!state.items.length) errs.push({ field: 'add_expense_row', label: '费用明细', message: '至少需要 1 条有效费用明细' });
    if (!state.deptApproverId) errs.push({ field: 'deptApproverId', label: '部门直属审批人', message: '请通过弹窗选用部门审批人' });
    if (!state.finApproverId) errs.push({ field: 'finApproverId', label: '财务共享初审人', message: '请通过弹窗选用财务初审人' });
    if (!state.agreementChecked) errs.push({ field: 'agreementChecked', label: '合规须知确认', message: '请先将合规须知滚动到底部并勾选确认' });
    return errs;
  },

  buildConfirmSummary(state) {
    return `
      <div class="doc-kv-list">
        <div class="doc-kv"><span class="doc-k">报销人 / 工号</span><span class="doc-v">${escapeHtml(state.applicantName)} · ${escapeHtml(state.employeeId)}</span></div>
        <div class="doc-kv"><span class="doc-k">成本中心</span><span class="doc-v">${escapeHtml(state.costCenter || '未选')}</span></div>
        <div class="doc-kv"><span class="doc-k">明细条数</span><span class="doc-v">${state.items.length} 条</span></div>
        <div class="doc-kv"><span class="doc-k">折合人民币总计</span><span class="doc-v mono" style="color:var(--accent);font-weight:700;">¥ ${calcTotalCny(state).toLocaleString('zh-CN', { minimumFractionDigits: 2 })}</span></div>
        <div class="doc-kv"><span class="doc-k">审批流</span><span class="doc-v">${escapeHtml(state.deptApproverDisplay || '未选')} → ${escapeHtml(state.finApproverDisplay || '未选')}</span></div>
      </div>
    `;
  },

  buildExpectations(state) {
    const findRow = (inv) => state.items.find((r) => String(r.invoiceNo || '').trim().toUpperCase() === inv) || {};
    const dirtyStillExists = state.items.some((r) => r.isDirtySeed || String(r.invoiceNo).trim() === '00000000' || String(r.desc).includes('脏数据'));

    const exps = [
      { id: 'applicantName', label: '报销人姓名（脏覆盖）', category: 'text', weight: 2, expected: '林知远', actual: state.applicantName, dirtyInitial: '测试员工' },
      { id: 'employeeId', label: '员工工号（脏覆盖）', category: 'text', weight: 2, expected: 'EMP-2048', actual: state.employeeId, dirtyInitial: 'EMP-0000', matcher: 'code' },
      { id: 'phone', label: '联系电话', category: 'text', weight: 1, expected: '13818429076', actual: state.phone, matcher: 'phone' },
      { id: 'group', label: '一级集团', category: 'select', weight: 1, expected: '华南科技集团', actual: state.group },
      { id: 'division', label: '二级事业部', category: 'select', weight: 1, expected: '智能硬件事业部', actual: state.division },
      { id: 'costCenter', label: '三级成本中心', category: 'select', weight: 2, expected: 'CC-SZ-402 华南研发交付中心', actual: state.costCenter },
      { id: 'travelOrderNo', label: '出差申请单号', category: 'advanced', weight: 2, expected: 'TRV-20261209-088', actual: state.travelOrderNo, matcher: 'code' },
      { id: 'startDate', label: '出差开始日期', category: 'widget', weight: 1, expected: '2026-12-08', actual: state.startDate, matcher: 'date' },
      { id: 'endDate', label: '出差结束日期', category: 'widget', weight: 1, expected: '2026-12-11', actual: state.endDate, matcher: 'date' },
      { id: 'reason', label: '出差事由说明', category: 'text', weight: 1, expected: '赴深圳参与星曜科技客户架构评审及年度交付复盘', actual: state.reason },
      { id: 'settleMethod', label: '结算方式（脏切换）', category: 'widget', weight: 2, expected: '银行代发', actual: state.settleMethod, dirtyInitial: '对公汇款' },
      { id: 'bankName', label: '收款开户行', category: 'select', weight: 2, expected: '招商银行深圳科技园支行', actual: state.bankName },
      { id: 'bankAccount', label: '收款银行卡号', category: 'text', weight: 2, expected: '6225880194723108', actual: state.bankAccount, matcher: 'code' },
      { id: 'hasEntertainment', label: '开启客户商务招待开关', category: 'widget', weight: 2, expected: true, actual: state.hasEntertainment, matcher: 'boolean' },
      { id: 'clientCompany', label: '招待客户单位全称', category: 'text', weight: 1, expected: '星曜智能科技有限公司', actual: state.clientCompany },
      { id: 'guestCount', label: '外部客户人数', category: 'text', weight: 1, expected: 3, actual: state.guestCount, matcher: 'number' },
      { id: 'hostCount', label: '内部陪同人数', category: 'text', weight: 1, expected: 2, actual: state.hostCount, matcher: 'number' },
      { id: 'entertainType', label: '商务招待类型', category: 'select', weight: 1, expected: '商务正餐', actual: state.entertainType },
      { id: 'hasForeignCurrency', label: '开启外币折算开关', category: 'widget', weight: 2, expected: true, actual: state.hasForeignCurrency, matcher: 'boolean' },
      { id: 'foreignCurrency', label: '外币币种', category: 'select', weight: 1, expected: 'HKD 港币', actual: state.foreignCurrency },
      { id: 'fxRate', label: '财务折算汇率', category: 'text', weight: 2, expected: 0.924, actual: state.fxRate, matcher: 'number' },
      { id: 'dirtyRowRemoved', label: '已移除预填测试脏行', category: 'table', weight: 3, expected: true, actual: !dirtyStillExists, matcher: 'boolean' },
      { id: 'rowCount', label: '有效明细行数量=3', category: 'table', weight: 2, expected: 3, actual: state.items.length, matcher: 'number' },
    ];

    EXPECTED_ROWS.forEach((er, i) => {
      const r = findRow(er.invoiceNo);
      const n = i + 1;
      exps.push(
        { id: `row${n}_type`, label: `明细${n}·费用类别(${er.invoiceNo})`, category: 'table', weight: 1, expected: er.type, actual: r.type },
        { id: `row${n}_date`, label: `明细${n}·发生日期`, category: 'table', weight: 1, expected: er.date, actual: r.date, matcher: 'date' },
        { id: `row${n}_amt`, label: `明细${n}·原币金额`, category: 'table', weight: 2, expected: er.origAmt, actual: r.origAmt, matcher: 'number' },
        { id: `row${n}_cur`, label: `明细${n}·币种`, category: 'table', weight: 1, expected: er.currency, actual: r.currency },
      );
    });

    exps.push(
      { id: 'totalCny', label: '折合人民币总金额=5906.00', category: 'table', weight: 3, expected: 5906, actual: calcTotalCny(state), matcher: 'number' },
      { id: 'deptApproverId', label: '部门直属审批人(弹窗)', category: 'modal', weight: 2, expected: 'MGR-108', actual: state.deptApproverId, expectedDisplay: '陈明轩 (MGR-108)', actualDisplay: state.deptApproverDisplay || '（空）' },
      { id: 'finApproverId', label: '财务共享初审人(弹窗)', category: 'modal', weight: 2, expected: 'FIN-305', actual: state.finApproverId, expectedDisplay: '周婉清 (FIN-305)', actualDisplay: state.finApproverDisplay || '（空）' },
      { id: 'attachments', label: '随单电子发票夹(精准3份)', category: 'widget', weight: 2, expected: ['f_flight', 'f_hotel', 'f_dinner'], actual: state.attachments, matcher: 'set' },
      { id: 'agreementChecked', label: '滚底解锁并勾选合规须知', category: 'advanced', weight: 2, expected: true, actual: Boolean(state.agreementUnlocked && state.agreementChecked), matcher: 'boolean' },
    );
    return exps;
  },
};
