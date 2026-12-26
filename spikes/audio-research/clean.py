import json,glob,os,subprocess,numpy as np,soundfile as sf
from scipy.signal import resample_poly
from visqol import VisqolApi
r=json.load(open("plcout/res.json"))
for s,d in r.items():
    for m in("plcmos","visqol"):
        a=np.array(d["fec_deepplc"][m]);b=np.array(d["mumble"][m])
        sd=(a-b).std(ddof=1); print(s,m,"paired SD %.3f"%sd,"n for 0.1 margin, 90%% power %d"%np.ceil((2.927*sd/0.1)**2),"SD unpaired %.3f"%b.std(ddof=1))
api=VisqolApi();api.create(mode="speech");os.makedirs("cl",exist_ok=True);res={}
for p in sorted(glob.glob("dl/ref/X_CleanReference/*.wav"))[:20]:
    x,_=sf.read(p);sf.write("cl/in.wav",np.clip(resample_poly(x,3,1),-1,1),48000,subtype="PCM_16")
    subprocess.run([os.environ.get("PLC_EXE") or os.path.abspath("rs/target/release/plc.exe"),"cl/in.wav","nolost.txt","cl/o"],check=True,capture_output=True)
    for f in glob.glob("cl/o_*.wav"):
        y=resample_poly(sf.read(f)[0],1,3);n=min(len(x),len(y));res.setdefault(f[5:-4],[]).append(api.measure_from_arrays(x[:n],y[:n],16000).moslqo)
b=np.array(res[[k for k in res if k.endswith("mumble") and "dred" not in k][0]])
for k,v in sorted(res.items()): d=np.array(v)-b; print(k,"%.3f diff %+.3f ± %.3f"%(np.mean(v),d.mean(),1.96*d.std(ddof=1)/len(d)**.5))
