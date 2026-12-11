'use strict';

// Prescriptions tab: load the map (360 or another shape/GeoJSON), choose the
// monitor, say which column is which, and write it to the USB drive the way
// that monitor expects it. Uses the utilities from app.js (invoke, tr,
// escapeHtml, fmtNumber, ...).

(function () {
  const RX_PALETTE = ['#d7191c', '#f17c4a', '#fec980', '#ffffbf', '#c7e9ad', '#80bf6b', '#2b9a3f', '#1a6b30'];
  // Original border on top of the simplified one: magenta, which is not
  // confused with the rate colors and stands out on the dark background.
  const ORIGINAL_EDGE_COLOR = '#e83cf0';
  const SIMPLIFY_MAX = 20;
  const MIN_AREA_MAX = 10000; // m² (1 ha)

  function loadSaved(key, fallback) {
    try {
      const v = localStorage.getItem(key);
      return v === null ? fallback : JSON.parse(v);
    } catch (e) {
      return fallback;
    }
  }
  function save(key, value) {
    try {
      localStorage.setItem(key, JSON.stringify(value));
    } catch (e) {
      // no persistence available, not critical.
    }
  }

  const rx = {
    profiles: [],
    profileId: loadSaved('bonconverter_rx_profile', 'generic'),
    summary: null,
    columns: [], // { index, display, product, unit, include, kind, inputUnit, rates, min, max }
    slotMap: [], // fixed columns: column index (or null) for each monitor column
    rowSpacing: loadSaved('bonconverter_rx_spacing', 52.5),
    // Options of the proprietary formats, per monitor: { profile: { id: value } }.
    params: loadSaved('bonconverter_rx_params', {}),
    outputDir: null,
    folder: '',
    folderEdited: false,
    baseName: '',
    nameEdited: false,
    simplify: 0,
    straight: loadSaved('bonconverter_rx_straight', false), // straight borders (simplify) instead of curved (smooth)
    reduce: loadSaved('bonconverter_rx_reduce', false), // when smoothing, drop the vertices the curve doesn't need
    outline: loadSaved('bonconverter_rx_outline', false), // also redo the field outline
    minArea: Math.min(MIN_AREA_MAX, Number(loadSaved('bonconverter_rx_min_area', 0)) || 0), // m²: merge smaller patches into their neighbours first
    geom: null, // smoothed borders for the map: { simplifyM, vertexCount, areaHa, geometries }
    geomSeq: 0,
    geomTimer: null,
    explode: true,
    mapColumn: null,
    plan: null,
    planError: null,
    planSeq: 0,
    planTimer: null,
    path: null,
    loading: false,
    exporting: false,
    lastReport: null,
  };

  const $ = (id) => document.getElementById(id);
  const els = {
    pickBtn: $('rx-btn-pick'),
    path: $('rx-path'),
    summary: $('rx-summary'),
    profile: $('rx-profile'),
    profileInfo: $('rx-profile-info'),
    doses: $('rx-doses'),
    spacingRow: $('rx-spacing-row'),
    spacing: $('rx-spacing'),
    outputBtn: $('rx-btn-output'),
    outputPath: $('rx-output-path'),
    folder: $('rx-folder'),
    name: $('rx-name'),
    namePreview: $('rx-name-preview'),
    simplify: $('rx-simplify'),
    simplifyRange: $('rx-simplify-range'),
    simplifyStats: $('rx-simplify-stats'),
    straight: $('rx-straight'),
    reduce: $('rx-reduce'),
    reduceRow: $('rx-reduce-row'),
    outline: $('rx-outline'),
    minArea: $('rx-min-area'),
    minAreaRange: $('rx-min-area-range'),
    explode: $('rx-explode'),
    mapColumn: $('rx-map-column'),
    map: $('rx-map'),
    mapEmpty: $('rx-map-empty'),
    mapLegend: $('rx-map-legend'),
    plan: $('rx-plan'),
    status: $('rx-status'),
    exportBtn: $('rx-btn-export'),
    result: $('rx-result'),
  };

  let rxMap = null;
  let rxLayer = null;
  let rxOutline = null; // original border (built once per prescription)
  let rxOutlineFor = null;

  const profile = () => rx.profiles.find((p) => p.id === rx.profileId) || rx.profiles[0];
  const isLinear = (unit) => unit === 'per_meter' || unit === 'per_10m';
  const unitLabel = (unit) => tr(`rx.unit.${unit}`);

  // -------------------------------------------------------------------
  // Monitor profiles
  // -------------------------------------------------------------------

  async function ensureProfiles() {
    if (rx.profiles.length) return;
    try {
      rx.profiles = await invoke('rx_profiles');
    } catch (e) {
      rx.profiles = [];
    }
    if (!rx.profiles.some((p) => p.id === rx.profileId)) rx.profileId = 'generic';
    renderProfileSelect();
    applyProfileDefaults();
    renderAll();
  }

  function renderProfileSelect() {
    const byBrand = new Map();
    for (const p of rx.profiles) {
      if (!byBrand.has(p.brand)) byBrand.set(p.brand, []);
      byBrand.get(p.brand).push(p);
    }
    els.profile.innerHTML = [...byBrand]
      .map(
        ([brand, list]) =>
          `<optgroup label="${escapeAttr(brand)}">${list
            .map((p) => `<option value="${escapeAttr(p.id)}" ${p.id === rx.profileId ? 'selected' : ''}>${escapeHtml(p.models)}</option>`)
            .join('')}</optgroup>`
      )
      .join('');
  }

  function folderLabel(folder) {
    return folder ? `${folder.replace(/\//g, ' / ')} /` : tr('rx.profile.root');
  }

  function renderProfileInfo() {
    const p = profile();
    if (!p) {
      els.profileInfo.innerHTML = '';
      return;
    }
    let columns;
    if (p.layout === 'free') columns = tr('rx.profile.colsFree');
    else if (p.layout === 'one_per_file') columns = tr('rx.profile.colsOnePerFile', { name: p.oneColumnName });
    else columns = `${p.slots.map((s) => s.name).join(', ')}${p.layout === 'fixed' ? ` (${tr('rx.profile.colsFixedNote')})` : ''}`;
    const limits = [
      p.maxZones ? tr('rx.profile.maxZones', { n: p.maxZones }) : null,
      p.maxKb ? tr('rx.profile.maxKb', { n: p.maxKb }) : null,
      p.maxRates ? tr('rx.profile.maxRates', { n: p.maxRates }) : null,
    ].filter(Boolean);
    const nameRule =
      p.nameStyle === 'dos83' ? tr('rx.profile.name83') : tr('rx.profile.nameMax', { n: p.nameMax });
    const filesText = p.native
      ? `${p.nativeFiles.map((f) => f.replace('{name}', rx.baseName || tr('rx.profile.nameToken'))).join('  ')}`
      : p.files.map((f) => `.${f}`).join(' ');
    els.profileInfo.innerHTML = `
      ${p.native ? `<p class="hint native-badge">${escapeHtml(tr('rx.profile.nativeFormat'))}</p>` : ''}
      <dl class="profile-dl">
        <dt>${escapeHtml(tr('rx.profile.folder'))}</dt><dd><code>${escapeHtml(folderLabel(p.folder))}</code></dd>
        <dt>${escapeHtml(tr('rx.profile.files'))}</dt><dd>${p.native ? `<code>${escapeHtml(filesText)}</code>` : escapeHtml(filesText)} · ${escapeHtml(nameRule)}</dd>
        <dt>${escapeHtml(tr('rx.profile.seedUnit'))}</dt><dd>${escapeHtml(unitLabel(p.seedUnit))}</dd>
        <dt>${escapeHtml(tr('rx.profile.columns'))}</dt><dd>${escapeHtml(columns)}</dd>
        ${limits.length ? `<dt>${escapeHtml(tr('rx.profile.limits'))}</dt><dd>${escapeHtml(limits.join(' · '))}</dd>` : ''}
      </dl>
      ${p.params.length ? `<div class="native-params"><h3>${escapeHtml(tr('rx.profile.params'))}</h3>${p.params.map(paramField).join('')}</div>` : ''}
      ${p.notes.length ? `<details class="profile-notes"><summary>${escapeHtml(tr('rx.profile.notes'))}</summary><ul>${p.notes
        .map((n) => `<li>${escapeHtml(n)}</li>`)
        .join('')}</ul></details>` : ''}`;
  }

  /// Value of a format option: the one the user entered or the default.
  function paramValue(p, q) {
    const saved = (rx.params[p.id] || {})[q.id];
    return saved === undefined || saved === null || saved === '' ? q.default : saved;
  }

  function paramField(q) {
    const p = profile();
    const value = paramValue(p, q);
    const input = q.choices.length
      ? `<select class="select select-small" data-param="${escapeAttr(q.id)}">${q.choices
          .map(([v, label]) => `<option value="${escapeAttr(v)}" ${v === value ? 'selected' : ''}>${escapeHtml(label)}</option>`)
          .join('')}</select>`
      : `<input type="text" class="num-input" data-param="${escapeAttr(q.id)}" value="${escapeAttr(value)}" />`;
    return `<div class="field-row" title="${escapeAttr(q.help)}">
        <label>${escapeHtml(q.label)}</label>${input}${q.unit ? `<span class="hint">${escapeHtml(q.unit)}</span>` : ''}
      </div>
      ${q.help ? `<p class="hint param-help">${escapeHtml(q.help)}</p>` : ''}`;
  }

  function onParamChange(ev) {
    const t = ev.target;
    if (t.dataset.param === undefined) return;
    const p = profile();
    rx.params[p.id] = { ...(rx.params[p.id] || {}), [t.dataset.param]: t.value };
    save('bonconverter_rx_params', rx.params);
    schedulePlan();
  }
  els.profileInfo.addEventListener('change', onParamChange);
  els.profileInfo.addEventListener('input', onParamChange);

  /// When the monitor changes: its folder, a name that follows its rules and
  /// the fixed columns assigned to what looks like seed/fertilizer.
  async function applyProfileDefaults() {
    const p = profile();
    if (!p) return;
    if (!rx.folderEdited) rx.folder = p.folder;
    if (p.layout === 'fixed' || p.layout === 'named') {
      const used = new Set();
      rx.slotMap = p.slots.map((slot) => {
        const col = rx.columns.find((c) => c.include && c.kind === slot.kind && !used.has(c.index));
        if (col) used.add(col.index);
        return col ? col.index : null;
      });
    } else {
      rx.slotMap = [];
    }
    if (rx.summary && !rx.nameEdited) {
      try {
        rx.baseName = (await invoke('rx_suggested_name', { profileId: p.id, rxName: rx.summary.name })) || rx.baseName;
      } catch (e) {
        // keep the previous name
      }
    }
  }

  // -------------------------------------------------------------------
  // Load the prescription
  // -------------------------------------------------------------------

  async function pickFile() {
    let path;
    try {
      path = await invoke('pick_rx_file');
    } catch (e) {
      return;
    }
    if (path) loadFile(path);
  }

  async function loadFile(path) {
    await ensureProfiles();
    rx.loading = true;
    rx.summary = null;
    rx.geom = null;
    rx.geomSeq++;
    rx.plan = null;
    rx.planError = null;
    rx.lastReport = null;
    els.result.innerHTML = '';
    rx.path = path;
    els.path.textContent = path;
    els.summary.innerHTML = `<p class="hint"><span class="spinner"></span> ${escapeHtml(tr('rx.loading'))}</p>`;
    try {
      rx.summary = await invoke('rx_load', { path });
    } catch (err) {
      rx.loading = false;
      els.summary.innerHTML = `<div class="inline-error">${escapeHtml(tr('rx.loadError', { error: errorText(err) }))}</div>`;
      clearMap();
      renderAll();
      return;
    }
    rx.loading = false;
    const s = rx.summary;
    const withValues = s.columns.filter((c) => c.numeric && c.nullCount < s.featureCount);
    const doses = withValues.filter((c) => c.isDose);
    // If none is named like a rate but there is a single numeric column that
    // changes from zone to zone, that's the one (a hand-made map with "VALOR").
    const varying = withValues.filter((c) => c.distinctCount > 1);
    const autoPick = !doses.length && varying.length === 1 ? varying[0].index : null;
    // If there are columns that are clearly rates, only those: 360's
    // "Surface (has)" or "Área de ensayo" are numeric but not rates.
    rx.columns = (doses.length ? doses : withValues).map((c) => ({
      index: c.index,
      display: c.display,
      product: c.product,
      unit: c.unit,
      include: doses.length > 0 || c.index === autoPick,
      kind: c.guessKind || 'other',
      // If it is later marked as seed, it starts with the unit the values suggest.
      inputUnit: c.guessSeedUnit,
      rates: c.rates,
      distinctCount: c.distinctCount,
      min: c.min,
      max: c.max,
    }));
    rx.mapColumn = (rx.columns.find((c) => c.include) || rx.columns[0] || {}).index ?? null;
    rx.nameEdited = false;
    await applyProfileDefaults();
    renderAll();
    renderMap(true);
    scheduleGeometry();
    schedulePlan();
  }

  function renderSummary() {
    const s = rx.summary;
    if (!s) {
      if (!rx.loading && !els.summary.querySelector('.inline-error')) els.summary.innerHTML = '';
      return;
    }
    const warnings = s.warnings.length
      ? `<ul class="warning-list">${s.warnings.map((w) => `<li>${escapeHtml(w)}</li>`).join('')}</ul>`
      : '';
    els.summary.innerHTML = `
      <div class="rx-summary">
        <div class="rx-name">${escapeHtml(s.name)}</div>
        <div class="muted">${escapeHtml(
          tr('rx.summary.stats', {
            zones: fmtNumber(s.featureCount, 0),
            polygons: fmtNumber(s.polygonCount, 0),
            ha: fmtNumber(s.areaHa, 2),
            vertices: fmtNumber(s.vertexCount, 0),
          })
        )}</div>
        ${warnings}
      </div>`;
  }

  // -------------------------------------------------------------------
  // Rates: which column is which
  // -------------------------------------------------------------------

  function columnLabel(c) {
    const extra = [c.product, c.unit].filter(Boolean).join(' · ');
    return `${escapeHtml(c.display)}${extra ? ` <span class="muted">(${escapeHtml(extra)})</span>` : ''}`;
  }

  function ratesText(c) {
    if (c.rates && c.rates.length) {
      const shown = c.rates.slice(0, 6).map((r) => fmtNumber(r.value)).join(' · ');
      return c.rates.length > 6 ? `${shown} …` : shown;
    }
    return `${fmtNumber(c.min)} – ${fmtNumber(c.max)} (${tr('rx.doses.distinct', { n: c.distinctCount })})`;
  }

  function seedUnitSelect(c) {
    return `<select class="select select-small" data-unit="${c.index}">${['per_ha', 'thousand_per_ha', 'per_meter', 'per_10m']
      .map((u) => `<option value="${u}" ${c.inputUnit === u ? 'selected' : ''}>${escapeHtml(unitLabel(u))}</option>`)
      .join('')}</select>`;
  }

  /// Proprietary formats: the product unit is stored in the file.
  function otherUnitSelect(c) {
    const value = c.otherUnit || profile().otherUnit;
    return `<select class="select select-small" data-other-unit="${c.index}">${['kg/ha', 'l/ha']
      .map((u) => `<option value="${u}" ${value === u ? 'selected' : ''}>${u}</option>`)
      .join('')}</select>`;
  }

  function kindSelect(c) {
    return `<select class="select select-small" data-kind="${c.index}">
      <option value="seed" ${c.kind === 'seed' ? 'selected' : ''}>${escapeHtml(tr('rx.kind.seed'))}</option>
      <option value="other" ${c.kind === 'other' ? 'selected' : ''}>${escapeHtml(tr('rx.kind.other'))}</option>
    </select>`;
  }

  function renderDoses() {
    const p = profile();
    if (!rx.summary || !p) {
      els.doses.innerHTML = `<p class="hint">${escapeHtml(tr('rx.doses.empty'))}</p>`;
      els.spacingRow.hidden = true;
      return;
    }
    if (!rx.columns.length) {
      els.doses.innerHTML = `<p class="inline-error">${escapeHtml(tr('rx.doses.noNumeric'))}</p>`;
      els.spacingRow.hidden = true;
      return;
    }
    const nonePicked =
      p.layout === 'fixed' || p.layout === 'named' ? rx.slotMap.every((v) => v == null) : !rx.columns.some((c) => c.include);
    const pickHint = nonePicked ? `<p class="warn-text">${escapeHtml(tr('rx.doses.pickHint'))}</p>` : '';
    if (p.layout === 'fixed' || p.layout === 'named') {
      const rows = p.slots
        .map((slot, i) => {
          const selected = rx.slotMap[i];
          const options = [`<option value="">${escapeHtml(tr(p.layout === 'fixed' ? 'rx.doses.unusedZero' : 'rx.doses.unused'))}</option>`]
            .concat(rx.columns.map((c) => `<option value="${c.index}" ${selected === c.index ? 'selected' : ''}>${escapeHtml(c.display)}</option>`))
            .join('');
          const col = rx.columns.find((c) => c.index === selected);
          const unit = col && slot.kind === 'seed' ? seedUnitSelect(col) : col && p.native ? otherUnitSelect(col) : '';
          return `<tr>
            <td><code>${escapeHtml(slot.name)}</code><div class="muted">${escapeHtml(slot.label)}</div></td>
            <td><select class="select select-small" data-slot="${i}">${options}</select>${col ? `<div class="muted">${escapeHtml(ratesText(col))}</div>` : ''}</td>
            <td>${unit}</td>
          </tr>`;
        })
        .join('');
      els.doses.innerHTML = `${pickHint}
        <table class="dose-table">
          <thead><tr><th>${escapeHtml(tr('rx.doses.monitorColumn'))}</th><th>${escapeHtml(tr('rx.doses.rxColumn'))}</th><th>${escapeHtml(tr('rx.doses.seedUnitIn'))}</th></tr></thead>
          <tbody>${rows}</tbody>
        </table>
        ${p.layout === 'fixed' ? `<p class="hint">${escapeHtml(tr('rx.doses.fixedHint'))}</p>` : ''}`;
    } else {
      const rows = rx.columns
        .map(
          (c) => `<tr class="${c.include ? '' : 'row-off'}">
            <td><label class="inline-check"><input type="checkbox" data-include="${c.index}" ${c.include ? 'checked' : ''} /> ${columnLabel(c)}</label>
              <div class="muted">${escapeHtml(ratesText(c))}</div></td>
            <td>${kindSelect(c)}</td>
            <td>${c.kind === 'seed' ? seedUnitSelect(c) : p.native ? otherUnitSelect(c) : `<span class="muted">${escapeHtml(tr('rx.doses.asIs'))}</span>`}</td>
          </tr>`
        )
        .join('');
      els.doses.innerHTML = `${pickHint}
        <table class="dose-table">
          <thead><tr><th>${escapeHtml(tr('rx.doses.rxColumn'))}</th><th>${escapeHtml(tr('rx.doses.kind'))}</th><th>${escapeHtml(tr('rx.doses.seedUnitIn'))}</th></tr></thead>
          <tbody>${rows}</tbody>
        </table>
        ${p.layout === 'one_per_file' ? `<p class="hint">${escapeHtml(tr('rx.doses.onePerFileHint', { name: p.oneColumnName }))}</p>` : ''}`;
    }
    els.spacingRow.hidden = !needsSpacing();
    els.spacing.value = rx.rowSpacing;
  }

  function usedSeedColumns() {
    const p = profile();
    if (!p) return [];
    if (p.layout === 'fixed' || p.layout === 'named') {
      return p.slots
        .map((slot, i) => (slot.kind === 'seed' ? rx.columns.find((c) => c.index === rx.slotMap[i]) : null))
        .filter(Boolean);
    }
    return rx.columns.filter((c) => c.include && c.kind === 'seed');
  }

  function needsSpacing() {
    const p = profile();
    if (!p || p.seedUnit === 'as_is') return false;
    return usedSeedColumns().some((c) => isLinear(p.seedUnit) !== isLinear(c.inputUnit));
  }

  els.doses.addEventListener('change', (ev) => {
    const t = ev.target;
    if (t.dataset.include !== undefined) {
      const c = rx.columns.find((x) => x.index === Number(t.dataset.include));
      if (c) c.include = t.checked;
      if (t.checked) rx.mapColumn = Number(t.dataset.include);
    } else if (t.dataset.kind !== undefined) {
      const c = rx.columns.find((x) => x.index === Number(t.dataset.kind));
      if (c) c.kind = t.value;
    } else if (t.dataset.unit !== undefined) {
      const c = rx.columns.find((x) => x.index === Number(t.dataset.unit));
      if (c) c.inputUnit = t.value;
    } else if (t.dataset.otherUnit !== undefined) {
      const c = rx.columns.find((x) => x.index === Number(t.dataset.otherUnit));
      if (c) c.otherUnit = t.value;
    } else if (t.dataset.slot !== undefined) {
      rx.slotMap[Number(t.dataset.slot)] = t.value === '' ? null : Number(t.value);
      if (t.value !== '') rx.mapColumn = Number(t.value);
    }
    renderDoses();
    renderMap(false);
    schedulePlan();
  });

  // -------------------------------------------------------------------
  // Plan (what it will look like) and export
  // -------------------------------------------------------------------

  function buildRequest() {
    const p = profile();
    let products;
    if (p.layout === 'fixed' || p.layout === 'named') {
      products = p.slots.map((slot, i) => {
        const col = rx.columns.find((c) => c.index === rx.slotMap[i]);
        return {
          column: col ? col.index : null,
          kind: slot.kind,
          inputUnit: col ? col.inputUnit : null,
          otherUnit: p.native && col && slot.kind === 'other' ? col.otherUnit || p.otherUnit : null,
        };
      });
    } else {
      products = rx.columns.filter((c) => c.include).map((c) => ({
        column: c.index,
        kind: c.kind,
        inputUnit: c.inputUnit,
        otherUnit: p.native && c.kind === 'other' ? c.otherUnit || p.otherUnit : null,
      }));
    }
    const params = {};
    for (const q of p.params || []) params[q.id] = String(paramValue(p, q));
    return {
      path: rx.summary.path,
      profileId: p.id,
      outputDir: rx.outputDir || '',
      folder: rx.folder,
      baseName: rx.baseName,
      products,
      rowSpacingCm: needsSpacing() ? Number(rx.rowSpacing) || null : null,
      simplifyM: Number(rx.simplify) || 0,
      ...edgeOptions(),
      explode: rx.explode,
      params,
    };
  }

  function schedulePlan() {
    clearTimeout(rx.planTimer);
    rx.planTimer = setTimeout(runPlan, 200);
  }

  async function runPlan() {
    if (!rx.summary || !profile()) {
      rx.plan = null;
      rx.planError = null;
      renderPlan();
      return;
    }
    const seq = ++rx.planSeq;
    try {
      const plan = await invoke('rx_plan', { req: buildRequest() });
      if (seq !== rx.planSeq) return;
      rx.plan = plan;
      rx.planError = null;
    } catch (err) {
      if (seq !== rx.planSeq) return;
      rx.plan = null;
      rx.planError = errorText(err);
    }
    renderPlan();
  }

  function joinPath(dir, name) {
    const sep = dir.includes('\\') ? '\\' : '/';
    return dir.endsWith(sep) ? `${dir}${name}` : `${dir}${sep}${name}`;
  }

  function planFolderText() {
    const folder = (rx.folder || '').replace(/^[\\/]+|[\\/]+$/g, '');
    if (rx.outputDir) return folder ? joinPath(rx.outputDir, folder.replace(/\//g, rx.outputDir.includes('\\') ? '\\' : '/')) : rx.outputDir;
    return `[${tr('rx.usbRoot')}]${folder ? ` / ${folder}` : ''}`;
  }

  function ratesWithArea(col) {
    if (!col.rates.length) return escapeHtml(tr('rx.plan.manyRates'));
    return col.rates
      .map((r) => `<span class="rate-chip"><strong>${escapeHtml(fmtNumber(r.value, 3))}</strong> <span class="muted">${escapeHtml(fmtNumber(r.areaHa, 1))} ha</span></span>`)
      .join(' ');
  }

  function renderPlan() {
    const p = profile();
    if (!rx.summary) {
      els.plan.innerHTML = `<p class="hint">${escapeHtml(tr('rx.plan.empty'))}</p>`;
      els.namePreview.textContent = '';
    } else if (rx.planError) {
      els.plan.innerHTML = `<div class="inline-error">${escapeHtml(rx.planError)}</div>`;
      els.namePreview.textContent = '';
    } else if (rx.plan) {
      const folderText = planFolderText();
      const files = rx.plan.files
        .map((f) => {
          const over = (p.maxKb && f.sizeKb > p.maxKb) || (p.maxZones && f.zones > p.maxZones);
          return `<div class="plan-file">
            <div class="plan-path"><code>${escapeHtml(joinPath(folderText, f.fileNames[0]))}</code>
              <span class="muted">${escapeHtml(
                p.native && f.fileNames.length > 6
                  ? tr('rx.plan.moreFiles', { n: fmtNumber(f.fileNames.length - 1, 0) })
                  : f.fileNames
                      .slice(1)
                      .map((n) => (p.native ? n : n.slice(n.lastIndexOf('.'))))
                      .join(p.native ? '  ' : ' ')
              )}</span></div>
            <div class="${over ? 'warn-text' : 'muted'}">${escapeHtml(
              tr('rx.plan.fileStats', { zones: fmtNumber(f.zones, 0), vertices: fmtNumber(f.vertices, 0), kb: fmtNumber(Math.ceil(f.sizeKb), 0) })
            )}</div>
            <table class="rates-table">${f.columns
              .map(
                (c) => `<tr>
                  <td><code>${escapeHtml(c.name)}</code>${c.source ? `<div class="muted">${escapeHtml(c.source)}</div>` : `<div class="muted">${escapeHtml(tr('rx.plan.zeros'))}</div>`}</td>
                  <td>${ratesWithArea(c)}<div class="muted">${escapeHtml(c.unitId === 'other' ? tr('rx.doses.asIs') : c.unitId ? unitLabel(c.unitId) : c.unit)}</div></td>
                </tr>`
              )
              .join('')}</table>
          </div>`;
        })
        .join('');
      const warnings = rx.plan.warnings.length
        ? `<ul class="warning-list">${rx.plan.warnings.map((w) => `<li>${escapeHtml(w)}</li>`).join('')}</ul>`
        : '';
      const tooBig = p.maxKb && rx.plan.files.some((f) => f.sizeKb > p.maxKb);
      const quickFix = !tooBig
        ? ''
        : needsReduce()
          ? `<button type="button" class="secondary small-btn" id="rx-quick-simplify">${escapeHtml(
              tr('rx.plan.tryReduce', { m: fmtNumber(rx.simplify > 0 ? rx.simplify : nextSimplify(), 1) })
            )}</button>`
          : rx.simplify < SIMPLIFY_MAX
            ? `<button type="button" class="secondary small-btn" id="rx-quick-simplify">${escapeHtml(
                tr(rx.straight ? 'rx.plan.trySimplify' : 'rx.plan.trySmooth', { m: fmtNumber(nextSimplify(), 1) })
              )}</button>`
            : '';
      els.plan.innerHTML = files + warnings + quickFix;
      els.namePreview.textContent = tr('rx.name.preview', { name: rx.plan.files.map((f) => f.fileNames[0]).join(', ') });
    } else {
      els.plan.innerHTML = `<p class="hint"><span class="spinner"></span></p>`;
    }
    updateExportEnabled();
  }

  function updateExportEnabled() {
    const ready = rx.summary && rx.plan && !rx.planError && rx.outputDir && !rx.exporting;
    els.exportBtn.disabled = !ready;
    if (rx.exporting) {
      els.status.innerHTML = `<span class="spinner"></span> ${escapeHtml(tr('rx.exporting'))}`;
    } else if (rx.summary && !rx.outputDir) {
      els.status.textContent = tr('rx.needOutput');
    } else {
      els.status.textContent = '';
    }
  }

  async function onExport() {
    rx.exporting = true;
    updateExportEnabled();
    els.result.innerHTML = '';
    try {
      rx.lastReport = await invoke('rx_export', { req: buildRequest() });
      renderReport();
      schedulePlan(); // the files exist now: the plan warns that they would be replaced
    } catch (err) {
      rx.lastReport = null;
      els.result.innerHTML = `<div class="result-panel error">${escapeHtml(tr('rx.exportError', { error: errorText(err) }))}</div>`;
    } finally {
      rx.exporting = false;
      updateExportEnabled();
    }
    els.result.scrollIntoView({ behavior: 'smooth', block: 'start' });
  }

  function renderReport() {
    const r = rx.lastReport;
    if (!r) return;
    const files = r.files
      .map(
        (f) => `<li><span class="file-name">${escapeHtml(f.fileNames.join('  '))}</span>
          <span class="muted">${escapeHtml(tr('rx.plan.fileStats', { zones: fmtNumber(f.zones, 0), vertices: fmtNumber(f.vertices, 0), kb: fmtNumber(Math.ceil(f.sizeKb), 0) }))}</span>
          <button type="button" class="link-btn" data-reveal="${escapeAttr(f.path)}">${escapeHtml(tr('btn.reveal'))}</button></li>`
      )
      .join('');
    const warnings = r.warnings.length
      ? `<details class="issue-block warning" open><summary>${escapeHtml(tr('result.warnings', { count: r.warnings.length }))}</summary><ul>${r.warnings
          .map((w) => `<li>${escapeHtml(w)}</li>`)
          .join('')}</ul></details>`
      : '';
    const notes = r.notes.length
      ? `<details class="issue-block info" open><summary>${escapeHtml(tr('rx.result.notes'))}</summary><ul>${r.notes
          .map((n) => `<li>${escapeHtml(n)}</li>`)
          .join('')}</ul></details>`
      : '';
    els.result.innerHTML = `
      <div class="result-panel ${r.warnings.length ? 'warning' : 'success'}">
        <div class="result-head"><strong>${escapeHtml(tr('rx.result.title', { folder: r.folder }))}</strong></div>
        <ul class="output-list">${files}</ul>
        ${warnings}
        ${notes}
        <div class="row" style="margin-top:8px">
          <button class="secondary" data-open-folder="${escapeAttr(r.folder)}">${escapeHtml(tr('btn.openOutput'))}</button>
        </div>
      </div>`;
  }

  els.plan.addEventListener('click', (ev) => {
    if (!ev.target.closest('#rx-quick-simplify')) return;
    if (needsReduce()) {
      rx.reduce = true;
      save('bonconverter_rx_reduce', true);
      setSimplify(rx.simplify > 0 ? rx.simplify : nextSimplify());
      return;
    }
    setSimplify(nextSimplify());
  });

  els.result.addEventListener('click', (ev) => {
    const reveal = ev.target.closest('[data-reveal]');
    if (reveal) invoke('reveal_path', { path: reveal.dataset.reveal }).catch(() => {});
    const open = ev.target.closest('[data-open-folder]');
    if (open) invoke('open_folder', { path: open.dataset.openFolder }).catch(() => {});
  });

  // -------------------------------------------------------------------
  // Map
  // -------------------------------------------------------------------

  function ensureMap() {
    if (rxMap) return rxMap;
    rxMap = L.map(els.map, { attributionControl: false, preferCanvas: true }).setView([0, 0], 2);
    return rxMap;
  }

  function clearMap() {
    if (rxLayer && rxMap) rxMap.removeLayer(rxLayer);
    rxLayer = null;
    if (rxOutline && rxMap) rxMap.removeLayer(rxOutline);
    els.mapEmpty.hidden = false;
    els.mapLegend.hidden = true;
    els.mapColumn.hidden = true;
  }

  function colorScale(col) {
    // Few rates (the usual case in a prescription): one color per rate, from
    // red (the lowest) to green (the highest). Many: by range.
    const values = (col && col.rates ? col.rates.map((r) => r.value) : []).sort((a, b) => a - b);
    if (values.length && values.length <= RX_PALETTE.length) {
      const step = values.length === 1 ? 0 : (RX_PALETTE.length - 1) / (values.length - 1);
      const colors = values.map((_, i) => RX_PALETTE[Math.round(i * step)]);
      return {
        color: (v) => {
          const i = values.findIndex((x) => Math.abs(x - v) < 1e-6);
          return i < 0 ? NO_DATA_COLOR : colors[i];
        },
        legend: col.rates.map((r, i) => ({ label: `${fmtNumber(r.value, 3)} — ${fmtNumber(r.areaHa, 1)} ha`, color: colors[i] })),
      };
    }
    if (!col || col.min === null || col.max === null) return { color: () => '#07EAB4', legend: [] };
    const span = col.max - col.min || 1;
    const n = 5;
    const colors = [0, 2, 3, 5, 7].map((i) => RX_PALETTE[i]);
    return {
      color: (v) => (typeof v === 'number' ? colors[Math.min(n - 1, Math.floor(((v - col.min) / span) * n))] : NO_DATA_COLOR),
      legend: colors.map((c, i) => ({
        label: `${fmtNumber(col.min + (span * i) / n)} – ${fmtNumber(col.min + (span * (i + 1)) / n)}`,
        color: c,
      })),
    };
  }

  function renderMapColumnSelect() {
    if (!rx.summary || !rx.columns.length) {
      els.mapColumn.hidden = true;
      return;
    }
    els.mapColumn.hidden = false;
    els.mapColumn.innerHTML = rx.columns
      .map((c) => `<option value="${c.index}" ${c.index === rx.mapColumn ? 'selected' : ''}>${escapeHtml(c.display)}</option>`)
      .join('');
  }

  // The zones with the simplified borders (if requested) and the rates of
  // the original file: same list, same order.
  function mapData() {
    const features = rx.summary.geojson.features;
    if (!rx.geom || rx.geom.geometries.length !== features.length) return rx.summary.geojson;
    return {
      type: 'FeatureCollection',
      features: features.map((f, i) => ({ ...f, geometry: rx.geom.geometries[i] })),
    };
  }

  function showOriginalOutline(map) {
    if (!rx.geom) {
      if (rxOutline) map.removeLayer(rxOutline);
      return;
    }
    if (!rxOutline || rxOutlineFor !== rx.summary) {
      if (rxOutline) map.removeLayer(rxOutline);
      rxOutline = L.geoJSON(rx.summary.geojson, {
        style: { color: ORIGINAL_EDGE_COLOR, weight: 1.2, opacity: 0.9, dashArray: '4 3', fill: false },
        interactive: false,
      });
      rxOutlineFor = rx.summary;
    }
    // Always on top of the zones, which are redrawn on every change.
    map.removeLayer(rxOutline);
    rxOutline.addTo(map);
  }

  function renderMap(fit) {
    if (!rx.summary) {
      clearMap();
      return;
    }
    const map = ensureMap();
    if (rxLayer) map.removeLayer(rxLayer);
    els.mapEmpty.hidden = true;
    const col = rx.columns.find((c) => c.index === rx.mapColumn);
    const scale = colorScale(col);
    const key = col ? `c${col.index}` : null;
    rxLayer = L.geoJSON(mapData(), {
      style: (f) => {
        const c = key ? scale.color(f.properties[key]) : '#07EAB4';
        return { color: '#1f1f1f', weight: 0.5, fillColor: c, fillOpacity: 0.75 };
      },
      onEachFeature: (f, layer) => {
        layer.bindPopup(() => {
          const rows = rx.columns
            .map((c) => `<tr><td>${escapeHtml(c.display)}</td><td>${escapeHtml(fmtNumber(f.properties[`c${c.index}`], 3))}</td></tr>`)
            .join('');
          return `<table class="popup-table">${rows}</table>`;
        });
      },
    }).addTo(map);
    showOriginalOutline(map);
    if (fit) {
      const b = rxLayer.getBounds();
      if (b.isValid()) map.fitBounds(b, { padding: [16, 16] });
    }
    const outlineRow = rx.geom
      ? `<div class="legend-row legend-outline"><span class="swatch swatch-outline" style="border-color:${ORIGINAL_EDGE_COLOR}"></span>${escapeHtml(
          tr('rx.map.originalEdge')
        )}</div>`
      : '';
    if (col && scale.legend.length) {
      els.mapLegend.innerHTML = `<div class="legend-title">${escapeHtml(col.display)}</div>${scale.legend
        .map((l) => `<div class="legend-row"><span class="swatch" style="background:${l.color}"></span>${escapeHtml(l.label)}</div>`)
        .join('')}${outlineRow}`;
      els.mapLegend.hidden = false;
    } else if (outlineRow) {
      els.mapLegend.innerHTML = outlineRow;
      els.mapLegend.hidden = false;
    } else {
      els.mapLegend.hidden = true;
    }
    renderMapColumnSelect();
  }

  // -------------------------------------------------------------------
  // Smooth borders (or simplify them, with "Straight borders"): shown on the
  // map while the value changes
  // -------------------------------------------------------------------

  const nextSimplify = () => (rx.simplify > 0 ? Math.min(SIMPLIFY_MAX, rx.simplify * 2) : 2);

  // How the borders are redone, for rx_geometry and the plan.
  const edgeOptions = () => ({
    smooth: !rx.straight,
    reduceVertices: rx.reduce,
    smoothOutline: rx.outline,
    minAreaM2: Number(rx.minArea) || 0,
  });

  // Something to redo: a smoothing scale or a minimum area (patches are
  // merged even without smoothing).
  const reshaping = () => rx.simplify > 0 || rx.minArea > 0;

  // Smoothing without reducing vertices leaves each border with at least the
  // ones it had: to shrink the file, they must be reduced first.
  const needsReduce = () => !rx.straight && !rx.reduce;

  function setSimplify(value) {
    rx.simplify = Math.min(SIMPLIFY_MAX, Math.max(0, Number(value) || 0));
    renderOutput();
    scheduleGeometry();
    schedulePlan();
  }

  function scheduleGeometry() {
    clearTimeout(rx.geomTimer);
    rx.geomTimer = setTimeout(runGeometry, 40);
  }

  async function runGeometry() {
    const seq = ++rx.geomSeq;
    if (!rx.summary || !reshaping()) {
      if (rx.geom) {
        rx.geom = null;
        renderMap(false);
      }
      renderSimplifyStats();
      return;
    }
    try {
      const geom = await invoke('rx_geometry', { path: rx.summary.path, simplifyM: rx.simplify, ...edgeOptions() });
      if (seq !== rx.geomSeq) return;
      rx.geom = geom;
    } catch (err) {
      if (seq !== rx.geomSeq) return;
      rx.geom = null;
    }
    renderMap(false);
    renderSimplifyStats();
  }

  function renderSimplifyStats() {
    const s = rx.summary;
    const g = rx.geom;
    if (!s || !g || !reshaping()) {
      els.simplifyStats.textContent = '';
      return;
    }
    const pct = s.areaHa > 0 ? (g.movedHa / s.areaHa) * 100 : 0;
    els.simplifyStats.textContent = tr('rx.simplify.stats', {
      from: fmtNumber(s.vertexCount, 0),
      to: fmtNumber(g.vertexCount, 0),
      ha: fmtNumber(g.movedHa, 2),
      pct: fmtNumber(pct, 2),
    });
  }

  els.mapColumn.addEventListener('change', () => {
    rx.mapColumn = Number(els.mapColumn.value);
    renderMap(false);
  });

  // -------------------------------------------------------------------
  // Output
  // -------------------------------------------------------------------

  function renderOutput() {
    els.outputPath.textContent = rx.outputDir || tr('rx.output.none');
    if (document.activeElement !== els.folder) els.folder.value = rx.folder;
    if (document.activeElement !== els.name) els.name.value = rx.baseName;
    if (document.activeElement !== els.simplify) els.simplify.value = rx.simplify;
    els.simplifyRange.value = rx.simplify;
    els.straight.checked = rx.straight;
    els.reduce.checked = rx.reduce;
    // Simplifying always reduces the vertices.
    els.reduce.disabled = rx.straight;
    els.reduceRow.classList.toggle('is-disabled', rx.straight);
    els.outline.checked = rx.outline;
    if (document.activeElement !== els.minArea) els.minArea.value = rx.minArea;
    els.minAreaRange.value = rx.minArea;
    els.explode.checked = rx.explode;
  }

  els.outputBtn.addEventListener('click', async () => {
    const picked = await invoke('pick_folder', { defaultPath: rx.outputDir || null }).catch(() => null);
    if (!picked) return;
    rx.outputDir = picked;
    renderOutput();
    schedulePlan();
  });
  els.folder.addEventListener('input', () => {
    rx.folder = els.folder.value;
    rx.folderEdited = true;
    schedulePlan();
  });
  els.name.addEventListener('input', () => {
    rx.baseName = els.name.value;
    rx.nameEdited = true;
    schedulePlan();
  });
  els.simplify.addEventListener('input', () => setSimplify(els.simplify.value));
  els.simplify.addEventListener('change', renderOutput); // on blur: shows the value clamped to the range
  els.simplifyRange.addEventListener('input', () => setSimplify(els.simplifyRange.value));
  els.straight.addEventListener('change', () => {
    rx.straight = els.straight.checked;
    save('bonconverter_rx_straight', rx.straight);
    renderOutput();
    scheduleGeometry();
    schedulePlan();
  });
  els.reduce.addEventListener('change', () => {
    rx.reduce = els.reduce.checked;
    save('bonconverter_rx_reduce', rx.reduce);
    scheduleGeometry();
    schedulePlan();
  });
  els.outline.addEventListener('change', () => {
    rx.outline = els.outline.checked;
    save('bonconverter_rx_outline', rx.outline);
    scheduleGeometry();
    schedulePlan();
  });
  // Minimum area, like the smoothing: a slider and a box that follow each other.
  const setMinArea = (value) => {
    rx.minArea = Math.min(MIN_AREA_MAX, Math.max(0, Number(value) || 0));
    save('bonconverter_rx_min_area', rx.minArea);
    renderOutput();
    scheduleGeometry();
    schedulePlan();
  };
  els.minArea.addEventListener('input', () => setMinArea(els.minArea.value));
  els.minArea.addEventListener('change', renderOutput); // on blur: shows the value clamped to the range
  els.minAreaRange.addEventListener('input', () => setMinArea(els.minAreaRange.value));
  els.explode.addEventListener('change', () => {
    rx.explode = els.explode.checked;
    schedulePlan();
  });
  els.spacing.addEventListener('input', () => {
    rx.rowSpacing = Number(els.spacing.value) || 0;
    save('bonconverter_rx_spacing', rx.rowSpacing);
    schedulePlan();
  });
  els.profile.addEventListener('change', async () => {
    rx.profileId = els.profile.value;
    rx.folderEdited = false;
    save('bonconverter_rx_profile', rx.profileId);
    await applyProfileDefaults();
    renderAll();
    schedulePlan();
  });
  els.pickBtn.addEventListener('click', pickFile);
  els.exportBtn.addEventListener('click', onExport);

  function renderAll() {
    els.path.textContent = rx.path || tr('rx.noFile');
    renderSummary();
    renderProfileInfo();
    renderDoses();
    renderOutput();
    renderSimplifyStats();
    renderPlan();
  }

  window.rxModule = {
    onTabShown(tab) {
      if (tab !== 'prescriptions') return;
      ensureProfiles();
      if (rxMap) setTimeout(() => rxMap.invalidateSize(), 0);
    },
    onLangChange() {
      renderAll();
      if (rx.summary) renderMap(false);
      if (rx.lastReport) renderReport();
    },
    loadFile,
  };

  renderAll();
})();
