// Règle de mémoire : mêmes formules que src/ai.rs, pour une conversation de 8 000 tokens.
const MODELES = [
  ["Qwen 3 0.6B", .6, .6, .523], ["Gemma 3 1B", 1, 1, .806], ["Qwen 3 4B", 4, 4, 2.5], ["LFM 2.5 8B A1B", 8, 1, 5.2],
  ["Gemma 4 12B", 12, 12, 7.7], ["GPT-OSS 20B", 21, 3.6, 14], ["Qwen 3.6 35B A3B", 35, 3, 23], ["Llama 3.3 70B", 70, 70, 43],
];
const VRAM = [0, 2, 4, 6, 8, 12, 16, 24], RAM = [8, 16, 24, 32], MAX = 56;
const DEBIT = { 0: 0, 2: 80, 4: 110, 6: 190, 8: 240, 12: 360, 16: 500, 24: 900 }, DEBIT_RAM = 45, GIO = 1.0737;
const $ = (s, e = document) => e.querySelector(s), $$ = (s, e = document) => [...e.querySelectorAll(s)];
const fr = (x, d = 1) => x.toFixed(d).replace(".", ",").replace(",0", "");
const proche = (l, x) => l.reduce((a, b) => Math.abs(b - x) < Math.abs(a - x) ? b : a);

const regle = $(".regle"), piste = $(".piste"), liste = $(".modeles"), pv = $("#p-vram"), pr = $("#p-ram");
const etat = { v: 8, r: 16 };        // valeurs affichées, continues pendant le geste
const ressort = {};                  // un ressort par poignée, reprend toujours la valeur à l'écran
MODELES.forEach(m => liste.insertAdjacentHTML("beforeend", `<li><i></i><b>${m[0]}</b><span class="n"></span><span class="d"></span></li>`));

function verdict([, p, a, taille], v, r) {
  const moe = a < p * .7, besoin = taille + .045 * Math.sqrt(p) * (moe ? .5 : 1) * 8 + .4;
  const vu = Math.max(0, v * GIO - .4), ru = Math.max(0, r * GIO - Math.max(r * GIO * .2, 4.5));
  let g = Math.min(1, vu / besoin); if (g < .1) g = 0;
  if (besoin * (1 - g) > ru) return { besoin, g, mot: "trop lourd" };
  const lu = .6 + taille * (moe ? Math.min(1, a / p * 1.5) : 1), eff = .6;
  const t = lu * (1 - g) / (DEBIT_RAM * eff) + (g ? lu * g / (DEBIT[proche(VRAM, v)] * eff) : 0);
  const s = Math.min(250, 1 / Math.max(t, 1e-4));
  return { besoin, g, s, mot: s >= 18 ? "fluide" : s >= 6 ? "utilisable" : "lent" };
}
function dessine() {
  const { v, r } = etat, vu = Math.max(0, v * GIO - .4), ru = Math.max(0, r * GIO - Math.max(r * GIO * .2, 4.5));
  const tout = (v + r) * GIO, pc = x => x / (MAX * GIO) * 100 + "%";
  const [sv, sr, sw] = $$(".seg");
  sv.style.width = pc(vu); sr.style.left = pc(vu); sr.style.width = pc(ru); sw.style.left = pc(vu + ru); sw.style.width = pc(tout - vu - ru);
  sr.style.borderRadius = vu ? "0" : "10px 0 0 10px";
  pv.style.left = pc(vu); pr.style.left = pc(tout);
  liste.style.setProperty("--v", pc(vu)); liste.style.setProperty("--t", pc(vu + ru));
  const nv = proche(VRAM, v), nr = proche(RAM, r);
  $("span", pv).textContent = nv ? `${nv} Go de VRAM` : "sans carte"; $("span", pr).textContent = `${nr} Go de RAM`;
  pv.setAttribute("aria-valuenow", nv); pr.setAttribute("aria-valuenow", nr);
  pv.setAttribute("aria-valuetext", nv ? `${nv} Go de VRAM` : "sans carte graphique dédiée"); pr.setAttribute("aria-valuetext", `${nr} Go de RAM`);
  // Deux étiquettes trop proches : celle de la carte passe sous la piste.
  const serre = (tout - vu) / (MAX * GIO) * piste.clientWidth < 150;
  $("span", pv).style.top = serre ? "2.6rem" : "";
  $$("li", liste).forEach((li, i) => {
    const d = verdict(MODELES[i], v, r), b = $("i", li), non = d.mot === "trop lourd";
    b.style.width = pc(d.besoin); const c = Math.round(d.g * 100);
    b.style.background = `linear-gradient(90deg, var(--vram) ${c}%, var(--ram) ${c}%)`;
    li.className = (non ? "non" : "") + (d.besoin > MAX * .5 ? " long" : "");
    $(".n", li).textContent = d.mot; $(".d", li).textContent = non ? `il faut ${fr(d.besoin)} Go` : `environ ${Math.round(d.s)} tokens/s`;
  });
}
const vise = { ...etat };                              // où va chaque poignée, même en pleine animation
function vers(k, cible, vitesse = 0) {
  vise[k] = cible;
  cancelAnimationFrame(ressort[k]);
  if (matchMedia("(prefers-reduced-motion: reduce)").matches) { etat[k] = cible; dessine(); return; }
  let u = vitesse, t0 = performance.now(); const w = 2 * Math.PI / .36, z = Math.abs(vitesse) > 8 ? .82 : 1;
  const pas = t => {
    let dt = Math.min(.032, (t - t0) / 1000); t0 = t;
    for (let n = 0; n < 4; n++) { u += (-w * w * (etat[k] - cible) - 2 * z * w * u) * dt / 4; etat[k] += u * dt / 4; }
    if (Math.abs(etat[k] - cible) < .01 && Math.abs(u) < .05) { etat[k] = cible; dessine(); return; }
    dessine(); ressort[k] = requestAnimationFrame(pas);
  };
  ressort[k] = requestAnimationFrame(pas);
}
function poignee(el, k, crans) {
  let prise, hist;
  const min = crans[0], max = crans.at(-1), go = px => px / piste.clientWidth * MAX;
  el.addEventListener("pointerdown", e => {
    el.setPointerCapture(e.pointerId); cancelAnimationFrame(ressort[k]);
    prise = { x: e.clientX, val: etat[k] }; hist = [[e.timeStamp, e.clientX]];
  });
  el.addEventListener("pointermove", e => {
    if (!prise) return;
    let x = prise.val + go(e.clientX - prise.x);
    const elast = d => d * .55 * 8 / (8 + .55 * d);     // résiste au bord au lieu de bloquer
    if (x > max) x = max + elast(x - max); if (x < min) x = min - elast(min - x);
    etat[k] = Math.max(0, x); hist.push([e.timeStamp, e.clientX]); if (hist.length > 5) hist.shift(); dessine();
  });
  const lache = () => {
    if (!prise) return; prise = null;
    const [a, b] = [hist[0], hist.at(-1)], v = b[0] - a[0] > 5 ? go(b[1] - a[1]) / (b[0] - a[0]) * 1000 : 0;
    vers(k, proche(crans, etat[k] + v * .1), v);
  };
  el.addEventListener("pointerup", lache); el.addEventListener("pointercancel", lache);
  el.addEventListener("keydown", e => {
    const s = { ArrowRight: 1, ArrowUp: 1, ArrowLeft: -1, ArrowDown: -1 }[e.key]; if (!s) return;
    e.preventDefault(); const i = crans.indexOf(proche(crans, vise[k])); vers(k, crans[Math.min(crans.length - 1, Math.max(0, i + s))]);
  });
}
poignee(pv, "v", VRAM); poignee(pr, "r", RAM); dessine(); addEventListener("resize", dessine);

// Onglets de la visite
const onglets = $$("[role=tab]");
const montre = t => { onglets.forEach(o => { const on = o === t; o.setAttribute("aria-selected", on); o.tabIndex = on ? 0 : -1; $("#" + o.getAttribute("aria-controls")).hidden = !on; }); };
onglets.forEach((o, i) => {
  o.addEventListener("click", () => montre(o));
  o.addEventListener("keydown", e => { const s = { ArrowRight: 1, ArrowLeft: -1 }[e.key]; if (s) { const n = onglets[(i + s + onglets.length) % onglets.length]; montre(n); n.focus(); } });
});

// Scènes de la vidéo : un clic saute au bon moment
const film = $(".film video"), scenes = $$(".scenes button");
scenes.forEach(b => b.addEventListener("click", () => { film.currentTime = +b.dataset.t; film.play(); }));
film.addEventListener("timeupdate", () => { const i = scenes.findLastIndex(b => film.currentTime >= +b.dataset.t - .05); scenes.forEach((b, j) => b.setAttribute("aria-pressed", i === j)); });
