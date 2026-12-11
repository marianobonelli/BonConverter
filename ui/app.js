'use strict';

const invoke = (cmd, args) => window.__TAURI__.core.invoke(cmd, args);
const listen = (event, cb) => window.__TAURI__.event.listen(event, cb);

function detectInitialLang() {
  try {
    const saved = localStorage.getItem('bonconverter_lang');
    if (saved && TRANSLATIONS[saved]) return saved;
  } catch (e) {
    // localStorage may be unavailable; use the default.
  }
  return 'es';
}

function loadOptions() {
  try {
    return JSON.parse(localStorage.getItem('bonconverter_options') || '{}') || {};
  } catch (e) {
    return {};
  }
}

function saveOptions() {
  try {
    localStorage.setItem('bonconverter_options', JSON.stringify({ mode: state.mode, zipOutput: state.zipOutput }));
  } catch (e) {
    // no persistence available, not critical.
  }
}

const savedOptions = loadOptions();

const state = {
  root: null,
  outputDir: null,
  groups: [], // convertible units, as they came from scan_folder
  rejected: [], // detected but not convertible, with `reason`
  scanStats: null,
  selectedKeys: new Set(),
  collapsedFormats: new Set(),
  filter: '',
  mode: savedOptions.mode === 'merged' ? 'merged' : 'individual',
  zipOutput: Boolean(savedOptions.zipOutput),
  lang: detectInitialLang(),
  scanning: false,
  converting: false,
  lastReport: null,
  lastPreview: null, // { group, result } of the last successful preview_group
  aboutInfo: null,
  activeTab: 'logs',
  outputDirIsDefault: true,
};

// Colorbrewer RdYlGn, 4 classes (red = lowest quantile, green = highest).
const RDYLGN_4 = ['#d7191c', '#fdae61', '#a6d96a', '#1a9641'];
const NO_DATA_COLOR = '#6f6f6f';
const LOCALE_BY_LANG = { es: 'es-AR', en: 'en-US', pt: 'pt-BR' };

const el = {
  rootPath: document.getElementById('root-path'),
  outputPath: document.getElementById('output-path'),
  pickFolderBtn: document.getElementById('btn-pick-folder'),
  pickOutputBtn: document.getElementById('btn-pick-output'),
  rescanBtn: document.getElementById('btn-rescan'),
  groupToolbar: document.getElementById('group-toolbar'),
  groupSummary: document.getElementById('group-summary'),
  groupFilter: document.getElementById('group-filter'),
  selectAllBtn: document.getElementById('btn-select-all'),
  selectNoneBtn: document.getElementById('btn-select-none'),
  scanProgress: document.getElementById('scan-progress'),
  groupList: document.getElementById('group-list'),
  rejectedList: document.getElementById('rejected-list'),
  scanStats: document.getElementById('scan-stats'),
  mergeByFormatCheckbox: document.getElementById('merge-by-format'),
  zipOutputCheckbox: document.getElementById('zip-output'),
  convertBtn: document.getElementById('btn-convert'),
  cancelBtn: document.getElementById('btn-cancel'),
  convertStatus: document.getElementById('convert-status'),
  convertProgress: document.getElementById('convert-progress'),
  resultContainer: document.getElementById('result-container'),
  helpBtn: document.getElementById('btn-help'),
  helpCloseBtn: document.getElementById('btn-help-close'),
  helpOverlay: document.getElementById('help-overlay'),
  helpVersion: document.getElementById('help-version'),
  helpReleaseDate: document.getElementById('help-release-date'),
  helpDeveloper: document.getElementById('help-developer'),
  helpFormatList: document.getElementById('help-format-list'),
  tabButtons: document.querySelectorAll('.tab-btn'),
  tabPanels: document.querySelectorAll('.tab-panel'),
  mapContainer: document.getElementById('map'),
  mapEmpty: document.getElementById('map-empty'),
  mapLegend: document.getElementById('map-legend'),
  previewStatus: document.getElementById('preview-status'),
  dropOverlay: document.getElementById('drop-overlay'),
  dropBox: document.getElementById('drop-box'),
};

let leafletMap = null;
let activeLayer = null;

// ---------------------------------------------------------------------
// Shared utilities (also used by rx.js)
// ---------------------------------------------------------------------

function tr(key, vars) {
  return t(state.lang, key, vars);
}

function escapeHtml(s) {
  return String(s).replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
}
function escapeAttr(s) {
  return escapeHtml(s);
}

function fmtNumber(n, maxDecimals = 2) {
  if (typeof n !== 'number' || !Number.isFinite(n)) return String(n);
  return n.toLocaleString(LOCALE_BY_LANG[state.lang] || 'es-AR', { maximumFractionDigits: maxDecimals });
}

function fmtSeconds(ms) {
  return fmtNumber(ms / 1000, 1);
}

function errorText(err) {
  return String(err && err.message ? err.message : err);
}

function parentDir(path) {
  return path.replace(/[\\/]+$/, '').replace(/[\\/][^\\/]*$/, '');
}

function setProgress(container, progress, labelHtml) {
  if (!progress) {
    container.hidden = true;
    return;
  }
  container.hidden = false;
  const bar = container.querySelector('.progress-bar span');
  const pct = progress.total > 0 ? Math.min(100, (progress.done / progress.total) * 100) : 0;
  bar.style.width = `${pct}%`;
  container.classList.toggle('indeterminate', !progress.total);
  container.querySelector('.progress-label').innerHTML = labelHtml || '';
}

// ---------------------------------------------------------------------
// Tabs, language, help
// ---------------------------------------------------------------------

function setActiveTab(tabId) {
  state.activeTab = tabId;
  for (const btn of el.tabButtons) {
    const isActive = btn.dataset.tab === tabId;
    btn.classList.toggle('active', isActive);
    btn.setAttribute('aria-selected', String(isActive));
  }
  for (const panel of el.tabPanels) {
    panel.hidden = panel.dataset.tabPanel !== tabId;
  }
  // Leaflet computes the map size when it is created: if it was hidden, it
  // must be told that it is visible now.
  if (tabId === 'logs' && leafletMap) setTimeout(() => leafletMap.invalidateSize(), 0);
  if (window.rxModule) window.rxModule.onTabShown(tabId);
}

function applyStaticTranslations() {
  document.documentElement.lang = state.lang;
  for (const node of document.querySelectorAll('[data-i18n]')) {
    node.textContent = tr(node.dataset.i18n);
  }
  for (const node of document.querySelectorAll('[data-i18n-title]')) {
    const text = tr(node.dataset.i18nTitle);
    node.title = text;
    node.setAttribute('aria-label', text);
  }
  // Tooltip only (no aria-label, so as not to override the label text).
  for (const node of document.querySelectorAll('[data-i18n-tip]')) {
    node.title = tr(node.dataset.i18nTip);
  }
  for (const node of document.querySelectorAll('[data-i18n-placeholder]')) {
    node.placeholder = tr(node.dataset.i18nPlaceholder);
  }
  updateRootPathDisplay();
  updateLangSwitchUi();
}

function updateRootPathDisplay() {
  el.rootPath.textContent = state.root || tr('path.none');
  el.outputPath.textContent = state.outputDir || '—';
}

function updateLangSwitchUi() {
  for (const btn of document.querySelectorAll('.lang-btn')) {
    btn.classList.toggle('active', btn.dataset.lang === state.lang);
  }
}

function setLang(lang) {
  if (!TRANSLATIONS[lang] || lang === state.lang) return;
  state.lang = lang;
  try {
    localStorage.setItem('bonconverter_lang', lang);
  } catch (e) {
    // no persistence available, not critical.
  }
  applyStaticTranslations();
  renderGroups();
  if (state.lastReport) renderReport(state.lastReport);
  if (state.lastPreview) updatePreviewStatus(state.lastPreview.group, state.lastPreview.result);
  if (!el.helpOverlay.hidden) renderAboutInfo();
  if (window.rxModule) window.rxModule.onLangChange();
}

function formatReleaseDate(iso, lang) {
  if (!iso) return '';
  try {
    return new Date(`${iso}T00:00:00`).toLocaleDateString(LOCALE_BY_LANG[lang] || 'es-AR', {
      year: 'numeric',
      month: 'long',
      day: 'numeric',
    });
  } catch (e) {
    return iso;
  }
}

function renderAboutInfo() {
  if (!state.aboutInfo) return;
  el.helpVersion.textContent = `v${state.aboutInfo.version}`;
  el.helpReleaseDate.textContent = formatReleaseDate(state.aboutInfo.releaseDate, state.lang);
  // target="_blank": the opener plugin opens it in the system browser.
  el.helpDeveloper.innerHTML = state.aboutInfo.authorUrl
    ? `<a href="${escapeAttr(state.aboutInfo.authorUrl)}" target="_blank" rel="noopener">${escapeHtml(
        state.aboutInfo.authorName
      )}</a>`
    : escapeHtml(state.aboutInfo.authorName);
  el.helpFormatList.innerHTML = state.aboutInfo.formats
    .map(
      (f) =>
        `<li><span class="format-badge">${escapeHtml(tr(`outputSuffix.${f.outputSuffix}`))}</span><span>${escapeHtml(
          f.label
        )}</span></li>`
    )
    .join('');
}

async function openHelp() {
  el.helpOverlay.hidden = false;
  if (!state.aboutInfo) {
    try {
      state.aboutInfo = await invoke('about_info');
    } catch (e) {
      state.aboutInfo = { version: '—', releaseDate: null, authorName: '', authorUrl: '', formats: [] };
    }
  }
  renderAboutInfo();
}

function closeHelp() {
  el.helpOverlay.hidden = true;
}

// ---------------------------------------------------------------------
// List of detected formats
// ---------------------------------------------------------------------

/// Without accents and lowercase, for filtering ("sofía" matches "Sofia").
function normalizeText(s) {
  return String(s)
    .normalize('NFD')
    .replace(/[̀-ͯ]/g, '')
    .toLowerCase();
}

function matchesFilter(g) {
  if (!state.filter) return true;
  return normalizeText(`${g.unitName} ${g.formatLabel}`).includes(normalizeText(state.filter));
}

function geometryLabel(kind, n) {
  return tr(`geometry.${kind || 'point'}`, { count: n, formatted: fmtNumber(n, 0) });
}

function groupsByFormat(groups) {
  const byFormat = new Map();
  for (const g of groups) {
    if (!byFormat.has(g.formatLabel)) byFormat.set(g.formatLabel, []);
    byFormat.get(g.formatLabel).push(g);
  }
  return byFormat;
}

function renderGroups() {
  const hasResults = state.groups.length > 0 || state.rejected.length > 0;
  el.groupToolbar.hidden = state.scanning || !hasResults;
  el.rescanBtn.hidden = state.scanning || !state.root;

  if (state.scanning) {
    el.groupList.innerHTML = '';
    el.rejectedList.innerHTML = '';
    el.scanStats.textContent = '';
    updateConvertEnabled();
    return;
  }

  if (!hasResults) {
    const msg = state.root ? tr('empty.noFormats') : tr('empty.chooseFolder');
    el.groupList.innerHTML = `<p class="empty-state">${escapeHtml(msg)}</p>`;
    el.rejectedList.innerHTML = '';
    renderScanStats();
    updateConvertEnabled();
    return;
  }

  el.groupSummary.textContent = tr('scan.summary', {
    ok: state.groups.length,
    rejected: state.rejected.length,
    selected: state.selectedKeys.size,
  });

  const parts = [];
  for (const [formatLabel, groups] of groupsByFormat(state.groups)) {
    const visible = groups.filter(matchesFilter);
    if (visible.length === 0) continue;
    const selectedCount = visible.filter((g) => state.selectedKeys.has(g.key)).length;
    const collapsed = state.collapsedFormats.has(formatLabel);
    const totalFeatures = groups.reduce((acc, g) => acc + (g.featureCount || 0), 0);
    parts.push(`
      <div class="format-header">
        <input type="checkbox" class="format-check" data-format="${escapeAttr(formatLabel)}"
          ${selectedCount === visible.length ? 'checked' : ''} data-indeterminate="${selectedCount > 0 && selectedCount < visible.length}" />
        <button type="button" class="collapse-btn" data-collapse="${escapeAttr(formatLabel)}" aria-expanded="${!collapsed}">
          <span class="chevron">${collapsed ? '▸' : '▾'}</span>
          <span class="format-name">${escapeHtml(formatLabel)}</span>
        </button>
        <span class="format-count">${escapeHtml(
          state.filter
            ? tr('format.countFiltered', { shown: visible.length, count: groups.length })
            : tr('format.count', { count: groups.length, features: fmtNumber(totalFeatures, 0) })
        )}</span>
      </div>
    `);
    if (collapsed) continue;
    for (const g of visible) {
      const checked = state.selectedKeys.has(g.key) ? 'checked' : '';
      const warn = g.warnings && g.warnings.length
        ? `<span class="warn-icon" title="${escapeAttr(g.warnings.join('\n'))}">⚠</span>`
        : '';
      const isPreviewed = state.lastPreview && state.lastPreview.group.key === g.key;
      parts.push(`
        <label class="group-item${isPreviewed ? ' previewing' : ''}" title="${escapeAttr(g.paths.join('\n'))}">
          <input type="checkbox" data-key="${escapeAttr(g.key)}" ${checked} />
          <span class="unit-name">${escapeHtml(g.unitName)}</span>
          ${warn}
          <span class="unit-count">${escapeHtml(geometryLabel(g.geometryKind, g.featureCount))}</span>
          <button type="button" class="icon-btn preview-btn" data-key="${escapeAttr(g.key)}" title="${escapeAttr(
            tr('btn.preview')
          )}">👁</button>
        </label>
      `);
    }
  }
  if (parts.length === 0) {
    parts.push(`<p class="empty-state">${escapeHtml(
      state.groups.length ? tr('filter.noMatch') : tr('empty.noConvertible')
    )}</p>`);
  }
  el.groupList.innerHTML = `<div class="group-list">${parts.join('')}</div>`;
  for (const cb of el.groupList.querySelectorAll('.format-check')) {
    cb.indeterminate = cb.dataset.indeterminate === 'true';
  }

  renderRejected();
  renderScanStats();
  updateConvertEnabled();
}

function renderRejected() {
  const visible = state.rejected.filter(matchesFilter);
  if (state.rejected.length === 0) {
    el.rejectedList.innerHTML = '';
    return;
  }
  // Open from the start if there is nothing convertible: otherwise the user
  // sees an empty list without knowing why.
  const open = state.groups.length === 0 ? 'open' : '';
  const rows = visible
    .map(
      (g) => `
      <li class="rejected-item" title="${escapeAttr(g.paths.join('\n'))}">
        <div class="rejected-head">
          <span class="format-badge muted">${escapeHtml(g.formatLabel)}</span>
          <span class="unit-name">${escapeHtml(g.unitName)}</span>
        </div>
        <div class="rejected-reason">${escapeHtml(g.reason || '')}</div>
      </li>`
    )
    .join('');
  el.rejectedList.innerHTML = `
    <details class="rejected" ${open}>
      <summary>${escapeHtml(tr('rejected.title', { count: state.rejected.length }))}</summary>
      <p class="hint">${escapeHtml(tr('rejected.hint'))}</p>
      <ul class="rejected-items">${rows || `<li class="hint">${escapeHtml(tr('filter.noMatch'))}</li>`}</ul>
    </details>`;
}

function renderScanStats() {
  const s = state.scanStats;
  if (!s) {
    el.scanStats.textContent = '';
    return;
  }
  let text = tr('scan.stats', { files: fmtNumber(s.filesSeen, 0), seconds: fmtSeconds(s.elapsedMs) });
  if (s.unreadable > 0) text += ` ${tr('scan.unreadable', { count: s.unreadable })}`;
  el.scanStats.textContent = text;
}

function setGroupsSelected(groups, selected) {
  for (const g of groups) {
    if (selected) state.selectedKeys.add(g.key);
    else state.selectedKeys.delete(g.key);
  }
  renderGroups();
}

el.groupList.addEventListener('change', (ev) => {
  const target = ev.target;
  if (target.matches('input[data-key]')) {
    if (target.checked) state.selectedKeys.add(target.dataset.key);
    else state.selectedKeys.delete(target.dataset.key);
    renderGroups();
  } else if (target.matches('.format-check')) {
    const groups = state.groups.filter((g) => g.formatLabel === target.dataset.format && matchesFilter(g));
    setGroupsSelected(groups, target.checked);
  }
});

el.groupList.addEventListener('click', (ev) => {
  const previewBtn = ev.target.closest('.preview-btn');
  if (previewBtn) {
    ev.preventDefault();
    ev.stopPropagation();
    const group = state.groups.find((g) => g.key === previewBtn.dataset.key);
    if (group) onPreviewGroup(group);
    return;
  }
  const collapseBtn = ev.target.closest('.collapse-btn');
  if (collapseBtn) {
    const label = collapseBtn.dataset.collapse;
    if (state.collapsedFormats.has(label)) state.collapsedFormats.delete(label);
    else state.collapsedFormats.add(label);
    renderGroups();
  }
});

// ---------------------------------------------------------------------
// Map preview
// ---------------------------------------------------------------------

function ensureMap() {
  if (leafletMap) return leafletMap;
  // Canvas instead of SVG: a Raven job has hundreds of thousands of
  // polygons (sampled down to 50,000), which stall the webview in SVG.
  leafletMap = L.map(el.mapContainer, { attributionControl: false, preferCanvas: true }).setView([0, 0], 2);
  return leafletMap;
}

function doseClass(value, breaks) {
  if (typeof value !== 'number' || Number.isNaN(value)) return null;
  if (value <= breaks[0]) return 0;
  if (value <= breaks[1]) return 1;
  if (value <= breaks[2]) return 2;
  return 3;
}

function colorForFeature(feature, doseField, breaks) {
  if (!doseField || !breaks) return '#07EAB4';
  const raw = feature.properties ? feature.properties[doseField] : undefined;
  const value = typeof raw === 'number' ? raw : parseFloat(raw);
  const cls = doseClass(value, breaks);
  return cls === null ? NO_DATA_COLOR : RDYLGN_4[cls];
}

async function onPreviewGroup(group) {
  el.previewStatus.innerHTML = `<span class="spinner"></span> ${escapeHtml(tr('preview.loading', { name: group.unitName }))}`;
  try {
    const result = await invoke('preview_group', {
      group: { formatId: group.formatId, unitName: group.unitName, paths: group.paths, subUnit: group.subUnit ?? null },
    });
    state.lastPreview = { group, result };
    renderPreview(group, result);
    renderGroups();
  } catch (err) {
    state.lastPreview = null;
    el.previewStatus.textContent = tr('preview.error', { error: errorText(err) });
  }
}

function popupHtml(props, fields) {
  const rows = (fields && fields.length ? fields : Object.keys(props))
    .filter((k) => k in props)
    .map((k) => {
      const v = props[k];
      return `<tr><td>${escapeHtml(k)}</td><td>${v === null || v === undefined ? '' : escapeHtml(v)}</td></tr>`;
    })
    .join('');
  return rows ? `<table class="popup-table">${rows}</table>` : '';
}

function renderPreview(group, result) {
  const map = ensureMap();
  if (activeLayer) {
    map.removeLayer(activeLayer);
    activeLayer = null;
  }
  el.mapEmpty.hidden = true;

  const { doseField, doseBreaks } = result;

  activeLayer = L.geoJSON(result.geojson, {
    style: (feature) => {
      const c = colorForFeature(feature, doseField, doseBreaks);
      const isLine = /LineString$/.test((feature.geometry && feature.geometry.type) || '');
      return { color: c, weight: isLine ? 2 : 1, fillColor: c, fillOpacity: 0.45 };
    },
    pointToLayer: (feature, latlng) => {
      const c = colorForFeature(feature, doseField, doseBreaks);
      return L.circleMarker(latlng, { radius: 3, color: c, weight: 1, fillColor: c, fillOpacity: 0.85 });
    },
    onEachFeature: (feature, layer) => {
      // The popup is built only when opened: with 50,000 features, building
      // all the tables up front delayed the drawing.
      layer.bindPopup(() => popupHtml(feature.properties || {}, result.fields));
    },
  }).addTo(map);

  const bounds = activeLayer.getBounds();
  if (bounds.isValid()) map.fitBounds(bounds, { padding: [20, 20] });

  renderDoseLegend(result);
  updatePreviewStatus(group, result);
}

function renderDoseLegend(result) {
  if (!result.doseField || !result.doseBreaks) {
    el.mapLegend.hidden = true;
    return;
  }
  const [b1, b2, b3] = result.doseBreaks.map((b) => fmtNumber(b));
  const labels = [`≤ ${b1}`, `${b1} – ${b2}`, `${b2} – ${b3}`, `> ${b3}`];
  el.mapLegend.innerHTML = `<div class="legend-title">${escapeHtml(result.doseLabel || result.doseField)}</div>${labels
    .map((l, i) => `<div class="legend-row"><span class="swatch" style="background:${RDYLGN_4[i]}"></span>${escapeHtml(l)}</div>`)
    .join('')}`;
  el.mapLegend.hidden = false;
}

function updatePreviewStatus(group, result) {
  let statusMsg = `${escapeHtml(group.unitName)} — ${escapeHtml(
    tr('preview.featureCount', { count: result.featureCount, formatted: fmtNumber(result.featureCount, 0) })
  )}`;
  if (result.truncated) {
    statusMsg += ` (${escapeHtml(
      tr('preview.truncatedNote', { rendered: fmtNumber(result.renderedCount, 0), total: fmtNumber(result.featureCount, 0) })
    )})`;
  }
  if (result.doseField && result.doseBreaks) {
    statusMsg += ` · ${escapeHtml(tr('preview.doseLegend', { field: result.doseLabel || result.doseField }))}`;
  }
  el.previewStatus.innerHTML = statusMsg;
}

function clearPreview() {
  if (activeLayer && leafletMap) {
    leafletMap.removeLayer(activeLayer);
    activeLayer = null;
  }
  state.lastPreview = null;
  el.mapEmpty.hidden = false;
  el.mapLegend.hidden = true;
  el.previewStatus.textContent = '';
}

// ---------------------------------------------------------------------
// Scan
// ---------------------------------------------------------------------

function updateConvertEnabled() {
  el.convertBtn.disabled = state.converting || state.scanning || state.selectedKeys.size === 0 || !state.outputDir;
  el.pickFolderBtn.disabled = state.scanning || state.converting;
}

async function startScan(path) {
  state.root = path;
  state.scanning = true;
  state.groups = [];
  state.rejected = [];
  state.scanStats = null;
  state.selectedKeys.clear();
  state.lastReport = null;
  el.resultContainer.innerHTML = '';
  clearPreview();
  updateRootPathDisplay();
  setProgress(el.scanProgress, { done: 0, total: 0 }, escapeHtml(tr('searching')));
  renderGroups();

  try {
    const result = await invoke('scan_folder', { root: path });
    state.groups = result.groups;
    state.rejected = result.rejected;
    state.scanStats = result;
    for (const g of result.groups) state.selectedKeys.add(g.key);
    if (!state.outputDir || state.outputDirIsDefault) {
      state.outputDir = await invoke('default_output_dir', { root: path });
      state.outputDirIsDefault = true;
    }
  } catch (err) {
    state.groups = [];
    state.rejected = [];
    state.scanning = false;
    setProgress(el.scanProgress, null);
    renderGroups();
    el.groupList.innerHTML = `<p class="empty-state error-text">${escapeHtml(tr('errorScanning', { error: errorText(err) }))}</p>`;
    return;
  }
  state.scanning = false;
  setProgress(el.scanProgress, null);
  updateRootPathDisplay();
  renderGroups();
}

async function onPickFolder() {
  let picked;
  try {
    picked = await invoke('pick_folder', { defaultPath: state.root || null });
  } catch (err) {
    el.groupList.innerHTML = `<p class="empty-state error-text">${escapeHtml(errorText(err))}</p>`;
    return;
  }
  if (!picked) return;
  state.outputDirIsDefault = true;
  await startScan(picked);
}

async function onPickOutput() {
  const picked = await invoke('pick_output_folder', { defaultPath: state.outputDir || state.root || null });
  if (!picked) return;
  state.outputDir = picked;
  state.outputDirIsDefault = false;
  updateRootPathDisplay();
  updateConvertEnabled();
}

listen('scan-progress', (ev) => {
  if (!state.scanning) return;
  const p = ev.payload;
  const label = p.total
    ? tr('scan.progress', { done: fmtNumber(p.done, 0), total: fmtNumber(p.total, 0) }) +
      (p.current ? ` — <span class="muted">${escapeHtml(p.current)}</span>` : '')
    : escapeHtml(tr('searching'));
  setProgress(el.scanProgress, p, label);
});

// ---------------------------------------------------------------------
// Conversion
// ---------------------------------------------------------------------

function selectedGroupsPayload() {
  return state.groups
    .filter((g) => state.selectedKeys.has(g.key))
    .map((g) => ({ formatId: g.formatId, unitName: g.unitName, paths: g.paths, subUnit: g.subUnit ?? null }));
}

function setConverting(on) {
  state.converting = on;
  el.cancelBtn.hidden = !on;
  el.cancelBtn.disabled = false;
  if (!on) setProgress(el.convertProgress, null);
  updateConvertEnabled();
}

async function onConvert() {
  const selected = selectedGroupsPayload();
  setConverting(true);
  setProgress(el.convertProgress, { done: 0, total: selected.length }, escapeHtml(tr('converting')));
  el.convertStatus.textContent = '';
  el.resultContainer.innerHTML = '';

  try {
    const report = await invoke('convert', {
      req: {
        outputDir: state.outputDir,
        mode: state.mode,
        zipOutput: state.zipOutput,
        selected,
      },
    });
    state.lastReport = report;
    renderReport(report);
  } catch (err) {
    state.lastReport = null;
    el.resultContainer.innerHTML = `<div class="result-panel error">${escapeHtml(tr('errorConverting', { error: errorText(err) }))}</div>`;
  } finally {
    setConverting(false);
  }
  el.resultContainer.scrollIntoView({ behavior: 'smooth', block: 'start' });
}

listen('convert-progress', (ev) => {
  if (!state.converting) return;
  const p = ev.payload;
  const label =
    tr('convert.progress', { done: fmtNumber(p.done, 0), total: fmtNumber(p.total, 0) }) +
    (p.current ? ` — <span class="muted">${escapeHtml(p.current)}</span>` : '');
  setProgress(el.convertProgress, p, label);
});

function issuesByUnit(issues) {
  const byUnit = new Map();
  for (const i of issues) {
    const key = `${i.unit} (${i.formatLabel})`;
    if (!byUnit.has(key)) byUnit.set(key, []);
    byUnit.get(key).push(i.message);
  }
  return byUnit;
}

function renderIssueBlock(kind, title, issues) {
  if (!issues.length) return '';
  const items = [...issuesByUnit(issues)]
    .map(
      ([unit, messages]) =>
        `<li><strong>${escapeHtml(unit)}</strong>${
          messages.length === 1
            ? ` — ${escapeHtml(messages[0])}`
            : `<ul>${messages.map((m) => `<li>${escapeHtml(m)}</li>`).join('')}</ul>`
        }</li>`
    )
    .join('');
  return `<details class="issue-block ${kind}" ${kind === 'error' ? 'open' : ''}>
    <summary>${escapeHtml(title)}</summary><ul>${items}</ul></details>`;
}

function renderReport(report) {
  const outputsHtml = report.outputs
    .map((o) => {
      const units = o.unitCount > 1 ? ` · ${escapeHtml(tr('result.unitCount', { count: o.unitCount }))}` : '';
      return `<li>
        <span class="file-name">${escapeHtml(o.fileName)}</span>
        <span class="muted">${escapeHtml(tr('result.featureCount', { count: o.featureCount, formatted: fmtNumber(o.featureCount, 0) }))} · ${escapeHtml(o.formatLabel)}${units}</span>
        <button type="button" class="link-btn" data-reveal="${escapeAttr(o.path)}">${escapeHtml(tr('btn.reveal'))}</button>
      </li>`;
    })
    .join('');

  let panelClass = 'success';
  if (report.outputs.length === 0) panelClass = 'error';
  else if (report.errors.length > 0 || report.cancelled) panelClass = 'warning';

  const head = report.outputs.length > 0
    ? tr('result.shapesGenerated', { count: report.outputs.length, seconds: fmtSeconds(report.elapsedMs) })
    : tr('result.noShapes');
  const cancelled = report.cancelled ? `<p class="muted">${escapeHtml(tr('result.cancelled'))}</p>` : '';

  // Errors and warnings on top: with dozens of shapes, the list would push
  // them out of view.
  const outputsBlock = outputsHtml
    ? `<details class="issue-block outputs" ${report.outputs.length <= 12 ? 'open' : ''}>
        <summary>${escapeHtml(tr('result.outputsTitle', { count: report.outputs.length }))}</summary>
        <ul class="output-list">${outputsHtml}</ul></details>`
    : '';
  el.resultContainer.innerHTML = `
    <div class="result-panel ${panelClass}">
      <div class="result-head"><strong>${escapeHtml(head)}</strong></div>
      ${cancelled}
      ${renderIssueBlock('error', tr('result.errors', { count: report.errors.length }), report.errors)}
      ${renderIssueBlock('warning', tr('result.warnings', { count: report.warnings.length }), report.warnings)}
      ${outputsBlock}
      <div class="row" style="margin-top:8px">
        <button class="secondary" id="btn-open-output">${escapeHtml(tr('btn.openOutput'))}</button>
      </div>
    </div>
  `;
}

el.resultContainer.addEventListener('click', (ev) => {
  const reveal = ev.target.closest('[data-reveal]');
  if (reveal) {
    invoke('reveal_path', { path: reveal.dataset.reveal }).catch(() => {});
    return;
  }
  if (ev.target.closest('#btn-open-output')) {
    invoke('open_folder', { path: state.outputDir }).catch(() => {});
  }
});

// ---------------------------------------------------------------------
// Drag and drop
// ---------------------------------------------------------------------

function dropHint() {
  return state.activeTab === 'prescriptions' ? tr('drop.rxHint') : tr('drop.logsHint');
}

listen('tauri://drag-enter', () => {
  if (state.scanning || state.converting) return;
  el.dropBox.textContent = dropHint();
  el.dropOverlay.hidden = false;
});
listen('tauri://drag-leave', () => {
  el.dropOverlay.hidden = true;
});
listen('tauri://drag-drop', async (ev) => {
  el.dropOverlay.hidden = true;
  const paths = (ev.payload && ev.payload.paths) || [];
  if (!paths.length || state.scanning || state.converting) return;
  const path = paths[0];
  const kind = await invoke('path_kind', { path });
  if (state.activeTab === 'prescriptions') {
    // A file, or a folder of a proprietary format (.cn1 card, TASKDATA,
    // Vcom field).
    if ((kind === 'file' || kind === 'dir') && window.rxModule) window.rxModule.loadFile(path);
    return;
  }
  if (kind === 'dir') {
    state.outputDirIsDefault = true;
    startScan(path);
  } else if (kind === 'file') {
    // A loose file (a .jdp, a .gbd): scan its folder.
    state.outputDirIsDefault = true;
    startScan(parentDir(path));
  }
});

// ---------------------------------------------------------------------
// Events and startup
// ---------------------------------------------------------------------

el.pickFolderBtn.addEventListener('click', onPickFolder);
el.pickOutputBtn.addEventListener('click', onPickOutput);
el.rescanBtn.addEventListener('click', () => state.root && startScan(state.root));
el.convertBtn.addEventListener('click', onConvert);
el.cancelBtn.addEventListener('click', () => {
  el.cancelBtn.disabled = true;
  invoke('cancel_conversion');
});
el.groupFilter.addEventListener('input', (ev) => {
  state.filter = ev.target.value.trim();
  renderGroups();
});
el.selectAllBtn.addEventListener('click', () => setGroupsSelected(state.groups.filter(matchesFilter), true));
el.selectNoneBtn.addEventListener('click', () => setGroupsSelected(state.groups.filter(matchesFilter), false));
el.mergeByFormatCheckbox.checked = state.mode === 'merged';
el.zipOutputCheckbox.checked = state.zipOutput;
el.mergeByFormatCheckbox.addEventListener('change', (ev) => {
  state.mode = ev.target.checked ? 'merged' : 'individual';
  saveOptions();
});
el.zipOutputCheckbox.addEventListener('change', (ev) => {
  state.zipOutput = ev.target.checked;
  saveOptions();
});
for (const btn of document.querySelectorAll('.lang-btn')) {
  btn.addEventListener('click', () => setLang(btn.dataset.lang));
}
el.helpBtn.addEventListener('click', openHelp);
el.helpCloseBtn.addEventListener('click', closeHelp);
el.helpOverlay.addEventListener('click', (ev) => {
  if (ev.target === el.helpOverlay) closeHelp();
});
document.addEventListener('keydown', (ev) => {
  if (ev.key === 'Escape' && !el.helpOverlay.hidden) closeHelp();
});
for (const btn of el.tabButtons) {
  btn.addEventListener('click', () => setActiveTab(btn.dataset.tab));
}

applyStaticTranslations();
renderGroups();
