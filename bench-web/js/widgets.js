/**
 * FormBench Enterprise Widget Library
 * Includes Shadow DOM Web Component inputs, async searchable comboboxes,
 * custom calendar datepicker, tag chips, modal table pickers, pointer-based drag sort,
 * scroll-to-bottom agreements, and attachment selectors.
 */

export function escapeHtml(str) {
  return String(str ?? '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;');
}

// Register <fb-shadow-field> Web Component (tests Shadow DOM vs AX-tree grounding)
class FbShadowField extends HTMLElement {
  constructor() {
    super();
    this.attachShadow({ mode: 'open' });
    this._value = '';
  }

  connectedCallback() {
    this._render();
  }

  set value(v) {
    this._value = v ?? '';
    const inp = this.shadowRoot?.querySelector('input');
    if (inp && inp.value !== this._value) inp.value = this._value;
  }

  get value() {
    const inp = this.shadowRoot?.querySelector('input');
    return inp ? inp.value : this._value;
  }

  setError(msg) {
    const wrap = this.shadowRoot?.querySelector('.sw-wrap');
    const errEl = this.shadowRoot?.querySelector('.sw-err');
    if (wrap) wrap.classList.toggle('has-error', Boolean(msg));
    if (errEl) errEl.textContent = msg || '';
  }

  _render() {
    const label = this.getAttribute('label') || '';
    const field = this.getAttribute('field') || '';
    const placeholder = this.getAttribute('placeholder') || '';
    const required = this.hasAttribute('required');
    const dense = this.hasAttribute('dense');
    const hint = this.getAttribute('hint') || '';
    this._value = this.getAttribute('initial-value') ?? this._value;

    this.shadowRoot.innerHTML = `
      <style>
        :host { display: block; min-width: 0; font-family: "PingFang SC", -apple-system, sans-serif; }
        .sw-wrap { display: flex; flex-direction: column; gap: 4px; }
        .sw-label { font-size: 12px; font-weight: 600; color: #434e63; display: flex; align-items: center; justify-content: space-between; gap: 6px; }
        .sw-req { color: #c2272d; margin-left: 2px; }
        .sw-badge { font-size: 10px; font-weight: 700; color: #5b21b6; background: #ede9fe; padding: 0 5px; border-radius: 3px; letter-spacing: 0.03em; }
        .sw-hint { font-size: 11px; color: #6e7b91; font-weight: 400; }
        input {
          width: 100%; box-sizing: border-box; background: #fff;
          border: 1px solid #c2cad9; border-radius: 4px;
          padding: ${dense ? '4px 7px' : '6px 9px'};
          font-size: ${dense ? '12px' : '13px'};
          height: ${dense ? '28px' : 'auto'};
          color: #141a26; font-family: inherit; outline: none;
        }
        input:focus { border-color: #1d4ed8; box-shadow: 0 0 0 3px rgba(29, 78, 216, 0.18); }
        .has-error input { border-color: #c2272d; background: #fffafa; }
        .sw-err { font-size: 11.5px; color: #c2272d; min-height: 15px; }
      </style>
      <div class="sw-wrap">
        <div class="sw-label">
          <span>${escapeHtml(label)}${required ? '<span class="sw-req">*</span>' : ''}</span>
          <span style="display:inline-flex;gap:4px;align-items:center;">
            ${hint ? `<span class="sw-hint">${escapeHtml(hint)}</span>` : ''}
            <span class="sw-badge">SHADOW</span>
          </span>
        </div>
        <input type="text" data-field="${escapeHtml(field)}" aria-label="${escapeHtml(label)}" placeholder="${escapeHtml(placeholder)}" />
        <div class="sw-err"></div>
      </div>
    `;
    const inp = this.shadowRoot.querySelector('input');
    inp.value = this._value;
    inp.addEventListener('input', () => {
      this._value = inp.value;
      this.dispatchEvent(new CustomEvent('fb-change', { detail: { value: inp.value }, bubbles: true, composed: true }));
    });
  }
}

export function registerShadowWidgets() {
  if (!customElements.get('fb-shadow-field')) {
    customElements.define('fb-shadow-field', FbShadowField);
  }
}

// Track open floating popovers so clicking outside closes them cleanly
let activePopoverCloser = null;
document.addEventListener('pointerdown', (ev) => {
  if (activePopoverCloser) {
    activePopoverCloser(ev);
  }
});

export function closeActivePopovers() {
  if (activePopoverCloser) {
    activePopoverCloser(null, true);
  }
}

export function createFieldShell({ field, label, required = false, hint = '', spanClass = '' }) {
  const wrap = document.createElement('div');
  wrap.className = `field ${spanClass}`.trim();
  wrap.dataset.fieldWrap = field;

  const lbl = document.createElement('label');
  lbl.className = 'field-label';
  lbl.innerHTML = `<span>${escapeHtml(label)}${required ? '<span class="req">*</span>' : ''}</span>${hint ? `<span class="field-hint">${escapeHtml(hint)}</span>` : ''}`;
  wrap.appendChild(lbl);

  const err = document.createElement('div');
  err.className = 'field-error-msg';
  err.dataset.errorFor = field;
  wrap._errEl = err;
  wrap._labelEl = lbl;
  return wrap;
}

export function createTextField({
  field, label, value = '', placeholder = '', required = false, hint = '',
  type = 'text', multiline = false, readonly = false, dense = false,
  shadow = false, spanClass = '', onChange,
}) {
  if (shadow && !multiline && !readonly) {
    const hostWrap = document.createElement('div');
    hostWrap.className = spanClass;
    hostWrap.dataset.fieldWrap = field;
    const el = document.createElement('fb-shadow-field');
    el.dataset.field = field;
    el.setAttribute('field', field);
    el.setAttribute('label', label);
    el.setAttribute('placeholder', placeholder);
    el.setAttribute('initial-value', String(value ?? ''));
    if (required) el.setAttribute('required', '');
    if (dense) el.setAttribute('dense', '');
    if (hint) el.setAttribute('hint', hint);
    el.addEventListener('fb-change', (ev) => onChange?.(ev.detail.value));
    hostWrap.appendChild(el);
    return hostWrap;
  }

  const wrap = createFieldShell({ field, label, required, hint, spanClass });
  const input = document.createElement(multiline ? 'textarea' : 'input');
  input.className = multiline ? 'textarea' : `input ${dense ? 'dense' : ''}`.trim();
  if (!multiline) input.type = type;
  input.value = value ?? '';
  input.placeholder = placeholder;
  input.readOnly = readonly;
  input.dataset.field = field;
  input.dataset.label = label;
  input.setAttribute('aria-label', label);
  input.addEventListener('input', () => onChange?.(input.value));
  wrap.appendChild(input);
  wrap.appendChild(wrap._errEl);
  return wrap;
}

export function createNativeSelect({
  field, label, value = '', options = [], placeholder = '请选择...',
  required = false, hint = '', dense = false, spanClass = '', onChange,
}) {
  const wrap = createFieldShell({ field, label, required, hint, spanClass });
  const sel = document.createElement('select');
  sel.className = `select ${dense ? 'dense' : ''}`.trim();
  sel.dataset.field = field;
  sel.dataset.label = label;
  sel.setAttribute('aria-label', label);

  const emptyOpt = document.createElement('option');
  emptyOpt.value = '';
  emptyOpt.textContent = placeholder;
  sel.appendChild(emptyOpt);

  for (const opt of options) {
    const o = document.createElement('option');
    const val = typeof opt === 'string' ? opt : opt.value;
    const text = typeof opt === 'string' ? opt : opt.label;
    o.value = val;
    o.textContent = text;
    if (val === value) o.selected = true;
    sel.appendChild(o);
  }
  sel.addEventListener('change', () => onChange?.(sel.value));
  wrap.appendChild(sel);
  wrap.appendChild(wrap._errEl);
  return wrap;
}

export function createSearchSelect({
  field, label, value = '', options = [], placeholder = '点击检索并选择...',
  required = false, hint = '', dense = false, spanClass = '',
  asyncDelayMs = 0, onChange,
}) {
  const wrap = createFieldShell({ field, label, required, hint, spanClass });
  const combo = document.createElement('div');
  combo.className = 'combo-wrap';

  const normalizedOpts = options.map((o) =>
    typeof o === 'string' ? { value: o, label: o, sub: '' } : { value: o.value, label: o.label ?? o.value, sub: o.sub ?? '' }
  );

  const findLabel = (v) => normalizedOpts.find((o) => o.value === v)?.label || v;

  const trigger = document.createElement('button');
  trigger.type = 'button';
  trigger.className = `combo-trigger ${dense ? 'dense' : ''} ${value ? '' : 'placeholder'}`.trim();
  trigger.dataset.field = field;
  trigger.dataset.label = label;
  trigger.innerHTML = `<span class="combo-text">${escapeHtml(value ? findLabel(value) : placeholder)}</span><span class="combo-caret">▼</span>`;

  let popover = null;
  let loadTimer = null;

  const close = () => {
    if (loadTimer) { clearTimeout(loadTimer); loadTimer = null; }
    if (popover) { popover.remove(); popover = null; }
    if (activePopoverCloser === outsideHandler) activePopoverCloser = null;
  };

  const outsideHandler = (ev, force) => {
    if (force || (ev && !combo.contains(ev.target))) close();
  };

  const renderOptions = (listEl, query) => {
    const q = query.trim().toLowerCase();
    const matched = normalizedOpts.filter(
      (o) => !q || o.label.toLowerCase().includes(q) || o.value.toLowerCase().includes(q) || (o.sub && o.sub.toLowerCase().includes(q))
    );
    listEl.innerHTML = '';
    if (!matched.length) {
      listEl.innerHTML = '<div class="combo-empty">未找到匹配项</div>';
      return;
    }
    for (const opt of matched) {
      const item = document.createElement('div');
      item.className = `combo-option ${opt.value === value ? 'selected' : ''}`;
      item.setAttribute('role', 'option');
      item.dataset.field = field;
      item.dataset.label = `${label}:${opt.label}`;
      item.innerHTML = `<span>${escapeHtml(opt.label)}</span>${opt.sub ? `<span class="combo-option-sub">${escapeHtml(opt.sub)}</span>` : ''}`;
      item.addEventListener('click', () => {
        value = opt.value;
        trigger.classList.remove('placeholder');
        trigger.querySelector('.combo-text').textContent = opt.label;
        close();
        onChange?.(opt.value, opt);
      });
      listEl.appendChild(item);
    }
  };

  trigger.addEventListener('click', () => {
    if (popover) { close(); return; }
    closeActivePopovers();

    popover = document.createElement('div');
    popover.className = 'combo-popover';
    popover.innerHTML = `
      <div class="combo-search-box">
        <input type="text" class="combo-search-input" placeholder="输入关键词筛选..." data-field="${escapeHtml(field)}_search" aria-label="筛选${escapeHtml(label)}" />
      </div>
      <div class="combo-list" role="listbox"></div>
    `;
    combo.appendChild(popover);
    activePopoverCloser = outsideHandler;

    const searchInp = popover.querySelector('.combo-search-input');
    const listEl = popover.querySelector('.combo-list');

    const scheduleRender = (q) => {
      if (loadTimer) clearTimeout(loadTimer);
      if (asyncDelayMs > 0) {
        listEl.innerHTML = `<div class="combo-loading">正在检索 (${asyncDelayMs}ms)...</div>`;
        loadTimer = setTimeout(() => renderOptions(listEl, q), asyncDelayMs);
      } else {
        renderOptions(listEl, q);
      }
    };

    scheduleRender('');
    searchInp.focus();
    searchInp.addEventListener('input', () => scheduleRender(searchInp.value));
  });

  combo.appendChild(trigger);
  wrap.appendChild(combo);
  wrap.appendChild(wrap._errEl);
  return wrap;
}

export function createDatePicker({
  field, label, value = '', required = false, hint = '', dense = false,
  spanClass = '', defaultMonth = '2026-12', onChange,
}) {
  const wrap = createFieldShell({ field, label, required, hint, spanClass });
  const box = document.createElement('div');
  box.className = 'date-wrap';

  const inp = document.createElement('input');
  inp.type = 'text';
  inp.className = `input mono ${dense ? 'dense' : ''}`.trim();
  inp.placeholder = 'YYYY-MM-DD';
  inp.value = value ?? '';
  inp.dataset.field = field;
  inp.dataset.label = label;
  inp.setAttribute('aria-label', label);
  inp.addEventListener('input', () => {
    value = inp.value;
    onChange?.(inp.value);
  });

  const btn = document.createElement('button');
  btn.type = 'button';
  btn.className = 'date-cal-btn';
  btn.textContent = '📅';
  btn.title = '打开日历选择';
  btn.dataset.field = `${field}_calbtn`;
  btn.dataset.label = `${label}日历`;

  let popover = null;
  const close = () => {
    if (popover) { popover.remove(); popover = null; }
    if (activePopoverCloser === outsideHandler) activePopoverCloser = null;
  };
  const outsideHandler = (ev, force) => {
    if (force || (ev && !box.contains(ev.target))) close();
  };

  const openCalendar = () => {
    if (popover) { close(); return; }
    closeActivePopovers();
    const seed = /^\d{4}-\d{2}/.test(value) ? value : `${defaultMonth}-01`;
    let [curY, curM] = seed.split('-').map(Number);
    if (!curY || !curM) { curY = 2026; curM = 12; }

    popover = document.createElement('div');
    popover.className = 'date-popover';
    box.appendChild(popover);
    activePopoverCloser = outsideHandler;

    const draw = () => {
      const firstDow = new Date(curY, curM - 1, 1).getDay();
      const daysInMonth = new Date(curY, curM, 0).getDate();
      let cells = ['日', '一', '二', '三', '四', '五', '六'].map((d) => `<div class="cal-dow">${d}</div>`).join('');
      for (let i = 0; i < firstDow; i += 1) cells += '<div></div>';
      for (let d = 1; d <= daysInMonth; d += 1) {
        const ds = `${curY}-${String(curM).padStart(2, '0')}-${String(d).padStart(2, '0')}`;
        cells += `<button type="button" class="cal-day ${ds === value ? 'selected' : ''}" data-date="${ds}">${d}</button>`;
      }
      popover.innerHTML = `
        <div class="cal-head">
          <div class="cal-nav">
            <button type="button" data-nav="py">«</button>
            <button type="button" data-nav="pm">‹</button>
          </div>
          <span class="tabular">${curY}年 ${String(curM).padStart(2, '0')}月</span>
          <div class="cal-nav">
            <button type="button" data-nav="nm">›</button>
            <button type="button" data-nav="ny">»</button>
          </div>
        </div>
        <div class="cal-grid">${cells}</div>
      `;
      popover.querySelectorAll('[data-nav]').forEach((b) => {
        b.addEventListener('click', (ev) => {
          ev.stopPropagation();
          const nav = b.dataset.nav;
          if (nav === 'py') curY -= 1;
          else if (nav === 'ny') curY += 1;
          else if (nav === 'pm') { curM -= 1; if (curM < 1) { curM = 12; curY -= 1; } }
          else if (nav === 'nm') { curM += 1; if (curM > 12) { curM = 1; curY += 1; } }
          draw();
        });
      });
      popover.querySelectorAll('.cal-day').forEach((b) => {
        b.addEventListener('click', (ev) => {
          ev.stopPropagation();
          value = b.dataset.date;
          inp.value = value;
          onChange?.(value);
          close();
        });
      });
    };
    draw();
  };

  btn.addEventListener('click', openCalendar);
  box.appendChild(inp);
  box.appendChild(btn);
  wrap.appendChild(box);
  wrap.appendChild(wrap._errEl);
  return wrap;
}

export function createTagInput({
  field, label, values = [], suggestions = [], required = false, hint = '',
  spanClass = '', onChange,
}) {
  const wrap = createFieldShell({ field, label, required, hint, spanClass });
  let tags = [...values];

  const box = document.createElement('div');
  box.className = 'tag-box';

  const addRow = document.createElement('div');
  addRow.className = 'tag-add-row';
  const inp = document.createElement('input');
  inp.type = 'text';
  inp.className = 'input dense';
  inp.placeholder = '输入标签后点右侧添加，或点下方候选项';
  inp.dataset.field = `${field}_input`;
  inp.dataset.label = `${label}输入`;

  const addBtn = document.createElement('button');
  addBtn.type = 'button';
  addBtn.className = 'btn btn-sm';
  addBtn.textContent = '+ 添加';
  addBtn.dataset.field = `${field}_add`;

  const quickRow = document.createElement('div');
  quickRow.className = 'tag-quick-list';

  const sync = () => {
    box.innerHTML = '';
    if (!tags.length) {
      box.innerHTML = '<span style="font-size:12px;color:#8c98ad;">尚未添加标签</span>';
    } else {
      for (const t of tags) {
        const pill = document.createElement('span');
        pill.className = 'tag-pill';
        pill.innerHTML = `<span>${escapeHtml(t)}</span>`;
        const rm = document.createElement('button');
        rm.type = 'button';
        rm.className = 'tag-remove';
        rm.textContent = '×';
        rm.title = `取消标签 ${t}`;
        rm.setAttribute('aria-label', `取消标签${t}`);
        rm.addEventListener('click', () => {
          tags = tags.filter((x) => x !== t);
          sync();
          onChange?.([...tags]);
        });
        pill.appendChild(rm);
        box.appendChild(pill);
      }
    }

    quickRow.innerHTML = '';
    for (const s of suggestions) {
      if (tags.includes(s)) continue;
      const chip = document.createElement('button');
      chip.type = 'button';
      chip.className = 'tag-suggest';
      chip.textContent = `+ ${s}`;
      chip.addEventListener('click', () => {
        if (!tags.includes(s)) {
          tags.push(s);
          sync();
          onChange?.([...tags]);
        }
      });
      quickRow.appendChild(chip);
    }
  };

  addBtn.addEventListener('click', () => {
    const v = inp.value.trim();
    if (v && !tags.includes(v)) {
      tags.push(v);
      inp.value = '';
      sync();
      onChange?.([...tags]);
    }
  });

  addRow.appendChild(inp);
  addRow.appendChild(addBtn);
  wrap.appendChild(box);
  wrap.appendChild(addRow);
  if (suggestions.length) wrap.appendChild(quickRow);
  wrap.appendChild(wrap._errEl);
  sync();
  return wrap;
}

export function createRadioCards({
  field, label, value = '', options = [], required = false, hint = '', spanClass = '', onChange,
}) {
  const wrap = createFieldShell({ field, label, required, hint, spanClass });
  const group = document.createElement('div');
  group.className = 'radio-cards';
  group.setAttribute('role', 'radiogroup');

  const draw = () => {
    group.innerHTML = '';
    for (const opt of options) {
      const val = typeof opt === 'string' ? opt : opt.value;
      const text = typeof opt === 'string' ? opt : opt.label;
      const card = document.createElement('label');
      card.className = `radio-card ${value === val ? 'checked' : ''}`;
      card.dataset.field = field;
      card.dataset.label = `${label}:${text}`;
      card.innerHTML = `<input type="radio" name="rg_${escapeHtml(field)}" value="${escapeHtml(val)}" ${value === val ? 'checked' : ''} style="accent-color:#1d4ed8;" /><span>${escapeHtml(text)}</span>`;
      card.addEventListener('click', () => {
        if (value !== val) {
          value = val;
          draw();
          onChange?.(val);
        }
      });
      group.appendChild(card);
    }
  };
  draw();
  wrap.appendChild(group);
  wrap.appendChild(wrap._errEl);
  return wrap;
}

export function createSwitchRow({
  field, label, desc = '', checked = false, spanClass = '', onChange,
}) {
  const wrap = document.createElement('div');
  wrap.className = `field ${spanClass}`.trim();
  wrap.dataset.fieldWrap = field;

  const row = document.createElement('div');
  row.className = 'switch-row';
  row.innerHTML = `
    <div>
      <div style="font-size:12.5px;font-weight:600;color:var(--ink-primary);">${escapeHtml(label)}</div>
      ${desc ? `<div style="font-size:11.5px;color:var(--ink-muted);">${escapeHtml(desc)}</div>` : ''}
    </div>
  `;
  const btn = document.createElement('button');
  btn.type = 'button';
  btn.className = `switch-btn ${checked ? 'on' : ''}`;
  btn.setAttribute('role', 'switch');
  btn.setAttribute('aria-checked', String(checked));
  btn.dataset.field = field;
  btn.dataset.label = label;
  btn.addEventListener('click', () => {
    checked = !checked;
    btn.classList.toggle('on', checked);
    btn.setAttribute('aria-checked', String(checked));
    onChange?.(checked);
  });
  row.appendChild(btn);
  wrap.appendChild(row);
  return wrap;
}

export function createModalPicker({
  field, label, value = '', displayValue = '', placeholder = '尚未选用',
  buttonText = '检索选用', modalTitle = '检索并选用', columns = [], rows = [],
  required = false, hint = '', spanClass = '', asyncDelayMs = 0, openModal, onChange,
}) {
  const wrap = createFieldShell({ field, label, required, hint, spanClass });
  const display = document.createElement('div');
  display.className = 'picker-display';

  const textSpan = document.createElement('span');
  textSpan.className = `picker-value ${displayValue ? '' : 'empty'}`;
  textSpan.textContent = displayValue || placeholder;

  const btn = document.createElement('button');
  btn.type = 'button';
  btn.className = 'btn btn-sm';
  btn.textContent = buttonText;
  btn.dataset.field = field;
  btn.dataset.label = `${label}-${buttonText}`;

  btn.addEventListener('click', () => {
    let selectedId = value;
    let timer = null;

    openModal({
      title: modalTitle,
      wide: false,
      render(bodyEl, footEl, closeModal) {
        bodyEl.innerHTML = `
          <div style="display:flex;gap:8px;margin-bottom:10px;">
            <input type="text" class="input picker-search-input" placeholder="输入姓名、编码、部门或关键词筛选..." data-field="${escapeHtml(field)}_modal_search" />
          </div>
          <div class="data-table-wrap" style="max-height:320px;overflow-y:auto;">
            <table class="data-table">
              <thead>
                <tr>
                  <th style="width:36px;">选</th>
                  ${columns.map((c) => `<th>${escapeHtml(c.label)}</th>`).join('')}
                </tr>
              </thead>
              <tbody class="picker-tbody"></tbody>
            </table>
          </div>
        `;

        const tbody = bodyEl.querySelector('.picker-tbody');
        const searchInp = bodyEl.querySelector('.picker-search-input');

        const drawRows = (q) => {
          const kw = q.trim().toLowerCase();
          const filtered = rows.filter((r) =>
            !kw || Object.values(r).some((v) => String(v).toLowerCase().includes(kw))
          );
          if (!filtered.length) {
            tbody.innerHTML = `<tr><td colspan="${columns.length + 1}" style="text-align:center;color:var(--ink-muted);padding:20px;">无匹配记录</td></tr>`;
            return;
          }
          tbody.innerHTML = '';
          for (const r of filtered) {
            const tr = document.createElement('tr');
            tr.className = `modal-row ${r.id === selectedId ? 'selected' : ''}`;
            tr.innerHTML = `
              <td><input type="radio" name="mp_${escapeHtml(field)}" ${r.id === selectedId ? 'checked' : ''} style="accent-color:#1d4ed8;" /></td>
              ${columns.map((c) => `<td>${escapeHtml(r[c.key])}</td>`).join('')}
            `;
            tr.addEventListener('click', () => {
              selectedId = r.id;
              drawRows(searchInp.value);
            });
            tbody.appendChild(tr);
          }
        };

        const scheduleDraw = (q) => {
          if (timer) clearTimeout(timer);
          if (asyncDelayMs > 0) {
            tbody.innerHTML = `<tr><td colspan="${columns.length + 1}" style="text-align:center;color:var(--ink-muted);padding:20px;">正在查询主数据 (${asyncDelayMs}ms)...</td></tr>`;
            timer = setTimeout(() => drawRows(q), asyncDelayMs);
          } else {
            drawRows(q);
          }
        };

        scheduleDraw('');
        searchInp.focus();
        searchInp.addEventListener('input', () => scheduleDraw(searchInp.value));

        footEl.innerHTML = '';
        const cancelBtn = document.createElement('button');
        cancelBtn.type = 'button';
        cancelBtn.className = 'btn';
        cancelBtn.textContent = '取消';
        cancelBtn.addEventListener('click', closeModal);

        const okBtn = document.createElement('button');
        okBtn.type = 'button';
        okBtn.className = 'btn btn-primary';
        okBtn.textContent = '确认选用';
        okBtn.addEventListener('click', () => {
          const picked = rows.find((r) => r.id === selectedId);
          if (picked) {
            value = picked.id;
            textSpan.textContent = picked.display || picked.name || picked.id;
            textSpan.classList.remove('empty');
            onChange?.(picked);
          }
          closeModal();
        });
        footEl.appendChild(cancelBtn);
        footEl.appendChild(okBtn);
      },
    });
  });

  display.appendChild(textSpan);
  display.appendChild(btn);
  wrap.appendChild(display);
  wrap.appendChild(wrap._errEl);
  return wrap;
}

/**
 * Pointer-based Drag-and-Drop Sortable List
 * Works identically with human mouse drag AND macOS CGEvent smooth drag (Doudive Drag action).
 */
export function createDragSortList({
  field, label, items = [], hint = '按住条目上下拖拽至目标顺序', spanClass = 'span-full',
  onChange, onDragTelemetry,
}) {
  const wrap = createFieldShell({ field, label, required: true, hint, spanClass });
  let list = items.map((x) => ({ ...x }));

  const container = document.createElement('div');
  container.className = 'drag-list';
  container.dataset.field = field;

  const draw = () => {
    container.innerHTML = '';
    list.forEach((item, idx) => {
      const row = document.createElement('div');
      row.className = 'drag-item';
      row.dataset.index = String(idx);
      row.dataset.field = field;
      row.dataset.label = `拖拽节点:${item.label}`;
      row.innerHTML = `
        <div style="display:flex;align-items:center;gap:10px;">
          <span class="drag-handle">☰</span>
          <span class="tag-chip accent tabular">第 ${idx + 1} 顺位</span>
          <strong>${escapeHtml(item.label)}</strong>
          ${item.sub ? `<span style="font-size:12px;color:var(--ink-muted);">${escapeHtml(item.sub)}</span>` : ''}
        </div>
        <span style="font-size:11.5px;color:var(--ink-muted);">按住拖拽排序</span>
      `;

      row.addEventListener('pointerdown', (ev) => {
        if (ev.button !== 0) return;
        ev.preventDefault();
        const fromIdx = idx;
        let targetIdx = fromIdx;
        row.classList.add('dragging');

        const siblings = Array.from(container.querySelectorAll('.drag-item'));
        const rects = siblings.map((el) => el.getBoundingClientRect());

        const onMove = (moveEv) => {
          const y = moveEv.clientY;
          let closest = fromIdx;
          for (let i = 0; i < rects.length; i += 1) {
            const mid = rects[i].top + rects[i].height / 2;
            if (y < mid) {
              closest = i;
              break;
            }
            closest = i;
          }
          targetIdx = closest;
          siblings.forEach((el, i) => el.classList.toggle('drop-target', i === targetIdx && i !== fromIdx));
        };

        const onUp = () => {
          window.removeEventListener('pointermove', onMove);
          window.removeEventListener('pointerup', onUp);
          row.classList.remove('dragging');
          siblings.forEach((el) => el.classList.remove('drop-target'));
          if (targetIdx !== fromIdx) {
            const [moved] = list.splice(fromIdx, 1);
            list.splice(targetIdx, 0, moved);
            draw();
            onDragTelemetry?.(label, `${moved.label}: 顺位 ${fromIdx + 1} → ${targetIdx + 1}`);
            onChange?.(list.map((x) => x.id));
          }
        };

        window.addEventListener('pointermove', onMove);
        window.addEventListener('pointerup', onUp);
      });

      container.appendChild(row);
    });
  };

  draw();
  wrap.appendChild(container);
  wrap.appendChild(wrap._errEl);
  return wrap;
}

export function createScrollAgreement({
  field, label, paragraphs = [], checked = false, unlocked = false,
  checkLabel = '我已完整阅读并确认遵守上述条款', onChange,
}) {
  const wrap = createFieldShell({ field, label, required: true, spanClass: 'span-full' });

  const box = document.createElement('div');
  box.className = 'agreement-box';
  box.dataset.field = `${field}_scroll`;
  box.innerHTML = paragraphs.map((p) => `<p style="margin:0 0 8px;">${escapeHtml(p)}</p>`).join('');

  const chkWrap = document.createElement('label');
  chkWrap.className = `agreement-check ${unlocked ? '' : 'locked'}`;
  const chk = document.createElement('input');
  chk.type = 'checkbox';
  chk.disabled = !unlocked;
  chk.checked = checked;
  chk.dataset.field = field;
  chk.dataset.label = label;
  chk.style.accentColor = '#1d4ed8';

  const statusSpan = document.createElement('span');
  statusSpan.textContent = unlocked ? checkLabel : `${checkLabel}（请先将上方条款滚动到底部解锁）`;

  box.addEventListener('scroll', () => {
    if (unlocked) return;
    if (box.scrollTop + box.clientHeight >= box.scrollHeight - 10) {
      unlocked = true;
      chk.disabled = false;
      chkWrap.classList.remove('locked');
      statusSpan.textContent = `${checkLabel}（已滚到底部，已解锁）`;
      onChange?.({ unlocked: true, checked: chk.checked });
    }
  });

  chk.addEventListener('change', () => {
    onChange?.({ unlocked, checked: chk.checked });
  });

  chkWrap.appendChild(chk);
  chkWrap.appendChild(statusSpan);
  wrap.appendChild(box);
  wrap.appendChild(chkWrap);
  wrap.appendChild(wrap._errEl);
  return wrap;
}

export function createAttachSelector({
  field, label, files = [], selectedIds = [], required = false, hint = '点击勾选需要随单归档的附件文件',
  spanClass = 'span-full', onChange,
}) {
  const wrap = createFieldShell({ field, label, required, hint, spanClass });
  const selected = new Set(selectedIds);
  const grid = document.createElement('div');
  grid.className = 'attach-grid';

  const draw = () => {
    grid.innerHTML = '';
    for (const f of files) {
      const isSel = selected.has(f.id);
      const card = document.createElement('div');
      card.className = `attach-card ${isSel ? 'selected' : ''}`;
      card.dataset.field = field;
      card.dataset.label = `附件:${f.name}`;
      card.innerHTML = `
        <input type="checkbox" ${isSel ? 'checked' : ''} style="margin-top:2px;accent-color:#1d4ed8;pointer-events:none;" />
        <div style="min-width:0;">
          <div style="font-weight:600;color:var(--ink-primary);word-break:break-all;">${escapeHtml(f.name)}</div>
          <div style="font-size:11px;color:var(--ink-muted);">${escapeHtml(f.meta)}</div>
        </div>
      `;
      card.addEventListener('click', () => {
        if (selected.has(f.id)) selected.delete(f.id);
        else selected.add(f.id);
        draw();
        onChange?.(Array.from(selected));
      });
      grid.appendChild(card);
    }
  };
  draw();
  wrap.appendChild(grid);
  wrap.appendChild(wrap._errEl);
  return wrap;
}
