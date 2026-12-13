/* veloria-ext-shim v3 */
// Put at the top of each extension's service worker (src/extensions.rs).
// In WebView2, chrome.windows.create opens the window but hands back no
// window object. Extensions that read its id then fail: Bitwarden's passkey
// window throws and the passkey goes to Windows Security instead. This finds
// the new window and returns it.
(() => {
  const w = globalThis.chrome && chrome.windows;
  if (!w || typeof w.create !== 'function' || w.create.__veloria) return;
  const create = w.create.bind(w);
  const all = () => new Promise(res => { try { w.getAll({ populate: true }, ws => res(ws || [])); } catch { res([]); } });
  const patched = function (options, callback) {
    if (typeof options === 'function') { callback = options; options = {}; }
    const done = (async () => {
      const before = new Set((await all()).map(x => x.id));
      const made = await new Promise(res => {
        try {
          const r = create(options || {}, res);
          if (r && typeof r.then === 'function') r.then(res, () => res(undefined));
        } catch { res(undefined); }
      });
      if (made && made.id !== undefined) return made;
      for (let i = 0; i < 30; i++) {
        const fresh = (await all()).find(x => !before.has(x.id));
        if (fresh) return fresh;
        await new Promise(r => setTimeout(r, 100));
      }
      return made;
    })();
    if (typeof callback === 'function') { done.then(callback); return; }
    return done;
  };
  patched.__veloria = true;
  try { w.create = patched; } catch {}
  if (w.create !== patched) { try { Object.defineProperty(w, 'create', { value: patched, configurable: true, writable: true }); } catch {} }
})();
