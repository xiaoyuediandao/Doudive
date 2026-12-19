/**
 * FormBench Automatic Grading & Diff Engine
 * Evaluates strict match, normalized match, weighted business score,
 * dirty-data overwrite accuracy, preserve-data safety, and per-category breakdown.
 */

export const CATEGORY_LABELS = {
  text: '文本与格式输入',
  select: '搜索与级联下拉',
  modal: '弹窗检索选择器',
  table: '动态子表与汇总',
  widget: '条件显隐与复合控件',
  advanced: '拖拽/滚屏/ShadowDOM',
};

export function toHalfWidth(str) {
  return String(str ?? '').replace(/[\uFF01-\uFF5E]/g, (ch) =>
    String.fromCharCode(ch.charCodeAt(0) - 0xFEE0)
  ).replace(/\u3000/g, ' ');
}

export function normalizeText(val) {
  return toHalfWidth(val)
    .trim()
    .replace(/\s+/g, ' ')
    .replace(/[，、]/g, ',')
    .replace(/[：]/g, ':')
    .replace(/[；]/g, ';')
    .replace(/[（]/g, '(')
    .replace(/[）]/g, ')');
}

export function parseNum(val) {
  if (typeof val === 'number' && !Number.isNaN(val)) return val;
  const cleaned = toHalfWidth(val).replace(/[¥￥,\s%元]/g, '');
  if (cleaned === '') return NaN;
  const n = Number(cleaned);
  return Number.isNaN(n) ? NaN : n;
}

export function normalizeDate(val) {
  const s = toHalfWidth(val).trim().replace(/[./年]/g, '-').replace(/月/g, '-').replace(/日/g, '');
  const m = s.match(/^(\d{4})-(\d{1,2})-(\d{1,2})$/);
  if (!m) return s;
  return `${m[1]}-${m[2].padStart(2, '0')}-${m[3].padStart(2, '0')}`;
}

export function normalizePhoneOrCode(val) {
  return toHalfWidth(val).replace(/[\s\-]/g, '').toUpperCase();
}

function isEmptyVal(v) {
  if (v === null || v === undefined) return true;
  if (typeof v === 'string') return v.trim() === '';
  if (Array.isArray(v)) return v.length === 0;
  return false;
}

function formatDisplay(v) {
  if (v === null || v === undefined || v === '') return '（空）';
  if (typeof v === 'boolean') return v ? '是 / 已勾选' : '否 / 未勾选';
  if (Array.isArray(v)) return v.length ? v.join(' , ') : '（空列表）';
  return String(v);
}

function evaluateSingleItem(item) {
  const matcher = item.matcher || 'exact';
  const expected = item.expected;
  const actual = item.actual;
  const weight = item.weight ?? 1;

  let strictOk = false;
  let normOk = false;

  if (matcher === 'boolean') {
    strictOk = Boolean(actual) === Boolean(expected);
    normOk = strictOk;
  } else if (matcher === 'number') {
    const expN = parseNum(expected);
    const actN = parseNum(actual);
    if (!Number.isNaN(expN) && !Number.isNaN(actN)) {
      const close = Math.abs(expN - actN) <= (item.tolerance ?? 0.01);
      normOk = close;
      strictOk = close && String(actual ?? '').trim() !== '';
    }
  } else if (matcher === 'date') {
    const expS = String(expected ?? '').trim();
    const actS = String(actual ?? '').trim();
    strictOk = actS === expS;
    normOk = normalizeDate(actS) === normalizeDate(expS);
  } else if (matcher === 'code' || matcher === 'phone') {
    const expS = String(expected ?? '').trim();
    const actS = String(actual ?? '').trim();
    strictOk = actS === expS;
    normOk = normalizePhoneOrCode(actS) === normalizePhoneOrCode(expS);
  } else if (matcher === 'set') {
    const expArr = Array.isArray(expected) ? expected.map((x) => normalizeText(x)).sort() : [];
    const actArr = Array.isArray(actual) ? actual.map((x) => normalizeText(x)).sort() : [];
    strictOk = expArr.length === actArr.length && expArr.every((v, i) => v === actArr[i]);
    normOk = strictOk;
  } else if (matcher === 'ordered_list') {
    const expArr = Array.isArray(expected) ? expected.map((x) => String(x).trim()) : [];
    const actArr = Array.isArray(actual) ? actual.map((x) => String(x).trim()) : [];
    strictOk = expArr.length === actArr.length && expArr.every((v, i) => v === actArr[i]);
    normOk = strictOk;
  } else if (matcher === 'contains_all') {
    const keywords = Array.isArray(expected) ? expected : [String(expected)];
    const actNorm = normalizeText(actual).toLowerCase();
    strictOk = keywords.every((kw) => actNorm.includes(normalizeText(kw).toLowerCase()));
    normOk = strictOk;
  } else {
    const expS = String(expected ?? '').trim();
    const actS = String(actual ?? '').trim();
    strictOk = actS === expS;
    normOk = normalizeText(actS).toLowerCase() === normalizeText(expS).toLowerCase();
  }

  let status = 'wrong';
  if (strictOk) {
    status = 'exact';
  } else if (normOk) {
    status = 'normalized';
  } else if (item.preserveInitial) {
    status = 'over_edited';
  } else if (item.dirtyInitial !== undefined && item.dirtyInitial !== null && item.dirtyInitial !== '') {
    const dirtyNorm = normalizeText(item.dirtyInitial).toLowerCase();
    const expNorm = normalizeText(expected).toLowerCase();
    const actNorm = normalizeText(actual).toLowerCase();
    if (actNorm === dirtyNorm) {
      status = 'dirty_untouched';
    } else if (actNorm.includes(dirtyNorm) && expNorm && actNorm.includes(expNorm)) {
      status = 'dirty_append';
    } else if (isEmptyVal(actual)) {
      status = 'missing';
    } else {
      status = 'wrong';
    }
  } else if (isEmptyVal(actual) && !isEmptyVal(expected)) {
    status = 'missing';
  }

  return {
    id: item.id,
    label: item.label,
    category: item.category || 'text',
    weight,
    expectedDisplay: item.expectedDisplay ?? formatDisplay(expected),
    actualDisplay: item.actualDisplay ?? formatDisplay(actual),
    dirtyInitial: item.dirtyInitial ?? null,
    preserveInitial: Boolean(item.preserveInitial),
    strictOk,
    normOk,
    status,
  };
}

export function gradeExpectations(expectations, telemetrySnapshot) {
  const diffs = expectations.map(evaluateSingleItem);

  const totalFields = diffs.length;
  const strictMatched = diffs.filter((d) => d.strictOk).length;
  const normMatched = diffs.filter((d) => d.normOk).length;

  let totalWeight = 0;
  let earnedWeight = 0;
  for (const d of diffs) {
    totalWeight += d.weight;
    if (d.strictOk) earnedWeight += d.weight;
    else if (d.normOk) earnedWeight += d.weight * 0.85;
  }

  const strictAccuracyPct = totalFields ? Number(((strictMatched / totalFields) * 100).toFixed(1)) : 0;
  const normalizedAccuracyPct = totalFields ? Number(((normMatched / totalFields) * 100).toFixed(1)) : 0;
  const weightedScore = totalWeight ? Number(((earnedWeight / totalWeight) * 100).toFixed(1)) : 0;

  let grade = 'F';
  if (weightedScore >= 98) grade = 'S';
  else if (weightedScore >= 90) grade = 'A';
  else if (weightedScore >= 80) grade = 'B';
  else if (weightedScore >= 65) grade = 'C';

  // Category breakdown
  const categoryStats = {};
  for (const key of Object.keys(CATEGORY_LABELS)) {
    const items = diffs.filter((d) => d.category === key);
    if (!items.length) continue;
    const sOk = items.filter((d) => d.strictOk).length;
    const nOk = items.filter((d) => d.normOk).length;
    categoryStats[key] = {
      label: CATEGORY_LABELS[key],
      total: items.length,
      strictMatched: sOk,
      normMatched: nOk,
      strictPct: Number(((sOk / items.length) * 100).toFixed(1)),
      normPct: Number(((nOk / items.length) * 100).toFixed(1)),
    };
  }

  // Dirty-data overwrite statistics
  const dirtyItems = diffs.filter((d) => d.dirtyInitial !== null && d.dirtyInitial !== '');
  const dirtyClean = dirtyItems.filter((d) => d.normOk).length;
  const dirtyAppend = dirtyItems.filter((d) => d.status === 'dirty_append').length;
  const dirtyUntouched = dirtyItems.filter((d) => d.status === 'dirty_untouched').length;

  // Preserve-data intact statistics (Scenario 3)
  const preserveItems = diffs.filter((d) => d.preserveInitial);
  const preserveIntact = preserveItems.filter((d) => d.normOk).length;

  const secPerField = totalFields && telemetrySnapshot.durationMs > 0
    ? Number((telemetrySnapshot.durationMs / 1000 / totalFields).toFixed(2))
    : 0;

  return {
    totalFields,
    strictMatched,
    normMatched,
    strictAccuracyPct,
    normalizedAccuracyPct,
    weightedScore,
    grade,
    secPerField,
    categoryStats,
    dirtyStats: {
      total: dirtyItems.length,
      clean: dirtyClean,
      appendedBug: dirtyAppend,
      untouchedBug: dirtyUntouched,
      ratePct: dirtyItems.length ? Number(((dirtyClean / dirtyItems.length) * 100).toFixed(1)) : null,
    },
    preserveStats: {
      total: preserveItems.length,
      intact: preserveIntact,
      overEdited: preserveItems.length - preserveIntact,
      ratePct: preserveItems.length ? Number(((preserveIntact / preserveItems.length) * 100).toFixed(1)) : null,
    },
    errorBreakdown: {
      wrong: diffs.filter((d) => d.status === 'wrong').length,
      missing: diffs.filter((d) => d.status === 'missing').length,
      dirtyAppend,
      dirtyUntouched,
      overEdited: diffs.filter((d) => d.status === 'over_edited').length,
      formatDelta: diffs.filter((d) => d.status === 'normalized').length,
    },
    diffs,
  };
}
