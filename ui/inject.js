// Featherweight page optimizations. Runs at document start in every frame.
// window.__FW holds the user's settings (see src/settings.rs).
(() => {
  const C = window.__FW || {};

  // Mouse side buttons (4 = back, 5 = forward): WebView2 leaves them to the app.
  // Only the top page, so a click inside an iframe does not step twice.
  if (window === window.top) {
    const side = e => e.button === 3 || e.button === 4;
    window.addEventListener('mousedown', e => { if (side(e)) e.preventDefault(); }, true);
    window.addEventListener('mouseup', e => {
      if (!side(e)) return;
      e.preventDefault();
      e.stopPropagation();
      e.button === 3 ? history.back() : history.forward();
    }, true);
  }

  const host = (location.hostname || '').replace(/^www\./, '').toLowerCase();
  if ((C.exceptions || []).some(h => host === h || host.endsWith('.' + h))) return;

  const img = C.images || {};
  const video = C.video || {};
  const scripts = C.scripts || {};
  const dpr = window.devicePixelRatio || 1;
  const capCss = Math.round((img.max_px || 1280) / dpr); // max px in CSS units

  // --- Images: make the browser choose a smaller srcset candidate ---------
  function tuneImage(el) {
    if (el.__fw) return;
    el.__fw = 1;
    if (img.lazy_load && !el.hasAttribute('loading')) el.loading = 'lazy';
    if (img.mode === 'off' || !el.srcset) return;
    const shown = Math.ceil(el.getBoundingClientRect().width || 0);
    let slot = shown > 0 ? shown : 0;
    if (img.mode === 'aggressive') slot = slot > 0 ? Math.min(slot, capCss) : capCss;
    if (slot > 0) el.sizes = slot + 'px';
  }

  function tuneSource(el) {
    if (el.__fw || img.mode !== 'aggressive' || !el.srcset) return;
    el.__fw = 1;
    el.sizes = capCss + 'px';
  }

  function tuneIframe(el) {
    if (el.__fw) return;
    el.__fw = 1;
    if (scripts.lazy_iframes && !el.hasAttribute('loading')) el.loading = 'lazy';
    if (scripts.remove_chat_widgets && isChat(el.src)) el.remove();
  }

  // --- Chat widgets ---------------------------------------------------------
  const CHAT_HOSTS = [
    'intercom', 'drift.com', 'driftt.com', 'crisp.chat', 'tawk.to', 'zopim',
    'zdassets.com', 'livechatinc', 'olark', 'freshchat', 'tidio', 'hs-scripts.com',
    'usemessages.com', 'smartsupp',
  ];
  const isChat = src => !!src && CHAT_HOSTS.some(h => src.includes(h));
  const CHAT_CSS =
    '#intercom-container,.intercom-lightweight-app,#drift-widget,#drift-frame-controller,' +
    '#crisp-chatbox,#tidio-chat,#hubspot-messages-iframe-container,.olark-launcher,' +
    '#launcher[title*="chat" i],iframe[title*="chat widget" i]{display:none!important}';

  function addChatCss() {
    if (!scripts.remove_chat_widgets) return;
    const style = document.createElement('style');
    style.textContent = CHAT_CSS;
    (document.head || document.documentElement).appendChild(style);
  }

  // --- Videos ---------------------------------------------------------------
  function tuneMedia(el) {
    if (el.__fw) return;
    el.__fw = 1;
    if (video.block_autoplay && el.tagName === 'VIDEO' && el.autoplay) {
      el.autoplay = false;
      el.preload = 'metadata';
    }
  }

  if (video.pause_hidden_media) {
    document.addEventListener('visibilitychange', () => {
      document.querySelectorAll('video').forEach(v => {
        if (document.hidden) {
          if (!v.paused && (v.muted || v.volume === 0)) { v.pause(); v.__fwPaused = 1; }
        } else if (v.__fwPaused) {
          v.__fwPaused = 0;
          v.play().catch(() => {});
        }
      });
    });
  }

  // --- Walk new elements ----------------------------------------------------
  function visit(node) {
    if (node.nodeType !== 1) return;
    const handle = el => {
      switch (el.tagName) {
        case 'IMG': tuneImage(el); break;
        case 'SOURCE': tuneSource(el); break;
        case 'IFRAME': tuneIframe(el); break;
        case 'VIDEO': case 'AUDIO': tuneMedia(el); break;
        case 'SCRIPT':
          if (scripts.remove_chat_widgets && isChat(el.src)) el.remove();
          break;
      }
    };
    handle(node);
    if (node.firstElementChild) {
      node.querySelectorAll('img,source,iframe,video,audio,script').forEach(handle);
    }
  }

  new MutationObserver(records => {
    for (const r of records) r.addedNodes.forEach(visit);
  }).observe(document, { childList: true, subtree: true });

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', addChatCss, { once: true });
  } else {
    addChatCss();
  }
})();
