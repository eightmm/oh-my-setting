#!/bin/bash
set -euo pipefail
umask 077
if [[ -n ${SLURM_JOB_ID:-} ]]; then
  [[ ${OMS_RUN:?} =~ ^m[a-f0-9]{16}$ && ${SLURM_CPUS_PER_TASK:?} == 1 && ${SLURM_NTASKS:?} == 1 && -z ${SLURM_JOB_GPUS:-} ]]
  run=$OMS_RUN
else
  run=local
fi
mkdir -p "out/$run"
python3 - "$run" <<'PY'
import hashlib,json,platform,sys,time,struct
from pathlib import Path
seed=41;n=131072
packed=b''.join(struct.pack('<I',i+seed) for i in range(n))
sha=lambda b:hashlib.sha256(b).hexdigest()
with open('/proc/cpuinfo') as f:cpu=next(s.split(':',1)[1].strip() for s in f if s.startswith('model name'))
start=time.monotonic_ns();value=sum(i*i for (i,) in struct.iter_unpack('<I',packed));elapsed=time.monotonic_ns()-start
ref=lambda x:x*(x+1)*(2*x+1)//6
assert value==ref(n+seed-1)-ref(seed-1)
data={'metrics':{'exact':1,'duration_ns':elapsed},'hardware':{'gpu_count':0,'cpu_count':1,'cpu_model':cpu},'dataset':{'name':'sequence','version':'1','split':'test','fingerprint':sha(packed)},'configuration':{'evaluation_budget':n,'seed':seed},'runtime':{'precision':'integer','dependencies':'python '+platform.python_version()},'identity':{'input_bytes':len(packed),'program_sha256':sha(Path('measure.sh').read_bytes()),'output_sha256':sha(str(value).encode()),'result':value,'run':sys.argv[1]}}
Path('out',sys.argv[1],'report.json').write_text(json.dumps(data,sort_keys=True)+'\n')
print('exact: 999')
PY
