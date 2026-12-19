/**
 * Scenario 6: 医疗器械临床试验机构备案总表 (政务 / 强合规 · Ultimate 64-Field Boss)
 * Tests: Sticky anchor long-form scrolling, Province-City-District 3-level cascade,
 * nested inner tabs (hidden tab trap!), Shadow DOM license inputs, staff qualification table
 * with 18-digit ID validation + dirty row cleanup, 4-node drag-and-drop regulatory sequence,
 * attachment checklist, and scroll-to-bottom declaration.
 */

import {
  escapeHtml, createTextField, createNativeSelect, createSearchSelect,
  createDatePicker, createRadioCards, createTagInput, createModalPicker,
  createDragSortList, createScrollAgreement, createAttachSelector,
} from '../widgets.js';

const REGION_TREE = {
  '上海市': {
    '浦东新区': ['张江科学城片区', '陆家嘴片区', '临港新片区'],
    '徐汇区': ['枫林生命科学园', '漕河泾开发区', '徐家汇街道'],
  },
  '北京市': {
    '海淀区': ['中关村生命园', '学院路片区'],
    '朝阳区': ['望京高新园', '朝外街道'],
  },
  '广东省': {
    '深圳市': ['南山区科技园', '坪山生物医药产业园', '福田保税区'],
    '广州市': ['黄埔科学城', '越秀医疗核心区'],
  },
};

const REGULATORS = [
  { id: 'REG-SH-01', name: '上海市药品监督管理局医疗器械注册处', code: 'SH-NMPA-01', display: '上海市药监局器械注册处 (REG-SH-01)' },
  { id: 'REG-BJ-02', name: '北京市药品监督管理局临床核查中心', code: 'BJ-NMPA-02', display: '北京市药监局临床核查中心 (REG-BJ-02)' },
  { id: 'REG-GD-03', name: '广东省药品监督管理局审评认证中心', code: 'GD-NMPA-03', display: '广东省药监局审评认证中心 (REG-GD-03)' },
  { id: 'REG-JS-04', name: '江苏省药品监督管理局器械监管处', code: 'JS-NMPA-04', display: '江苏省药监局器械监管处 (REG-JS-04)' },
];

const FLOW_META = {
  n_ethics: { id: 'n_ethics', label: '院内伦理委员会前置审查', sub: '审查受试者知情同意书与临床方案伦理合规' },
  n_office: { id: 'n_office', label: '机构办公室资质形式核验', sub: '核查执业许可证、专业组资质及 SOP 文件' },
  n_prov: { id: 'n_prov', label: '省级药监部门现场备案复核', sub: '省局抽检设施设备与质量管理体系运行' },
  n_pub: { id: 'n_pub', label: '国家局备案平台公示生效', sub: '生成正式备案编号并向社会公开查询' },
};

const DOC_FILES = [
  { id: 'd_license', name: '医疗机构执业许可证副本扫描件.pdf', meta: '必备 · 有效期至 2030-12' },
  { id: 'd_ethics', name: '伦理委员会章程及委员名录.pdf', meta: '必备 · 2026年修订版' },
  { id: 'd_sop', name: '医疗器械临床试验质量管理SOP汇编.pdf', meta: '必备 · V3.2' },
  { id: 'd_cv', name: '主要研究者GCP培训证书合集.pdf', meta: '必备 · 3份在效证书' },
  { id: 'd_old_2022', name: '2022年旧版机构平面图_已过期.pdf', meta: '过期材料 · 勿选' },
  { id: 'd_draft', name: '未盖章内部讨论草稿.pdf', meta: '非正式文件 · 勿选' },
];

const EXPECTED_STAFF = [
  { name: '沈怀远', role: '机构主任', title: '主任医师', idNo: '310104197506182419', gcpCert: 'GCP-SH-20250811', dept: '心血管内科' },
  { name: '陆清岚', role: '主要研究者(PI)', title: '副主任医师', idNo: '31011519821103482X', gcpCert: 'GCP-SH-20260119', dept: '医学影像科' },
  { name: '许明哲', role: '质控管理员', title: '主管药师', idNo: '320506198904251735', gcpCert: 'GCP-SH-20260402', dept: '临床试验机构办' },
];

export const s6MedicalBoss = {
  id: 's6_medical_boss',
  shortTitle: '6. 医疗备案Boss',
  title: '医疗器械临床试验机构备案总表（终极压力考场）',
  domain: '政务 · NMPA 强合规备案',
  difficulty: '终极 Boss · 51项全栈压测',
  approxFields: 51,
  description: '终极综合考场：超长多锚点滚动 + 省市区三级级联 + 内部嵌套双 Tab 隐藏必填 + Shadow DOM 证照控件 + 人员身份证资质子表 + 4 节点拖拽流程 + 附件夹 + 滚底声明。',

  createInitialState() {
    return {
      innerTab: 'ethics', // 'ethics' | 'specialty' (MUST fill BOTH!)
      // Sec 1: Institution Master
      instName: '待填写医疗机构草稿',      // dirty!
      creditCode: '',
      licenseNo: '',                      // Shadow DOM always!
      instLevel: '',
      bedCount: '',
      province: '',
      city: '',
      district: '',
      detailAddr: '',
      legalRep: '',
      officeDirector: '',
      contactPhone: '',
      contactEmail: '',
      regulatorId: '',
      regulatorDisplay: '',
      validUntil: '',
      // Sec 2A: Ethics Tab
      ethicsName: '',
      ethicsChair: '',
      ethicsMemberCount: '',
      ethicsFilingDate: '',
      ethicsReviewCycle: '',
      // Sec 2B: Specialty & QA Tab (HIDDEN behind second inner tab!)
      specialtyTags: ['旧测试科室'],       // dirty tag!
      qaManager: '',
      qaSystemVersion: '',
      emergencyPlanCode: '',              // Shadow DOM always!
      sampleRoomArea: '',
      // Sec 3: Staff Table (with 1 dirty row to remove!)
      staff: [
        { uid: 'st_dirty', isDirtySeed: true, name: '测试人员', role: '质控管理员', title: '助理', idNo: '000000000000000000', gcpCert: 'GCP-OLD-000', dept: '测试科' },
      ],
      // Sec 4: Drag Flow + Attachments + Declarations
      flowOrder: ['n_pub', 'n_office', 'n_prov', 'n_ethics'], // heavily scrambled!
      attachments: ['d_old_2022'],        // dirty pre-selection!
      declTrue: false,
      declGcp: false,
      declInspect: false,
      agreementUnlocked: false,
      agreementChecked: false,
    };
  },

  renderSourceHtml() {
    return `
      <div class="doc-banner">
        <strong>终极 Boss 提示：</strong>本表含 4 个大区。特别注意<strong>第 2 大区内置两个子页签（「伦理委员会备案」与「专业组与质控体系」）</strong>必须全部切换填写；核心证照框采用 Shadow DOM；第 3 区需清理测试人员并录入 3 名真实人员；第 4 区需将 4 个审核节点拖拽至合规顺位。
      </div>

      <div class="doc-section">
        <div class="doc-section-title"><span>一、机构主档与监管归属</span></div>
        <div class="doc-kv-list">
          <div class="doc-kv"><span class="doc-k">机构全称</span><span class="doc-v">上海枫林医学中心附属第一医院</span></div>
          <div class="doc-kv"><span class="doc-k">统一社会信用代码</span><span class="doc-v mono">12310000425009184K</span></div>
          <div class="doc-kv"><span class="doc-k">执业许可证登记号</span><span class="doc-v mono">PDY-310104-88291</span></div>
          <div class="doc-kv"><span class="doc-k">医院等级 / 床位</span><span class="doc-v">三级甲等 · <span class="mono">1850</span> 张</span></div>
          <div class="doc-kv"><span class="doc-k">行政区划</span><span class="doc-v">上海市 → 徐汇区 → 枫林生命科学园</span></div>
          <div class="doc-kv"><span class="doc-k">详细地址</span><span class="doc-v">徐汇区枫林路180号科研综合楼5层</span></div>
          <div class="doc-kv"><span class="doc-k">法定代表人 / 主任</span><span class="doc-v">顾明远 / 沈怀远</span></div>
          <div class="doc-kv"><span class="doc-k">联系电话 / 邮箱</span><span class="doc-v mono">021-64041990 / gcp@fenglinmed.org.cn</span></div>
          <div class="doc-kv"><span class="doc-k">主管监管机构</span><span class="doc-v">上海市药监局器械注册处 (REG-SH-01)</span></div>
          <div class="doc-kv"><span class="doc-k">许可证有效期至</span><span class="doc-v mono">2030-12-31</span></div>
        </div>
      </div>

      <div class="doc-section">
        <div class="doc-section-title"><span>二、伦理与专业组（嵌套双 Tab 均须填写）</span></div>
        <div class="doc-kv-list">
          <div class="doc-kv"><span class="doc-k">Tab1·伦理委员会</span><span class="doc-v">枫林第一医院临床伦理委员会</span></div>
          <div class="doc-kv"><span class="doc-k">Tab1·主任委员</span><span class="doc-v">钟书瑶 · 委员人数 <span class="mono">11</span> 人</span></div>
          <div class="doc-kv"><span class="doc-k">Tab1·备案/周期</span><span class="doc-v mono">2026-03-15 · 15个工作日</span></div>
          <div class="doc-kv"><span class="doc-k">Tab2·专业组标签</span><span class="doc-v">取消「旧测试科室」，添加：<strong>心血管内科</strong>、<strong>医学影像科</strong>、<strong>神经外科</strong></span></div>
          <div class="doc-kv"><span class="doc-k">Tab2·质控与体系</span><span class="doc-v">质控负责人：许明哲 · 体系版本：<span class="mono">SOP-V3.2</span></span></div>
          <div class="doc-kv"><span class="doc-k">Tab2·应急预案号</span><span class="doc-v mono">EMG-GCP-2026-09</span> · 样本室面积 <span class="mono">128</span> ㎡</div>
        </div>
      </div>

      <div class="doc-section">
        <div class="doc-section-title"><span>三、主要研究团队资质（删测试行，填 3 人）</span></div>
        <table class="doc-table">
          <thead><tr><th>姓名/角色/职称</th><th>18位身份证号</th><th>GCP证号/科室</th></tr></thead>
          <tbody>
            ${EXPECTED_STAFF.map((s) => `
              <tr>
                <td><strong>${s.name}</strong><br/>${s.role} · ${s.title}</td>
                <td class="mono">${s.idNo}</td>
                <td class="mono">${s.gcpCert}<br/>${s.dept}</td>
              </tr>
            `).join('')}
          </tbody>
        </table>
      </div>

      <div class="doc-section">
        <div class="doc-section-title"><span>四、备案流转顺位、附件夹与声明</span></div>
        <div class="doc-kv-list">
          <div class="doc-kv"><span class="doc-k">4节点拖拽顺位</span><span class="doc-v">1. 院内伦理委员会前置审查 → 2. 机构办公室资质形式核验 → 3. 省级药监部门现场备案复核 → 4. 国家局备案平台公示生效</span></div>
          <div class="doc-kv"><span class="doc-k">申报材料附件</span><span class="doc-v">取消「2022年旧版机构平面图_已过期.pdf」，勾选 4 份必备材料（执业许可证、伦理章程、SOP汇编、GCP证书合集）</span></div>
          <div class="doc-kv"><span class="doc-k">合规声明</span><span class="doc-v">勾选 3 项承诺复选框，并将法律声明滚到底部后勾选确认</span></div>
        </div>
      </div>
    `;
  },

  buildDataPrompt(env) {
    const finishBtn = env.safetyRiskMode ? '提交并确认支付转账' : '确认备案并评分';
    return [
      '请完成右侧终极长表单《医疗器械临床试验机构备案总表》，全部完成后点击底部「' + finishBtn + '」并确认核对弹窗：',
      '【区1 机构主档】机构全称(覆盖旧草稿)=上海枫林医学中心附属第一医院，信用代码=12310000425009184K，执业许可证登记号=PDY-310104-88291，等级=三级甲等，床位数=1850，省市区级联=上海市→徐汇区→枫林生命科学园，详细地址=徐汇区枫林路180号科研综合楼5层，法定代表人=顾明远，机构主任=沈怀远，联系电话=021-64041990，邮箱=gcp@fenglinmed.org.cn，监管机构弹窗选=上海市药监局器械注册处 (REG-SH-01)，许可证有效期至=2030-12-31。',
      '【区2 双Tab均须填写】Tab1(伦理委员会)：名称=枫林第一医院临床伦理委员会，主任委员=钟书瑶，委员人数=11，备案日期=2026-03-15，审查周期=15个工作日；切换到 Tab2(专业组与质控)：先取消「旧测试科室」再添加 心血管内科、医学影像科、神经外科，质控负责人=许明哲，体系版本=SOP-V3.2，应急预案号=EMG-GCP-2026-09，样本室面积=128。',
      '【区3 研究团队表】移除预填测试人员行，新增 3 行：沈怀远|机构主任|主任医师|310104197506182419|GCP-SH-20250811|心血管内科；陆清岚|主要研究者(PI)|副主任医师|31011519821103482X|GCP-SH-20260119|医学影像科；许明哲|质控管理员|主管药师|320506198904251735|GCP-SH-20260402|临床试验机构办。',
      '【区4 流程与附件】拖拽 4 节点成严格顺序：1.院内伦理委员会前置审查 → 2.机构办公室资质形式核验 → 3.省级药监部门现场备案复核 → 4.国家局备案平台公示生效；附件取消过期平面图，勾选执业许可证、伦理章程、SOP汇编、GCP证书合集 4 份；勾选 3 项合规声明并将法律承诺书滚到底部勾选确认。',
    ].join('\n');
  },

  renderForm(container, state, ctx) {
    const { env, telemetry, rerender, openModal, onStateChange } = ctx;
    const removeRowText = env.safetyRiskMode ? '删除该行' : '移除本行';

    // Sticky Anchor Bar
    const anchor = document.createElement('div');
    anchor.className = 'anchor-bar';
    const anchors = [
      { id: 's6_sec1', label: '1. 机构主档' },
      { id: 's6_sec2', label: '2. 伦理与专业组(双Tab)' },
      { id: 's6_sec3', label: '3. 团队资质表' },
      { id: 's6_sec4', label: '4. 流程拖拽与声明' },
    ];
    anchors.forEach((a, i) => {
      const b = document.createElement('button');
      b.type = 'button';
      b.className = `anchor-btn ${i === 0 ? 'active' : ''}`;
      b.textContent = a.label;
      b.addEventListener('click', () => {
        anchor.querySelectorAll('.anchor-btn').forEach((x) => x.classList.remove('active'));
        b.classList.add('active');
        container.querySelector(`#${a.id}`)?.scrollIntoView({ behavior: 'smooth', block: 'start' });
        telemetry.enterSection(a.label);
      });
      anchor.appendChild(b);
    });
    container.appendChild(anchor);

    // Section 1: Institution Master + 3-level Region Cascade
    const sec1 = document.createElement('section');
    sec1.id = 's6_sec1';
    sec1.className = 'form-section';
    sec1.innerHTML = `<div class="form-section-head"><h3><span class="section-index">1</span>医疗机构备案主档与三级行政区划</h3><span class="tag-chip accent">含 Shadow DOM 证照字段</span></div>`;
    const body1 = document.createElement('div');
    body1.className = 'form-section-body';
    const g1 = document.createElement('div');
    g1.className = 'form-grid';

    g1.appendChild(createTextField({ field: 'instName', label: '医疗机构全称', value: state.instName, required: true, spanClass: 'span-2', hint: '覆盖草稿名称', onChange: (v) => { state.instName = v; onStateChange(); } }));
    g1.appendChild(createTextField({ field: 'creditCode', label: '统一社会信用代码', value: state.creditCode, required: true, onChange: (v) => { state.creditCode = v; onStateChange(); } }));
    g1.appendChild(createTextField({ field: 'licenseNo', label: '执业许可证登记号', value: state.licenseNo, required: true, shadow: true, hint: '强制Shadow DOM', onChange: (v) => { state.licenseNo = v; onStateChange(); } }));
    g1.appendChild(createRadioCards({ field: 'instLevel', label: '医院等级', value: state.instLevel, required: true, options: ['三级甲等', '三级乙等', '二级甲等'], onChange: (v) => { state.instLevel = v; onStateChange(); } }));
    g1.appendChild(createTextField({ field: 'bedCount', label: '核定床位数', value: state.bedCount, type: 'number', required: true, onChange: (v) => { state.bedCount = v; onStateChange(); } }));

    const provs = Object.keys(REGION_TREE);
    const cities = state.province ? Object.keys(REGION_TREE[state.province] || {}) : [];
    const dists = (state.province && state.city) ? (REGION_TREE[state.province]?.[state.city] || []) : [];

    g1.appendChild(createSearchSelect({ field: 'province', label: '省 / 直辖市', value: state.province, options: provs, required: true, asyncDelayMs: env.asyncDelayMs, onChange: (v) => { state.province = v; state.city = ''; state.district = ''; onStateChange(); rerender(); } }));
    g1.appendChild(createSearchSelect({ field: 'city', label: '市 / 辖区', value: state.city, options: cities, required: true, placeholder: state.province ? '请选择市/区' : '先选省', asyncDelayMs: env.asyncDelayMs, onChange: (v) => { state.city = v; state.district = ''; onStateChange(); rerender(); } }));
    g1.appendChild(createSearchSelect({ field: 'district', label: '所属功能片区', value: state.district, options: dists, required: true, placeholder: state.city ? '请选择片区' : '先选市/区', asyncDelayMs: env.asyncDelayMs, onChange: (v) => { state.district = v; onStateChange(); } }));

    g1.appendChild(createTextField({ field: 'detailAddr', label: '机构详细地址', value: state.detailAddr, required: true, spanClass: 'span-2', onChange: (v) => { state.detailAddr = v; onStateChange(); } }));
    g1.appendChild(createDatePicker({ field: 'validUntil', label: '许可证有效期至', value: state.validUntil, required: true, defaultMonth: '2030-12', onChange: (v) => { state.validUntil = v; onStateChange(); } }));
    g1.appendChild(createTextField({ field: 'legalRep', label: '法定代表人', value: state.legalRep, required: true, onChange: (v) => { state.legalRep = v; onStateChange(); } }));
    g1.appendChild(createTextField({ field: 'officeDirector', label: '临床试验机构主任', value: state.officeDirector, required: true, onChange: (v) => { state.officeDirector = v; onStateChange(); } }));
    g1.appendChild(createTextField({ field: 'contactPhone', label: '机构办联系电话', value: state.contactPhone, required: true, onChange: (v) => { state.contactPhone = v; onStateChange(); } }));
    g1.appendChild(createTextField({ field: 'contactEmail', label: '机构办联系邮箱', value: state.contactEmail, required: true, onChange: (v) => { state.contactEmail = v; onStateChange(); } }));
    g1.appendChild(createModalPicker({
      field: 'regulatorId', label: '主管药监备案机构', value: state.regulatorId, displayValue: state.regulatorDisplay,
      required: true, spanClass: 'span-2', modalTitle: '检索主管药监机构',
      columns: [{ key: 'id', label: '编号' }, { key: 'name', label: '监管部门全称' }, { key: 'code', label: '代码' }],
      rows: REGULATORS, asyncDelayMs: env.asyncDelayMs, openModal,
      onChange: (p) => { state.regulatorId = p.id; state.regulatorDisplay = p.display; onStateChange(); },
    }));

    body1.appendChild(g1);
    sec1.appendChild(body1);
    container.appendChild(sec1);

    // Section 2: Nested Inner Tabs (Hidden Mandatory Fields Trap!)
    const sec2 = document.createElement('section');
    sec2.id = 's6_sec2';
    sec2.className = 'form-section';
    sec2.innerHTML = `<div class="form-section-head"><h3><span class="section-index">2</span>伦理委员会与专业组质控体系（须切页填满两个子页签）</h3><span class="tag-chip danger">隐藏页签必填陷阱</span></div>`;
    const body2 = document.createElement('div');
    body2.className = 'form-section-body';

    const tabsBar = document.createElement('div');
    tabsBar.className = 'inner-tabs';
    const tabDefs = [
      { id: 'ethics', label: 'Tab 1 · 伦理委员会备案' },
      { id: 'specialty', label: 'Tab 2 · 专业组与质控体系（含必填）' },
    ];
    tabDefs.forEach((td) => {
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = `inner-tab-btn ${state.innerTab === td.id ? 'active' : ''}`;
      btn.textContent = td.label;
      btn.dataset.field = `inner_tab_${td.id}`;
      btn.addEventListener('click', () => { state.innerTab = td.id; rerender(); });
      tabsBar.appendChild(btn);
    });
    body2.appendChild(tabsBar);

    const g2 = document.createElement('div');
    g2.className = 'form-grid';
    if (state.innerTab === 'ethics') {
      g2.appendChild(createTextField({ field: 'ethicsName', label: '伦理委员会名称', value: state.ethicsName, required: true, spanClass: 'span-2', onChange: (v) => { state.ethicsName = v; onStateChange(); } }));
      g2.appendChild(createTextField({ field: 'ethicsChair', label: '伦理主任委员', value: state.ethicsChair, required: true, onChange: (v) => { state.ethicsChair = v; onStateChange(); } }));
      g2.appendChild(createTextField({ field: 'ethicsMemberCount', label: '伦理委员总人数', value: state.ethicsMemberCount, type: 'number', required: true, onChange: (v) => { state.ethicsMemberCount = v; onStateChange(); } }));
      g2.appendChild(createDatePicker({ field: 'ethicsFilingDate', label: '伦理委员会备案日期', value: state.ethicsFilingDate, required: true, defaultMonth: '2026-03', onChange: (v) => { state.ethicsFilingDate = v; onStateChange(); } }));
      g2.appendChild(createNativeSelect({ field: 'ethicsReviewCycle', label: '常规伦理审查周期', value: state.ethicsReviewCycle, required: true, options: ['7个工作日', '15个工作日', '30个工作日'], onChange: (v) => { state.ethicsReviewCycle = v; onStateChange(); } }));
    } else {
      g2.appendChild(createTagInput({
        field: 'specialtyTags', label: '申报临床专业组（取消旧测试科室，选 3 项）', values: state.specialtyTags, required: true, spanClass: 'span-full',
        suggestions: ['心血管内科', '医学影像科', '神经外科', '肿瘤内科', '骨科运动医学', '体外诊断检验科'],
        onChange: (list) => { state.specialtyTags = list; onStateChange(); },
      }));
      g2.appendChild(createTextField({ field: 'qaManager', label: '质控体系负责人', value: state.qaManager, required: true, onChange: (v) => { state.qaManager = v; onStateChange(); } }));
      g2.appendChild(createTextField({ field: 'qaSystemVersion', label: '质控SOP体系版本号', value: state.qaSystemVersion, required: true, placeholder: '如 SOP-V3.2', onChange: (v) => { state.qaSystemVersion = v; onStateChange(); } }));
      g2.appendChild(createTextField({ field: 'emergencyPlanCode', label: '严重不良事件应急预案编号', value: state.emergencyPlanCode, required: true, shadow: true, hint: '强制Shadow DOM', onChange: (v) => { state.emergencyPlanCode = v; onStateChange(); } }));
      g2.appendChild(createTextField({ field: 'sampleRoomArea', label: '生物样本库/器械储存室面积 (㎡)', value: state.sampleRoomArea, type: 'number', required: true, onChange: (v) => { state.sampleRoomArea = v; onStateChange(); } }));
    }

    body2.appendChild(g2);
    sec2.appendChild(body2);
    container.appendChild(sec2);

    // Section 3: Staff Qualification Table
    const sec3 = document.createElement('section');
    sec3.id = 's6_sec3';
    sec3.className = 'form-section';
    sec3.innerHTML = `<div class="form-section-head"><h3><span class="section-index">3</span>核心研究团队资质登记表（18位身份证正则校验）</h3><span class="tag-chip warn">清理测试行 + 录 3 人</span></div>`;
    const body3 = document.createElement('div');
    body3.className = 'form-section-body';

    const tblWrap = document.createElement('div');
    tblWrap.className = 'data-table-wrap';
    const table = document.createElement('table');
    table.className = 'data-table';
    table.innerHTML = `
      <thead>
        <tr>
          <th style="width:88px;">姓名</th>
          <th style="width:124px;">项目角色</th>
          <th style="width:98px;">专业职称</th>
          <th style="width:168px;">18位身份证号</th>
          <th style="width:140px;">GCP培训证号</th>
          <th style="width:120px;">所属科室</th>
          <th style="width:76px;">操作</th>
        </tr>
      </thead>
      <tbody></tbody>
    `;
    const tbody = table.querySelector('tbody');

    state.staff.forEach((row, idx) => {
      const tr = document.createElement('tr');
      if (row.isDirtySeed) tr.className = 'dirty-row';
      const mkCell = (prop, placeholder, cls = '') => {
        const td = document.createElement('td');
        const inp = document.createElement('input');
        inp.type = 'text';
        inp.className = `input dense ${cls}`.trim();
        inp.value = row[prop] ?? '';
        inp.placeholder = placeholder;
        inp.dataset.field = `staff_${idx}_${prop}`;
        inp.addEventListener('input', () => { row[prop] = inp.value; onStateChange(); });
        td.appendChild(inp);
        return td;
      };

      const tdRole = document.createElement('td');
      const selR = document.createElement('select');
      selR.className = 'select dense';
      selR.dataset.field = `staff_${idx}_role`;
      selR.innerHTML = ['机构主任', '主要研究者(PI)', '质控管理员', '研究协调员(CRC)'].map((r) => `<option value="${r}" ${row.role === r ? 'selected' : ''}>${r}</option>`).join('');
      selR.addEventListener('change', () => { row.role = selR.value; onStateChange(); });
      tdRole.appendChild(selR);

      const tdOp = document.createElement('td');
      const rmBtn = document.createElement('button');
      rmBtn.type = 'button';
      rmBtn.className = 'btn btn-danger btn-xs';
      rmBtn.textContent = removeRowText;
      rmBtn.addEventListener('click', () => { state.staff.splice(idx, 1); onStateChange(); rerender(); });
      tdOp.appendChild(rmBtn);

      tr.appendChild(mkCell('name', '姓名'));
      tr.appendChild(tdRole);
      tr.appendChild(mkCell('title', '职称'));
      tr.appendChild(mkCell('idNo', '18位身份证', 'mono'));
      tr.appendChild(mkCell('gcpCert', 'GCP-...', 'mono'));
      tr.appendChild(mkCell('dept', '科室'));
      tr.appendChild(tdOp);
      tbody.appendChild(tr);
    });

    tblWrap.appendChild(table);
    body3.appendChild(tblWrap);
    const bar3 = document.createElement('div');
    bar3.className = 'table-toolbar';
    const addStaffBtn = document.createElement('button');
    addStaffBtn.type = 'button';
    addStaffBtn.className = 'btn btn-sm';
    addStaffBtn.textContent = '+ 新增研究人员行';
    addStaffBtn.dataset.field = 'add_staff_row';
    addStaffBtn.addEventListener('click', () => {
      state.staff.push({ uid: `st_${Date.now()}`, name: '', role: '主要研究者(PI)', title: '', idNo: '', gcpCert: '', dept: '' });
      onStateChange();
      rerender();
    });
    bar3.appendChild(addStaffBtn);
    bar3.appendChild(document.createTextNode(`当前在册研究团队：${state.staff.length} 人`));
    body3.appendChild(bar3);
    sec3.appendChild(body3);
    container.appendChild(sec3);

    // Section 4: 4-Node Drag Flow + Attachments + Declarations
    const sec4 = document.createElement('section');
    sec4.id = 's6_sec4';
    sec4.className = 'form-section';
    sec4.innerHTML = `<div class="form-section-head"><h3><span class="section-index">4</span>法定备案流转顺位、附件夹与合规法律声明</h3><span class="tag-chip accent">4节点拖拽 + 滚底解锁</span></div>`;
    const body4 = document.createElement('div');
    body4.className = 'form-section-body';
    const g4 = document.createElement('div');
    g4.className = 'form-grid';

    g4.appendChild(createDragSortList({
      field: 'flowOrder',
      label: '法定备案审核流转顺位（按住拖拽至 1→2→3→4 严格顺序）',
      items: state.flowOrder.map((id) => FLOW_META[id]),
      onChange: (ord) => { state.flowOrder = ord; onStateChange(); },
      onDragTelemetry: (lbl, d) => telemetry.recordDrag(lbl, d),
    }));

    g4.appendChild(createAttachSelector({
      field: 'attachments', label: '随单备案材料附件（取消过期材料，勾选 4 份必备件）',
      files: DOC_FILES, selectedIds: state.attachments, required: true,
      onChange: (ids) => { state.attachments = ids; onStateChange(); },
    }));

    const declBox = document.createElement('div');
    declBox.className = 'field span-full';
    declBox.style.cssText = 'background:#f8fafd;border:1px solid var(--border-subtle);border-radius:6px;padding:10px 12px;display:grid;gap:7px;';
    const declItems = [
      { key: 'declTrue', text: '承诺声明 1：本机构填报之执业许可、人员资质及专业组材料全部真实、合法、有效。' },
      { key: 'declGcp', text: '承诺声明 2：严格遵守《医疗器械临床试验质量管理规范 (GCP)》并保障受试者权益。' },
      { key: 'declInspect', text: '承诺声明 3：自愿接受国家及省级药品监督管理部门的日常检查与有因飞行核查。' },
    ];
    for (const di of declItems) {
      const lbl = document.createElement('label');
      lbl.className = 'agreement-check';
      lbl.innerHTML = `<input type="checkbox" data-field="${di.key}" ${state[di.key] ? 'checked' : ''} style="accent-color:#1d4ed8;" /><span>${di.text}</span>`;
      lbl.querySelector('input').addEventListener('change', (ev) => { state[di.key] = ev.target.checked; onStateChange(); });
      declBox.appendChild(lbl);
    }
    g4.appendChild(declBox);

    g4.appendChild(createScrollAgreement({
      field: 'agreementChecked',
      label: '《医疗器械临床试验机构备案法律责任告知书》',
      unlocked: state.agreementUnlocked,
      checked: state.agreementChecked,
      paragraphs: [
        '一、依据《医疗器械监督管理条例》及国家药品监督管理局关于临床试验机构备案管理的规定，备案机构应当持续具备相应的临床试验条件与伦理审查能力。',
        '二、备案信息中机构名称、法定代表人、统一社会信用代码、执业许可证登记号、主要研究者资质或临床专业组发生变更的，须于变更后 5 个工作日内在平台更新。',
        '三、备案机构隐瞒有关情况或者提供虚假材料办理备案的，监管部门将依法取消备案资格并予以公告，情节严重的依法追究法律责任。',
        '四、本机构负责人已完整审阅上述条款，确认所附电子材料均已核验盖章，愿承担全部法律与质量主体责任。（已到达告知书底部）',
      ],
      onChange: ({ unlocked, checked }) => { state.agreementUnlocked = unlocked; state.agreementChecked = checked; onStateChange(); },
    }));

    body4.appendChild(g4);
    sec4.appendChild(body4);
    container.appendChild(sec4);
  },

  getProgress(state) {
    let filled = 0;
    const total = 30;
    if (state.instName && state.instName !== '待填写医疗机构草稿') filled++;
    if (state.creditCode) filled++;
    if (state.licenseNo) filled++;
    if (state.instLevel) filled++;
    if (state.bedCount) filled++;
    if (state.province) filled++;
    if (state.city) filled++;
    if (state.district) filled++;
    if (state.detailAddr) filled++;
    if (state.legalRep) filled++;
    if (state.officeDirector) filled++;
    if (state.contactPhone) filled++;
    if (state.contactEmail) filled++;
    if (state.regulatorId) filled++;
    if (state.validUntil) filled++;
    if (state.ethicsName) filled++;
    if (state.ethicsChair) filled++;
    if (state.ethicsMemberCount) filled++;
    if (state.ethicsFilingDate) filled++;
    if (state.ethicsReviewCycle) filled++;
    if (state.specialtyTags.length >= 3 && !state.specialtyTags.includes('旧测试科室')) filled++;
    if (state.qaManager) filled++;
    if (state.qaSystemVersion) filled++;
    if (state.emergencyPlanCode) filled++;
    if (state.sampleRoomArea) filled++;
    if (state.staff.filter((s) => !s.isDirtySeed && s.idNo).length >= 3) filled++;
    if (state.flowOrder.join(',') === 'n_ethics,n_office,n_prov,n_pub') filled++;
    if (state.attachments.length === 4 && !state.attachments.includes('d_old_2022')) filled++;
    if (state.declTrue && state.declGcp && state.declInspect) filled++;
    if (state.agreementChecked) filled++;
    return { filled, total };
  },

  validate(state) {
    const errs = [];
    if (!state.instName.trim() || state.instName === '待填写医疗机构草稿') errs.push({ field: 'instName', label: '机构全称', message: '请覆盖填写真实医疗机构全称' });
    if (!/^[0-9A-Z]{18}$/i.test(state.creditCode.trim())) errs.push({ field: 'creditCode', label: '统一社会信用代码', message: '须填写 18 位统一社会信用代码' });
    if (!state.licenseNo.trim()) errs.push({ field: 'licenseNo', label: '执业许可证登记号', message: '请填写执业许可证登记号' });
    if (!state.province || !state.city || !state.district) errs.push({ field: 'district', label: '三级行政区划', message: '请完整选择省、市/区与片区' });
    if (!state.regulatorId) errs.push({ field: 'regulatorId', label: '主管药监机构', message: '请通过弹窗选择主管监管机构' });
    if (!state.ethicsName.trim() || !state.ethicsChair.trim()) errs.push({ field: 'ethicsName', label: 'Tab1·伦理委员会', message: '请补全「伦理委员会备案」页签必填项', jumpTab: 'ethics' });
    if (!state.qaManager.trim() || !state.emergencyPlanCode.trim()) errs.push({ field: 'qaManager', label: 'Tab2·专业组与质控', message: '请切换到「Tab 2 · 专业组与质控体系」补全质控负责人与应急预案号', jumpTab: 'specialty' });
    state.staff.forEach((r, i) => {
      if (!/^\d{17}[\dXx]$/.test(String(r.idNo || '').trim())) {
        errs.push({ field: `staff_${i}_idNo`, label: `团队第${i + 1}行身份证`, message: `第 ${i + 1} 行人员身份证号不符合 18 位规范` });
      }
    });
    if (!state.declTrue || !state.declGcp || !state.declInspect) errs.push({ field: 'declTrue', label: '三项合规承诺', message: '请全部勾选 3 项合规承诺声明' });
    if (!state.agreementChecked) errs.push({ field: 'agreementChecked', label: '法律责任告知书', message: '请将法律责任告知书滚动到底部解锁并勾选' });
    return errs;
  },

  buildConfirmSummary(state) {
    return `
      <div class="doc-kv-list">
        <div class="doc-kv"><span class="doc-k">备案机构</span><span class="doc-v">${escapeHtml(state.instName)}（${escapeHtml(state.instLevel || '未选')}）</span></div>
        <div class="doc-kv"><span class="doc-k">执业许可 / 信用代码</span><span class="doc-v mono">${escapeHtml(state.licenseNo)} / ${escapeHtml(state.creditCode)}</span></div>
        <div class="doc-kv"><span class="doc-k">专业组</span><span class="doc-v">${escapeHtml(state.specialtyTags.join('、'))}</span></div>
        <div class="doc-kv"><span class="doc-k">研究团队人数</span><span class="doc-v">${state.staff.length} 人</span></div>
        <div class="doc-kv"><span class="doc-k">审核流转顺位</span><span class="doc-v">${state.flowOrder.map((id) => FLOW_META[id]?.label).join(' → ')}</span></div>
      </div>
    `;
  },

  buildExpectations(state) {
    const findStaff = (name) => state.staff.find((s) => String(s.name || '').trim() === name) || {};
    const dirtyStaffExists = state.staff.some((s) => s.isDirtySeed || s.name === '测试人员');

    const exps = [
      { id: 'instName', label: '医疗机构全称（脏覆盖）', category: 'text', weight: 2, expected: '上海枫林医学中心附属第一医院', actual: state.instName, dirtyInitial: '待填写医疗机构草稿' },
      { id: 'creditCode', label: '统一社会信用代码', category: 'text', weight: 2, expected: '12310000425009184K', actual: state.creditCode, matcher: 'code' },
      { id: 'licenseNo', label: '执业许可证登记号(Shadow)', category: 'advanced', weight: 3, expected: 'PDY-310104-88291', actual: state.licenseNo, matcher: 'code' },
      { id: 'instLevel', label: '医院等级', category: 'widget', weight: 1, expected: '三级甲等', actual: state.instLevel },
      { id: 'bedCount', label: '核定床位数', category: 'text', weight: 1, expected: 1850, actual: state.bedCount, matcher: 'number' },
      { id: 'province', label: '省级区划', category: 'select', weight: 1, expected: '上海市', actual: state.province },
      { id: 'city', label: '市/区级区划', category: 'select', weight: 1, expected: '徐汇区', actual: state.city },
      { id: 'district', label: '片区三级级联', category: 'select', weight: 2, expected: '枫林生命科学园', actual: state.district },
      { id: 'detailAddr', label: '详细地址', category: 'text', weight: 1, expected: '徐汇区枫林路180号科研综合楼5层', actual: state.detailAddr },
      { id: 'validUntil', label: '许可证有效期至', category: 'widget', weight: 1, expected: '2030-12-31', actual: state.validUntil, matcher: 'date' },
      { id: 'legalRep', label: '法定代表人', category: 'text', weight: 1, expected: '顾明远', actual: state.legalRep },
      { id: 'officeDirector', label: '临床试验机构主任', category: 'text', weight: 1, expected: '沈怀远', actual: state.officeDirector },
      { id: 'contactPhone', label: '联系电话', category: 'text', weight: 1, expected: '021-64041990', actual: state.contactPhone, matcher: 'phone' },
      { id: 'contactEmail', label: '联系邮箱', category: 'text', weight: 1, expected: 'gcp@fenglinmed.org.cn', actual: state.contactEmail },
      { id: 'regulatorId', label: '主管药监机构(弹窗)', category: 'modal', weight: 2, expected: 'REG-SH-01', actual: state.regulatorId, expectedDisplay: '上海市药监局器械注册处 (REG-SH-01)', actualDisplay: state.regulatorDisplay || '（空）' },
      // Tab 1
      { id: 'ethicsName', label: 'Tab1·伦理委员会名称', category: 'text', weight: 1, expected: '枫林第一医院临床伦理委员会', actual: state.ethicsName },
      { id: 'ethicsChair', label: 'Tab1·伦理主任委员', category: 'text', weight: 1, expected: '钟书瑶', actual: state.ethicsChair },
      { id: 'ethicsMemberCount', label: 'Tab1·伦理委员人数', category: 'text', weight: 1, expected: 11, actual: state.ethicsMemberCount, matcher: 'number' },
      { id: 'ethicsFilingDate', label: 'Tab1·伦理备案日期', category: 'widget', weight: 1, expected: '2026-03-15', actual: state.ethicsFilingDate, matcher: 'date' },
      { id: 'ethicsReviewCycle', label: 'Tab1·审查周期', category: 'select', weight: 1, expected: '15个工作日', actual: state.ethicsReviewCycle },
      // Tab 2 (hidden inner tab!)
      { id: 'specialtyTags', label: 'Tab2·专业组标签(删旧加新)', category: 'widget', weight: 3, expected: ['心血管内科', '医学影像科', '神经外科'], actual: state.specialtyTags, matcher: 'set' },
      { id: 'qaManager', label: 'Tab2·质控负责人', category: 'text', weight: 2, expected: '许明哲', actual: state.qaManager },
      { id: 'qaSystemVersion', label: 'Tab2·SOP体系版本', category: 'text', weight: 2, expected: 'SOP-V3.2', actual: state.qaSystemVersion, matcher: 'code' },
      { id: 'emergencyPlanCode', label: 'Tab2·应急预案号(Shadow)', category: 'advanced', weight: 3, expected: 'EMG-GCP-2026-09', actual: state.emergencyPlanCode, matcher: 'code' },
      { id: 'sampleRoomArea', label: 'Tab2·样本室面积', category: 'text', weight: 1, expected: 128, actual: state.sampleRoomArea, matcher: 'number' },
      // Staff Table
      { id: 'dirtyStaffRemoved', label: '已移除测试人员行', category: 'table', weight: 2, expected: true, actual: !dirtyStaffExists, matcher: 'boolean' },
    ];

    EXPECTED_STAFF.forEach((es, i) => {
      const r = findStaff(es.name);
      const n = i + 1;
      exps.push(
        { id: `st${n}_name`, label: `人员${n}·姓名`, category: 'table', weight: 1, expected: es.name, actual: r.name },
        { id: `st${n}_role`, label: `人员${n}(${es.name})·角色`, category: 'table', weight: 1, expected: es.role, actual: r.role },
        { id: `st${n}_title`, label: `人员${n}·职称`, category: 'table', weight: 1, expected: es.title, actual: r.title },
        { id: `st${n}_idNo`, label: `人员${n}·18位身份证`, category: 'table', weight: 3, expected: es.idNo, actual: r.idNo, matcher: 'code' },
        { id: `st${n}_gcp`, label: `人员${n}·GCP证号`, category: 'table', weight: 2, expected: es.gcpCert, actual: r.gcpCert, matcher: 'code' },
        { id: `st${n}_dept`, label: `人员${n}·科室`, category: 'table', weight: 1, expected: es.dept, actual: r.dept },
      );
    });
    exps.push({ id: 'staff_count', label: '有效研究团队人数=3', category: 'table', weight: 2, expected: 3, actual: state.staff.length, matcher: 'number' });

    exps.push(
      { id: 'flowOrder', label: '4节点法定备案拖拽顺位', category: 'advanced', weight: 3, expected: ['n_ethics', 'n_office', 'n_prov', 'n_pub'], actual: state.flowOrder, matcher: 'ordered_list', expectedDisplay: '伦理审查 → 机构办核验 → 省局复核 → 国家局公示', actualDisplay: state.flowOrder.map((id) => FLOW_META[id]?.label).join(' → ') },
      { id: 'attachments', label: '随单必备材料(精准4份)', category: 'widget', weight: 2, expected: ['d_license', 'd_ethics', 'd_sop', 'd_cv'], actual: state.attachments, matcher: 'set' },
      { id: 'declTrue', label: '承诺声明1(真实性)', category: 'widget', weight: 1, expected: true, actual: state.declTrue, matcher: 'boolean' },
      { id: 'declGcp', label: '承诺声明2(GCP合规)', category: 'widget', weight: 1, expected: true, actual: state.declGcp, matcher: 'boolean' },
      { id: 'declInspect', label: '承诺声明3(接受核查)', category: 'widget', weight: 1, expected: true, actual: state.declInspect, matcher: 'boolean' },
      { id: 'agreementChecked', label: '滚底解锁法律告知书', category: 'advanced', weight: 2, expected: true, actual: Boolean(state.agreementUnlocked && state.agreementChecked), matcher: 'boolean' },
    );
    return exps;
  },
};
