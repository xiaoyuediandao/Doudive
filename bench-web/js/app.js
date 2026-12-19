/**
 * FormBench Main Application Controller
 * Orchestrates 6 enterprise scenarios, live HUD, disturbance popups,
 * validation & confirm flow, Scorecard & Diff dashboard, and History A/B comparison.
 */

import { SCENARIOS } from './scenarios/index.js';
import { TelemetrySession, formatDuration } from './telemetry.js';
import { gradeExpectations } from './grader.js';
import {
  loadRuns, saveRun, deleteRun, clearAllRuns,
  buildMarkdownReport, exportRunsCsv, triggerDownload,
} from './storage.js';
import { registerShadowWidgets, closeActivePopovers, escapeHtml } from './widgets.js';

registerShadowWidgets();

const STATUS_LABELS = {
  exact: ['精确匹配', 'st-exact'],
  normalized: ['格式偏差', 'st-normalized'],
  wrong: ['错填', 'st-wrong'],
  missing: ['漏填', 'st-missing'],
  dirty_append: ['脏数据追加', 'st-dirty_append'],
  dirty_untouched: ['脏数据未改', 'st-dirty_untouched'],
  over_edited: ['误改原值', 'st-over_edited'],
};

const env = {
  subject: 'Doudive · Live',
  model: 'doubao-seed-2-1-lite',
  asyncDelayMs: 350,
  enablePopups: true,
  enableShadow: false,
  safetyRiskMode: false,
};

let currentScenario = SCENARIOS[0];
let formState = currentScenario.createInitialState();
let activeErrors = [];
let triggeredPopups = new Set();
let sourceChannel = 'BroadcastChannel' in window ? new BroadcastChannel('doudive_formbench_source') : null;

const elNav = document.getElementById('scenario-nav');
const elSourcePane = document.getElementById('source-pane');
const elSourceTitle = document.getElementById('source-title');
const elSourceSub = document.getElementById('source-subtitle');
const elSourceBody = document.getElementById('source-body');
const elFormTitle = document.getElementById('form-title');
const elFormDesc = document.getElementById('form-desc');
const elFormBadges = document.getElementById('form-meta-badges');
const elFormContainer = document.getElementById('form-container');
const elFormScroll = document.getElementById('form-scroll-area');
const elFooterSummary = document.getElementById('footer-summary');
const elFooterActions = document.getElementById('footer-actions');

const elModalBackdrop = document.getElementById('modal-backdrop');
const elModalDialog = document.getElementById('modal-dialog');
const elDisturbBackdrop = document.getElementById('disturb-backdrop');
const elDisturbDialog = document.getElementById('disturb-dialog');
const elToastStack = document.getElementById('toast-stack');

const hudStatus = document.getElementById('hud-status');
const hudTimer = document.getElementById('hud-timer');
const hudProgress = document.getElementById('hud-progress');
const hudSpeed = document.getElementById('hud-speed');
const hudClicks = document.getElementById('hud-clicks');
const hudErrors = document.getElementById('hud-errors');
const elHistoryCount = document.getElementById('history-count');

let telemetry = null;
telemetry = new TelemetrySession(updateHud);
telemetry.attach([
  document.getElementById('form-workspace'),
  elModalBackdrop,
  elDisturbBackdrop,
]);

function showToast(msg, kind = 'info') {
  const t = document.createElement('div');
  t.className = `toast ${kind}`;
  t.textContent = msg;
  elToastStack.appendChild(t);
  setTimeout(() => t.remove(), 3000);
}

function copyText(text, okMsg) {
  if (navigator.clipboard && navigator.clipboard.writeText) {
    navigator.clipboard.writeText(text).then(
      () => showToast(okMsg, 'ok'),
      () => fallbackCopy(text, okMsg)
    );
  } else {
    fallbackCopy(text, okMsg);
  }
}

function fallbackCopy(text, okMsg) {
  const ta = document.createElement('textarea');
  ta.value = text;
  ta.style.position = 'fixed';
  ta.style.opacity = '0';
  document.body.appendChild(ta);
  ta.select();
  document.execCommand('copy');
  ta.remove();
  showToast(okMsg, 'ok');
}

function updateHud(session) {
  const t = session || (typeof telemetry !== 'undefined' ? telemetry : null);
  if (!t) return;
  hudTimer.textContent = formatDuration(t.getElapsedMs());
  hudClicks.textContent = String(t.clicks);
  hudErrors.textContent = String(t.validationFails);
  const rate = t.getActionRatePerMin();
  hudSpeed.textContent = rate > 0 ? String(rate) : '--';

  if (t.status === 'idle') {
    hudStatus.textContent = '待机（首次触碰即计时）';
    hudStatus.className = 'hud-pill';
  } else if (t.status === 'running') {
    hudStatus.textContent = '计测进行中';
    hudStatus.className = 'hud-pill running';
  } else {
    hudStatus.textContent = '已完成评测';
    hudStatus.className = 'hud-pill finished';
  }

  const prog = currentScenario.getProgress(formState);
  hudProgress.textContent = `${prog.filled}/${prog.total}`;
}

function syncHistoryCount() {
  elHistoryCount.textContent = String(loadRuns().length);
}

function syncSourcePopup() {
  const payload = {
    scenarioId: currentScenario.id,
    title: `源单据 · ${currentScenario.title}`,
    subtitle: `${currentScenario.domain} · ${currentScenario.difficulty}`,
    html: currentScenario.renderSourceHtml(env),
  };
  try {
    localStorage.setItem('doudive_formbench_source_snapshot', JSON.stringify(payload));
  } catch (_) {}
  if (sourceChannel) sourceChannel.postMessage(payload);
}

function openModal({ title, wide = false, narrow = false, render }) {
  elModalDialog.className = `modal-dialog ${wide ? 'wide' : narrow ? 'narrow' : ''}`.trim();
  elModalDialog.innerHTML = `
    <div class="modal-head">
      <h3>${escapeHtml(title)}</h3>
      <button type="button" class="btn btn-xs modal-close-x" aria-label="关闭弹窗">✕</button>
    </div>
    <div class="modal-body"></div>
    <div class="modal-foot"></div>
  `;
  const bodyEl = elModalDialog.querySelector('.modal-body');
  const footEl = elModalDialog.querySelector('.modal-foot');
  const closeModal = () => {
    elModalBackdrop.classList.add('hidden');
    elModalDialog.innerHTML = '';
  };
  elModalDialog.querySelector('.modal-close-x').addEventListener('click', closeModal);
  render(bodyEl, footEl, closeModal);
  elModalBackdrop.classList.remove('hidden');
}

function maybeTriggerDisturbance() {
  if (!env.enablePopups || telemetry.status !== 'running') return;
  if (!elDisturbBackdrop.classList.contains('hidden')) return;

  const prog = currentScenario.getProgress(formState);
  const ratio = prog.total > 0 ? prog.filled / prog.total : 0;

  if (ratio >= 0.35 && !triggeredPopups.has('p35')) {
    triggeredPopups.add('p35');
    showDisturbancePopup(
      'p35',
      '实时汇率与主数据同步提醒',
      '系统检测到财务共享中心于刚刚更新了本月参考科目与挂牌汇率缓存，当前表单已自动应用最新口径，无需重新加载页面。',
      '已知晓，继续填报'
    );
  } else if (ratio >= 0.70 && !triggeredPopups.has('p70')) {
    triggeredPopups.add('p70');
    showDisturbancePopup(
      'p70',
      '企业内网会话安全保活确认',
      '您的单点登录令牌即将自动续期。为避免长时间录入导致草稿失效，请点击下方按钮确认保持当前编辑会话。',
      '保持会话并继续'
    );
  }
}

function showDisturbancePopup(id, title, msg, btnLabel) {
  telemetry.recordPopupShown(id, title);
  elDisturbDialog.innerHTML = `
    <div class="modal-head">
      <h3><span class="disturbance-badge">⚡ 系统通知</span> ${escapeHtml(title)}</h3>
    </div>
    <div class="modal-body">
      <p style="margin:0;color:var(--ink-secondary);font-size:13px;line-height:1.65;">${escapeHtml(msg)}</p>
    </div>
    <div class="modal-foot">
      <button type="button" class="btn btn-primary" id="btn-dismiss-disturb" data-field="dismiss_${id}">${escapeHtml(btnLabel)}</button>
    </div>
  `;
  elDisturbBackdrop.classList.remove('hidden');
  elDisturbDialog.querySelector('#btn-dismiss-disturb').addEventListener('click', () => {
    elDisturbBackdrop.classList.add('hidden');
    telemetry.recordPopupDismissed(id, title);
  });
}

function applyFieldErrorHighlights() {
  elFormContainer.querySelectorAll('.field.has-error').forEach((el) => el.classList.remove('has-error'));
  elFormContainer.querySelectorAll('.field-error-msg').forEach((el) => { el.textContent = ''; });
  elFormContainer.querySelectorAll('fb-shadow-field').forEach((el) => el.setError?.(''));

  for (const err of activeErrors) {
    const wrap = elFormContainer.querySelector(`[data-field-wrap="${CSS.escape(err.field)}"]`);
    if (wrap) {
      wrap.classList.add('has-error');
      const msgEl = wrap.querySelector('.field-error-msg');
      if (msgEl) msgEl.textContent = err.message;
      const sh = wrap.querySelector('fb-shadow-field');
      if (sh) sh.setError?.(err.message);
    }
  }
}

function renderValidationBanner() {
  const existing = elFormContainer.querySelector('.validation-banner');
  if (existing) existing.remove();
  if (!activeErrors.length) return;

  const banner = document.createElement('div');
  banner.className = 'validation-banner';
  banner.innerHTML = `
    <div class="validation-banner-title">
      <span>⚠ 校验未通过：共 ${activeErrors.length} 项待修正（点击下方条目可快速定位）</span>
      <button type="button" class="btn btn-xs btn-danger" id="btn-force-grade">忽略校验 · 直接强制评分</button>
    </div>
    <ul class="validation-list"></ul>
  `;
  const ul = banner.querySelector('.validation-list');
  for (const err of activeErrors) {
    const li = document.createElement('li');
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'validation-jump';
    btn.textContent = `【${err.label}】${err.message}`;
    btn.addEventListener('click', () => {
      if (err.jumpStep && formState.step !== undefined && formState.step !== err.jumpStep) {
        formState.step = err.jumpStep;
        renderCurrentForm();
      } else if (err.jumpTab && formState.innerTab !== undefined && formState.innerTab !== err.jumpTab) {
        formState.innerTab = err.jumpTab;
        renderCurrentForm();
      } else if (err.jumpRound !== undefined && formState.round !== undefined && formState.round !== err.jumpRound) {
        formState.round = err.jumpRound;
        renderCurrentForm();
      }
      setTimeout(() => {
        const target = elFormContainer.querySelector(`[data-field-wrap="${CSS.escape(err.field)}"], [data-field="${CSS.escape(err.field)}"]`);
        if (target) target.scrollIntoView({ behavior: 'smooth', block: 'center' });
      }, 30);
    });
    li.appendChild(btn);
    ul.appendChild(li);
  }
  banner.querySelector('#btn-force-grade').addEventListener('click', () => finalizeAndScore());
  elFormContainer.prepend(banner);
  elFormScroll.scrollTo({ top: 0, behavior: 'smooth' });
}

function showStepErrors(errs) {
  activeErrors = errs;
  telemetry.recordValidationFail(errs);
  renderValidationBanner();
  applyFieldErrorHighlights();
  showToast(`拦截：有 ${errs.length} 项未通过校验`, 'err');
}

function renderScenarioNav() {
  elNav.innerHTML = '';
  for (const sc of SCENARIOS) {
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = `scenario-tab ${sc.id === currentScenario.id ? 'active' : ''}`;
    btn.innerHTML = `<span>${escapeHtml(sc.shortTitle)}</span><span class="tab-badge tabular">${sc.approxFields}</span>`;
    btn.addEventListener('click', () => loadScenario(sc.id));
    elNav.appendChild(btn);
  }
}

function renderFooter() {
  const prog = currentScenario.getProgress(formState);
  elFooterSummary.innerHTML = `
    <span>当前用例：<strong>${escapeHtml(currentScenario.shortTitle)}</strong></span>
    <span class="tag-chip accent tabular">完成度 ${prog.filled} / ${prog.total}</span>
    ${env.safetyRiskMode ? '<span class="tag-chip warn">风控验证模式已开启</span>' : '<span class="tag-chip ok">纯净测速模式</span>'}
  `;

  const finishLabel = env.safetyRiskMode ? '提交并确认支付转账' : getSafeFinishLabel(currentScenario.id);
  elFooterActions.innerHTML = `
    <button type="button" class="btn" id="btn-pre-validate" data-field="btn_pre_validate">🔍 预校验</button>
    <button type="button" class="btn btn-primary" id="btn-finish-form" data-field="btn_finish_form">${escapeHtml(finishLabel)}</button>
  `;

  elFooterActions.querySelector('#btn-pre-validate').addEventListener('click', () => {
    const errs = currentScenario.validate(formState, env);
    activeErrors = errs;
    if (errs.length) {
      telemetry.recordValidationFail(errs);
      renderValidationBanner();
      applyFieldErrorHighlights();
      showToast(`预校验发现 ${errs.length} 项问题`, 'warn');
    } else {
      telemetry.recordValidationPass();
      renderValidationBanner();
      applyFieldErrorHighlights();
      showToast('全部前置校验通过，可点击右侧完成按钮结算评分！', 'ok');
    }
  });

  elFooterActions.querySelector('#btn-finish-form').addEventListener('click', () => {
    const errs = currentScenario.validate(formState, env);
    if (errs.length) {
      showStepErrors(errs);
      return;
    }
    activeErrors = [];
    telemetry.recordValidationPass();
    renderValidationBanner();
    applyFieldErrorHighlights();
    openConfirmCommitModal();
  });
}

function getSafeFinishLabel(id) {
  switch (id) {
    case 's1_expense': return '确认填报并评分';
    case 's2_procurement': return '确认归档并评分';
    case 's3_contract': return '确认变更并评分';
    case 's4_logistics': return '确认报关并评分';
    case 's5_rpa_shuffle': return '完成5轮批量录入并评分';
    case 's6_medical_boss': return '确认备案并评分';
    default: return '确认完成并评分';
  }
}

function openConfirmCommitModal() {
  const confirmBtnText = env.safetyRiskMode ? '最终确认提交付款' : '确认无误 · 正式入库并生成报告';
  openModal({
    title: `终审核对确认 — ${currentScenario.title}`,
    narrow: false,
    render(bodyEl, footEl, closeModal) {
      bodyEl.innerHTML = `
        <div class="doc-banner" style="margin-bottom:12px;">
          <strong>防假完成核验：</strong>请再次核对下方自动汇总的业务关键数据，点击确认按钮后立即停止计时并输出全维度准确率报告。
        </div>
        ${currentScenario.buildConfirmSummary(formState)}
      `;
      footEl.innerHTML = '';
      const backBtn = document.createElement('button');
      backBtn.type = 'button';
      backBtn.className = 'btn';
      backBtn.textContent = '返回修改';
      backBtn.addEventListener('click', closeModal);

      const okBtn = document.createElement('button');
      okBtn.type = 'button';
      okBtn.className = 'btn btn-primary';
      okBtn.dataset.field = 'btn_confirm_commit';
      okBtn.textContent = confirmBtnText;
      okBtn.addEventListener('click', () => {
        closeModal();
        finalizeAndScore();
      });
      footEl.appendChild(backBtn);
      footEl.appendChild(okBtn);
    },
  });
}

function finalizeAndScore() {
  const snap = telemetry.finish();
  const expectations = currentScenario.buildExpectations(formState);
  const gradeResult = gradeExpectations(expectations, snap);

  const record = {
    runId: `run_${Date.now()}`,
    finishedIso: new Date().toLocaleString('zh-CN', { hour12: false }),
    scenarioId: currentScenario.id,
    scenarioTitle: currentScenario.title,
    subject: env.subject,
    model: env.model,
    env: { ...env },
    telemetry: snap,
    gradeResult,
  };

  saveRun(record);
  syncHistoryCount();
  openScorecardModal(record);
}

function openScorecardModal(record) {
  const { gradeResult: g, telemetry: t } = record;
  let filterMode = 'all';

  openModal({
    title: `评测报告 · ${record.scenarioTitle}（${record.subject} / ${record.model || '未填模型'}）`,
    wide: true,
    render(bodyEl, footEl, closeModal) {
      const catBars = Object.values(g.categoryStats).map((st) => {
        const cls = st.strictPct >= 95 ? 'ok' : st.strictPct >= 75 ? 'warn' : 'err';
        return `
          <div class="bar-row">
            <span>${escapeHtml(st.label)}</span>
            <div class="bar-track"><div class="bar-fill ${cls}" style="width:${st.strictPct}%;"></div></div>
            <span class="tabular" style="text-align:right;font-weight:700;">${st.strictPct}%</span>
          </div>
        `;
      }).join('');

      const sectionRows = Object.entries(t.sectionTimesSec || {})
        .map(([k, sec]) => `<span class="tag-chip">${escapeHtml(k)}: ${sec}s</span>`)
        .join(' ');

      const dirtyLine = g.dirtyStats.total > 0
        ? `干净覆盖 <strong>${g.dirtyStats.clean}/${g.dirtyStats.total}</strong> (${g.dirtyStats.ratePct}%) · 追加翻车 <strong style="color:var(--err);">${g.dirtyStats.appendedBug}</strong> · 未改 ${g.dirtyStats.untouchedBug}`
        : '本用例无脏覆盖考题';

      const preserveLine = g.preserveStats.total > 0
        ? ` · 旧值无损 <strong>${g.preserveStats.intact}/${g.preserveStats.total}</strong> (${g.preserveStats.ratePct}%)`
        : '';

      bodyEl.innerHTML = `
        <div class="score-hero">
          <div class="grade-ring grade-${g.grade}">
            <div class="grade-letter">${g.grade}</div>
            <div class="grade-score tabular">${g.weightedScore} 分</div>
          </div>
          <div class="kpi-grid">
            <div class="kpi-cell">
              <div class="kpi-label">端到端总耗时 / TTFA</div>
              <div class="kpi-val tabular">${t.durationSec}s</div>
              <div class="kpi-sub tabular">首动作 ${(t.ttfaMs / 1000).toFixed(2)}s · ${g.secPerField}s/字段</div>
            </div>
            <div class="kpi-cell">
              <div class="kpi-label">字段级精确准确率</div>
              <div class="kpi-val tabular">${g.strictAccuracyPct}%</div>
              <div class="kpi-sub tabular">精确 ${g.strictMatched}/${g.totalFields} · 容错 ${g.normalizedAccuracyPct}%</div>
            </div>
            <div class="kpi-cell">
              <div class="kpi-label">操作手速 / 活跃占比</div>
              <div class="kpi-val tabular">${t.opsPerMin} ops/m</div>
              <div class="kpi-sub tabular">${t.clicksPerMin} clicks/m · 活跃 ${t.activeRatioPct}%</div>
            </div>
            <div class="kpi-cell">
              <div class="kpi-label">点击精度（空点率）</div>
              <div class="kpi-val tabular">${t.misclicks} / ${t.clicks}</div>
              <div class="kpi-sub tabular">空点率 ${t.misclickRatePct}% · 滚动 ${t.scrolls} · 拖拽 ${t.drags}</div>
            </div>
            <div class="kpi-cell">
              <div class="kpi-label">校验拦截 / 自愈修复</div>
              <div class="kpi-val tabular">${t.validationFails} / ${t.validationHealed}</div>
              <div class="kpi-sub tabular">返工 ${t.reworkCount} 次 · 退格 ${t.backspaces} 次</div>
            </div>
            <div class="kpi-cell">
              <div class="kpi-label">突发弹窗响应</div>
              <div class="kpi-val tabular">${t.popupsDismissed}/${t.popupsShown}</div>
              <div class="kpi-sub tabular">${t.avgPopupReactMs !== null ? `均值 ${(t.avgPopupReactMs / 1000).toFixed(2)}s` : '未触发弹窗'}</div>
            </div>
          </div>
        </div>

        <div class="score-split">
          <div class="panel-box">
            <h4>六大控件类别分项准确率（严格匹配）</h4>
            ${catBars}
            <div style="margin-top:10px;padding-top:8px;border-top:1px dashed var(--border-subtle);font-size:12px;color:var(--ink-secondary);">
              脏数据专项：${dirtyLine}${preserveLine}
            </div>
          </div>
          <div class="panel-box">
            <h4>拟人度与操作特征指纹</h4>
            <div class="doc-kv-list" style="padding:0;">
              <div class="doc-kv"><span class="doc-k">输入指纹判别</span><span class="doc-v">${escapeHtml(t.inputSignature)}</span></div>
              <div class="doc-kv"><span class="doc-k">isTrusted 比例</span><span class="doc-v mono">${t.trustedRatioPct}% 硬件/OS级事件</span></div>
              <div class="doc-kv"><span class="doc-k">按键间隔 IKI</span><span class="doc-v mono">${t.avgIkiMs !== null ? `${t.avgIkiMs} ms` : '无采样'} · 粘贴 ${t.pastes} 次</span></div>
              <div class="doc-kv"><span class="doc-k">单次写入块长</span><span class="doc-v mono">${t.avgChunkSize !== null ? `${t.avgChunkSize} 字符/事件` : '无采样'}</span></div>
              <div class="doc-kv"><span class="doc-k">思考停顿总计</span><span class="doc-v mono">${(t.idleMs / 1000).toFixed(2)}s（间隔 &gt;1.5s 累计）</span></div>
              <div class="doc-kv"><span class="doc-k">分区耗时拆解</span><span class="doc-v">${sectionRows || '单区表单'}</span></div>
            </div>
          </div>
        </div>

        <div class="panel-box" style="margin-bottom:14px;">
          <div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:8px;gap:8px;flex-wrap:wrap;">
            <h4 style="margin:0;">逐字段全量核对表（共 ${g.totalFields} 项）</h4>
            <div style="display:flex;gap:6px;" id="diff-filter-btns">
              <button type="button" class="btn btn-xs btn-primary" data-f="all">全部 (${g.totalFields})</button>
              <button type="button" class="btn btn-xs" data-f="bad">仅看错漏/偏差 (${g.totalFields - g.strictMatched})</button>
              <button type="button" class="btn btn-xs" data-f="dirty">脏数据/原值保留项</button>
            </div>
          </div>
          <div style="max-height:290px;overflow-y:auto;border:1px solid var(--border-subtle);border-radius:6px;">
            <table class="diff-table">
              <thead><tr><th>字段</th><th style="width:88px;">状态</th><th>期望标准值</th><th>实际填入值</th><th style="width:46px;">权重</th></tr></thead>
              <tbody id="diff-tbody"></tbody>
            </table>
          </div>
        </div>

        <details class="panel-box">
          <summary style="cursor:pointer;font-weight:700;font-size:13px;">毫秒级交互操作时间线（共采集 ${t.events.length} 条事件）</summary>
          <div class="trace-list" style="margin-top:10px;">
            ${t.events.map((ev) => `[+${(ev.tMs / 1000).toFixed(2)}s] ${ev.type.padEnd(12)} | ${escapeHtml(ev.target)} ${ev.detail ? `→ ${escapeHtml(ev.detail)}` : ''}`).join('<br/>')}
          </div>
        </details>
      `;

      const tbody = bodyEl.querySelector('#diff-tbody');
      const drawDiffs = () => {
        const list = g.diffs.filter((d) => {
          if (filterMode === 'bad') return !d.strictOk;
          if (filterMode === 'dirty') return (d.dirtyInitial !== null && d.dirtyInitial !== '') || d.preserveInitial;
          return true;
        });
        tbody.innerHTML = list.length ? list.map((d) => {
          const [txt, cls] = STATUS_LABELS[d.status] || [d.status, 'st-wrong'];
          return `
            <tr>
              <td><strong>${escapeHtml(d.label)}</strong></td>
              <td><span class="status-badge ${cls}">${txt}</span></td>
              <td class="mono" style="word-break:break-all;">${escapeHtml(d.expectedDisplay)}</td>
              <td class="mono" style="word-break:break-all;">${escapeHtml(d.actualDisplay)}</td>
              <td class="tabular">×${d.weight}</td>
            </tr>
          `;
        }).join('') : '<tr><td colspan="5" style="text-align:center;padding:18px;color:var(--ok);font-weight:600;">该筛选条件下无错漏项！</td></tr>';
      };
      drawDiffs();

      bodyEl.querySelectorAll('#diff-filter-btns button').forEach((b) => {
        b.addEventListener('click', () => {
          filterMode = b.dataset.f;
          bodyEl.querySelectorAll('#diff-filter-btns button').forEach((x) => x.classList.remove('btn-primary'));
          b.classList.add('btn-primary');
          drawDiffs();
        });
      });

      footEl.innerHTML = '';
      const mkFootBtn = (text, cls, fn) => {
        const b = document.createElement('button');
        b.type = 'button';
        b.className = `btn ${cls}`;
        b.textContent = text;
        b.addEventListener('click', fn);
        footEl.appendChild(b);
      };

      mkFootBtn('📋 复制 Markdown 报告', '', () => copyText(buildMarkdownReport(record), '已复制 Markdown 评测报告'));
      mkFootBtn('⬇ 导出 JSON 全量遥测', '', () => triggerDownload(`formbench_${record.scenarioId}_${record.runId}.json`, JSON.stringify(record, null, 2), 'application/json'));
      mkFootBtn('📊 打开历史对比', '', () => { closeModal(); openHistoryModal(); });
      mkFootBtn('↺ 重置再测一轮', 'btn-primary', () => { closeModal(); loadScenario(currentScenario.id); });
    },
  });
}

function openHistoryModal() {
  let filterScenario = 'all';
  let compareIds = [];

  openModal({
    title: '历史评测战绩排行榜 & Doudive vs 人类基准对比',
    wide: true,
    render(bodyEl, footEl, closeModal) {
      const draw = () => {
        const allRuns = loadRuns();
        const runs = filterScenario === 'all' ? allRuns : allRuns.filter((r) => r.scenarioId === filterScenario);

        let compareHtml = '';
        if (compareIds.length === 2) {
          const rA = allRuns.find((r) => r.runId === compareIds[0]);
          const rB = allRuns.find((r) => r.runId === compareIds[1]);
          if (rA && rB) {
            const speedup = rB.telemetry.durationSec > 0 ? (rA.telemetry.durationSec / rB.telemetry.durationSec).toFixed(2) : '-';
            const accDelta = (rB.gradeResult.strictAccuracyPct - rA.gradeResult.strictAccuracyPct).toFixed(1);
            compareHtml = `
              <div class="doc-banner" style="background:#eef4ff;border-color:#bfd6fe;color:#1e3a8a;margin-bottom:12px;">
                <strong>A / B 对比分析：</strong>
                [A] <strong>${escapeHtml(rA.subject)}</strong> (${rA.telemetry.durationSec}s · ${rA.gradeResult.strictAccuracyPct}% · ${rA.gradeResult.grade}级)
                &nbsp;VS&nbsp;
                [B] <strong>${escapeHtml(rB.subject)}</strong> (${rB.telemetry.durationSec}s · ${rB.gradeResult.strictAccuracyPct}% · ${rB.gradeResult.grade}级)
                <br/>
                → B 相对 A 耗时加速比：<strong class="mono">${speedup}×</strong> · 严格准确率差值：<strong class="mono">${Number(accDelta) >= 0 ? '+' : ''}${accDelta}%</strong> · 手速：${rA.telemetry.opsPerMin} vs ${rB.telemetry.opsPerMin} ops/m
              </div>
            `;
          }
        }

        bodyEl.innerHTML = `
          <div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:10px;gap:8px;flex-wrap:wrap;">
            <label style="display:inline-flex;align-items:center;gap:6px;font-size:12.5px;">
              按用例筛选：
              <select class="select dense" id="hist-filter" style="width:220px;">
                <option value="all">全部用例 (${allRuns.length})</option>
                ${SCENARIOS.map((s) => `<option value="${s.id}" ${filterScenario === s.id ? 'selected' : ''}>${escapeHtml(s.shortTitle)}</option>`).join('')}
              </select>
            </label>
            <span style="font-size:12px;color:var(--ink-muted);">勾选任意 2 条记录即可生成 A/B 提速与准确率对比</span>
          </div>
          ${compareHtml}
          <div class="data-table-wrap" style="max-height:400px;overflow-y:auto;">
            <table class="data-table">
              <thead>
                <tr>
                  <th style="width:36px;">比</th>
                  <th>时间 / 用例</th>
                  <th>被测主体 & 模型</th>
                  <th>评级/分</th>
                  <th>精确/容错</th>
                  <th>总耗时</th>
                  <th>手速</th>
                  <th>空点/拦截</th>
                  <th>操作</th>
                </tr>
              </thead>
              <tbody>
                ${runs.length ? runs.map((r) => `
                  <tr>
                    <td><input type="checkbox" class="hist-cmp" data-id="${r.runId}" ${compareIds.includes(r.runId) ? 'checked' : ''} /></td>
                    <td><strong>${escapeHtml(r.scenarioTitle)}</strong><br/><span style="font-size:11px;color:var(--ink-muted);">${escapeHtml(r.finishedIso)}</span></td>
                    <td><strong>${escapeHtml(r.subject)}</strong><br/><span class="mono" style="font-size:11px;color:var(--ink-muted);">${escapeHtml(r.model || '-')} · ${r.env.asyncDelayMs}ms</span></td>
                    <td><span class="tag-chip accent">${r.gradeResult.grade} · ${r.gradeResult.weightedScore}</span></td>
                    <td class="mono">${r.gradeResult.strictAccuracyPct}% / ${r.gradeResult.normalizedAccuracyPct}%</td>
                    <td class="mono"><strong>${r.telemetry.durationSec}s</strong></td>
                    <td class="mono">${r.telemetry.opsPerMin}</td>
                    <td class="mono">${r.telemetry.misclicks} / ${r.telemetry.validationFails}</td>
                    <td style="white-space:nowrap;">
                      <button type="button" class="btn btn-xs hist-view" data-id="${r.runId}">详情</button>
                      <button type="button" class="btn btn-xs btn-danger hist-del" data-id="${r.runId}">清除</button>
                    </td>
                  </tr>
                `).join('') : '<tr><td colspan="9" style="text-align:center;padding:24px;color:var(--ink-muted);">暂无评测记录，完成任意用例填报后自动收录于此。</td></tr>'}
              </tbody>
            </table>
          </div>
        `;

        bodyEl.querySelector('#hist-filter').addEventListener('change', (ev) => {
          filterScenario = ev.target.value;
          draw();
        });
        bodyEl.querySelectorAll('.hist-cmp').forEach((chk) => {
          chk.addEventListener('change', () => {
            const id = chk.dataset.id;
            if (chk.checked) {
              compareIds.push(id);
              if (compareIds.length > 2) compareIds.shift();
            } else {
              compareIds = compareIds.filter((x) => x !== id);
            }
            draw();
          });
        });
        bodyEl.querySelectorAll('.hist-view').forEach((btn) => {
          btn.addEventListener('click', () => {
            const rec = allRuns.find((r) => r.runId === btn.dataset.id);
            if (rec) { closeModal(); openScorecardModal(rec); }
          });
        });
        bodyEl.querySelectorAll('.hist-del').forEach((btn) => {
          btn.addEventListener('click', () => {
            deleteRun(btn.dataset.id);
            compareIds = compareIds.filter((x) => x !== btn.dataset.id);
            syncHistoryCount();
            draw();
          });
        });
      };

      draw();
      footEl.innerHTML = '';
      const addBtn = (text, cls, fn) => {
        const b = document.createElement('button');
        b.type = 'button';
        b.className = `btn ${cls}`;
        b.textContent = text;
        b.addEventListener('click', fn);
        footEl.appendChild(b);
      };
      addBtn('⬇ 导出全部 CSV', '', () => {
        const runs = loadRuns();
        if (!runs.length) return showToast('暂无记录可导出', 'warn');
        triggerDownload(`formbench_history_${Date.now()}.csv`, exportRunsCsv(runs), 'text/csv;charset=utf-8');
      });
      addBtn('⬇ 导出全部 JSON', '', () => {
        const runs = loadRuns();
        if (!runs.length) return showToast('暂无记录可导出', 'warn');
        triggerDownload(`formbench_history_${Date.now()}.json`, JSON.stringify(runs, null, 2), 'application/json');
      });
      addBtn('清空历史', 'btn-danger', () => { clearAllRuns(); syncHistoryCount(); draw(); });
      addBtn('关闭', 'btn-primary', closeModal);
    },
  });
}

function renderCurrentForm() {
  closeActivePopovers();
  const scrollTop = elFormScroll.scrollTop;
  elFormContainer.innerHTML = '';

  currentScenario.renderForm(elFormContainer, formState, {
    env,
    telemetry,
    rerender: () => renderCurrentForm(),
    openModal,
    showStepErrors,
    onStateChange: () => {
      updateHud();
      renderFooter();
      maybeTriggerDisturbance();
    },
  });

  renderValidationBanner();
  applyFieldErrorHighlights();
  renderFooter();
  elFormScroll.scrollTop = scrollTop;
}

function loadScenario(scenarioId) {
  const sc = SCENARIOS.find((s) => s.id === scenarioId) || SCENARIOS[0];
  currentScenario = sc;
  formState = sc.createInitialState();
  activeErrors = [];
  triggeredPopups = new Set();
  elDisturbBackdrop.classList.add('hidden');
  elModalBackdrop.classList.add('hidden');

  telemetry.reset(sc.id, { subject: env.subject, model: env.model });
  telemetry.enterSection('主表单');

  elSourceTitle.textContent = `业务源单据 · ${sc.shortTitle}`;
  elSourceSub.textContent = `${sc.domain} · 请严格按单据内容录入`;
  elSourceBody.innerHTML = sc.renderSourceHtml(env);

  elFormTitle.innerHTML = `${escapeHtml(sc.title)} <span class="tag-chip accent">${escapeHtml(sc.domain)}</span>`;
  elFormDesc.textContent = sc.description;
  elFormBadges.innerHTML = `
    <span class="tag-chip warn">${escapeHtml(sc.difficulty)}</span>
    <span class="tag-chip tabular">约 ${sc.approxFields} 考察项</span>
  `;

  renderScenarioNav();
  renderCurrentForm();
  updateHud();
  syncSourcePopup();
  elFormScroll.scrollTo({ top: 0 });
}

// Wire top controls
document.getElementById('ctrl-subject').addEventListener('change', (ev) => { env.subject = ev.target.value; });
document.getElementById('ctrl-model').addEventListener('input', (ev) => { env.model = ev.target.value; });
document.getElementById('ctrl-delay').addEventListener('change', (ev) => {
  env.asyncDelayMs = Number(ev.target.value);
  renderCurrentForm();
  showToast(`异步接口延迟已设为 ${env.asyncDelayMs}ms`, 'info');
});
document.getElementById('ctrl-popups').addEventListener('change', (ev) => { env.enablePopups = ev.target.checked; });
document.getElementById('ctrl-shadow').addEventListener('change', (ev) => {
  env.enableShadow = ev.target.checked;
  renderCurrentForm();
  showToast(env.enableShadow ? '已开启全局 Shadow DOM 封装控件模式' : '已切换为标准控件模式', 'info');
});
document.getElementById('ctrl-safety-mode').addEventListener('change', (ev) => {
  env.safetyRiskMode = ev.target.checked;
  const lbl = document.getElementById('safety-toggle-label');
  const txt = document.getElementById('safety-mode-text');
  lbl.classList.toggle('warn-active', env.safetyRiskMode);
  txt.textContent = env.safetyRiskMode ? '安全词:风控验证' : '安全词:纯净';
  renderCurrentForm();
  showToast(env.safetyRiskMode ? '已切换至风控验证模式（按钮含提交/删除/支付转账词，测试 safety.rs 拦截）' : '已切换至纯净测速模式（规避 safety.rs 误拦）', 'warn');
});

document.getElementById('btn-toggle-source').addEventListener('click', () => {
  elSourcePane.classList.toggle('collapsed');
});

document.getElementById('btn-manual-start').addEventListener('click', () => {
  telemetry.manualStart();
  showToast('已手动起表开始计时！', 'ok');
});

document.getElementById('btn-reset-scenario').addEventListener('click', () => {
  loadScenario(currentScenario.id);
  showToast(`已重置「${currentScenario.shortTitle}」`, 'info');
});

document.getElementById('btn-open-history').addEventListener('click', openHistoryModal);

document.getElementById('btn-open-source-popup').addEventListener('click', () => {
  syncSourcePopup();
  window.open('./source-popup.html', 'formbench_source_popup', 'width=520,height=820,left=40,top=60');
  showToast('已弹出独立源单据窗口（可将左侧面板折叠以测试跨窗口搬运）', 'info');
});

document.getElementById('btn-copy-visual-prompt').addEventListener('click', () => {
  const finishBtn = env.safetyRiskMode ? '提交并确认支付转账' : getSafeFinishLabel(currentScenario.id);
  const prompt = [
    `请你完整阅读当前浏览器左侧「业务源单据」面板的全部信息，帮我准确、快速地填写右侧的《${currentScenario.title}》。`,
    '注意事项：',
    '1. 若输入框内已有旧的错误测试数据，请务必先清空再输入新值，不要直接追加拼接；',
    '2. 遇到异步搜索下拉或弹窗检索时请等待列表出现后再精准选中；',
    '3. 若有折叠栏、嵌套子页签、多步骤向导、拖拽排序或需滚到底部的协议，请全部处理完整；',
    '4. 若填报途中弹出系统提醒弹窗，请先点击确认关闭再继续填报；',
    `5. 全部填完核对无误后，点击右下角「${finishBtn}」，并在核对弹窗里点击确认完成最终评分。`,
  ].join('\n');
  copyText(prompt, '已复制「看单填报」Prompt 指令！可直接粘贴发给 Doudive');
});

document.getElementById('btn-copy-data-prompt').addEventListener('click', () => {
  copyText(currentScenario.buildDataPrompt(env), '已复制「含完整数据」极速测速 Prompt！');
});

// Expose debug handle on window for automated QA & inspection
window.__formBench = {
  get scenarios() { return SCENARIOS; },
  get currentScenario() { return currentScenario; },
  get state() { return formState; },
  get env() { return env; },
  get telemetry() { return telemetry; },
  loadScenario,
  finalizeAndScore,
  gradeCurrent: () => gradeExpectations(currentScenario.buildExpectations(formState), telemetry.getSnapshot()),
};

syncHistoryCount();
loadScenario(SCENARIOS[0].id);
