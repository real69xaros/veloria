// Runs in an extension's toolbar popup (src/main.rs open_ext_popup); __ACTIVE is
// the address of the tab the user is looking at. In WebView2 every WebView is
// its own window, so "the active tab of the current window" is the popup
// itself: Bitwarden then offered to fill its own page ("Site doesn't match").
// Here that question gets the tab the user is looking at.
(() => {
  const t = globalThis.chrome && chrome.tabs;
  if (!t || typeof t.query !== 'function' || t.query.__veloria) return;
  const query = t.query.bind(t);
  const ask = info => new Promise(res => {
    try {
      const r = query(info, x => res(x || []));
      if (r && typeof r.then === 'function') r.then(x => res(x || []), () => res([]));
    } catch { res([]); }
  });
  const mine = location.origin + '/';
  const isSelf = tab => (tab.url || tab.pendingUrl || '').startsWith(mine);
  const patched = function (info, callback) {
    info = info || {};
    const wantsActive = info.active && (info.currentWindow || info.lastFocusedWindow);
    const done = ask(info).then(async found => {
      if (!wantsActive || !__ACTIVE || (found.length && !found.every(isSelf))) return found;
      const same = (await ask({})).filter(x => !isSelf(x) && x.url === __ACTIVE);
      return same.length ? [{ ...same[same.length - 1], active: true }] : found;
    });
    if (typeof callback === 'function') { done.then(callback); return; }
    return done;
  };
  patched.__veloria = true;
  try { t.query = patched; } catch {}
})();
