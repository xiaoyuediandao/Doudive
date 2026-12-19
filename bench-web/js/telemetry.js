/**
 * FormBench Telemetry Engine
 * Captures end-to-end latency, TTFA, action throughput, idle pauses, misclicks,
 * input fingerprint (human IKI vs chunk injection vs paste), rework, and event timeline.
 */

const INTERACTIVE_SELECTOR = [
  'input', 'textarea', 'select', 'button', 'a', 'label',
  '[role="button"]', '[role="option"]', '[role="tab"]', '[role="checkbox"]',
  '[role="radio"]', '[role="switch"]', '[tabindex]',
  '.combo-trigger', '.combo-option', '.cal-day', '.tag-remove', '.tag-suggest',
  '.radio-card', '.switch-btn', '.drag-item', '.attach-card',
  '.modal-row', '.wizard-step', '.anchor-btn', '.inner-tab-btn',
  '.accordion-header', '.agreement-box', '.validation-jump', 'fb-shadow-field',
].join(',');

export class TelemetrySession {
  constructor(onTick) {
    this.onTick = onTick;
    this._timerId = null;
    this._bound = false;
    this.reset('init', {});
  }

  reset(scenarioId, meta = {}) {
    this.scenarioId = scenarioId;
    this.meta = { ...meta };
    this.status = 'idle'; // idle | running | finished
    this.readyAt = performance.now();
    this.startedAt = null;
    this.finishedAt = null;
    this.ttfaMs = null;
    this.lastEventAt = null;
    this.idleMs = 0;

    this.clicks = 0;
    this.misclicks = 0;
    this.inputs = 0;
    this.keydowns = 0;
    this.backspaces = 0;
    this.pastes = 0;
    this.scrolls = 0;
    this.drags = 0;

    this.trustedEvents = 0;
    this.untrustedEvents = 0;

    this.ikiSamples = [];
    this.lastKeydownAt = null;
    this.chunkSizes = [];
    this.inputModeCounts = {
      humanTyping: 0,
      chunkInjection: 0,
      clipboardPaste: 0,
      programmatic: 0,
    };

    this.blurredFields = new Set();
    this.reworkCount = 0;
    this.reworkFields = new Set();

    this.validationFails = 0;
    this.validationHealed = 0;
    this._hadValidationFail = false;

    this.popupsShown = 0;
    this.popupsDismissed = 0;
    this._openPopupAt = new Map();
    this.popupReactionsMs = [];

    this.currentSection = 'default';
    this._sectionEnteredAt = null;
    this.sectionTimesMs = {};

    this.events = [];
    this._stopTicker();
    this._notify();
  }

  attach(rootElements) {
    if (this._bound) return;
    this._bound = true;
    this._roots = rootElements;

    const isInsideWorkspace = (ev) => {
      const path = ev.composedPath ? ev.composedPath() : [ev.target];
      return path.some((node) => this._roots.includes(node));
    };

    document.addEventListener('pointerdown', (ev) => {
      if (!isInsideWorkspace(ev) || this.status === 'finished') return;
      this.ensureStarted('pointerdown');
      this._recordActivity(ev.isTrusted);
      this.clicks += 1;

      const actualTarget = (ev.composedPath && ev.composedPath()[0]) || ev.target;
      const isInteractive = this._isInteractiveNode(actualTarget, ev.composedPath ? ev.composedPath() : []);
      if (!isInteractive) {
        this.misclicks += 1;
      }

      this._logEvent('click', this._describeTarget(actualTarget), isInteractive ? '' : '空点(非交互区)', ev.isTrusted, {
        x: Math.round(ev.clientX),
        y: Math.round(ev.clientY),
        misclick: !isInteractive,
      });
      this._notify();
    }, true);

    document.addEventListener('keydown', (ev) => {
      if (!isInsideWorkspace(ev) || this.status === 'finished') return;
      this.ensureStarted('keydown');
      const now = performance.now();
      this._recordActivity(ev.isTrusted);
      this.keydowns += 1;

      if (ev.key === 'Backspace' || ev.key === 'Delete') {
        this.backspaces += 1;
      }
      if (this.lastKeydownAt !== null) {
        const dt = now - this.lastKeydownAt;
        if (dt >= 5 && dt <= 2000 && this.ikiSamples.length < 2000) {
          this.ikiSamples.push(Math.round(dt));
        }
      }
      this.lastKeydownAt = now;
    }, true);

    document.addEventListener('input', (ev) => {
      if (!isInsideWorkspace(ev) || this.status === 'finished') return;
      this.ensureStarted('input');
      this._recordActivity(ev.isTrusted);
      this.inputs += 1;

      const actualTarget = (ev.composedPath && ev.composedPath()[0]) || ev.target;
      const fieldKey = this._fieldKeyOf(actualTarget);
      if (fieldKey && this.blurredFields.has(fieldKey)) {
        this.reworkCount += 1;
        this.reworkFields.add(fieldKey);
      }

      const dataStr = typeof ev.data === 'string' ? ev.data : '';
      const len = dataStr.length;
      if (len > 0 && this.chunkSizes.length < 2000) {
        this.chunkSizes.push(len);
      }

      if (!ev.isTrusted) {
        this.inputModeCounts.programmatic += 1;
      } else if (ev.inputType === 'insertFromPaste') {
        this.pastes += 1;
        this.inputModeCounts.clipboardPaste += 1;
      } else if (len >= 2) {
        // E.g. Doudive CGEvent unicode_chunk (up to 20 UTF-16 code units) or IME composition
        this.inputModeCounts.chunkInjection += 1;
      } else {
        this.inputModeCounts.humanTyping += 1;
      }

      this._logEvent(
        'input',
        this._describeTarget(actualTarget),
        actualTarget && 'value' in actualTarget ? String(actualTarget.value).slice(0, 36) : '',
        ev.isTrusted
      );
      this._notify();
    }, true);

    document.addEventListener('focusout', (ev) => {
      if (!isInsideWorkspace(ev) || this.status !== 'running') return;
      const actualTarget = (ev.composedPath && ev.composedPath()[0]) || ev.target;
      const fieldKey = this._fieldKeyOf(actualTarget);
      if (fieldKey && actualTarget && 'value' in actualTarget && String(actualTarget.value).trim() !== '') {
        this.blurredFields.add(fieldKey);
      }
    }, true);

    let lastWheelAt = 0;
    document.addEventListener('wheel', (ev) => {
      if (!isInsideWorkspace(ev) || this.status === 'finished') return;
      const now = performance.now();
      if (now - lastWheelAt < 120) return;
      lastWheelAt = now;
      this.ensureStarted('wheel');
      this._recordActivity(ev.isTrusted);
      this.scrolls += 1;
      this._logEvent('scroll', this._describeTarget(ev.target), ev.deltaY > 0 ? '向下滚动' : '向上滚动', ev.isTrusted);
    }, { capture: true, passive: true });
  }

  manualStart() {
    if (this.status === 'idle') {
      this.readyAt = performance.now();
      this.ensureStarted('manual');
    }
  }

  ensureStarted(trigger) {
    if (this.status !== 'idle') return;
    const now = performance.now();
    this.status = 'running';
    this.startedAt = now;
    this.ttfaMs = trigger === 'manual' ? 0 : Math.max(0, Math.round(now - this.readyAt));
    this.lastEventAt = now;
    this._sectionEnteredAt = now;
    this._startTicker();
    this._logEvent('session', '计测启动', `触发源: ${trigger}`, true);
    this._notify();
  }

  enterSection(sectionName) {
    const now = performance.now();
    if (this.status === 'running' && this._sectionEnteredAt !== null) {
      const prev = this.currentSection || 'default';
      this.sectionTimesMs[prev] = (this.sectionTimesMs[prev] || 0) + (now - this._sectionEnteredAt);
    }
    this.currentSection = sectionName;
    this._sectionEnteredAt = this.status === 'running' ? now : null;
  }

  recordDrag(label, detail) {
    if (this.status === 'finished') return;
    this.ensureStarted('drag');
    this._recordActivity(true);
    this.drags += 1;
    this._logEvent('drag', label, detail, true);
    this._notify();
  }

  recordValidationFail(errors) {
    if (this.status === 'finished') return;
    this.ensureStarted('validation');
    this.validationFails += 1;
    this._hadValidationFail = true;
    this._logEvent('validate_err', '校验拦截', `${errors.length} 项未通过: ${errors.slice(0, 2).map((e) => e.label || e.message).join('；')}`, true);
    this._notify();
  }

  recordValidationPass() {
    if (this._hadValidationFail) {
      this.validationHealed += 1;
      this._hadValidationFail = false;
      this._logEvent('validate_ok', '校验自愈通过', '已修正所有拦截项', true);
    }
  }

  recordPopupShown(id, title) {
    this.popupsShown += 1;
    this._openPopupAt.set(id, performance.now());
    this._logEvent('popup_open', title, '突发业务弹窗触发', true);
  }

  recordPopupDismissed(id, title) {
    this.popupsDismissed += 1;
    const opened = this._openPopupAt.get(id);
    if (opened) {
      const dt = Math.round(performance.now() - opened);
      this.popupReactionsMs.push(dt);
      this._openPopupAt.delete(id);
      this._logEvent('popup_close', title, `响应耗时 ${(dt / 1000).toFixed(2)}s`, true);
    }
  }

  finish() {
    if (this.status === 'finished') return this.getSnapshot();
    const now = performance.now();
    if (this.status === 'idle') {
      this.startedAt = now;
      this.ttfaMs = 0;
    } else if (this._sectionEnteredAt !== null) {
      const prev = this.currentSection || 'default';
      this.sectionTimesMs[prev] = (this.sectionTimesMs[prev] || 0) + (now - this._sectionEnteredAt);
    }
    this.finishedAt = now;
    this.status = 'finished';
    this._stopTicker();
    this._logEvent('finish', '完成填报并评分', `总耗时 ${(this.getElapsedMs() / 1000).toFixed(2)}s`, true);
    this._notify();
    return this.getSnapshot();
  }

  getElapsedMs() {
    if (this.status === 'idle' || this.startedAt === null) return 0;
    const end = this.finishedAt ?? performance.now();
    return Math.max(0, end - this.startedAt);
  }

  getActionRatePerMin() {
    const mins = this.getElapsedMs() / 60000;
    if (mins < 0.015) return 0;
    const ops = this.clicks + this.inputs + this.scrolls + this.drags;
    return Math.round(ops / mins);
  }

  getSnapshot() {
    const durationMs = Math.round(this.getElapsedMs());
    const activeMs = Math.max(0, durationMs - Math.round(this.idleMs));
    const totalOps = this.clicks + this.inputs + this.scrolls + this.drags;
    const totalTrustCheck = this.trustedEvents + this.untrustedEvents;
    const avgIki = this.ikiSamples.length
      ? Math.round(this.ikiSamples.reduce((a, b) => a + b, 0) / this.ikiSamples.length)
      : null;
    const avgChunk = this.chunkSizes.length
      ? Number((this.chunkSizes.reduce((a, b) => a + b, 0) / this.chunkSizes.length).toFixed(2))
      : null;
    const avgPopupReactMs = this.popupReactionsMs.length
      ? Math.round(this.popupReactionsMs.reduce((a, b) => a + b, 0) / this.popupReactionsMs.length)
      : null;

    // Infer dominant input signature
    let inputSignature = '混合/未采样';
    const mc = this.inputModeCounts;
    const totalInputModes = mc.humanTyping + mc.chunkInjection + mc.clipboardPaste + mc.programmatic;
    if (totalInputModes > 0) {
      if (mc.programmatic / totalInputModes > 0.4) {
        inputSignature = '脚本/DOM合成注入 (Untrusted)';
      } else if (mc.chunkInjection / totalInputModes > 0.35) {
        inputSignature = `分块 Unicode 注入 (均值 ${avgChunk ?? '-'} 字/块 · 典型 Doudive/IME 特征)`;
      } else if (mc.clipboardPaste / totalInputModes > 0.45) {
        inputSignature = '高频剪贴板粘贴流 (Cmd+V)';
      } else {
        inputSignature = `逐字敲击流 (均值 IKI ${avgIki ?? '-'} ms · 典型人类打字特征)`;
      }
    }

    const sectionTimesSec = {};
    for (const [k, v] of Object.entries(this.sectionTimesMs)) {
      sectionTimesSec[k] = Number((v / 1000).toFixed(2));
    }

    return {
      status: this.status,
      durationMs,
      durationSec: Number((durationMs / 1000).toFixed(2)),
      ttfaMs: this.ttfaMs ?? 0,
      activeMs,
      idleMs: Math.round(this.idleMs),
      activeRatioPct: durationMs > 0 ? Math.round((activeMs / durationMs) * 100) : 100,
      clicks: this.clicks,
      misclicks: this.misclicks,
      misclickRatePct: this.clicks > 0 ? Number(((this.misclicks / this.clicks) * 100).toFixed(1)) : 0,
      inputs: this.inputs,
      keydowns: this.keydowns,
      backspaces: this.backspaces,
      pastes: this.pastes,
      scrolls: this.scrolls,
      drags: this.drags,
      totalOps,
      opsPerMin: durationMs > 500 ? Math.round((totalOps / durationMs) * 60000) : 0,
      clicksPerMin: durationMs > 500 ? Math.round((this.clicks / durationMs) * 60000) : 0,
      trustedRatioPct: totalTrustCheck > 0 ? Math.round((this.trustedEvents / totalTrustCheck) * 100) : 100,
      avgIkiMs: avgIki,
      avgChunkSize: avgChunk,
      inputSignature,
      inputModeCounts: { ...this.inputModeCounts },
      reworkCount: this.reworkCount,
      reworkFieldCount: this.reworkFields.size,
      validationFails: this.validationFails,
      validationHealed: this.validationHealed,
      popupsShown: this.popupsShown,
      popupsDismissed: this.popupsDismissed,
      avgPopupReactMs,
      sectionTimesSec,
      events: this.events.slice(-400),
    };
  }

  _recordActivity(isTrusted) {
    const now = performance.now();
    if (this.lastEventAt !== null) {
      const gap = now - this.lastEventAt;
      if (gap > 1500) {
        this.idleMs += gap;
      }
    }
    this.lastEventAt = now;
    if (isTrusted) this.trustedEvents += 1;
    else this.untrustedEvents += 1;
  }

  _isInteractiveNode(node, path) {
    if (!node || node.nodeType !== 1) return false;
    if (node.matches && node.matches(INTERACTIVE_SELECTOR)) return true;
    if (node.closest && node.closest(INTERACTIVE_SELECTOR)) return true;
    return path.some((el) => el && el.nodeType === 1 && el.matches && el.matches(INTERACTIVE_SELECTOR));
  }

  _fieldKeyOf(node) {
    if (!node || node.nodeType !== 1) return null;
    if (node.dataset && node.dataset.field) return node.dataset.field;
    const host = node.getRootNode && node.getRootNode().host;
    if (host && host.dataset && host.dataset.field) return host.dataset.field;
    const closest = node.closest ? node.closest('[data-field]') : null;
    return closest ? closest.dataset.field : null;
  }

  _describeTarget(node) {
    if (!node || node.nodeType !== 1) return '页面区域';
    const key = this._fieldKeyOf(node);
    const label = node.getAttribute?.('aria-label') || node.dataset?.label || node.placeholder || node.textContent?.trim().slice(0, 20);
    if (key && label) return `${label} (${key})`;
    return label || key || node.tagName.toLowerCase();
  }

  _logEvent(type, target, detail, isTrusted, extra = null) {
    if (this.events.length >= 2000) return;
    this.events.push({
      tMs: Math.round(this.getElapsedMs()),
      type,
      target,
      detail,
      trusted: !!isTrusted,
      ...(extra || {}),
    });
  }

  _startTicker() {
    this._stopTicker();
    this._timerId = setInterval(() => this._notify(), 80);
  }

  _stopTicker() {
    if (this._timerId) {
      clearInterval(this._timerId);
      this._timerId = null;
    }
  }

  _notify() {
    if (this.onTick) this.onTick(this);
  }
}

export function formatDuration(ms) {
  const safe = Math.max(0, Math.floor(ms));
  const mins = Math.floor(safe / 60000);
  const secs = Math.floor((safe % 60000) / 1000);
  const centis = Math.floor((safe % 1000) / 10);
  return `${String(mins).padStart(2, '0')}:${String(secs).padStart(2, '0')}.${String(centis).padStart(2, '0')}`;
}
