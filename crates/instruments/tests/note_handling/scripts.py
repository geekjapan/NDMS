# SPDX-License-Identifier: AGPL-3.0-only
# Scripts for every instrument: overlapping notes, the pedal, controllers, then random playing.
# The argument is the number of random scripts for each voice mode.
import random,sys
MODES={"bass":[[],["mono 1"],["mono 1","legato 1","glide 0.4"]],
"volt":[[],["mono 1"],["mono 1","legato 1","glide 0.4"]],
"synth":[[],["voicemode 0.5"],["voicemode 1","glide 0.4"]],
"physical":[[],["mono 1"]],
"flux":[[],["glide 0.4"]],
"wavetable":[[],["mono 1"]],
"pentad":[[],["voicemode 0.5"],["voicemode 1","glide 0.4"]],
"twin":[[],["lo.voicemode 0.3333333"],["lo.voicemode 0.6666667","lo.glide 0.4"],["lo.voicemode 1"]],
"operator":[[],["mono 1","glide 0.4"]],
"monolith":[[],["legato 1","glideon 1","glide 0.4"],["priority 0.5"],["priority 1"]],
"keys":[[]],"pendulum":[[],["hold 1"]],
"consort":[[],["voicemode 0.5"],["voicemode 1","glide 0.4"]]}
OVERLAP=["on 60 90","wait 1024","on 60 60","wait 1024","off 60 0","wait 4096","off 60 64","wait 4096"]
KEYS=["on 60 90","wait 768","on 64 70","wait 768","on 60 100","wait 768","off 60 0","wait 1536","off 64 0","wait 1536","off 60 0","wait 2560"]
PEDAL=["cc 64 1","on 60 90","wait 512","off 60 40","wait 512","on 60 80","wait 512","on 67 80","wait 512","off 67 0","off 60 90","wait 1024","cc 64 0","wait 4096"]
WHEEL=["on 57 90","wait 1024","cc 128 0.5","wait 2048","cc 128 -1","wait 2048","cc 128 0","wait 1024","cc 1 0.8","wait 2048","cc 129 0.7","wait 2048","cc 74 0.9","wait 2048","off 57 0","wait 2048"]
EXPRESS=["on 57 90","on 64 90","wait 512","on 57 50","wait 512","express 57 0 2","wait 1024","express 57 1 0.8","wait 1024","express 64 2 0.4","wait 1024","off 57 0","express 57 0 -2","wait 1536","off 57 0","off 64 0","wait 1536"]
def fuzz(seed,controls):
    r=random.Random(seed);out=[];held=[]
    pool=[48,55,60,60,60,64,67,72]
    for _ in range(36):
        k=r.random()
        if k<.42 or not held:
            p=r.choice(pool);held.append(p);out.append(f"on {p} {r.randint(20,127)}")
        elif k<.78:
            p=held.pop(r.randrange(len(held)));out.append(f"off {p} {r.choice([0,0,30,110])}")
        elif k<.86: out.append(f"cc 64 {r.choice([0,1])}")
        elif controls and k<.94:
            c=r.choice([1,128,129,74]);out.append(f"cc {c} {round(r.uniform(-1 if c==128 else 0,1),3)}")
        elif controls and held:
            d=r.randrange(3);out.append(f"express {r.choice(held)} {d} {round(r.uniform(0 if d else -2,2-(d>0)),3)}")
        out.append(f"wait {r.choice([0,128,300,777,1500])}")
    out.append("cc 64 0")
    out+= [f"off {p} 0" for p in held]+["wait 3000"]
    return [l for l in out if l!="wait 0"]
def cases():
    for name,modes in MODES.items():
        for m,mode in enumerate(modes):
            c=[("overlap",OVERLAP),("keys",KEYS),("pedal",PEDAL),("wheel",WHEEL),("express",EXPRESS)]
            c+=[(f"random-{s}",fuzz(s*100+m,s>1)) for s in range(int(sys.argv[1]))]
            for label,events in c: yield name,m,label,mode,events
for name,m,label,mode,events in cases():
    print(f"play {name} {label}{m}")
    for p in mode: print("set",p)
    for e in events: print(e)
    print("end")
