"""Régénère src/catalogue.rs depuis ollama.com : bibliothèque officielle et modèles « abliterated » de huihui_ai.

usage : python outils/maj_catalogue.py
"""
import concurrent.futures as cf, datetime, os, re, sys, time, urllib.request

B = "https://ollama.com"
def get(url):
    for k in range(3):
        try:
            r = urllib.request.Request(url, headers={"User-Agent": "generic-client"})
            return urllib.request.urlopen(r, timeout=30).read().decode("utf8", "replace")
        except Exception as e:
            err = e; time.sleep(1 + k)
    print("échec", url, err, file=sys.stderr); return ""

def listing(url, prefix):
    out = {}
    for li in re.split(r"<li\s", get(url))[1:]:
        n = re.search(r'href="/(' + prefix + r'/[^":]+)"', li)
        if not n: continue
        caps = {x.strip() for x in re.findall(r'<span\s+class="inline-flex[^>]*>([^<]+)', li)}
        old = re.search(r">\s*(\d+) years? ago", li)
        out[n[1]] = (caps, int(old[1]) if old else 0)
    return out

# Modèles à experts dont les étiquettes ne donnent pas la part active (milliards).
MOE = [(r"gemma.?4", 26, 4), (r"qwen4", None, 3), (r"qwen3\.[56]", 35, 3), (r"qwen3\.5", 122, 10), (r"gpt-oss", 20, 3.6),
       (r"gpt-oss", 120, 5.1), (r"glm-4\.7-flash", None, 3), (r"qwen3-(coder-)?next", None, 3), (r"qwen3-vl", 30, 3),
       (r"qwen3-vl", 235, 22), (r"deepseek-(r1|v3)", 671, 37), (r"llama4", 272, 17), (r"llama4", 2176, 17)]
NUM = r"(?:(\d+)x)?(?:e)?(\d+(?:\.\d+)?)([mbt])"
def billions(tag):
    m = re.match(NUM + r"(?=$|-)", tag)
    if not m: return None
    v = float(m[2]) * {"m": .001, "b": 1, "t": 1000}[m[3]]
    return v * int(m[1] or 1)

def rows(item):
    path, (caps, old) = item
    model = path.split("/", 1)[1]
    url = f"{B}/{path}/tags"
    t = get(url)
    sizes = {}
    for p in re.split(r'href="/' + re.escape(path) + ":", t)[1:]:
        tag = p.split('"')[0]
        s = re.search(r"([\d.]+)([MGT])B\b", p[:3000])
        if s and tag not in sizes:
            sizes[tag] = float(s[1]) * {"M": .001, "G": 1, "T": 1000}[s[2]]
    pick = [k for k in sizes if re.fullmatch(NUM, k)]
    if not pick:
        pick = [k for k in sizes if re.fullmatch(NUM + r"-a[\d.]+b", k)] or [k for k in sizes if k == "latest"]
    use = set()
    low = model.lower()
    if "embedding" in caps or "embed" in low or low.startswith(("bge", "all-minilm", "snowflake")): use.add("EMBED")
    if "vision" in caps: use.add("VISION")
    if "thinking" in caps: use.add("THINK")
    if re.search(r"code|coder|devstral|starcoder|sqlcoder", low): use.add("CODE")
    if "decision" in caps: use.add("OTHER")
    if not use & {"EMBED", "CODE", "OTHER"}: use.add("CHAT")
    if re.search(r"abliter|uncensored|dolphin|heretic", low): use.add("FREE")
    out = []
    for tag in pick:
        size = sizes[tag]
        par = billions(tag) or round(size / .62, 2)
        act = par
        for k in sizes:
            m = re.match((re.escape(tag) if tag != "latest" else NUM) + r"-a([\d.]+)b", k)
            if m: act = min(par, float(m[m.lastindex]))
        m = re.search(r"-a([\d.]+)b", tag)
        if m: act = float(m[1])
        m = re.match(r"(\d+)x", tag)
        if m: act = par * 2 / int(m[1])
        for rx, total, a in MOE:
            if re.search(rx, low) and (total is None or abs(par - total) < 1): act = a; par = max(par, a)
        title = re.sub(r"[-_]", " ", model)
        title = re.sub(r"\babliterated?\b", "abliterated", title)
        title = title[0].upper() + title[1:]
        name = title if tag == "latest" else f"{title} {tag.upper()}"
        gen = 1 if old >= 2 else 2
        mid = (path if not path.startswith("library/") else model) + ("" if tag == "latest" else ":" + tag)
        out.append((name, mid, par, act, size, " | ".join(sorted(use)), gen))
    return out

lib = listing(B + "/library?sort=popular", "library")
hui = listing(B + "/huihui_ai?sort=popular", "huihui_ai")
hui = {k: v for k, v in hui.items() if re.search("abliter", k)}
print(len(lib), "modèles officiels,", len(hui), "abliterated")
with cf.ThreadPoolExecutor(8) as ex:
    al = [r for rs in ex.map(rows, list(lib.items()) + list(hui.items())) for r in rs]
seen, uniq = set(), []
for r in al:
    if r[1] not in seen and r[4] > 0:
        seen.add(r[1]); uniq.append(r)
if len(uniq) < 300: sys.exit(f"seulement {len(uniq)} lignes : la page a dû changer, rien n'est écrit")
d = datetime.date.today()
mois = "janvier février mars avril mai juin juillet août septembre octobre novembre décembre".split()
f = lambda x: f"{x:.3f}".rstrip("0") + ("0" if f"{x:.3f}".rstrip("0").endswith(".") else "")
dst = os.path.join(os.path.dirname(__file__), "..", "src", "catalogue.rs")
with open(dst, "w", encoding="utf8", newline="\n") as o:
    o.write("//! Généré par outils/maj_catalogue.py. Ne pas modifier à la main.\n#![cfg_attr(rustfmt, rustfmt_skip)]\nuse crate::ai::*;\n\n")
    o.write(f'pub const CATALOG_DATE: &str = "{d.day} {mois[d.month-1]} {d.year}";\n\npub static OLLAMA: &[Model] = &[\n')
    for n, i, p, a, s, u, g in uniq:
        o.write(f'    m("{n}", "{i}", {f(p)}, {f(a)}, {f(s)}, {u}, {g}),\n')
    o.write("];\n")
print(len(uniq), "lignes écrites")
