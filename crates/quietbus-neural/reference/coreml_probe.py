"""Times the Core ML packages and compares them with the ONNX files on onnxruntime.

    python3 -I coreml_probe.py <models folder> <folder with <name>-<precision>.mlpackage>

Runs frames back to back, so its worst times say little about paced audio.
"""
import sys,time,os,collections,numpy as np,onnxruntime as ort,coremltools as ct,onnx
from coremltools.models.compute_plan import MLComputePlan
R,ML=sys.argv[1:3]; N=200
def sess(p):
    o=ort.SessionOptions(); o.intra_op_num_threads=1; return ort.InferenceSession(p,o)
rng=np.random.default_rng(1)
# speech-like spectrum: harmonics with amplitude modulation, plus noise
t=np.arange(480*(N+1))/48000; x=sum(np.sin(2*np.pi*120*h*t)/h for h in range(1,30))*.1*np.maximum(0,np.sin(9*t))+rng.normal(0,.01,t.size)
w=np.sin(.5*np.pi*np.sin(np.pi*(np.arange(960)+.5)/960)**2)
X=np.stack([np.fft.rfft(x[i*480:i*480+960]*w) for i in range(N)]).astype(np.complex64)
spec=np.stack([X.real,X.imag],-1).astype(np.float32)
m=onnx.load(R+'/dpdfnet/dpdfnet2_48khz_hr.onnx'); md={p.key:p.value for p in m.metadata_props}
st=np.zeros(int(md['state_size']),np.float32); ini=[float(v) for k in('erb_norm_init','spec_norm_init') for v in md[k].split(',')]; st[:len(ini)]=ini
s=sess(R+'/dpdfnet/dpdfnet2_48khz_hr.onnx'); a=st.copy(); ref=[]
for f in spec: o,a=s.run(None,{'spec':f[None,None],'state_in':a}); ref.append(o)
ref=np.concatenate(ref)
bands=rng.normal(0,.5,(1,1,N,32)).astype(np.float32); low=rng.normal(0,.5,(1,2,N,96)).astype(np.float32)
D=R+'/deepfilternet3/'
e=sess(D+'enc.onnx').run(['e0','e1','e2','e3','emb','c0','lsnr'],{'feat_erb':bands,'feat_spec':low})
g=sess(D+'erb_dec.onnx').run(['m'],dict(zip(['e0','e1','e2','e3','emb'],e)))[0]
c=sess(D+'df_dec.onnx').run(['coefs'],{'emb':e[4],'c0':e[5]})[0]
U=ct.ComputeUnit
for name in ['dpdfnet2','deepfilternet3']:
  for p in ['float32','float16']:
    for u in [U.CPU_ONLY,U.CPU_AND_NE,U.CPU_AND_GPU]:
      t0=time.time(); mod=ct.models.MLModel(f'{ML}/{name}-{p}.mlpackage',compute_units=u); load=time.time()-t0
      if name=='dpdfnet2': state={'memory_in':st}
      else: state={i.name:np.zeros(tuple(i.type.multiArrayType.shape),np.float32) for i in mod.get_spec().description.input if i.name.endswith('_in')}
      out=[];T=[];c0=time.process_time()
      for i in range(N):
        inp={'spec':spec[i][None,None]} if name=='dpdfnet2' else {'bands':bands[:,:,i:i+1],'low_bins':low[:,:,i:i+1]}
        t1=time.perf_counter(); r=mod.predict({**inp,**state}); T.append(time.perf_counter()-t1)
        state={k:r[k.replace('_in','_out')] for k in state}; out.append(r)
      cpu=(time.process_time()-c0)/N*1e3
      if name=='dpdfnet2': y=np.concatenate([r['clean'] for r in out]); err=(np.abs(y-ref).max()/960, 10*np.log10((ref**2).sum()/((y-ref)**2).sum()))
      else:
        G=np.concatenate([r['gains'] for r in out],2); C=np.concatenate([r['taps'] for r in out],1)
        err=min(((np.abs(G[:,:,d:]-g[:,:,:N-d]).max(),np.abs(C.reshape(c.shape)[:,d:]-c[:,:N-d]).max(),d) for d in range(3)))
      pl=MLComputePlan.load_from_path(mod.get_compiled_model_path(),compute_units=u)
      cnt=collections.Counter()
      for op in pl.model_structure.program.functions['main'].block.operations:
        q=pl.get_compute_device_usage_for_mlprogram_operation(op)
        if q: cnt[type(q.preferred_compute_device).__name__[2:-13]]+=1
      T=np.array(T)*1e3; print(name,p,u.name,'load %.1fs med %.2f p99 %.2f max %.2f cpu %.2f ms'%(load,np.median(T),np.percentile(T,99),T.max(),cpu),'err',err,dict(cnt),flush=True)
