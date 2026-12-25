"""Assemble l'icône Windows et les images de l'installateur. usage : make_icons.py <dossier des rendus 1024 px>"""
import sys
from PIL import Image
d=sys.argv[1]; s=Image.open(d+"/s.png").convert("RGBA"); b=Image.open(d+"/b.png").convert("RGBA")
im=[(s if n<=48 else b).resize((n,n),Image.BOX if n in(16,32) else Image.LANCZOS) for n in (16,20,24,32,40,48,64,96,128,256)]
im[-1].save("../configmam.ico",sizes=[i.size for i in im],append_images=im[:-1])
b.resize((256,256),Image.LANCZOS).save("../icon-256.png",optimize=True)
b.resize((512,512),Image.LANCZOS).save("configmam-icon-512.png",optimize=True)
for n in (55,110): 
    c=Image.new("RGB",(n,n),"white"); i=b.resize((n,n),Image.LANCZOS); c.paste(i,(0,0),i); c.save(f"../../installer/small-{n}.bmp")
for w,h in ((164,314),(328,628)):
    c=Image.new("RGB",(w,h),"#0E2A2E"); k=int(w*.86); i=b.resize((k,k),Image.LANCZOS); c.paste(i,((w-k)//2,(h-k)//2),i); c.save(f"../../installer/side-{w}.bmp")
# planche de contrôle
p=Image.new("RGB",(900,300),"#dfe3e6"); x=10
for i in im[::-1]: p.paste(i,(x,20),i); x+=i.width+10
z=im[0].resize((128,128),Image.NEAREST); p.paste(z,(620,150),z); z=im[3].resize((128,128),Image.NEAREST); p.paste(z,(760,150),z)
p.save(d+"/check.png")
