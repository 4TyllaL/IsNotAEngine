(() => {
  'use strict';

  const byId = id => document.getElementById(id);
  const txt = (tag, text, className) => {
    const node = document.createElement(tag);
    node.textContent = text;
    if (className) node.className = className;
    return node;
  };
  const button = (text, action, disabled = false) => {
    const node = txt('button', text, 'btn');
    node.type = 'button';
    node.disabled = disabled;
    node.onclick = action;
    return node;
  };
  const command = (job, payload = {}) => send({ action: 'hub', job, ...payload });
  const localize = value => value[I18N.locale === 'pt-BR' ? 'pt-BR' : 'en-US'];
  const bytes = value => new Intl.NumberFormat(I18N.locale, { maximumFractionDigits: 1 })
    .format(value / 1048576) + ' MiB';
  const thumbUrl = (id, hash) => '/hub/thumb/' + encodeURIComponent(id) + '/' + encodeURIComponent(hash);
  const controlFields = { hubAutomatic: 'automatic', hubNotifyNew: 'notify_new', hubNotifyUpdates: 'notify_updates' };

  const ERROR_KEYS = {
    unavailable: 'hub.error_unavailable',
    network: 'hub.error_network',
    timeout: 'hub.error_timeout',
    invalid_url: 'hub.error_invalid_url',
    too_large: 'hub.error_too_large',
    cancelled: 'hub.error_cancelled',
    integrity: 'hub.error_integrity',
    signature: 'hub.error_signature',
    catalog: 'hub.error_catalog',
    schema: 'hub.error_schema',
    rollback: 'hub.error_rollback',
    package: 'hub.error_package',
    incompatible: 'hub.error_incompatible',
    storage: 'hub.error_storage',
    busy: 'hub.error_busy',
    in_use: 'hub.error_in_use',
  };
  const STATE_KEYS = {
    checking: 'hub.checking',
    downloading: 'hub.downloading',
    validating: 'hub.validating',
    installing: 'hub.installing',
    incompatible: 'hub.incompatible',
    update: 'hub.update',
    installed: 'hub.installed',
    new: 'hub.new',
    available: 'hub.available',
    cancel: 'hub.cancel',
    install: 'hub.install',
    apply: 'hub.apply',
    remove: 'hub.remove',
  };
  const errorText = error => tr(ERROR_KEYS[error] || 'hub.error_unavailable');

  let snapshot = {};
  let shown = false;
  let refreshSequence = 0;
  let eventStatus;
  let connectionError;
  let installing;
  let thumbnailInFlight;
  let thumbnailOffline = false;
  const thumbnailQueue = new Map();
  const failedThumbnails = new Set();
  const expanded = new Set();
  const observer = new IntersectionObserver(entries => {
    for (const entry of entries) {
      if (entry.isIntersecting) thumbnailQueue.set(entry.target.dataset.id, entry.target);
      else if (thumbnailQueue.get(entry.target.dataset.id) === entry.target) thumbnailQueue.delete(entry.target.dataset.id);
    }
    pumpThumbnails();
  });

  function pumpThumbnails() {
    if (thumbnailInFlight || thumbnailOffline || !shown || document.hidden || installing || eventStatus?.phase === 'checking') return;
    for (const [id, image] of thumbnailQueue) {
      thumbnailQueue.delete(id);
      if (!image.isConnected || failedThumbnails.has(image.dataset.url)) continue;
      const token = { id, url: image.dataset.url };
      thumbnailInFlight = token;
      fetch(token.url).then(async response => {
        if (!response.ok) throw new Error('thumbnail cache miss');
        const url = URL.createObjectURL(await response.blob());
        image.onload = image.onerror = () => URL.revokeObjectURL(url);
        if (image.isConnected) image.src = url;
        else URL.revokeObjectURL(url);
        settleThumbnail(token, false);
      }).catch(() => {
        if (thumbnailInFlight !== token) return;
        if (!shown || document.hidden || !image.isConnected) settleThumbnail(token, false);
        else command('thumbnail', { id });
      });
      break;
    }
  }

  function settleThumbnail(token, failed) {
    if (thumbnailInFlight !== token) return;
    if (failed) failedThumbnails.add(token.url);
    thumbnailInFlight = null;
    pumpThumbnails();
  }

  function refreshControls() {
    const prefs = snapshot.preferences || {};
    for (const [id, key] of Object.entries(controlFields)) {
      byId(id).checked = Boolean(prefs[key]);
      byId(id).disabled = !snapshot.available;
    }
    for (const id of ['hubCheck', 'hubCheckSettings']) {
      byId(id).disabled = !snapshot.available || eventStatus?.phase === 'checking';
    }
    byId('hubClean').disabled = !snapshot.cache_bytes;
    const when = snapshot.checked_at ? new Date(snapshot.checked_at * 1000).toLocaleString(I18N.locale) : tr('hub.never');
    byId('hubUsage').textContent = tr('hub.usage', { when, installed: bytes(snapshot.installed_bytes || 0), cache: bytes(snapshot.cache_bytes || 0) });
    byId('hubRead').hidden = !(snapshot.news?.length || snapshot.updates);
    const count = (prefs.notify_new ? snapshot.news?.length || 0 : 0) + (snapshot.updates || 0);
    const badge = byId('hubBadge');
    badge.hidden = count === 0;
    badge.textContent = count ? String(count) : '';
    badge.parentElement.setAttribute('aria-label', count ? tr('hub.tray_news', { count }) : tr('hub.discover'));
    const error = eventStatus?.error || connectionError || snapshot.error;
    const status = error ? errorText(error) : eventStatus?.phase && eventStatus.phase !== 'done'
      ? tr(STATE_KEYS[eventStatus.phase])
      : !snapshot.available ? tr('hub.error_unavailable')
      : count ? tr('hub.tray_news', { count }) : '';
    byId('hubStatus').textContent = status;
    byId('hubUsage').title = status;
  }

  function setOptions(select, choices, label) {
    const value = select.value;
    select.replaceChildren(new Option(label, ''), ...choices.map(([key, title]) => new Option(title, key)));
    select.value = choices.some(([key]) => key === value) ? value : '';
  }

  function renderDiscover() {
    refreshControls();
    if (!shown || document.hidden) return;
    const root = byId('hubGrid');
    const focused = root.contains(document.activeElement) ? document.activeElement.dataset.focus : null;
    observer.disconnect();
    thumbnailQueue.clear();
    root.replaceChildren();

    const registry = new Map((snapshot.installed || []).map(item => [item.manifest.id, item.manifest]));
    const entries = [...(snapshot.catalog || [])];
    for (const [id, manifest] of registry) {
      if (!entries.some(entry => entry.manifest.id === id)) entries.push({ manifest, compatible: true, local: true });
    }
    const categories = [...new Set(entries.map(entry => entry.manifest.category))].sort((a, b) => a.localeCompare(b, I18N.locale));
    setOptions(byId('hubCategory'), categories.map(key => [key, catLabel(key)]), tr('hub.all_categories'));
    setOptions(byId('hubType'), ['image', 'video', 'shader', 'web'].map(key => [key, tr(HUB_KIND[key])]), tr('hub.all_types'));
    const query = byId('hubSearch').value.trim().toLocaleLowerCase();
    const isNew = id => snapshot.news?.includes(id) ? 1 : 0;
    if (byId('hubNewest').checked) entries.sort((a, b) => isNew(b.manifest.id) - isNew(a.manifest.id) || b.manifest.published_at - a.manifest.published_at);
    else entries.sort((a, b) => localize(a.manifest.titles).localeCompare(localize(b.manifest.titles), I18N.locale));
    const cards = entries.filter(entry => {
      const m = entry.manifest;
      const item = [localize(m.titles), localize(m.descriptions), m.author, m.category, ...m.tags].join(' ').toLocaleLowerCase();
      return (!byId('hubInstalled').checked || registry.has(m.id))
        && (!query || item.includes(query))
        && (!byId('hubCategory').value || byId('hubCategory').value === m.category)
        && (!byId('hubType').value || byId('hubType').value === m.kind);
    });
    byId('hubEmpty').hidden = cards.length !== 0;
    byId('hubEmpty').textContent = tr(entries.length ? 'hub.no_matches' : 'hub.empty');
    for (const item of cards) root.append(card(item, registry.get(item.manifest.id), isNew(item.manifest.id)));
    if (focused) Array.from(root.querySelectorAll('[data-focus]')).find(el => el.dataset.focus === focused)?.focus();
  }

  function card(entry, installed, isNew) {
    const manifest = entry.manifest;
    const id = manifest.id;
    const title = localize(manifest.titles);
    const busy = installing === id;
    const status = busy ? (eventStatus?.job === 'install' && eventStatus.phase !== 'done' ? eventStatus.phase : 'downloading')
      : !entry.compatible ? 'incompatible'
      : installed && entry.update ? 'update'
      : installed ? 'installed'
      : isNew ? 'new' : 'available';
    const article = txt('article', '', 'fg-card');
    const imageBox = txt('div', '', 'thumb');
    if (entry.thumbnail) {
      const image = document.createElement('img');
      image.className = 'hub-thumb';
      image.alt = '';
      image.decoding = 'async';
      image.dataset.id = id;
      image.dataset.url = thumbUrl(id, entry.thumbnail);
      imageBox.append(image);
      observer.observe(image);
    }
    imageBox.append(txt('span', tr(STATE_KEYS[status]), 'fg-type-tag'));
    const meta = txt('div', '', 'fg-meta');
    const heading = txt('div', '', 'fg-meta-top');
    heading.append(txt('b', title), txt('small', catLabel(manifest.category)));
    meta.append(heading, txt('span', localize(manifest.descriptions)));
    const details = document.createElement('details');
    details.open = expanded.has(id);
    details.ontoggle = () => { if (details.open) expanded.add(id); else expanded.delete(id); };
    const summary = txt('summary', tr('hub.details'));
    summary.dataset.focus = id + ':details';
    details.append(summary, txt('p', [manifest.author, tr(HUB_KIND[manifest.kind]),
      'v' + manifest.version, entry.size ? bytes(entry.size) : '', manifest.audio_reactive ? tr('ui.badge_audio') : ''].filter(Boolean).join(' · ')));
    if (installed && entry.update) details.append(txt('p', tr('hub.installed_version', { version: installed.version })));
    if (!entry.compatible) details.append(txt('p', tr('hub.requires', { version: manifest.min_engine_version })));
    const actions = txt('div', '', 'hub-actions');
    const addAction = (key, fn, disabled) => {
      const control = button(tr(STATE_KEYS[key]), fn, disabled);
      control.dataset.focus = id + ':' + key;
      control.setAttribute('aria-label', tr(STATE_KEYS[key]) + ' · ' + title);
      actions.append(control);
    };
    if (busy) {
      addAction('cancel', () => command('cancel'), eventStatus?.phase === 'installing');
    } else if (entry.compatible && !entry.local && (!installed || entry.update)) {
      addAction(installed ? 'update' : 'install', () => {
        const active = ['web', 'shader'].includes(manifest.kind);
        if (active && !window.confirm(tr('hub.consent', { title }))) return;
        installing = id;
        eventStatus = { job: 'install', phase: 'downloading', id };
        command('install', { id, consent: active });
        renderDiscover();
      }, Boolean(installing || snapshot.installing));
    }
    if (installed) {
      const picker = document.createElement('select');
      picker.className = 'search';
      picker.setAttribute('aria-label', tr('hub.monitor') + ' · ' + title);
      picker.dataset.focus = id + ':monitor';
      for (const monitor of monitors) picker.add(new Option(tr('ui.screen_n', { n: monitor.id + 1 }), monitor.id));
      picker.value = String(state.monitor);
      picker.onchange = () => { state.monitor = Number(picker.value); renderMonitors(); };
      actions.append(picker);
      addAction('apply', () => send({ action: 'set_wallpaper', monitor: Number(picker.value), path: 'official:' + id }), !monitors.length);
      addAction('remove', () => {
        if (window.confirm(tr('hub.confirm_remove', { title }))) command('remove', { id });
      }, Boolean(installing));
    }
    article.append(imageBox, meta, details, actions);
    return article;
  }

  function refreshLibrary() {
    const known = new Map((snapshot.catalog || []).map(entry => [entry.manifest.id, entry]));
    const next = (snapshot.installed || []).map(({ manifest: m }) => {
      const path = 'official:' + m.id;
      const preview = known.get(m.id)?.thumbnail;
      return { id: path, path, title: localize(m.titles), description: localize(m.descriptions),
        audio: m.audio_reactive, category: m.category, kind: 'official', ext: m.kind,
        installedVersion: m.version, thumbnail: preview ? thumbUrl(m.id, preview) : null };
    });
    const before = catalog.filter(item => item.kind === 'official');
    if (JSON.stringify(before.map(({ params, ...item }) => item)) === JSON.stringify(next)) return;
    const selected = state.selected;
    for (let i = catalog.length - 1; i >= 0; i--) if (catalog[i].kind === 'official') catalog.splice(i, 1);
    catalog.push(...next);
    for (const m of monitors) {
      const active = state.active[m.id];
      const lastSpec = config.monitor_wallpapers?.[m.id];
      if (active?.kind === 'official' || (!active && lastSpec?.startsWith('official:'))) {
        state.active[m.id] = entryFor(active?.path || lastSpec);
      }
    }
    renderChips(); renderGrid(); renderMonitors(); refreshDynamicSettings();
    if (selected?.kind === 'official') select(entryFor(selected.path) || catalog[0]);
    refreshApply();
  }

  async function reload() {
    const seq = ++refreshSequence;
    try {
      const response = await fetch('/hub/state');
      const next = await response.json();
      if (seq !== refreshSequence) return;
      snapshot = next;
      refreshLibrary();
      renderDiscover();
    } catch {
      if (seq === refreshSequence) {
        connectionError = 'storage';
        refreshControls();
      }
    }
  }

  window.contentHubTune = async entry => {
    if (entry.kind !== 'official' || entry.ext !== 'shader' || entry.params) return;
    try {
      const response = await fetch('/hub/params/' + encodeURIComponent(entry.id.slice('official:'.length)));
      if (!response.ok) return;
      entry.params = await response.json();
      if (state.selected === entry) renderTune(entry);
    } catch { /* Applying and offline use do not depend on the parameter editor. */ }
  };
  window.onContentHubEvent = event => {
    if (event.job === 'thumbnail') {
      const token = thumbnailInFlight;
      if (!token || token.id !== event.id) return;
      if (event.error === 'network' || event.error === 'timeout') thumbnailOffline = true;
      settleThumbnail(token, Boolean(event.error));
      if (!event.error && shown) {
        for (const image of byId('hubGrid').querySelectorAll('img[data-id]')) {
          if (image.dataset.id === event.id) {
            image.onerror = null;
            image.src = image.dataset.url;
          }
        }
      }
      return;
    }
    if (event.job === 'install') installing = event.phase === 'done' ? null : event.id;
    if (event.job === 'refresh' && event.phase === 'done') {
      connectionError = event.error;
      thumbnailOffline = Boolean(event.error);
      failedThumbnails.clear();
    }
    if (event.job === 'cache' && !event.error) {
      failedThumbnails.clear();
      thumbnailOffline = false;
      // Leave the just-cleared cache empty until Discover is opened again.
      return void reloadSettingsOnly();
    }
    eventStatus = event;
    if (!event.error && event.phase === 'done' && event.job === 'refresh') {
      connectionError = null;
    }
    if (event.error && !shown) toast(errorText(event.error));
    if (event.phase === 'done') reload();
    else renderDiscover();
  };

  async function reloadSettingsOnly() {
    try {
      snapshot = await (await fetch('/hub/state')).json();
      refreshControls();
    } catch { /* The next normal state refresh can recover. */ }
  }

  const check = () => {
    eventStatus = { job: 'refresh', phase: 'checking' };
    connectionError = null;
    refreshControls();
    command('refresh');
  };
  byId('hubCheck').onclick = byId('hubCheckSettings').onclick = check;
  byId('hubRead').onclick = () => command('acknowledge');
  byId('hubClean').onclick = () => command('cache');
  for (const id of Object.keys(controlFields)) {
    byId(id).onchange = () => command('preferences', {
      preferences: Object.fromEntries(Object.entries(controlFields).map(([el, key]) => [key, byId(el).checked]))
    });
  }
  for (const id of ['hubSearch', 'hubCategory', 'hubType', 'hubInstalled', 'hubNewest']) byId(id).oninput = renderDiscover;
  window.contentHubMonitors = renderDiscover;
  window.contentHubLanguage = () => { refreshLibrary(); renderDiscover(); };
  window.contentHubView = name => {
    shown = name === 'discover';
    if (shown) reload();
    else {
      observer.disconnect();
      thumbnailQueue.clear();
      byId('hubGrid').replaceChildren();
    }
  };
  document.addEventListener('visibilitychange', () => {
    if (document.hidden) {
      observer.disconnect();
      thumbnailQueue.clear();
      byId('hubGrid').replaceChildren();
    } else reload();
  });
  reload();
})();

