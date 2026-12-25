"""Génère les SVG du logo configmam (symboles, mot-symbole, lockups)."""
INK="#111"
def svg(w,body,h=256,t="configmam"):
    return f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w}" height="{h}" role="img"><title>{t}</title>{body}</svg>\n'
# A : boîtier en C + trois jauges
C_A="M84 28H228V60H84A24 24 0 0 0 60 84V172A24 24 0 0 0 84 196H228V228H84A56 56 0 0 1 28 172V84A56 56 0 0 1 84 28Z"
def bars(f,hs=(44,92,66)):
    return "".join(f'<rect x="{x}" y="{174-h}" width="34" height="{h}" rx="6" fill="{f}"/>' for x,h in zip((82,138,194),hs))
def A(ink=INK,acc=INK): return f'<path fill="{ink}" d="{C_A}"/>'+bars(acc)
# B : jauge circulaire en C + noyau
def B(ink=INK,acc=INK):
    return (f'<path fill="{ink}" d="M201.54 54.46A104 104 0 1 0 201.54 201.54L176.08 176.08A68 68 0 1 1 176.08 79.92Z"/>'
            f'<rect x="100" y="100" width="56" height="56" rx="10" fill="{acc}"/><rect x="180" y="112" width="52" height="32" rx="6" fill="{acc}"/>')
# C : m à deux arches, remplissages inégaux
def C(ink=INK,acc=INK):
    return (f'<path fill="{ink}" fill-rule="evenodd" d="M24 216V92A52 52 0 0 1 76 40A64 64 0 0 1 128 66A64 64 0 0 1 180 40A52 52 0 0 1 232 92V216H200V92A20 20 0 0 0 180 72A36 36 0 0 0 144 108V216H112V108A36 36 0 0 0 76 72A20 20 0 0 0 56 92V216Z"/>'
            f'<rect x="68" y="160" width="32" height="56" rx="5" fill="{acc}"/><rect x="156" y="112" width="32" height="104" rx="5" fill="{acc}"/>')
def word(x0=0,col=INK):
    s=22;r=39;cy=128;p=[];x=x0+s/2;B_=178;T=78;gap=36
    def bowl(x): return f"M{x+r} {cy-r}A{r} {r} 0 1 0 {x+r+.01} {cy-r}Z"
    def hook(x,w=2*r-6):
        q=w/2; return f"M{x} {T}V{B_}M{x} {cy-r+q}A{q} {q} 0 0 1 {x+w} {cy-r+q}V{B_}",w
    for ch in "configmam":
        if ch=="c":
            k=r*.7071; p.append(f"M{x+r+k:.2f} {cy-k:.2f}A{r} {r} 0 1 0 {x+r+k:.2f} {cy+k:.2f}"); x+=r+k+gap-2
        elif ch=="o": p.append(bowl(x)); x+=2*r+gap
        elif ch=="n": d,w=hook(x); p.append(d); x+=w+gap-6
        elif ch=="f": p.append(f"M{x+14} {B_}V68A24 24 0 0 1 {x+38} 44H{x+46}M{x-8} 89H{x+44}"); x+=44+gap-12
        elif ch=="i": p.append(f"M{x} {T}V{B_}M{x} 41V63"); x+=gap
        elif ch=="g": p.append(bowl(x)+f"M{x+2*r} {T}V176A{r} {r} 0 0 1 {x+r} 215H{x+16}"); x+=2*r+gap+2
        elif ch=="a": p.append(bowl(x)+f"M{x+2*r} {T}V{B_}"); x+=2*r+gap+2
        elif ch=="m":
            q=29; p.append(f"M{x} {T}V{B_}M{x} {cy-r+q}A{q} {q} 0 0 1 {x+2*q} {cy-r+q}V{B_}M{x+2*q} {cy-r+q}A{q} {q} 0 0 1 {x+4*q} {cy-r+q}V{B_}"); x+=4*q+gap
    return f'<path fill="none" stroke="{col}" stroke-width="{s}" d="{"".join(p)}"/>', x-gap+s/2
def small(ink=INK,acc=INK):
    # grille 16 px : chaque unité = 16, contours alignés sur le pixel
    return (f'<path fill="{ink}" d="M64 16H240V48H64A16 16 0 0 0 48 64V192A16 16 0 0 0 64 208H240V240H64A48 48 0 0 1 16 192V64A48 48 0 0 1 64 16Z"/>'
      f'<rect x="64" y="128" width="48" height="64" fill="{acc}"/><rect x="128" y="64" width="48" height="128" fill="{acc}"/><rect x="192" y="96" width="48" height="96" fill="{acc}"/>')
if __name__=="__main__":
    w=lambda n,s:open(n,"w",encoding="utf8").write(s)
    for n,f in (("a",A),("b",B),("c",C)):
        w(f"concept-{n}.svg",svg(256,f()))
        b,e=word(296); w(f"concept-{n}-lockup.svg",svg(round(e+16),f()+b))
    # --- version retenue : A
    DEEP,TEAL,PAPER="#0E2A2E","#35D0B8","#F3F7F6"
    w("configmam-symbol.svg",svg(256,A(DEEP,"#0F9C88")))
    w("configmam-symbol-black.svg",svg(256,A("#000","#000")))
    w("configmam-symbol-white.svg",svg(256,A("#fff","#fff")))
    b,e=word(296,DEEP); w("configmam-horizontal.svg",svg(round(e+16),A(DEEP,"#0F9C88")+b))
    b,e=word(296,PAPER); w("configmam-horizontal-dark.svg",svg(round(e+16),A(PAPER,TEAL)+b))
    tile=f'<rect width="256" height="256" rx="58" fill="{DEEP}"/>'
    w("configmam-icon.svg",svg(256,tile+f'<g transform="translate(40.96 40.96) scale(.68)">{A(PAPER,TEAL)}</g>'))
    # petites tailles : dessin sur grille de pixels, tuile plus remplie
    w("configmam-icon-small.svg",svg(256,f'<rect width="256" height="256" rx="40" fill="{DEEP}"/>'
      f'<path fill="{PAPER}" d="M64 32H224V64H64V192H224V224H64A32 32 0 0 1 32 192V64A32 32 0 0 1 64 32Z"/>'
      f'<rect x="80" y="128" width="32" height="48" fill="{TEAL}"/><rect x="128" y="80" width="32" height="96" fill="{TEAL}"/><rect x="176" y="112" width="32" height="64" fill="{TEAL}"/>'))
