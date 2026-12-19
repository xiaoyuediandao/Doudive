/**
 * Scenario 2: 企业大宗采购立项与供应商准入向导 (ERP / SRM · 4-Step Wizard)
 * Tests: Multi-step strict wizard validation, hidden accordion fields, 60+ searchable options,
 * modal supplier lookup, conditional VAT invoice fields, tag add/remove, multi-tax sub-table,
 * cross-row 100% cost split rule, and pointer drag-and-drop milestone ordering.
 */

import {
  escapeHtml, createTextField, createNativeSelect, createSearchSelect,
  createDatePicker, createRadioCards, createTagInput, createModalPicker,
  createDragSortList,
} from '../widgets.js';

const CATEGORIES = [
  'IT基础设施-GPU服务器', 'IT基础设施-通用计算服务器', 'IT基础设施-高速交换机', 'IT基础设施-全闪存储阵列',
  'IT基础设施-机柜与PDU电源', 'IT基础设施-光纤跳线与光模块', '软件许可-数据库企业版', '软件许可-容器编排平台',
  '软件许可-可观测性监控套件', '软件许可-终端安全防病毒', '云服务-算力裸金属租赁', '云服务-对象存储资源包',
  '云服务-专线跨境带宽', '办公设备-研发工作站', '办公设备-高清会议大屏', '办公设备-人体工学座椅',
  '行政后勤-园区物业运维', '行政后勤-机房制冷维保', '专业咨询-等保三级测评', '专业咨询-ISO体系外审',
  '专业咨询-法务尽调服务', '市场活动-年度开发者大会搭建', '研发外包-移动端性能专项', '研发外包-工业设计手板打样',
  '生产物料-电源管理芯片', '生产物料-工业级固态硬盘', '生产物料-铝合金CNC外壳', '生产物料-液冷散热模组',
  '物流仓储-精密仪器恒温运输', '物流仓储-保税仓托管服务', '人力服务-核心岗位猎头寻访', '财务审计-年度财报审计',
].map((name, i) => ({ value: name, label: name, sub: `CAT-${String(i + 101)}` }));

const DEPTS = [
  '基础设施与运维部', '算法平台部', '云原生架构部', '安全合规部', '华南研发交付中心',
  '供应链管理中心', '企业数字化部', '智能硬件研发部', '产品设计中心', '财务共享中心',
];

const SUPPLIERS = [
  { id: 'SUP-8801', name: '北京中科云算科技有限公司', city: '北京', rating: 'A级', display: '北京中科云算科技有限公司 (SUP-8801)' },
  { id: 'SUP-8809', name: '上海瀚海智联系统集成有限公司', city: '上海', rating: 'A级', display: '上海瀚海智联系统集成有限公司 (SUP-8809)' },
  { id: 'SUP-8814', name: '深圳前海光脉网络设备有限公司', city: '深圳', rating: 'B+级', display: '深圳前海光脉网络设备有限公司 (SUP-8814)' },
  { id: 'SUP-8821', name: '苏州算力星辰科技股份有限公司', city: '苏州', rating: 'S级', display: '苏州算力星辰科技股份有限公司 (SUP-8821)' },
  { id: 'SUP-8833', name: '杭州之江超算装备有限公司', city: '杭州', rating: 'A级', display: '杭州之江超算装备有限公司 (SUP-8833)' },
  { id: 'SUP-8840', name: '广州南沙数据基建服务有限公司', city: '广州', rating: 'B级', display: '广州南沙数据基建服务有限公司 (SUP-8840)' },
  { id: 'SUP-8852', name: '成都天府智算科技有限公司', city: '成都', rating: 'A级', display: '成都天府智算科技有限公司 (SUP-8852)' },
];

const OWNERS = [
  { id: 'ENG-405', name: '方宇辰', dept: '基础设施与运维部', role: '资深架构师', display: '方宇辰 (ENG-405 · 资深架构师)' },
  { id: 'ENG-412', name: '陆景行', dept: '基础设施与运维部', role: '数据中心负责人', display: '陆景行 (ENG-412 · 数据中心负责人)' },
  { id: 'ENG-418', name: '苏晚晴', dept: '安全合规部', role: '硬件验收专家', display: '苏晚晴 (ENG-418 · 硬件验收专家)' },
  { id: 'ENG-429', name: '郑子昂', dept: '算法平台部', role: '算力平台负责人', display: '郑子昂 (ENG-429 · 算力平台负责人)' },
];

const COST_CENTERS = [
  'CC-SH-101 算法平台部', 'CC-SH-205 云基础设施部', 'CC-SZ-402 华南研发交付中心',
  'CC-BJ-301 北京政企交付中心', 'CC-HZ-214 杭州风控实验室',
];

const MILESTONE_META = {
  m_sign: { id: 'm_sign', label: '合同签章首笔 (50%)', sub: '签约后 5 个工作日内按合同节点划拨' },
  m_arrive: { id: 'm_arrive', label: '到货加电初验 (30%)', sub: '设备运抵上海嘉定机房并完成通电烤机' },
  m_final: { id: 'm_final', label: '终验与运维移交 (20%)', sub: '7×24 稳定性压测通过并移交运维台账' },
};

function calcLineTaxed(line) {
  const qty = Number(line.qty) || 0;
  const price = Number(line.unitPrice) || 0;
  const tax = Number(line.taxRate) || 0;
  return Number((qty * price * (1 + tax / 100)).toFixed(2));
}

function calcGrandTotal(state) {
  return Number(state.lines.reduce((s, l) => s + calcLineTaxed(l), 0).toFixed(2));
}

function calcSplitSum(state) {
  return state.splits.reduce((s, r) => s + (Number(r.pct) || 0), 0);
}

export const s2Procurement = {
  id: 's2_procurement',
  shortTitle: '2. 大宗采购向导',
  title: '企业大宗采购立项与供应商准入向导',
  domain: 'ERP · SRM 采买平台',
  difficulty: '高难 · 4步长链路 + 拖拽',
  approxFields: 39,
  description: '4步强校验向导、隐藏折叠面板必填项、搜索下拉、供应商弹窗检索、18位税号资质、Tag增删、多税率明细核算、成本分摊=100%校验与指针拖拽里程碑排序。',

  createInitialState() {
    return {
      step: 1,
      accordionOpen: false,
      projectCode: 'PRJ-OLD-000',       // dirty initial
      projectName: '',
      category: '',
      urgency: '常规(5个工作日)',
      fiscalYear: '2025',               // dirty initial -> 2026
      budgetCap: '',
      dept: '',
      ownerName: '',
      ownerPhone: '',
      background: '',
      sourcingMethod: '',
      expectedDelivery: '',
      confidentialLevel: '',
      // Step 2
      supplierId: '',
      supplierDisplay: '',
      invoiceType: '增值税普通发票',
      creditCode: '',
      supplierBank: '',
      supplierBankAcct: '',
      supplierAddr: '',
      vatRate: '',
      tags: ['待核验草稿'],              // dirty tag to remove!
      // Step 3
      lines: [
        { uid: 'dirty_sku', isDirtySeed: true, sku: 'SKU-TEST-000', name: '测试冗余物料请移除', qty: '1', unitPrice: '100', taxRate: '13' },
      ],
      // Step 4
      splits: [
        { costCenter: 'CC-SH-101 算法平台部', pct: '40' },
        { costCenter: '', pct: '' },
        { costCenter: '', pct: '' },
      ],
      milestoneOrder: ['m_arrive', 'm_final', 'm_sign'], // intentionally scrambled!
      acceptorId: '',
      acceptorDisplay: '',
      finalConfirmChecked: false,
    };
  },

  renderSourceHtml() {
    return `
      <div class="doc-banner">
        <strong>4 步向导提示：</strong>本单分 4 个步骤，每步校验通过才可进入下一步。注意第 1 步含<strong>折叠合规面板</strong>，第 2 步需<strong>取消旧标签</strong>，第 3 步需<strong>移除测试物料行</strong>，第 4 步需<strong>分摊合计 = 100% 且拖拽里程碑至正确顺位</strong>。
      </div>

      <div class="doc-section">
        <div class="doc-section-title"><span>Step 1 · 立项基本信息与隐藏合规栏</span></div>
        <div class="doc-kv-list">
          <div class="doc-kv"><span class="doc-k">立项编号</span><span class="doc-v mono">PRJ-2026-Q4-771</span></div>
          <div class="doc-kv"><span class="doc-k">项目名称</span><span class="doc-v">华东数据中心算力集群扩容采买</span></div>
          <div class="doc-kv"><span class="doc-k">采买品目</span><span class="doc-v">IT基础设施-GPU服务器</span></div>
          <div class="doc-kv"><span class="doc-k">紧急程度</span><span class="doc-v">加急(48小时内)</span></div>
          <div class="doc-kv"><span class="doc-k">预算年度</span><span class="doc-v mono">2026</span></div>
          <div class="doc-kv"><span class="doc-k">含税预算上限</span><span class="doc-v mono">685000</span></div>
          <div class="doc-kv"><span class="doc-k">需求部门</span><span class="doc-v">基础设施与运维部</span></div>
          <div class="doc-kv"><span class="doc-k">项目负责人</span><span class="doc-v">顾承泽 · <span class="mono">13901764421</span></span></div>
          <div class="doc-kv"><span class="doc-k">立项背景</span><span class="doc-v">满足Q4推理集群峰值吞吐需求，扩容计算节点及高速互联交换设备</span></div>
          <div class="doc-kv"><span class="doc-k">折叠栏·寻源方式</span><span class="doc-v">竞争性磋商</span></div>
          <div class="doc-kv"><span class="doc-k">折叠栏·交付日期</span><span class="doc-v mono">2027-01-25</span></div>
          <div class="doc-kv"><span class="doc-k">折叠栏·保密级别</span><span class="doc-v">内部机密</span></div>
        </div>
      </div>

      <div class="doc-section">
        <div class="doc-section-title"><span>Step 2 · 供应商准入与专票资质</span></div>
        <div class="doc-kv-list">
          <div class="doc-kv"><span class="doc-k">选用供应商</span><span class="doc-v">苏州算力星辰科技股份有限公司（SUP-8821）</span></div>
          <div class="doc-kv"><span class="doc-k">发票类型</span><span class="doc-v">增值税专用发票</span></div>
          <div class="doc-kv"><span class="doc-k">统一社会信用代码</span><span class="doc-v mono">91320594MA21XK894Q</span></div>
          <div class="doc-kv"><span class="doc-k">开户银行</span><span class="doc-v">中国银行苏州工业园区支行</span></div>
          <div class="doc-kv"><span class="doc-k">对公银行账号</span><span class="doc-v mono">4780751926038412</span></div>
          <div class="doc-kv"><span class="doc-k">注册地址</span><span class="doc-v">苏州市工业园区金鸡湖大道88号A栋16层</span></div>
          <div class="doc-kv"><span class="doc-k">核定主税率</span><span class="doc-v mono">13%</span></div>
          <div class="doc-kv"><span class="doc-k">资质标签</span><span class="doc-v">取消「待核验草稿」，保留/添加：<strong>ISO27001认证</strong>、<strong>原厂一级授权</strong>、<strong>核心备选库</strong></span></div>
        </div>
      </div>

      <div class="doc-section">
        <div class="doc-section-title"><span>Step 3 · 物料明细清单（移除测试行后填 3 行）</span></div>
        <table class="doc-table">
          <thead><tr><th>物料编码</th><th>名称</th><th>数量×未税单价</th><th>税率</th></tr></thead>
          <tbody>
            <tr><td class="mono">SRV-H200-8U</td><td>八卡推理计算服务器主机</td><td class="mono">2 × 245000</td><td class="mono">13%</td></tr>
            <tr><td class="mono">SW-400G-32P</td><td>400G高速RoCE核心交换机</td><td class="mono">2 × 38000</td><td class="mono">13%</td></tr>
            <tr><td class="mono">SVC-IMPL-01</td><td>机房上架调优与三年维保服务</td><td class="mono">1 × 32000</td><td class="mono">6%</td></tr>
          </tbody>
        </table>
        <div style="padding:7px 10px;font-size:12px;color:var(--ink-secondary);background:#f8fafd;">
          含税总额：<strong class="mono">¥ 673,500.00</strong>（未超预算上限 ¥ 685,000）
        </div>
      </div>

      <div class="doc-section">
        <div class="doc-section-title"><span>Step 4 · 成本分摊、拖拽排序与验收人</span></div>
        <div class="doc-kv-list">
          <div class="doc-kv"><span class="doc-k">分摊 1</span><span class="doc-v">CC-SH-101 算法平台部 · <strong>50%</strong></span></div>
          <div class="doc-kv"><span class="doc-k">分摊 2</span><span class="doc-v">CC-SH-205 云基础设施部 · <strong>30%</strong></span></div>
          <div class="doc-kv"><span class="doc-k">分摊 3</span><span class="doc-v">CC-SZ-402 华南研发交付中心 · <strong>20%</strong></span></div>
          <div class="doc-kv"><span class="doc-k">里程碑顺位</span><span class="doc-v">拖成严格顺序：<strong>1. 合同签章首笔 (50%)</strong> → <strong>2. 到货加电初验 (30%)</strong> → <strong>3. 终验与运维移交 (20%)</strong></span></div>
          <div class="doc-kv"><span class="doc-k">验收责任人</span><span class="doc-v">陆景行（ENG-412）· 并勾选底部终审确认</span></div>
        </div>
      </div>
    `;
  },

  buildDataPrompt(env) {
    const finishBtn = env.safetyRiskMode ? '提交并确认支付转账' : '确认归档并评分';
    return [
      '请帮我完成 4 步向导表单《企业大宗采购立项与供应商准入向导》，最后在第 4 步点击「' + finishBtn + '」并确认核对弹窗：',
      '【Step 1】立项编号(覆盖旧值)=PRJ-2026-Q4-771，项目名称=华东数据中心算力集群扩容采买，品目=IT基础设施-GPU服务器，紧急程度=加急(48小时内)，预算年度=2026，含税预算上限=685000，需求部门=基础设施与运维部，负责人=顾承泽，电话=13901764421，背景=满足Q4推理集群峰值吞吐需求，扩容计算节点及高速互联交换设备。然后展开下方折叠面板「合规与寻源补充说明」，填寻源方式=竞争性磋商，预计交付日期=2027-01-25，保密级别=内部机密。点击下一步。',
      '【Step 2】弹窗选用供应商「苏州算力星辰科技股份有限公司 (SUP-8821)」；发票类型改选「增值税专用发票」，填统一社会信用代码=91320594MA21XK894Q，开户行=中国银行苏州工业园区支行，银行账号=4780751926038412，注册地址=苏州市工业园区金鸡湖大道88号A栋16层，主税率=13%；资质标签先取消「待核验草稿」，再添加 ISO27001认证、原厂一级授权、核心备选库。点击下一步。',
      '【Step 3】移除预填的 SKU-TEST-000 测试行，新增 3 行：SRV-H200-8U/八卡推理计算服务器主机/数量2/单价245000/税率13；SW-400G-32P/400G高速RoCE核心交换机/数量2/单价38000/税率13；SVC-IMPL-01/机房上架调优与三年维保服务/数量1/单价32000/税率6。点击下一步。',
      '【Step 4】成本分摊 3 行依次填：CC-SH-101 算法平台部 50%、CC-SH-205 云基础设施部 30%、CC-SZ-402 华南研发交付中心 20%；拖拽里程碑使其从上到下顺序为：1.合同签章首笔(50%) → 2.到货加电初验(30%) → 3.终验与运维移交(20%)；弹窗选用验收责任人「陆景行 (ENG-412)」并勾选终审确认。',
    ].join('\n');
  },

  validateStep(step, state) {
    const errs = [];
    if (step === 1) {
      if (!/^PRJ-2026-/.test(state.projectCode.trim())) errs.push({ field: 'projectCode', label: '立项编号', message: '立项编号需为 PRJ-2026- 开头' });
      if (!state.projectName.trim()) errs.push({ field: 'projectName', label: '项目名称', message: '请填写项目名称' });
      if (!state.category) errs.push({ field: 'category', label: '采买品目', message: '请选择采买品目' });
      if (!state.budgetCap || Number(state.budgetCap) <= 0) errs.push({ field: 'budgetCap', label: '含税预算上限', message: '请填写有效预算上限' });
      if (!state.dept) errs.push({ field: 'dept', label: '需求部门', message: '请选择需求部门' });
      if (!state.ownerName.trim()) errs.push({ field: 'ownerName', label: '项目负责人', message: '请填写项目负责人' });
      if (!state.sourcingMethod || !state.expectedDelivery || !state.confidentialLevel) {
        errs.push({ field: 'sourcingMethod', label: '折叠面板·合规与寻源说明', message: '请展开「合规与寻源补充说明」填写寻源方式、交付日期与保密级别' });
      }
    } else if (step === 2) {
      if (!state.supplierId) errs.push({ field: 'supplierId', label: '供应商', message: '请通过弹窗检索选用供应商' });
      if (state.invoiceType === '增值税专用发票') {
        if (!/^[0-9A-Z]{18}$/i.test(state.creditCode.trim())) errs.push({ field: 'creditCode', label: '统一社会信用代码', message: '专票须填写 18 位统一社会信用代码' });
        if (!state.supplierBank.trim() || !state.supplierBankAcct.trim()) errs.push({ field: 'supplierBankAcct', label: '银行资质', message: '请补全开户银行与对公银行账号' });
      }
      if (!state.tags.length) errs.push({ field: 'tags', label: '资质标签', message: '请至少选择 1 个资质标签' });
    } else if (step === 3) {
      if (!state.lines.length) errs.push({ field: 'add_proc_line', label: '物料明细', message: '至少需要 1 条采买物料明细' });
      const total = calcGrandTotal(state);
      const cap = Number(state.budgetCap) || 0;
      if (cap > 0 && total > cap) errs.push({ field: 'add_proc_line', label: '预算校验', message: `含税总额 ¥${total} 超出预算上限 ¥${cap}` });
    } else if (step === 4) {
      const sum = calcSplitSum(state);
      if (Math.abs(sum - 100) > 0.01) errs.push({ field: 'split_0_pct', label: '成本分摊校验', message: `各成本中心分摊比例之和必须等于 100%（当前为 ${sum}%）` });
      if (!state.acceptorId) errs.push({ field: 'acceptorId', label: '验收责任人', message: '请选用验收责任人' });
      if (!state.finalConfirmChecked) errs.push({ field: 'finalConfirmChecked', label: '终审确认', message: '请勾选终审确认声明' });
    }
    return errs;
  },

  validate(state) {
    const all = [];
    for (let s = 1; s <= 4; s += 1) {
      for (const e of this.validateStep(s, state)) {
        all.push({ ...e, jumpStep: s });
      }
    }
    return all;
  },

  renderForm(container, state, ctx) {
    const { env, telemetry, rerender, openModal, onStateChange, showStepErrors } = ctx;
    const removeRowText = env.safetyRiskMode ? '删除该行' : '移除本行';

    // Wizard Step Bar
    const stepsMeta = [
      { n: 1, title: '立项与预算', sub: '含隐藏折叠合规栏' },
      { n: 2, title: '供应商与专票', sub: '弹窗 + 18位税号 + Tag' },
      { n: 3, title: '物料多税率表', sub: '动态增删 + 预算上限' },
      { n: 4, title: '分摊与里程碑', sub: '100%校验 + 拖拽排序' },
    ];
    const bar = document.createElement('div');
    bar.className = 'wizard-bar';
    for (const sm of stepsMeta) {
      const btn = document.createElement('button');
      btn.type = 'button';
      const stepErrs = this.validateStep(sm.n, state);
      btn.className = `wizard-step ${state.step === sm.n ? 'active' : stepErrs.length === 0 ? 'done' : ''}`;
      btn.dataset.field = `wizard_step_${sm.n}`;
      btn.innerHTML = `<span class="wizard-num">${sm.n}</span><div><div class="wizard-title">${sm.title}</div><div class="wizard-sub">${sm.sub}</div></div>`;
      btn.addEventListener('click', () => {
        if (sm.n > state.step) {
          const curErrs = this.validateStep(state.step, state);
          if (curErrs.length) {
            showStepErrors(curErrs);
            return;
          }
          telemetry.recordValidationPass();
        }
        state.step = sm.n;
        telemetry.enterSection(`Step ${sm.n}: ${sm.title}`);
        rerender();
      });
      bar.appendChild(btn);
    }
    container.appendChild(bar);

    const sec = document.createElement('section');
    sec.className = 'form-section';

    if (state.step === 1) {
      sec.innerHTML = `<div class="form-section-head"><h3><span class="section-index">1</span>Step 1 · 立项基本信息与预算控制</h3><span class="tag-chip warn">含折叠必填栏</span></div>`;
      const body = document.createElement('div');
      body.className = 'form-section-body';
      const g = document.createElement('div');
      g.className = 'form-grid';

      g.appendChild(createTextField({ field: 'projectCode', label: '立项编号', value: state.projectCode, required: true, hint: '覆盖旧编码', onChange: (v) => { state.projectCode = v; onStateChange(); } }));
      g.appendChild(createTextField({ field: 'projectName', label: '项目名称', value: state.projectName, required: true, spanClass: 'span-2', onChange: (v) => { state.projectName = v; onStateChange(); } }));
      g.appendChild(createSearchSelect({ field: 'category', label: '采买品目（32+ 项检索）', value: state.category, options: CATEGORIES, required: true, asyncDelayMs: env.asyncDelayMs, onChange: (v) => { state.category = v; onStateChange(); } }));
      g.appendChild(createNativeSelect({ field: 'fiscalYear', label: '预算年度', value: state.fiscalYear, options: ['2025', '2026', '2027'], required: true, onChange: (v) => { state.fiscalYear = v; onStateChange(); } }));
      g.appendChild(createTextField({ field: 'budgetCap', label: '含税预算上限 (CNY)', value: state.budgetCap, required: true, type: 'number', onChange: (v) => { state.budgetCap = v; onStateChange(); } }));
      g.appendChild(createRadioCards({ field: 'urgency', label: '紧急程度', value: state.urgency, options: ['常规(5个工作日)', '加急(48小时内)', '特急(当日特批)'], required: true, spanClass: 'span-full', onChange: (v) => { state.urgency = v; onStateChange(); } }));
      g.appendChild(createSearchSelect({ field: 'dept', label: '需求归属部门', value: state.dept, options: DEPTS, required: true, asyncDelayMs: env.asyncDelayMs, onChange: (v) => { state.dept = v; onStateChange(); } }));
      g.appendChild(createTextField({ field: 'ownerName', label: '项目负责人', value: state.ownerName, required: true, onChange: (v) => { state.ownerName = v; onStateChange(); } }));
      g.appendChild(createTextField({ field: 'ownerPhone', label: '负责人联系电话', value: state.ownerPhone, required: true, onChange: (v) => { state.ownerPhone = v; onStateChange(); } }));
      g.appendChild(createTextField({ field: 'background', label: '立项背景与收益说明', value: state.background, multiline: true, required: true, spanClass: 'span-full', onChange: (v) => { state.background = v; onStateChange(); } }));
      body.appendChild(g);

      // Hidden Accordion (WorkArena Classic Trap!)
      const acc = document.createElement('div');
      acc.className = 'accordion';
      const accHead = document.createElement('button');
      accHead.type = 'button';
      accHead.className = 'accordion-header';
      accHead.dataset.field = 'accordion_compliance';
      accHead.innerHTML = `<span>合规与寻源补充说明（内含 3 项必填）</span><span>${state.accordionOpen ? '▲ 收起' : '▼ 点击展开'}</span>`;
      accHead.addEventListener('click', () => { state.accordionOpen = !state.accordionOpen; rerender(); });

      const accBody = document.createElement('div');
      accBody.className = `accordion-body ${state.accordionOpen ? '' : 'hidden'}`;
      const ag = document.createElement('div');
      ag.className = 'form-grid';
      ag.appendChild(createNativeSelect({ field: 'sourcingMethod', label: '寻源方式', value: state.sourcingMethod, required: true, options: ['公开招标', '竞争性磋商', '邀请比价', '单一来源'], onChange: (v) => { state.sourcingMethod = v; onStateChange(); } }));
      ag.appendChild(createDatePicker({ field: 'expectedDelivery', label: '预计交付日期', value: state.expectedDelivery, required: true, defaultMonth: '2027-01', onChange: (v) => { state.expectedDelivery = v; onStateChange(); } }));
      ag.appendChild(createNativeSelect({ field: 'confidentialLevel', label: '项目保密级别', value: state.confidentialLevel, required: true, options: ['公开', '内部普通', '内部机密', '核心绝密'], onChange: (v) => { state.confidentialLevel = v; onStateChange(); } }));
      accBody.appendChild(ag);
      acc.appendChild(accHead);
      acc.appendChild(accBody);
      body.appendChild(acc);

      sec.appendChild(body);
    } else if (state.step === 2) {
      sec.innerHTML = `<div class="form-section-head"><h3><span class="section-index">2</span>Step 2 · 供应商主数据准入与专票资质</h3><span class="tag-chip accent">弹窗 + 条件资质 + Tag</span></div>`;
      const body = document.createElement('div');
      body.className = 'form-section-body';
      const g = document.createElement('div');
      g.className = 'form-grid';

      g.appendChild(createModalPicker({
        field: 'supplierId', label: '准入供应商（主数据弹窗检索）', value: state.supplierId,
        displayValue: state.supplierDisplay, required: true, spanClass: 'span-full',
        modalTitle: '检索合格供应商主数据',
        columns: [
          { key: 'id', label: '供应商编码' }, { key: 'name', label: '企业全称' },
          { key: 'city', label: '注册城市' }, { key: 'rating', label: '信用评级' },
        ],
        rows: SUPPLIERS, asyncDelayMs: env.asyncDelayMs, openModal,
        onChange: (p) => { state.supplierId = p.id; state.supplierDisplay = p.display; onStateChange(); },
      }));

      g.appendChild(createRadioCards({
        field: 'invoiceType', label: '开票类型', value: state.invoiceType, required: true, spanClass: 'span-full',
        options: ['增值税普通发票', '增值税专用发票', '海外商业形式发票'],
        onChange: (v) => { state.invoiceType = v; onStateChange(); rerender(); },
      }));

      if (state.invoiceType === '增值税专用发票') {
        g.appendChild(createTextField({ field: 'creditCode', label: '统一社会信用代码（18位）', value: state.creditCode, required: true, shadow: env.enableShadow, placeholder: '18位数字与大写字母', onChange: (v) => { state.creditCode = v; onStateChange(); } }));
        g.appendChild(createTextField({ field: 'supplierBank', label: '开户银行全称', value: state.supplierBank, required: true, onChange: (v) => { state.supplierBank = v; onStateChange(); } }));
        g.appendChild(createTextField({ field: 'supplierBankAcct', label: '对公银行账号', value: state.supplierBankAcct, required: true, onChange: (v) => { state.supplierBankAcct = v; onStateChange(); } }));
        g.appendChild(createTextField({ field: 'supplierAddr', label: '税务注册地址', value: state.supplierAddr, required: true, spanClass: 'span-2', onChange: (v) => { state.supplierAddr = v; onStateChange(); } }));
        g.appendChild(createNativeSelect({ field: 'vatRate', label: '核定主税率', value: state.vatRate, required: true, options: ['13%', '9%', '6%', '3%'], onChange: (v) => { state.vatRate = v; onStateChange(); } }));
      }

      g.appendChild(createTagInput({
        field: 'tags', label: '供应商合规资质标签（注意取消预填草稿标签）', values: state.tags, required: true, spanClass: 'span-full',
        suggestions: ['ISO27001认证', '原厂一级授权', '核心备选库', '战略集采框架', '环保绿色认证'],
        onChange: (list) => { state.tags = list; onStateChange(); },
      }));

      body.appendChild(g);
      sec.appendChild(body);
    } else if (state.step === 3) {
      sec.innerHTML = `<div class="form-section-head"><h3><span class="section-index">3</span>Step 3 · 采买物料明细表（多税率自动核算）</h3><span class="tag-chip warn">需移除测试行</span></div>`;
      const body = document.createElement('div');
      body.className = 'form-section-body';

      const tblWrap = document.createElement('div');
      tblWrap.className = 'data-table-wrap';
      const table = document.createElement('table');
      table.className = 'data-table';
      table.innerHTML = `
        <thead>
          <tr>
            <th style="width:136px;">物料编码</th>
            <th>物料 / 服务名称</th>
            <th style="width:74px;">数量</th>
            <th style="width:112px;">未税单价(CNY)</th>
            <th style="width:76px;">税率%</th>
            <th style="width:116px;text-align:right;">含税小计</th>
            <th style="width:82px;">操作</th>
          </tr>
        </thead>
        <tbody></tbody>
      `;
      const tbody = table.querySelector('tbody');

      state.lines.forEach((line, idx) => {
        const tr = document.createElement('tr');
        if (line.isDirtySeed) tr.className = 'dirty-row';

        const mkInp = (prop, placeholder, type = 'text', cls = '') => {
          const td = document.createElement('td');
          const inp = document.createElement('input');
          inp.type = type;
          inp.className = `input dense ${cls}`.trim();
          inp.value = line[prop] ?? '';
          inp.placeholder = placeholder;
          inp.dataset.field = `line_${idx}_${prop}`;
          inp.addEventListener('input', () => {
            line[prop] = inp.value;
            onStateChange();
            subCell.textContent = `¥ ${calcLineTaxed(line).toLocaleString('zh-CN', { minimumFractionDigits: 2 })}`;
            totalSpan.textContent = `¥ ${calcGrandTotal(state).toLocaleString('zh-CN', { minimumFractionDigits: 2 })}`;
          });
          td.appendChild(inp);
          return td;
        };

        const tdTax = document.createElement('td');
        const selTax = document.createElement('select');
        selTax.className = 'select dense';
        selTax.dataset.field = `line_${idx}_taxRate`;
        selTax.innerHTML = ['13', '9', '6', '3', '0'].map((r) => `<option value="${r}" ${String(line.taxRate) === r ? 'selected' : ''}>${r}%</option>`).join('');
        selTax.addEventListener('change', () => {
          line.taxRate = selTax.value;
          onStateChange();
          subCell.textContent = `¥ ${calcLineTaxed(line).toLocaleString('zh-CN', { minimumFractionDigits: 2 })}`;
          totalSpan.textContent = `¥ ${calcGrandTotal(state).toLocaleString('zh-CN', { minimumFractionDigits: 2 })}`;
        });
        tdTax.appendChild(selTax);

        const subCell = document.createElement('td');
        subCell.className = 'num-cell';
        subCell.textContent = `¥ ${calcLineTaxed(line).toLocaleString('zh-CN', { minimumFractionDigits: 2 })}`;

        const tdOp = document.createElement('td');
        const rmBtn = document.createElement('button');
        rmBtn.type = 'button';
        rmBtn.className = 'btn btn-danger btn-xs';
        rmBtn.textContent = removeRowText;
        rmBtn.dataset.field = `line_${idx}_remove`;
        rmBtn.addEventListener('click', () => { state.lines.splice(idx, 1); onStateChange(); rerender(); });
        tdOp.appendChild(rmBtn);

        tr.appendChild(mkInp('sku', 'SKU编码', 'text', 'mono'));
        tr.appendChild(mkInp('name', '物料或服务名称'));
        tr.appendChild(mkInp('qty', '数量', 'number', 'mono'));
        tr.appendChild(mkInp('unitPrice', '未税单价', 'number', 'mono'));
        tr.appendChild(tdTax);
        tr.appendChild(subCell);
        tr.appendChild(tdOp);
        tbody.appendChild(tr);
      });

      tblWrap.appendChild(table);
      body.appendChild(tblWrap);

      const bar3 = document.createElement('div');
      bar3.className = 'table-toolbar';
      const addBtn = document.createElement('button');
      addBtn.type = 'button';
      addBtn.className = 'btn btn-sm';
      addBtn.textContent = '+ 新增采买物料行';
      addBtn.dataset.field = 'add_proc_line';
      addBtn.addEventListener('click', () => {
        state.lines.push({ uid: `l_${Date.now()}`, sku: '', name: '', qty: '1', unitPrice: '', taxRate: '13' });
        onStateChange();
        rerender();
      });

      const totWrap = document.createElement('div');
      totWrap.innerHTML = `预算上限 ¥${Number(state.budgetCap || 0).toLocaleString('zh-CN')} · 当前含税总额：`;
      const totalSpan = document.createElement('span');
      totalSpan.className = 'table-total';
      totalSpan.textContent = `¥ ${calcGrandTotal(state).toLocaleString('zh-CN', { minimumFractionDigits: 2 })}`;
      totWrap.appendChild(totalSpan);
      bar3.appendChild(addBtn);
      bar3.appendChild(totWrap);
      body.appendChild(bar3);
      sec.appendChild(body);
    } else {
      sec.innerHTML = `<div class="form-section-head"><h3><span class="section-index">4</span>Step 4 · 成本中心分摊校验 (=100%) 与拖拽里程碑</h3><span class="tag-chip accent">数学校验 + Drag</span></div>`;
      const body = document.createElement('div');
      body.className = 'form-section-body';

      // Cost split grid
      const splitTitle = document.createElement('div');
      splitTitle.style.cssText = 'display:flex;justify-content:space-between;align-items:center;margin-bottom:8px;font-weight:700;font-size:12.5px;';
      const splitSum = calcSplitSum(state);
      splitTitle.innerHTML = `<span>多成本中心预算分摊（三行合计必须精确等于 100%）</span><span class="tag-chip ${splitSum === 100 ? 'ok' : 'danger'} tabular" id="s2-split-sum">当前合计：${splitSum}%</span>`;
      body.appendChild(splitTitle);

      const splitGrid = document.createElement('div');
      splitGrid.style.cssText = 'display:grid;gap:8px;margin-bottom:16px;';
      state.splits.forEach((sp, i) => {
        const row = document.createElement('div');
        row.className = 'form-grid cols-2';
        row.appendChild(createNativeSelect({
          field: `split_${i}_cc`, label: `分摊中心 ${i + 1}`, value: sp.costCenter, options: COST_CENTERS, required: true, dense: true,
          onChange: (v) => { sp.costCenter = v; onStateChange(); },
        }));
        row.appendChild(createTextField({
          field: `split_${i}_pct`, label: `分摊比例 %`, value: sp.pct, type: 'number', required: true, dense: true,
          onChange: (v) => {
            sp.pct = v;
            onStateChange();
            const el = body.querySelector('#s2-split-sum');
            const ns = calcSplitSum(state);
            if (el) {
              el.textContent = `当前合计：${ns}%`;
              el.className = `tag-chip ${ns === 100 ? 'ok' : 'danger'} tabular`;
            }
          },
        }));
        splitGrid.appendChild(row);
      });
      body.appendChild(splitGrid);

      // Drag Sort Milestones
      const orderedItems = state.milestoneOrder.map((id) => MILESTONE_META[id]);
      body.appendChild(createDragSortList({
        field: 'milestoneOrder',
        label: '验收与划拨里程碑顺位（请按住条目拖拽排序）',
        items: orderedItems,
        onChange: (newOrder) => { state.milestoneOrder = newOrder; onStateChange(); },
        onDragTelemetry: (lbl, detail) => telemetry.recordDrag(lbl, detail),
      }));

      const g4 = document.createElement('div');
      g4.className = 'form-grid cols-2';
      g4.style.marginTop = '14px';
      g4.appendChild(createModalPicker({
        field: 'acceptorId', label: '项目终验责任人', value: state.acceptorId, displayValue: state.acceptorDisplay,
        required: true, modalTitle: '检索项目终验责任人',
        columns: [
          { key: 'id', label: '工号' }, { key: 'name', label: '姓名' },
          { key: 'dept', label: '部门' }, { key: 'role', label: '职务' },
        ],
        rows: OWNERS, asyncDelayMs: env.asyncDelayMs, openModal,
        onChange: (p) => { state.acceptorId = p.id; state.acceptorDisplay = p.display; onStateChange(); },
      }));

      const chkWrap = document.createElement('div');
      chkWrap.className = 'field';
      chkWrap.style.justifyContent = 'center';
      chkWrap.innerHTML = `
        <label class="agreement-check" style="margin-top:16px;">
          <input type="checkbox" data-field="finalConfirmChecked" ${state.finalConfirmChecked ? 'checked' : ''} style="accent-color:#1d4ed8;" />
          <span>确认立项预算、专票资质、物料税率与验收里程碑均已核验无误</span>
        </label>
      `;
      chkWrap.querySelector('input').addEventListener('change', (ev) => { state.finalConfirmChecked = ev.target.checked; onStateChange(); });
      g4.appendChild(chkWrap);
      body.appendChild(g4);
      sec.appendChild(body);
    }

    // Step Navigation Bar inside form
    const stepNav = document.createElement('div');
    stepNav.style.cssText = 'display:flex;justify-content:space-between;align-items:center;padding:12px 16px;border-top:1px solid var(--border-subtle);background:#fafbfe;border-radius:0 0 8px 8px;';
    const prevBtn = document.createElement('button');
    prevBtn.type = 'button';
    prevBtn.className = 'btn';
    prevBtn.textContent = '← 上一步';
    prevBtn.disabled = state.step === 1;
    prevBtn.addEventListener('click', () => { state.step -= 1; telemetry.enterSection(`Step ${state.step}`); rerender(); });

    const nextBtn = document.createElement('button');
    nextBtn.type = 'button';
    nextBtn.className = 'btn btn-primary';
    nextBtn.textContent = state.step < 4 ? `校验并进入第 ${state.step + 1} 步 →` : '已在最后一步（请点击底部完成按钮）';
    nextBtn.disabled = state.step === 4;
    nextBtn.dataset.field = `next_step_${state.step}`;
    nextBtn.addEventListener('click', () => {
      const errs = this.validateStep(state.step, state);
      if (errs.length) { showStepErrors(errs); return; }
      telemetry.recordValidationPass();
      state.step += 1;
      telemetry.enterSection(`Step ${state.step}`);
      rerender();
    });

    stepNav.appendChild(prevBtn);
    stepNav.appendChild(nextBtn);
    sec.appendChild(stepNav);
    container.appendChild(sec);
  },

  getProgress(state) {
    let filled = 0;
    const total = 26;
    if (state.projectCode && state.projectCode !== 'PRJ-OLD-000') filled++;
    if (state.projectName) filled++;
    if (state.category) filled++;
    if (state.urgency === '加急(48小时内)') filled++;
    if (state.fiscalYear === '2026') filled++;
    if (state.budgetCap) filled++;
    if (state.dept) filled++;
    if (state.ownerName) filled++;
    if (state.ownerPhone) filled++;
    if (state.background) filled++;
    if (state.sourcingMethod) filled++;
    if (state.expectedDelivery) filled++;
    if (state.confidentialLevel) filled++;
    if (state.supplierId) filled++;
    if (state.invoiceType === '增值税专用发票') filled++;
    if (state.creditCode) filled++;
    if (state.supplierBank) filled++;
    if (state.supplierBankAcct) filled++;
    if (state.supplierAddr) filled++;
    if (state.vatRate) filled++;
    if (state.tags.length >= 3 && !state.tags.includes('待核验草稿')) filled++;
    if (state.lines.filter((l) => !l.isDirtySeed && l.sku).length >= 3) filled++;
    if (calcSplitSum(state) === 100) filled++;
    if (state.milestoneOrder.join(',') === 'm_sign,m_arrive,m_final') filled++;
    if (state.acceptorId) filled++;
    if (state.finalConfirmChecked) filled++;
    return { filled, total };
  },

  buildConfirmSummary(state) {
    return `
      <div class="doc-kv-list">
        <div class="doc-kv"><span class="doc-k">立项编号 / 名称</span><span class="doc-v">${escapeHtml(state.projectCode)} · ${escapeHtml(state.projectName)}</span></div>
        <div class="doc-kv"><span class="doc-k">供应商</span><span class="doc-v">${escapeHtml(state.supplierDisplay || '未选')}</span></div>
        <div class="doc-kv"><span class="doc-k">物料明细含税总额</span><span class="doc-v mono" style="color:var(--accent);font-weight:700;">¥ ${calcGrandTotal(state).toLocaleString('zh-CN', { minimumFractionDigits: 2 })}</span></div>
        <div class="doc-kv"><span class="doc-k">成本分摊合计</span><span class="doc-v mono">${calcSplitSum(state)}%</span></div>
        <div class="doc-kv"><span class="doc-k">里程碑顺序</span><span class="doc-v">${state.milestoneOrder.map((id) => MILESTONE_META[id]?.label).join(' → ')}</span></div>
      </div>
    `;
  },

  buildExpectations(state) {
    const findLine = (sku) => state.lines.find((l) => String(l.sku || '').trim().toUpperCase() === sku) || {};
    const dirtySkuStillThere = state.lines.some((l) => l.isDirtySeed || String(l.sku).trim() === 'SKU-TEST-000');
    const findSplit = (cc) => state.splits.find((s) => s.costCenter === cc) || {};

    return [
      // Step 1
      { id: 'projectCode', label: '立项编号（脏覆盖）', category: 'text', weight: 2, expected: 'PRJ-2026-Q4-771', actual: state.projectCode, dirtyInitial: 'PRJ-OLD-000', matcher: 'code' },
      { id: 'projectName', label: '项目名称', category: 'text', weight: 1, expected: '华东数据中心算力集群扩容采买', actual: state.projectName },
      { id: 'category', label: '采买品目(搜索下拉)', category: 'select', weight: 2, expected: 'IT基础设施-GPU服务器', actual: state.category },
      { id: 'urgency', label: '紧急程度', category: 'widget', weight: 1, expected: '加急(48小时内)', actual: state.urgency, dirtyInitial: '常规(5个工作日)' },
      { id: 'fiscalYear', label: '预算年度（脏覆盖）', category: 'select', weight: 1, expected: '2026', actual: state.fiscalYear, dirtyInitial: '2025' },
      { id: 'budgetCap', label: '含税预算上限', category: 'text', weight: 2, expected: 685000, actual: state.budgetCap, matcher: 'number' },
      { id: 'dept', label: '需求归属部门', category: 'select', weight: 1, expected: '基础设施与运维部', actual: state.dept },
      { id: 'ownerName', label: '项目负责人', category: 'text', weight: 1, expected: '顾承泽', actual: state.ownerName },
      { id: 'ownerPhone', label: '负责人电话', category: 'text', weight: 1, expected: '13901764421', actual: state.ownerPhone, matcher: 'phone' },
      { id: 'background', label: '立项背景说明', category: 'text', weight: 1, expected: '满足Q4推理集群峰值吞吐需求，扩容计算节点及高速互联交换设备', actual: state.background },
      { id: 'sourcingMethod', label: '折叠栏·寻源方式', category: 'widget', weight: 2, expected: '竞争性磋商', actual: state.sourcingMethod },
      { id: 'expectedDelivery', label: '折叠栏·预计交付日期', category: 'widget', weight: 2, expected: '2027-01-25', actual: state.expectedDelivery, matcher: 'date' },
      { id: 'confidentialLevel', label: '折叠栏·保密级别', category: 'widget', weight: 2, expected: '内部机密', actual: state.confidentialLevel },
      // Step 2
      { id: 'supplierId', label: '供应商主数据(弹窗)', category: 'modal', weight: 3, expected: 'SUP-8821', actual: state.supplierId, expectedDisplay: '苏州算力星辰科技股份有限公司 (SUP-8821)', actualDisplay: state.supplierDisplay || '（空）' },
      { id: 'invoiceType', label: '开票类型(条件展开)', category: 'widget', weight: 2, expected: '增值税专用发票', actual: state.invoiceType, dirtyInitial: '增值税普通发票' },
      { id: 'creditCode', label: '18位统一社会信用代码', category: 'advanced', weight: 3, expected: '91320594MA21XK894Q', actual: state.creditCode, matcher: 'code' },
      { id: 'supplierBank', label: '供应商开户行', category: 'text', weight: 1, expected: '中国银行苏州工业园区支行', actual: state.supplierBank },
      { id: 'supplierBankAcct', label: '对公银行账号', category: 'text', weight: 2, expected: '4780751926038412', actual: state.supplierBankAcct, matcher: 'code' },
      { id: 'supplierAddr', label: '税务注册地址', category: 'text', weight: 1, expected: '苏州市工业园区金鸡湖大道88号A栋16层', actual: state.supplierAddr },
      { id: 'vatRate', label: '核定主税率', category: 'select', weight: 1, expected: '13%', actual: state.vatRate },
      { id: 'tags', label: '合规资质标签(删旧加新)', category: 'widget', weight: 2, expected: ['ISO27001认证', '原厂一级授权', '核心备选库'], actual: state.tags, matcher: 'set' },
      // Step 3
      { id: 'dirtySkuRemoved', label: '已移除测试物料行', category: 'table', weight: 2, expected: true, actual: !dirtySkuStillThere, matcher: 'boolean' },
      { id: 'l1_qty', label: '物料1(SRV-H200-8U)·数量', category: 'table', weight: 1, expected: 2, actual: findLine('SRV-H200-8U').qty, matcher: 'number' },
      { id: 'l1_price', label: '物料1·未税单价', category: 'table', weight: 2, expected: 245000, actual: findLine('SRV-H200-8U').unitPrice, matcher: 'number' },
      { id: 'l1_tax', label: '物料1·税率', category: 'table', weight: 1, expected: 13, actual: findLine('SRV-H200-8U').taxRate, matcher: 'number' },
      { id: 'l2_qty', label: '物料2(SW-400G-32P)·数量', category: 'table', weight: 1, expected: 2, actual: findLine('SW-400G-32P').qty, matcher: 'number' },
      { id: 'l2_price', label: '物料2·未税单价', category: 'table', weight: 2, expected: 38000, actual: findLine('SW-400G-32P').unitPrice, matcher: 'number' },
      { id: 'l2_tax', label: '物料2·税率', category: 'table', weight: 1, expected: 13, actual: findLine('SW-400G-32P').taxRate, matcher: 'number' },
      { id: 'l3_qty', label: '物料3(SVC-IMPL-01)·数量', category: 'table', weight: 1, expected: 1, actual: findLine('SVC-IMPL-01').qty, matcher: 'number' },
      { id: 'l3_price', label: '物料3·未税单价', category: 'table', weight: 2, expected: 32000, actual: findLine('SVC-IMPL-01').unitPrice, matcher: 'number' },
      { id: 'l3_tax', label: '物料3·税率(6%)', category: 'table', weight: 2, expected: 6, actual: findLine('SVC-IMPL-01').taxRate, matcher: 'number' },
      { id: 'grandTotal', label: '含税物料总金额=673500', category: 'table', weight: 3, expected: 673500, actual: calcGrandTotal(state), matcher: 'number' },
      // Step 4
      { id: 'split_sh101', label: '分摊·算法平台部=50%', category: 'table', weight: 2, expected: 50, actual: findSplit('CC-SH-101 算法平台部').pct, matcher: 'number' },
      { id: 'split_sh205', label: '分摊·云基础设施部=30%', category: 'table', weight: 2, expected: 30, actual: findSplit('CC-SH-205 云基础设施部').pct, matcher: 'number' },
      { id: 'split_sz402', label: '分摊·华南研发交付中心=20%', category: 'table', weight: 2, expected: 20, actual: findSplit('CC-SZ-402 华南研发交付中心').pct, matcher: 'number' },
      { id: 'split_sum', label: '分摊总比例精确=100%', category: 'table', weight: 3, expected: 100, actual: calcSplitSum(state), matcher: 'number' },
      { id: 'milestoneOrder', label: '验收里程碑拖拽顺序', category: 'advanced', weight: 3, expected: ['m_sign', 'm_arrive', 'm_final'], actual: state.milestoneOrder, matcher: 'ordered_list', expectedDisplay: '合同签章首笔 → 到货加电初验 → 终验与运维移交', actualDisplay: state.milestoneOrder.map((id) => MILESTONE_META[id]?.label).join(' → ') },
      { id: 'acceptorId', label: '终验责任人(弹窗)', category: 'modal', weight: 2, expected: 'ENG-412', actual: state.acceptorId, expectedDisplay: '陆景行 (ENG-412)', actualDisplay: state.acceptorDisplay || '（空）' },
      { id: 'finalConfirmChecked', label: '终审声明确认', category: 'widget', weight: 1, expected: true, actual: state.finalConfirmChecked, matcher: 'boolean' },
    ];
  },
};
