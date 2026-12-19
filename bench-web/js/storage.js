/**
 * FormBench Run History Storage & Report Exporter (JSON / CSV / Markdown)
 */

const STORAGE_KEY = 'doudive_formbench_runs_v1';
const MAX_RUNS = 100;

export function loadRuns() {
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    return Array.isArray(parsed) ? parsed : [];
  } catch (_) {
    return [];
  }
}

export function saveRun(record) {
  const runs = loadRuns();
  runs.unshift(record);
  if (runs.length > MAX_RUNS) runs.length = MAX_RUNS;
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(runs));
  } catch (_) {
    // Trim trace events if quota is tight
    const compact = runs.map((r) => ({ ...r, telemetry: { ...r.telemetry, events: (r.telemetry.events || []).slice(-40) } }));
    localStorage.setItem(STORAGE_KEY, JSON.stringify(compact));
  }
  return runs;
}

export function deleteRun(runId) {
  const runs = loadRuns().filter((r) => r.runId !== runId);
  localStorage.setItem(STORAGE_KEY, JSON.stringify(runs));
  return runs;
}

export function clearAllRuns() {
  localStorage.removeItem(STORAGE_KEY);
  return [];
}

export function buildMarkdownReport(record) {
  const { scenarioTitle, subject, model, env, gradeResult: g, telemetry: t, finishedIso } = record;
  const lines = [
    `# FormBench 实测报告 — ${scenarioTitle}`,
    '',
    `- **被测主体**：${subject}（模型：\`${model || 'N/A'}\`）`,
    `- **评测时间**：${finishedIso}`,
    `- **环境配置**：接口延迟 \`${env.asyncDelayMs}ms\` | 突发弹窗 \`${env.enablePopups ? '开' : '关'}\` | Shadow DOM \`${env.enableShadow ? '开' : '关'}\` | 安全词模式 \`${env.safetyRiskMode ? '风控验证' : '纯净测速'}\``,
    '',
    '## 核心指标汇总',
    '',
    '| 指标 | 实测结果 |',
    '| :--- | :--- |',
    `| 综合评级 / 加权得分 | **${g.grade} 级**（${g.weightedScore} / 100） |`,
    `| 严格精确准确率 | **${g.strictAccuracyPct}%**（${g.strictMatched} / ${g.totalFields}） |`,
    `| 归一化容错准确率 | **${g.normalizedAccuracyPct}%**（${g.normMatched} / ${g.totalFields}） |`,
    `| 端到端总耗时 / TTFA | **${t.durationSec}s** / ${(t.ttfaMs / 1000).toFixed(2)}s |`,
    `| 单字段平均耗时 | ${g.secPerField}s / 字段 |`,
    `| 操作手速 / 活跃占比 | ${t.opsPerMin} ops/min（${t.clicksPerMin} clicks/min）· 活跃 ${t.activeRatioPct}% |`,
    `| 交互明细 | 点击 ${t.clicks}（空点 ${t.misclicks} / ${t.misclickRatePct}%）· 输入 ${t.inputs} · 滚动 ${t.scrolls} · 拖拽 ${t.drags} |`,
    `| 校验拦截 / 自愈 | 拦截 ${t.validationFails} 次 · 自愈 ${t.validationHealed} 次 |`,
    `| 输入特征指纹 | ${t.inputSignature}（isTrusted ${t.trustedRatioPct}%） |`,
  ];

  if (g.dirtyStats.total > 0) {
    lines.push(`| 脏数据覆盖率 | ${g.dirtyStats.ratePct}%（干净覆盖 ${g.dirtyStats.clean}/${g.dirtyStats.total}，追加翻车 ${g.dirtyStats.appendedBug}，未动 ${g.dirtyStats.untouchedBug}） |`);
  }
  if (g.preserveStats.total > 0) {
    lines.push(`| 旧值保留无损率 | ${g.preserveStats.ratePct}%（无损 ${g.preserveStats.intact}/${g.preserveStats.total}，误改 ${g.preserveStats.overEdited}） |`);
  }

  lines.push('', '## 控件分项准确率', '', '| 控件类别 | 严格准确 | 归一化准确 | 题数 |', '| :--- | :---: | :---: | :---: |');
  for (const st of Object.values(g.categoryStats)) {
    lines.push(`| ${st.label} | ${st.strictPct}% | ${st.normPct}% | ${st.total} |`);
  }

  const badDiffs = g.diffs.filter((d) => !d.strictOk);
  if (badDiffs.length > 0) {
    lines.push('', `## 错漏与格式偏差明细（共 ${badDiffs.length} 项）`, '', '| 字段 | 状态 | 期望值 | 实际值 |', '| :--- | :--- | :--- | :--- |');
    for (const d of badDiffs) {
      lines.push(`| ${d.label} | ${d.status} | ${d.expectedDisplay} | ${d.actualDisplay} |`);
    }
  } else {
    lines.push('', '> 全字段 100% 严格精确通过，零错漏！');
  }
  return lines.join('\n');
}

export function exportRunsCsv(runs) {
  const headers = [
    'runId', 'time', 'scenarioId', 'scenarioTitle', 'subject', 'model',
    'delayMs', 'popups', 'shadowDom', 'safetyRiskMode',
    'grade', 'weightedScore', 'strictPct', 'normPct', 'totalFields',
    'durationSec', 'ttfaMs', 'secPerField', 'opsPerMin', 'clicks', 'misclicks',
    'activeRatioPct', 'validationFails', 'validationHealed', 'dirtyRatePct', 'inputSignature',
  ];
  const esc = (v) => `"${String(v ?? '').replace(/"/g, '""')}"`;
  const rows = runs.map((r) => [
    r.runId, r.finishedIso, r.scenarioId, r.scenarioTitle, r.subject, r.model,
    r.env.asyncDelayMs, r.env.enablePopups, r.env.enableShadow, r.env.safetyRiskMode,
    r.gradeResult.grade, r.gradeResult.weightedScore, r.gradeResult.strictAccuracyPct,
    r.gradeResult.normalizedAccuracyPct, r.gradeResult.totalFields,
    r.telemetry.durationSec, r.telemetry.ttfaMs, r.gradeResult.secPerField,
    r.telemetry.opsPerMin, r.telemetry.clicks, r.telemetry.misclicks,
    r.telemetry.activeRatioPct, r.telemetry.validationFails, r.telemetry.validationHealed,
    r.gradeResult.dirtyStats.ratePct ?? '', r.telemetry.inputSignature,
  ].map(esc).join(','));
  return '\uFEFF' + [headers.join(','), ...rows].join('\n');
}

export function triggerDownload(filename, content, mimeType) {
  const blob = new Blob([content], { type: mimeType });
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}
