// Runs Open YouTube Optimizer (ui/vendor/oyo.user.js, MIT) on YouTube pages
// without a userscript manager: GM_* storage lives in the site's localStorage.
(() => {
  if (!/(^|\.)youtube(-nocookie)?\.com$/.test(location.hostname)) return;
  const KEY = 'featherweight-oyo:';
  // Featherweight's defaults: the performance options on, the rest as OYO ships.
  const DEFAULTS = {
    disableAnimations: true, throttleTimers: true, lazyLoadImages: true,
    memoryLeakFix: true, optimizeThumbnails: true, blockNonH264: true,
    disableBlurEffects: true, limitVideoQuality: true, maxQuality: '1080p', language: 'en',
    showSettingsButton: false, // opened from the tab's right-click menu instead
  };
  const store = (() => { try { return window.localStorage; } catch (e) { return null; } })();
  const GM_getValue = (k, d) => {
    const v = store && store.getItem(KEY + k);
    if (k === 'ytOptimizerConfig') {
      // The floating button stays hidden even in configs saved by older versions.
      let config = DEFAULTS;
      try {
        if (v != null) {
          let saved = JSON.parse(v);
          if (typeof saved === 'string') saved = JSON.parse(saved);
          if (saved && typeof saved === 'object') config = saved;
        }
      } catch (e) {}
      return JSON.stringify({ ...config, showSettingsButton: false });
    }
    if (v == null) return d;
    try { return JSON.parse(v); } catch (e) { return v; }
  };
  const GM_setValue = (k, v) => { try { store && store.setItem(KEY + k, JSON.stringify(v)); } catch (e) {} };
  // OYO's "open settings" command; the tab menu calls window.__veloriaOyo().
  const GM_registerMenuCommand = (name, fn) => { window.__veloriaOyo = fn; return 1; };
  const GM_unregisterMenuCommand = () => {};
  const unsafeWindow = window;
  try {
/*OYO*/
  } catch (e) { console.warn('OYO failed', e); }
  // Veloria: no more pixels than the player shows. A 1080p stream in a 400 px
  // player decodes and keeps 5x the frames for nothing, so the quality range is
  // capped to the player's size on screen (and OYO's own maximum), and follows
  // resizes and fullscreen.
  try {
    const LEVELS = [[144, 'tiny'], [240, 'small'], [360, 'medium'], [480, 'large'], [720, 'hd720'], [1080, 'hd1080'], [1440, 'hd1440'], [2160, 'hd2160']];
    const userMax = () => {
      try { const c = JSON.parse(GM_getValue('ytOptimizerConfig')); return c.limitVideoQuality ? parseInt(c.maxQuality, 10) || 4320 : 4320; } catch (e) { return 1080; }
    };
    let applied = '';
    const fit = () => {
      const player = document.getElementById('movie_player');
      if (!player || typeof player.setPlaybackQualityRange !== 'function') return;
      const h = player.getBoundingClientRect().height * (window.devicePixelRatio || 1);
      if (h < 50) return;
      const max = userMax();
      let pick = LEVELS[0];
      for (const level of LEVELS) {
        if (level[0] > max) break;
        pick = level;
        if (level[0] >= h * 0.9) break;
      }
      if (pick[1] === applied) return;
      applied = pick[1];
      try { player.setPlaybackQualityRange('tiny', pick[1]); } catch (e) {}
      window.__veloriaQuality = pick[0];
    };
    let timer = 0;
    const soon = (ms) => { clearTimeout(timer); timer = setTimeout(fit, ms); };
    addEventListener('resize', () => soon(800));
    document.addEventListener('fullscreenchange', () => soon(300));
    document.addEventListener('yt-navigate-finish', () => { applied = ''; soon(1500); });
    document.addEventListener('yt-player-updated', () => { applied = ''; soon(500); });
    soon(2500);
  } catch (e) {}
})();
