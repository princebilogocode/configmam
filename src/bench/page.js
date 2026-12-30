// Placé avant la page du modèle : relève les erreurs, remplace ce que l'isolement interdit, et l'essaie sur demande.
(() => {
  const say = m => parent.postMessage(m, '*');
  say({ hi: 1 });
  const box = () => { const m = new Map(); return { getItem: k => m.has(String(k)) ? m.get(String(k)) : null, setItem: (k, v) => void m.set(String(k), String(v)), removeItem: k => void m.delete(String(k)), clear: () => m.clear(), key: i => [...m.keys()][i] ?? null, get length() { return m.size } } };
  for (const k of ['localStorage', 'sessionStorage']) try { Object.defineProperty(window, k, { value: box(), configurable: true }) } catch (e) {}
  window.alert = () => {}; window.confirm = () => true; window.prompt = (a, b) => b ?? '';
  addEventListener('error', e => say({ error: String(e.message || 'erreur').slice(0, 300) }), true);
  addEventListener('unhandledrejection', e => say({ error: String(e.reason).slice(0, 300) }));
  // Un dessin 3D s'efface après l'affichage : on le garde pour pouvoir le comparer.
  const get = HTMLCanvasElement.prototype.getContext;
  HTMLCanvasElement.prototype.getContext = function (k, o) { return get.call(this, k, /webgl/.test(k) ? { ...o, preserveDrawingBuffer: true } : o) };
  const seen = e => { const r = e.getBoundingClientRect(); return r.width > 1 && r.height > 1 && getComputedStyle(e).visibility !== 'hidden' };
  const label = e => (e.innerText || e.value || '').trim();
  const canvases = () => [...document.querySelectorAll('canvas')];
  const T = {
    wait: ms => new Promise(r => setTimeout(r, ms)),
    text: () => document.body.innerText,
    shown: () => document.body.innerText + ' ' + [...document.querySelectorAll('input,output')].map(e => e.value).join(' '),
    look: () => canvases().map(c => { try { return c.toDataURL() } catch (e) { return '' } }).join(),
    shape: () => document.body.innerHTML,
    canvas: () => canvases().some(c => c.width > 20 && T.look().length > 200),
    board: () => T.canvas() || !!T.many(60, true),
    // Au moins (ou exactement) n éléments frères semblables : des cartes, des cases.
    many: (n, more) => { for (const p of document.querySelectorAll('body *, body')) { const k = [...p.children].filter(e => e.tagName !== 'SCRIPT' && e.tagName !== 'STYLE'); if (more ? k.length >= n : k.length === n) return k } return null },
    button: re => [...document.querySelectorAll('button,input[type=submit],input[type=button],[role=button]')].filter(seen).find(e => re.test(label(e) || e.title || e.getAttribute('aria-label') || '')),
    key: k => { const same = { '-': ['-', '−', '–'], '×': ['×', '*', 'x'], '÷': ['÷', '/'] }[k] || [k]; return [...document.querySelectorAll('button,input[type=button],[onclick],td,div,span')].filter(seen).find(e => same.includes(label(e)) && !e.children.length) },
    click: e => { if (!e) return; const r = e.getBoundingClientRect(), o = { bubbles: true, cancelable: true, view: window, clientX: r.x + r.width / 2, clientY: r.y + r.height / 2 }; for (const n of ['pointerdown', 'mousedown', 'pointerup', 'mouseup']) e.dispatchEvent(new (n[0] === 'p' ? PointerEvent : MouseEvent)(n, o)); e.click() },
    write: (e, v) => { e.focus(); e.value = v; e.dispatchEvent(new Event('input', { bubbles: true })); e.dispatchEvent(new Event('change', { bubbles: true })) },
    press: (k, e) => { const c = { ArrowLeft: 37, ArrowUp: 38, ArrowRight: 39, ArrowDown: 40, Enter: 13, ' ': 32 }[k] || 0; for (const n of ['keydown', 'keypress', 'keyup']) { if (n === 'keypress' && c > 36) continue; (e || document.activeElement || document.body).dispatchEvent(new KeyboardEvent(n, { key: k, code: k === ' ' ? 'Space' : k, keyCode: c, which: c, bubbles: true, cancelable: true })) } },
    start: () => { const b = T.button(/jouer|commencer|d[ée]marrer|lancer|start|play|nouvelle partie/i); if (b) { T.click(b); b.blur() } },
  };
  addEventListener('message', async e => {
    if (e.source !== parent || !e.data || !e.data.probe) return;
    try { say({ facts: await (0, eval)('(' + e.data.probe + ')')(T) }) } catch (x) { say({ facts: null, error: 'essai : ' + String(x).slice(0, 200) }) }
  });
  addEventListener('load', () => say({ ready: true }));
})();
