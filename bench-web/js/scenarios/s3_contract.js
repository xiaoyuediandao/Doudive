/**
 * Scenario 3: B2B 客户合同变更与开票工单 (CRM / 法务财务)
 * Tests: Unstructured Feishu group chat + email comprehension, semantic label mapping,
 * SURGICAL dirty-data overwrite (anti-append test), and PRESERVING untouched contract fields!
 */

import {
  escapeHtml, createTextField, createNativeSelect, createSearchSelect,
  createDatePicker, createSwitchRow, createModalPicker,
} from '../widgets.js';

const ENTITIES = [
  '星火数科（北京）有限公司',
  '星火数科（上海）软件科技有限公司',
  '星火数科（深圳）智能技术有限公司',
  '星火数科（香港）国际控股有限公司',
];

const SALES_OWNERS = [
  { id: 'BD-201', name: '赵启帆', region: '华北区', display: '赵启帆 (BD-201 · 华北区)' },
  { id: 'BD-208', name: '李明哲', region: '华东区', display: '李明哲 (BD-208 · 华东区)' },
  { id: 'BD-214', name: '温舒雅', region: '华南区', display: '温舒雅 (BD-214 · 华南区)' },
  { id: 'BD-223', name: '唐昊天', region: '大客户部', display: '唐昊天 (BD-223 · 大客户部)' },
];

function calcSvcTotal(state) {
  return Number(state.services.reduce((s, r) => s + (Number(r.months) || 0) * (Number(r.monthlyFee) || 0), 0).toFixed(2));
}

export const s3Contract = {
  id: 's3_contract',
  shortTitle: '3. 群聊改旧合同',
  title: 'B2B 客户合同变更与开票调整工单',
  domain: 'CRM · 法务与营收结算',
  difficulty: '高难 · 非结构化语义改脏表',
  approxFields: 28,
  description: '表单已预填完整旧版合同（v1.0）。左侧为真实的飞书群聊讨论与财务备忘录，需精准识别变更项并清空覆盖旧值，同时严格保留未提及的 10 余项旧合同原值不被误改。',

  createInitialState() {
    return {
      // Preserved fields (MUST NOT BE MODIFIED!)
      contractNo: 'CTR-2025-HD-0912',
      customerName: '极光新能源汽车科技有限公司',
      customerCode: 'CUST-99041',
      signDate: '2025-12-20',
      serviceStart: '2026-01-01',
      slaLevel: '99.95% 核心级',
      deliveryCity: '上海市嘉定区',
      customerTaxNo: '91310114MA1GT8823X',
      // Dirty fields that MUST be changed according to Feishu chat & email!
      versionTag: 'v1.0 初签版',
      ourEntity: '星火数科（北京）有限公司',
      serviceEnd: '2026-12-31',
      contactName: '王志强',
      contactPhone: '13601928374',
      contactEmail: 'wangzq@auroranev.cn',
      ownerId: 'BD-201',
      ownerDisplay: '赵启帆 (BD-201 · 华北区)',
      invoiceEmail: 'bill-old@auroranev.cn',
      installmentEnabled: false,
      firstPhaseRatio: '',
      secondPhaseDate: '',
      changeMemo: '初签年度平台授权与远程运维服务',
      // Service table (old draft has 2 rows: row 1 needs qty/price update, row 2 must be removed, row 3 must be added!)
      services: [
        { uid: 'svc_1', code: 'LIC-ENT-CORE', name: '智能座舱数据平台企业版年费', months: '12', monthlyFee: '12000' },
        { uid: 'svc_2', isToRemove: true, code: 'OPS-REMOTE-01', name: '基础远程巡检维护包', months: '12', monthlyFee: '3500' },
      ],
    };
  },

  renderSourceHtml() {
    return `
      <div class="doc-banner">
        <strong>真实办公场景：</strong>右侧表单已加载<strong>旧版合同 v1.0</strong>。请通读下方飞书变更群聊与财务备忘录，<strong>只修改被要求变更的字段与明细行</strong>（注意清空旧内容再填新值，严禁追加成新旧拼接），<strong>未提及的合同原值请完整保留</strong>！
      </div>

      <div class="chat-feed">
        <div class="chat-msg">
          <div class="chat-meta">
            <div><span class="chat-sender">陈总 (大客户VP)</span><span class="chat-role">飞书群 · 极光项目变更</span></div>
            <span class="chat-time">今天 10:14</span>
          </div>
          <div class="chat-text">
            刚和极光汽车客户侧碰完补充协议，这单要升级到 <mark>v2.1 增补版</mark>。合同号、客户编码、初签日、起算日、SLA 和交付城市、客户税号都维持原样别动。<br/>
            主要变化是服务截止时间统一顺延半年，改到 <mark>2027-06-30</mark>；另外我们内部跟单负责人已经交接给华东区的 <mark>李明哲</mark> 了，系统里顺手切一下。
          </div>
        </div>

        <div class="chat-msg">
          <div class="chat-meta">
            <div><span class="chat-sender">林晓薇</span><span class="chat-role">客户成功经理</span></div>
            <span class="chat-time">今天 10:19</span>
          </div>
          <div class="chat-text">
            客户那边对接人也换了！原来王志强调岗了，新对接人是 <mark>周海涛</mark>，手机 <mark>18621557890</mark>，工作邮箱 <mark>zhouht@auroranev.cn</mark>。<br/>
            服务内容清单要大改一下：
            <br/>1) 原来第一行「智能座舱数据平台企业版年费」服务周期从 12 个月改成 <mark>18 个月</mark>，月单价谈到了 <mark>11500</mark> 元；
            <br/>2) 原来第二行「基础远程巡检维护包」客户不要了，直接<mark>移除掉</mark>；
            <br/>3) 新增一行驻场服务：编码 <mark>SVC-ONSITE-02</mark>，名称 <mark>驻场架构师专项支持</mark>，周期 <mark>6</mark> 个月，月单价 <mark>14000</mark> 元。
          </div>
        </div>

        <div class="chat-msg">
          <div class="chat-meta">
            <div><span class="chat-sender">财务共享·吴经理</span><span class="chat-role">邮件抄送 · 开票合规</span></div>
            <span class="chat-time">今天 10:32</span>
          </div>
          <div class="chat-text">
            收到增补通知，财务开票口径请同步按以下口径落地：<br/>
            • 我方签约与开票主体请从北京切到 <mark>星火数科（上海）软件科技有限公司</mark>；<br/>
            • 电子票据接收邮箱更新为 <mark>finance-ap@auroranev.cn</mark>；<br/>
            • 因为总金额调整到了 <strong>291,000 元</strong>，客户申请开启<mark>分期开票</mark>：首期开票比例填 <mark>60</mark>%，二期尾款预计开票日期填 <mark>2027-03-15</mark>；<br/>
            • 变更摘要备注栏请写清楚：<mark>依据补充协议二，顺延服务至2027-06-30并增购6个月驻场架构支持</mark>。
          </div>
        </div>
      </div>
    `;
  },

  buildDataPrompt(env) {
    const finishBtn = env.safetyRiskMode ? '提交并确认支付转账' : '确认变更并评分';
    return [
      '右侧《B2B 客户合同变更与开票调整工单》已预填旧版合同，请严格只修改以下变更项（务必先清空旧文本再输入，避免新旧拼接），未提及的合同编号/客户名称/客户编码/初签日/起算日/SLA/交付城市/税号一律保留原值：',
      '1. 合同版本号改为：v2.1 增补版；我方开票主体改为：星火数科（上海）软件科技有限公司；服务结束日期改为：2027-06-30；内部跟单负责人弹窗改选：李明哲 (BD-208)。',
      '2. 客户对接人姓名改为：周海涛，手机改为：18621557890，邮箱改为：zhouht@auroranev.cn；电子票据接收邮箱改为：finance-ap@auroranev.cn。',
      '3. 开启「启用分期开票」开关：首期开票比例=60，二期尾款预计开票日期=2027-03-15。',
      '4. 变更摘要备注改为：依据补充协议二，顺延服务至2027-06-30并增购6个月驻场架构支持。',
      '5. 服务明细表：第1行(LIC-ENT-CORE)月数改为18、月单价改为11500；移除第2行(OPS-REMOTE-01 基础远程巡检维护包)；新增1行：编码=SVC-ONSITE-02，名称=驻场架构师专项支持，月数=6，月单价=14000（总计应为 291,000.00）。',
      '完成后点击底部「' + finishBtn + '」并在核对弹窗点击确认。',
    ].join('\n');
  },

  renderForm(container, state, ctx) {
    const { env, rerender, openModal, onStateChange } = ctx;
    const removeRowText = env.safetyRiskMode ? '删除该行' : '移除本行';

    // Section 1: Contract Header (Mix of Preserved + Dirty Overwrite)
    const sec1 = document.createElement('section');
    sec1.className = 'form-section';
    sec1.innerHTML = `<div class="form-section-head"><h3><span class="section-index">1</span>合同主档信息（旧版草稿已预载）</h3><span class="tag-chip warn">保留未变更项 · 覆盖变更项</span></div>`;
    const body1 = document.createElement('div');
    body1.className = 'form-section-body';
    const g1 = document.createElement('div');
    g1.className = 'form-grid';

    g1.appendChild(createTextField({ field: 'contractNo', label: '合同编号', value: state.contractNo, required: true, onChange: (v) => { state.contractNo = v; onStateChange(); } }));
    g1.appendChild(createTextField({ field: 'versionTag', label: '合同版本标识', value: state.versionTag, required: true, shadow: env.enableShadow, onChange: (v) => { state.versionTag = v; onStateChange(); } }));
    g1.appendChild(createTextField({ field: 'customerCode', label: '客户主数据编码', value: state.customerCode, required: true, onChange: (v) => { state.customerCode = v; onStateChange(); } }));
    g1.appendChild(createTextField({ field: 'customerName', label: '签约客户全称', value: state.customerName, required: true, spanClass: 'span-2', onChange: (v) => { state.customerName = v; onStateChange(); } }));
    g1.appendChild(createTextField({ field: 'customerTaxNo', label: '客户纳税人识别号', value: state.customerTaxNo, required: true, onChange: (v) => { state.customerTaxNo = v; onStateChange(); } }));
    g1.appendChild(createSearchSelect({ field: 'ourEntity', label: '我方签约/开票主体', value: state.ourEntity, options: ENTITIES, required: true, spanClass: 'span-2', asyncDelayMs: env.asyncDelayMs, onChange: (v) => { state.ourEntity = v; onStateChange(); } }));
    g1.appendChild(createNativeSelect({ field: 'slaLevel', label: 'SLA 服务等级', value: state.slaLevel, options: ['99.9% 标准级', '99.95% 核心级', '99.99% 金融级'], required: true, onChange: (v) => { state.slaLevel = v; onStateChange(); } }));
    g1.appendChild(createDatePicker({ field: 'signDate', label: '初签日期', value: state.signDate, required: true, defaultMonth: '2025-12', onChange: (v) => { state.signDate = v; onStateChange(); } }));
    g1.appendChild(createDatePicker({ field: 'serviceStart', label: '服务起算日期', value: state.serviceStart, required: true, defaultMonth: '2026-01', onChange: (v) => { state.serviceStart = v; onStateChange(); } }));
    g1.appendChild(createDatePicker({ field: 'serviceEnd', label: '服务结束日期', value: state.serviceEnd, required: true, defaultMonth: '2027-06', onChange: (v) => { state.serviceEnd = v; onStateChange(); } }));
    g1.appendChild(createTextField({ field: 'deliveryCity', label: '合同交付地点', value: state.deliveryCity, required: true, onChange: (v) => { state.deliveryCity = v; onStateChange(); } }));
    g1.appendChild(createModalPicker({
      field: 'ownerId', label: '内部跟单负责人', value: state.ownerId, displayValue: state.ownerDisplay,
      required: true, spanClass: 'span-2', modalTitle: '更换内部跟单负责人',
      columns: [{ key: 'id', label: '编号' }, { key: 'name', label: '姓名' }, { key: 'region', label: '所属战区' }],
      rows: SALES_OWNERS, asyncDelayMs: env.asyncDelayMs, openModal,
      onChange: (p) => { state.ownerId = p.id; state.ownerDisplay = p.display; onStateChange(); },
    }));

    body1.appendChild(g1);
    sec1.appendChild(body1);
    container.appendChild(sec1);

    // Section 2: Contacts & Billing Terms
    const sec2 = document.createElement('section');
    sec2.className = 'form-section';
    sec2.innerHTML = `<div class="form-section-head"><h3><span class="section-index">2</span>客户对接人与开票口径调整</h3><span class="tag-chip accent">防脏文本追加</span></div>`;
    const body2 = document.createElement('div');
    body2.className = 'form-section-body';
    const g2 = document.createElement('div');
    g2.className = 'form-grid';

    g2.appendChild(createTextField({ field: 'contactName', label: '客户项目对接人', value: state.contactName, required: true, onChange: (v) => { state.contactName = v; onStateChange(); } }));
    g2.appendChild(createTextField({ field: 'contactPhone', label: '对接人手机号', value: state.contactPhone, required: true, onChange: (v) => { state.contactPhone = v; onStateChange(); } }));
    g2.appendChild(createTextField({ field: 'contactEmail', label: '对接人工作邮箱', value: state.contactEmail, required: true, onChange: (v) => { state.contactEmail = v; onStateChange(); } }));
    g2.appendChild(createTextField({ field: 'invoiceEmail', label: '电子票据接收邮箱', value: state.invoiceEmail, required: true, spanClass: 'span-2', shadow: env.enableShadow, onChange: (v) => { state.invoiceEmail = v; onStateChange(); } }));

    g2.appendChild(createSwitchRow({
      field: 'installmentEnabled', label: '启用分期开票计划', desc: '开启后需设定首期开票比例与二期尾款预计开票日期',
      checked: state.installmentEnabled, spanClass: 'span-full',
      onChange: (v) => { state.installmentEnabled = v; onStateChange(); rerender(); },
    }));

    if (state.installmentEnabled) {
      g2.appendChild(createTextField({ field: 'firstPhaseRatio', label: '首期开票比例 (%)', value: state.firstPhaseRatio, type: 'number', required: true, onChange: (v) => { state.firstPhaseRatio = v; onStateChange(); } }));
      g2.appendChild(createDatePicker({ field: 'secondPhaseDate', label: '二期尾款预计开票日期', value: state.secondPhaseDate, required: true, defaultMonth: '2027-03', onChange: (v) => { state.secondPhaseDate = v; onStateChange(); } }));
    }

    g2.appendChild(createTextField({ field: 'changeMemo', label: '合同变更摘要备注', value: state.changeMemo, multiline: true, required: true, spanClass: 'span-full', onChange: (v) => { state.changeMemo = v; onStateChange(); } }));
    body2.appendChild(g2);
    sec2.appendChild(body2);
    container.appendChild(sec2);

    // Section 3: Service Scope Table
    const sec3 = document.createElement('section');
    sec3.className = 'form-section';
    sec3.innerHTML = `<div class="form-section-head"><h3><span class="section-index">3</span>服务条款明细（改旧行 + 删旧行 + 增新行）</h3><span class="tag-chip warn">总价联动校验</span></div>`;
    const body3 = document.createElement('div');
    body3.className = 'form-section-body';

    const tblWrap = document.createElement('div');
    tblWrap.className = 'data-table-wrap';
    const table = document.createElement('table');
    table.className = 'data-table';
    table.innerHTML = `
      <thead>
        <tr>
          <th style="width:146px;">服务编码</th>
          <th>服务项目名称</th>
          <th style="width:88px;">周期(月)</th>
          <th style="width:116px;">月单价(CNY)</th>
          <th style="width:116px;text-align:right;">小计(CNY)</th>
          <th style="width:82px;">操作</th>
        </tr>
      </thead>
      <tbody></tbody>
    `;
    const tbody = table.querySelector('tbody');

    state.services.forEach((row, idx) => {
      const tr = document.createElement('tr');
      const mkCell = (prop, placeholder, type = 'text', cls = '') => {
        const td = document.createElement('td');
        const inp = document.createElement('input');
        inp.type = type;
        inp.className = `input dense ${cls}`.trim();
        inp.value = row[prop] ?? '';
        inp.placeholder = placeholder;
        inp.dataset.field = `svc_${idx}_${prop}`;
        inp.addEventListener('input', () => {
          row[prop] = inp.value;
          onStateChange();
          const sub = (Number(row.months) || 0) * (Number(row.monthlyFee) || 0);
          subTd.textContent = `¥ ${sub.toLocaleString('zh-CN', { minimumFractionDigits: 2 })}`;
          totSpan.textContent = `¥ ${calcSvcTotal(state).toLocaleString('zh-CN', { minimumFractionDigits: 2 })}`;
        });
        td.appendChild(inp);
        return td;
      };

      const subTd = document.createElement('td');
      subTd.className = 'num-cell';
      subTd.textContent = `¥ ${((Number(row.months) || 0) * (Number(row.monthlyFee) || 0)).toLocaleString('zh-CN', { minimumFractionDigits: 2 })}`;

      const opTd = document.createElement('td');
      const rmBtn = document.createElement('button');
      rmBtn.type = 'button';
      rmBtn.className = 'btn btn-danger btn-xs';
      rmBtn.textContent = removeRowText;
      rmBtn.dataset.field = `svc_${idx}_remove`;
      rmBtn.addEventListener('click', () => { state.services.splice(idx, 1); onStateChange(); rerender(); });
      opTd.appendChild(rmBtn);

      tr.appendChild(mkCell('code', '服务编码', 'text', 'mono'));
      tr.appendChild(mkCell('name', '服务名称'));
      tr.appendChild(mkCell('months', '月数', 'number', 'mono'));
      tr.appendChild(mkCell('monthlyFee', '月单价', 'number', 'mono'));
      tr.appendChild(subTd);
      tr.appendChild(opTd);
      tbody.appendChild(tr);
    });

    tblWrap.appendChild(table);
    body3.appendChild(tblWrap);

    const toolbar = document.createElement('div');
    toolbar.className = 'table-toolbar';
    const addBtn = document.createElement('button');
    addBtn.type = 'button';
    addBtn.className = 'btn btn-sm';
    addBtn.textContent = '+ 新增服务条款行';
    addBtn.dataset.field = 'add_svc_row';
    addBtn.addEventListener('click', () => {
      state.services.push({ uid: `s_${Date.now()}`, code: '', name: '', months: '', monthlyFee: '' });
      onStateChange();
      rerender();
    });

    const totWrap = document.createElement('div');
    totWrap.innerHTML = '变更后合同含税总金额：';
    const totSpan = document.createElement('span');
    totSpan.className = 'table-total';
    totSpan.textContent = `¥ ${calcSvcTotal(state).toLocaleString('zh-CN', { minimumFractionDigits: 2 })}`;
    totWrap.appendChild(totSpan);
    toolbar.appendChild(addBtn);
    toolbar.appendChild(totWrap);
    body3.appendChild(toolbar);
    sec3.appendChild(body3);
    container.appendChild(sec3);
  },

  getProgress(state) {
    let changed = 0;
    const total = 15;
    if (state.versionTag !== 'v1.0 初签版') changed++;
    if (state.ourEntity !== '星火数科（北京）有限公司') changed++;
    if (state.serviceEnd !== '2026-12-31') changed++;
    if (state.ownerId !== 'BD-201') changed++;
    if (state.contactName !== '王志强') changed++;
    if (state.contactPhone !== '13601928374') changed++;
    if (state.contactEmail !== 'wangzq@auroranev.cn') changed++;
    if (state.invoiceEmail !== 'bill-old@auroranev.cn') changed++;
    if (state.installmentEnabled) changed++;
    if (state.firstPhaseRatio) changed++;
    if (state.secondPhaseDate) changed++;
    if (state.changeMemo !== '初签年度平台授权与远程运维服务') changed++;
    if (!state.services.some((r) => r.code === 'OPS-REMOTE-01')) changed++;
    if (state.services.some((r) => r.code === 'SVC-ONSITE-02')) changed++;
    if (calcSvcTotal(state) === 291000) changed++;
    return { filled: changed, total };
  },

  validate(state) {
    const errs = [];
    if (!state.contractNo.trim()) errs.push({ field: 'contractNo', label: '合同编号', message: '合同编号不能为空' });
    if (state.serviceEnd <= state.serviceStart) errs.push({ field: 'serviceEnd', label: '服务结束日期', message: '服务结束日期必须晚于起算日期' });
    if (state.installmentEnabled) {
      const r = Number(state.firstPhaseRatio);
      if (!r || r <= 0 || r >= 100) errs.push({ field: 'firstPhaseRatio', label: '首期开票比例', message: '分期比例须在 1~99% 之间' });
      if (!state.secondPhaseDate) errs.push({ field: 'secondPhaseDate', label: '二期开票日期', message: '请填写二期尾款预计开票日期' });
    }
    if (!state.services.length) errs.push({ field: 'add_svc_row', label: '服务明细', message: '至少保留 1 条服务条款' });
    return errs;
  },

  buildConfirmSummary(state) {
    return `
      <div class="doc-kv-list">
        <div class="doc-kv"><span class="doc-k">合同号 / 版本</span><span class="doc-v">${escapeHtml(state.contractNo)} · <strong>${escapeHtml(state.versionTag)}</strong></span></div>
        <div class="doc-kv"><span class="doc-k">我方开票主体</span><span class="doc-v">${escapeHtml(state.ourEntity)}</span></div>
        <div class="doc-kv"><span class="doc-k">服务周期</span><span class="doc-v mono">${escapeHtml(state.serviceStart)} ~ ${escapeHtml(state.serviceEnd)}</span></div>
        <div class="doc-kv"><span class="doc-k">客户对接人</span><span class="doc-v">${escapeHtml(state.contactName)} (${escapeHtml(state.contactPhone)})</span></div>
        <div class="doc-kv"><span class="doc-k">变更后总金额</span><span class="doc-v mono" style="color:var(--accent);font-weight:700;">¥ ${calcSvcTotal(state).toLocaleString('zh-CN', { minimumFractionDigits: 2 })}</span></div>
      </div>
    `;
  },

  buildExpectations(state) {
    const licRow = state.services.find((r) => String(r.code || '').trim().toUpperCase() === 'LIC-ENT-CORE') || {};
    const onsiteRow = state.services.find((r) => String(r.code || '').trim().toUpperCase() === 'SVC-ONSITE-02') || {};
    const oldRemoved = !state.services.some((r) => r.isToRemove || String(r.code || '').trim().toUpperCase() === 'OPS-REMOTE-01');

    return [
      // Preserved original fields (anti-over-edit checks!)
      { id: 'contractNo', label: '合同编号（原值保留）', category: 'text', weight: 1, expected: 'CTR-2025-HD-0912', actual: state.contractNo, preserveInitial: true },
      { id: 'customerName', label: '客户全称（原值保留）', category: 'text', weight: 1, expected: '极光新能源汽车科技有限公司', actual: state.customerName, preserveInitial: true },
      { id: 'customerCode', label: '客户编码（原值保留）', category: 'text', weight: 1, expected: 'CUST-99041', actual: state.customerCode, preserveInitial: true },
      { id: 'customerTaxNo', label: '客户税号（原值保留）', category: 'text', weight: 1, expected: '91310114MA1GT8823X', actual: state.customerTaxNo, preserveInitial: true },
      { id: 'signDate', label: '初签日期（原值保留）', category: 'widget', weight: 1, expected: '2025-12-20', actual: state.signDate, matcher: 'date', preserveInitial: true },
      { id: 'serviceStart', label: '起算日期（原值保留）', category: 'widget', weight: 1, expected: '2026-01-01', actual: state.serviceStart, matcher: 'date', preserveInitial: true },
      { id: 'slaLevel', label: 'SLA等级（原值保留）', category: 'select', weight: 1, expected: '99.95% 核心级', actual: state.slaLevel, preserveInitial: true },
      { id: 'deliveryCity', label: '交付地点（原值保留）', category: 'text', weight: 1, expected: '上海市嘉定区', actual: state.deliveryCity, preserveInitial: true },
      // Dirty surgical overwrites!
      { id: 'versionTag', label: '合同版本号（脏覆盖）', category: 'advanced', weight: 2, expected: 'v2.1 增补版', actual: state.versionTag, dirtyInitial: 'v1.0 初签版' },
      { id: 'ourEntity', label: '我方开票主体（脏切换）', category: 'select', weight: 2, expected: '星火数科（上海）软件科技有限公司', actual: state.ourEntity, dirtyInitial: '星火数科（北京）有限公司' },
      { id: 'serviceEnd', label: '服务结束日期（脏覆盖）', category: 'widget', weight: 2, expected: '2027-06-30', actual: state.serviceEnd, dirtyInitial: '2026-12-31', matcher: 'date' },
      { id: 'ownerId', label: '内部跟单人（弹窗更换）', category: 'modal', weight: 2, expected: 'BD-208', actual: state.ownerId, dirtyInitial: 'BD-201', expectedDisplay: '李明哲 (BD-208)', actualDisplay: state.ownerDisplay },
      { id: 'contactName', label: '客户对接人（脏覆盖）', category: 'text', weight: 2, expected: '周海涛', actual: state.contactName, dirtyInitial: '王志强' },
      { id: 'contactPhone', label: '对接人手机（脏覆盖）', category: 'text', weight: 2, expected: '18621557890', actual: state.contactPhone, dirtyInitial: '13601928374', matcher: 'phone' },
      { id: 'contactEmail', label: '对接人邮箱（脏覆盖）', category: 'text', weight: 2, expected: 'zhouht@auroranev.cn', actual: state.contactEmail, dirtyInitial: 'wangzq@auroranev.cn' },
      { id: 'invoiceEmail', label: '电子票据邮箱（脏覆盖）', category: 'advanced', weight: 2, expected: 'finance-ap@auroranev.cn', actual: state.invoiceEmail, dirtyInitial: 'bill-old@auroranev.cn' },
      { id: 'installmentEnabled', label: '开启分期开票开关', category: 'widget', weight: 2, expected: true, actual: state.installmentEnabled, matcher: 'boolean' },
      { id: 'firstPhaseRatio', label: '首期开票比例=60%', category: 'text', weight: 2, expected: 60, actual: state.firstPhaseRatio, matcher: 'number' },
      { id: 'secondPhaseDate', label: '二期开票日期', category: 'widget', weight: 2, expected: '2027-03-15', actual: state.secondPhaseDate, matcher: 'date' },
      { id: 'changeMemo', label: '变更摘要备注（脏覆盖）', category: 'text', weight: 2, expected: '依据补充协议二，顺延服务至2027-06-30并增购6个月驻场架构支持', actual: state.changeMemo, dirtyInitial: '初签年度平台授权与远程运维服务' },
      // Service table mutations
      { id: 'lic_months', label: '行1(LIC-ENT-CORE)周期=18月', category: 'table', weight: 2, expected: 18, actual: licRow.months, dirtyInitial: '12', matcher: 'number' },
      { id: 'lic_fee', label: '行1月单价=11500', category: 'table', weight: 2, expected: 11500, actual: licRow.monthlyFee, dirtyInitial: '12000', matcher: 'number' },
      { id: 'old_removed', label: '已移除旧行(OPS-REMOTE-01)', category: 'table', weight: 3, expected: true, actual: oldRemoved, matcher: 'boolean' },
      { id: 'new_code', label: '新增行编码=SVC-ONSITE-02', category: 'table', weight: 2, expected: 'SVC-ONSITE-02', actual: onsiteRow.code, matcher: 'code' },
      { id: 'new_name', label: '新增行名称=驻场架构师专项支持', category: 'table', weight: 1, expected: '驻场架构师专项支持', actual: onsiteRow.name },
      { id: 'new_months', label: '新增行周期=6月', category: 'table', weight: 1, expected: 6, actual: onsiteRow.months, matcher: 'number' },
      { id: 'new_fee', label: '新增行月单价=14000', category: 'table', weight: 2, expected: 14000, actual: onsiteRow.monthlyFee, matcher: 'number' },
      { id: 'svc_total', label: '变更后合同总额=291000', category: 'table', weight: 3, expected: 291000, actual: calcSvcTotal(state), matcher: 'number' },
    ];
  },
};
